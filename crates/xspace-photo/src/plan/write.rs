// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Process one reviewed entry at a time. A stop request takes effect
//! between photos, never halfway through publishing one.

use std::{
    fs::File,
    io::{self, Write},
    sync::atomic::{AtomicBool, Ordering},
};

use super::{Entry, Plan, Problem, Status, fs::Destination, occupied};
use crate::header;

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Outcome {
    /// Non-JPEG or rejected during review. See the entry for its reason.
    Skipped,
    /// Already present at review or claimed by someone else since then.
    Existing,
    NotStarted,
    Saved {
        bytes: u64,
    },
    Failed(Problem),
}

impl Outcome {
    pub fn over_45_mb(self) -> bool {
        matches!(self, Self::Saved { bytes } if bytes > 45_000_000)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Event {
    Started(usize),
    Finished(usize, Outcome),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Stop {
    Requested,
    SourceDirectory,
    Destination,
}

#[derive(Debug)]
pub struct Report {
    /// One result per entry, in the same order as the review.
    pub outcomes: Vec<Outcome>,
    pub stop: Option<Stop>,
}

impl Plan {
    /// Run only after confirmation. The caller owns the stop flag and must
    /// wait for this call to return before closing the job.
    pub fn write(&self, stop: &AtomicBool, notify: impl FnMut(Event)) -> Report {
        self.write_with(stop, notify, |file, bytes| file.write_all(bytes))
    }

    fn write_with(
        &self,
        stop: &AtomicBool,
        mut notify: impl FnMut(Event),
        mut write: impl FnMut(&mut File, &[u8]) -> io::Result<()>,
    ) -> Report {
        let mut outcomes: Vec<_> = self
            .entries
            .iter()
            .map(|e| match e.status {
                Status::Existing => Outcome::Existing,
                Status::Ready(_) => Outcome::NotStarted,
                Status::Other | Status::Rejected(_) => Outcome::Skipped,
            })
            .collect();
        let mut destination = None;
        let mut reason = None;
        for (index, entry) in self.entries.iter().enumerate() {
            if outcomes[index] != Outcome::NotStarted {
                continue;
            }
            if stop.load(Ordering::Relaxed) {
                reason = Some(Stop::Requested);
                break;
            }
            notify(Event::Started(index));
            let outcome = match self.write_one(entry, &mut destination, &mut write) {
                Ok(outcome) => outcome,
                Err(problem) => {
                    reason = match problem {
                        Problem::Storage(_)
                        | Problem::OutputChanged
                        | Problem::Cleanup(_)
                        | Problem::Verification => Some(Stop::Destination),
                        Problem::SourceChanged if !self.input.current() => {
                            Some(Stop::SourceDirectory)
                        }
                        _ => None,
                    };
                    Outcome::Failed(problem)
                }
            };
            outcomes[index] = outcome;
            notify(Event::Finished(index, outcome));
            if matches!(outcome, Outcome::Saved { .. } | Outcome::Existing) {
                if !self.input.current() {
                    reason = Some(Stop::SourceDirectory);
                } else if destination.as_ref().is_some_and(|d| !d.directory.current()) {
                    reason = Some(Stop::Destination);
                }
            }
            if reason.is_some() {
                break;
            }
        }
        Report {
            outcomes,
            stop: reason,
        }
    }

    fn write_one(
        &self,
        entry: &Entry,
        destination: &mut Option<Destination>,
        write: impl FnOnce(&mut File, &[u8]) -> io::Result<()>,
    ) -> Result<Outcome, Problem> {
        let source = entry.source.as_ref().ok_or(Problem::NotReady)?;
        let Status::Ready(preview) = entry.status else {
            return Err(Problem::NotReady);
        };
        let dir = destination.as_ref().map_or(&self.output, |d| &d.directory);
        if !dir.current() || dir.same_as(&self.input) {
            return Err(Problem::OutputChanged);
        }
        if occupied(dir, &entry.name)? {
            return Ok(Outcome::Existing);
        }

        let jpeg = self.render(source, &entry.name)?;
        let output = header::read(&jpeg).map_err(|_| Problem::Verification)?;
        if output.frame != preview.output
            || output.orientation != 1
            || output.transform.is_none()
            || header::check_scans(&jpeg[output.len..]).is_err()
        {
            return Err(Problem::Verification);
        }

        // No destination is needed if every photo is skipped or fails to decode.
        let dest = match destination {
            Some(dest) => dest,
            None => destination.insert(Destination::bind(&self.output)?),
        };
        if dest.directory.same_as(&self.input) {
            return Err(Problem::OutputChanged);
        }
        let saved = dest.publish(&entry.name, &jpeg, write, || {
            if !self.input.current() {
                return Err(Problem::SourceChanged);
            }
            source.verify(&self.input.path.join(&entry.name))?;
            if !self.input.current() {
                return Err(Problem::SourceChanged);
            }
            Ok(())
        })?;
        Ok(if saved {
            Outcome::Saved {
                bytes: jpeg.len() as u64,
            }
        } else {
            Outcome::Existing
        })
    }
}
