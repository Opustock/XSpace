// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Only entries that were ready at review time can be processed. Neither
//! a new source nor a removed output joins the batch.

mod fs;
mod source;
mod write;

pub use write::{Event, Outcome, Report, Stop};

use std::{
    collections::HashMap,
    ffi::{OsStr, OsString},
    fs::{read_dir, symlink_metadata},
    io,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

use unicode_normalization::UnicodeNormalization;

use crate::{Error, Preview, Size};
use fs::Directory;
use source::Source;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlanError {
    InvalidSource,
    NotJpeg,
    InvalidOutput,
    SameDirectory,
    Cancelled,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Problem {
    NotRegular,
    Unreadable,
    InvalidName,
    NameConflict,
    Image(Error),
    NotReady,
    SourceChanged,
    OutputChanged,
    Storage(io::ErrorKind),
    Verification,
    Cleanup(io::ErrorKind),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Status {
    Ready(Preview),
    Other,
    Existing,
    Rejected(Problem),
}

#[derive(Debug)]
pub struct Entry {
    pub name: OsString,
    pub status: Status,
    source: Option<Source>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Counts {
    pub ready: usize,
    pub resize: usize,
    pub assumed_srgb: usize,
    pub existing: usize,
    pub other: usize,
    pub rejected: usize,
}

#[derive(Debug)]
pub struct Plan {
    input: Directory,
    output: Directory,
    size: Size,
    entries: Vec<Entry>,
    counts: Counts,
}

impl Plan {
    pub fn review(source: &Path, output: Option<&Path>, size: Size) -> Result<Self, PlanError> {
        Self::review_until(source, output, size, &AtomicBool::new(false))
    }

    pub fn review_until(
        source: &Path,
        output: Option<&Path>,
        size: Size,
        stop: &AtomicBool,
    ) -> Result<Self, PlanError> {
        use PlanError::*;
        check_stop(stop)?;
        let path = std::path::absolute(source).map_err(|_| InvalidSource)?;
        let meta = symlink_metadata(&path).map_err(|_| InvalidSource)?;
        if fs::link(&meta) || !(meta.is_file() || meta.is_dir()) {
            return Err(InvalidSource);
        }
        let (root, single) = if meta.is_file() {
            if !jpeg(&path) {
                return Err(NotJpeg);
            }
            (
                path.parent().ok_or(InvalidSource)?,
                Some(path.file_name().ok_or(InvalidSource)?),
            )
        } else {
            (path.as_path(), None)
        };
        let input = Directory::inspect(root).map_err(|_| InvalidSource)?;
        if !input.exists() {
            return Err(InvalidSource);
        }
        let default = input.path.join(match size {
            Size::Original => "Edited",
            Size::Max50Mp => "Edited-50MP",
        });
        let output = Directory::inspect(output.unwrap_or(&default)).map_err(|_| InvalidOutput)?;
        if input.same_as(&output) {
            return Err(SameDirectory);
        }

        let names = match single {
            Some(name) => vec![name.to_owned()],
            None => list(&input.path, stop)?,
        };
        let mut entries = Vec::with_capacity(names.len());
        for name in names {
            check_stop(stop)?;
            let (status, source) = if !jpeg(Path::new(&name)) {
                (Status::Other, None)
            } else {
                match inspect(&input, &output, &name, size) {
                    Ok(Some((source, preview))) => (Status::Ready(preview), Some(source)),
                    Ok(None) => (Status::Existing, None),
                    Err(reason) => (Status::Rejected(reason), None),
                }
            };
            entries.push(Entry {
                name,
                status,
                source,
            });
        }
        reject_conflicts(&mut entries);
        check_stop(stop)?;
        if !input.current() {
            return Err(InvalidSource);
        }
        if !output.current() {
            return Err(InvalidOutput);
        }
        let mut counts = Counts::default();
        for entry in &entries {
            match entry.status {
                Status::Ready(p) => {
                    counts.ready += 1;
                    counts.resize += usize::from(p.original != p.output);
                    counts.assumed_srgb += usize::from(p.assumed_srgb);
                }
                Status::Existing => counts.existing += 1,
                Status::Other => counts.other += 1,
                Status::Rejected(_) => counts.rejected += 1,
            }
        }
        Ok(Self {
            input,
            output,
            size,
            entries,
            counts,
        })
    }

    /// The source directory, also when just one file in it was selected.
    pub fn input(&self) -> &Path {
        &self.input.path
    }

    pub fn output(&self) -> &Path {
        &self.output.path
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn counts(&self) -> Counts {
        self.counts
    }

    /// Reopen and process just one reviewed file, without creating its
    /// destination. This check does not reserve the output name.
    pub fn prepare(&self, index: usize) -> Result<Vec<u8>, Problem> {
        let entry = self.entries.get(index).ok_or(Problem::NotReady)?;
        let source = entry.source.as_ref().ok_or(Problem::NotReady)?;
        self.check_output(&entry.name)?;
        let result = self.render(source, &entry.name)?;
        self.check_output(&entry.name)?;
        Ok(result)
    }

    fn render(&self, source: &Source, name: &OsStr) -> Result<Vec<u8>, Problem> {
        if !self.input.current() {
            return Err(Problem::SourceChanged);
        }
        let path = self.input.path.join(name);
        let data = source.read(&path)?;
        let result = crate::prepare(&data, self.size).map_err(Problem::Image)?;
        if !self.input.current() || !source.current(&path) {
            return Err(Problem::SourceChanged);
        }
        Ok(result)
    }

    fn check_output(&self, name: &OsStr) -> Result<(), Problem> {
        if !self.output.current() || occupied(&self.output, name)? {
            return Err(Problem::OutputChanged);
        }
        Ok(())
    }
}

fn check_stop(stop: &AtomicBool) -> Result<(), PlanError> {
    if stop.load(Ordering::Relaxed) {
        Err(PlanError::Cancelled)
    } else {
        Ok(())
    }
}

fn jpeg(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("jpg") || ext.eq_ignore_ascii_case("jpeg"))
}

fn list(dir: &Path, stop: &AtomicBool) -> Result<Vec<OsString>, PlanError> {
    let mut names = Vec::new();
    for item in read_dir(dir).map_err(|_| PlanError::InvalidSource)? {
        check_stop(stop)?;
        let item = item.map_err(|_| PlanError::InvalidSource)?;
        if !item.file_type().is_ok_and(|kind| kind.is_dir()) {
            names.push(item.file_name());
        }
    }
    names.sort_unstable();
    Ok(names)
}

// Two distinct names on the source volume may name a single file on
// another volume. Reject both instead of relying on enumeration order.
fn reject_conflicts(entries: &mut [Entry]) {
    let mut seen = HashMap::new();
    for i in 0..entries.len() {
        if !matches!(entries[i].status, Status::Ready(_)) {
            continue;
        }
        let Some(name) = entries[i]
            .name
            .to_str()
            .filter(|s| !s.chars().any(char::is_control))
        else {
            entries[i].status = Status::Rejected(Problem::InvalidName);
            entries[i].source = None;
            continue;
        };
        // A colon in a Windows path can name an alternate data stream.
        #[cfg(windows)]
        if name.contains(':') {
            entries[i].status = Status::Rejected(Problem::InvalidName);
            entries[i].source = None;
            continue;
        }
        let key: String = name.nfd().flat_map(char::to_uppercase).nfc().collect();
        if let Some(previous) = seen.insert(key, i) {
            for n in [previous, i] {
                entries[n].source = None;
                entries[n].status = Status::Rejected(Problem::NameConflict);
            }
        }
    }
}

fn occupied(output: &Directory, name: &OsStr) -> Result<bool, Problem> {
    if !output.exists() {
        return Ok(false);
    }
    // A dangling link occupies the name too.
    match symlink_metadata(output.path.join(name)) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(Problem::OutputChanged),
    }
}

fn inspect(
    input: &Directory,
    output: &Directory,
    name: &OsStr,
    size: Size,
) -> Result<Option<(Source, Preview)>, Problem> {
    let path = input.path.join(name);
    let meta = symlink_metadata(&path).map_err(|_| Problem::Unreadable)?;
    if !meta.is_file() || fs::link(&meta) {
        return Err(Problem::NotRegular);
    }
    if occupied(output, name)? {
        return Ok(None);
    }
    Source::inspect(&path, size).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Dimensions;

    #[test]
    fn every_alias_is_rejected_even_on_a_volume_that_cannot_store_them_together() {
        let original = Dimensions {
            width: 80,
            height: 60,
        };
        let ready = Status::Ready(Preview {
            original,
            output: original,
            assumed_srgb: true,
        });
        let mut entries = [
            "Café.jpg",
            "cafe\u{301}.JPG",
            "CAFÉ.JPG",
            "Café.jpeg",
            "line\nbreak.jpg",
        ]
        .map(|name| Entry {
            name: name.into(),
            status: ready,
            source: None,
        });
        reject_conflicts(&mut entries);
        assert!(
            entries[..3]
                .iter()
                .all(|e| e.status == Status::Rejected(Problem::NameConflict))
        );
        assert_eq!(entries[3].status, ready);
        assert_eq!(entries[4].status, Status::Rejected(Problem::InvalidName));
    }
}
