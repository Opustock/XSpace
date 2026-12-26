// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Bind the reviewed directory once. Never adopt a destination that
//! appeared after the review, even if another run made it for us.

use std::{
    ffi::{OsStr, OsString},
    fs::File,
    io::{self, Read, Seek},
};

use super::Directory;
#[cfg(unix)]
use super::unix::Handle;
#[cfg(windows)]
use super::windows::Handle;
use crate::Problem;

pub(super) fn temporary_name() -> io::Result<OsString> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|_| io::ErrorKind::Other)?;
    Ok(format!(".xspace-{:032x}.part", u128::from_le_bytes(bytes)).into())
}

fn storage(error: io::Error) -> Problem {
    Problem::Storage(error.kind())
}

pub struct Destination {
    pub directory: Directory,
    handle: Handle,
}

impl Destination {
    pub fn bind(reviewed: &Directory) -> Result<Self, Problem> {
        if !reviewed.current() {
            return Err(Problem::OutputChanged);
        }
        let ancestor = reviewed
            .path
            .ancestors()
            .nth(reviewed.missing)
            .ok_or(Problem::OutputChanged)?;
        let mut handle = Handle::open(ancestor).map_err(storage)?;
        if handle.id().map_err(storage)? != reviewed.anchor {
            return Err(Problem::OutputChanged);
        }
        let mut directory = Directory {
            path: ancestor.to_owned(),
            anchor: reviewed.anchor,
            missing: 0,
        };
        for part in reviewed
            .path
            .strip_prefix(ancestor)
            .map_err(|_| Problem::OutputChanged)?
            .iter()
        {
            if !directory.current() {
                return Err(Problem::OutputChanged);
            }
            handle.create_child(part).map_err(|e| match e.kind() {
                io::ErrorKind::AlreadyExists => Problem::OutputChanged,
                _ => storage(e),
            })?;
            directory.path.push(part);
            directory.anchor = handle.id().map_err(storage)?;
        }
        if !directory.current() {
            return Err(Problem::OutputChanged);
        }
        Ok(Self { directory, handle })
    }

    /// False means another file won the name. The only operation that can
    /// give a result its final name must itself refuse to replace anything.
    pub fn publish(
        &self,
        name: &OsStr,
        bytes: &[u8],
        write: impl FnOnce(&mut File, &[u8]) -> io::Result<()>,
        recheck: impl FnOnce() -> Result<(), Problem>,
    ) -> Result<bool, Problem> {
        if !self.directory.current() {
            return Err(Problem::OutputChanged);
        }
        let mut temp = Temporary::new(&self.handle).map_err(storage)?;
        let result = (|| {
            write(&mut temp.file, bytes).map_err(storage)?;
            temp.verify(bytes)?;
            recheck()?;
            if !self.directory.current() {
                return Err(Problem::OutputChanged);
            }
            match self.handle.publish(&temp.file, &temp.name, name) {
                Ok(()) => {
                    // Publication is final. The run can stop if a directory
                    // moved, but it must still count this photo as saved.
                    temp.armed = false;
                    Ok(true)
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(false),
                Err(e) => Err(storage(e)),
            }
        })();
        temp.discard().map_err(|e| Problem::Cleanup(e.kind()))?;
        result
    }
}

struct Temporary<'a> {
    handle: &'a Handle,
    name: OsString,
    file: File,
    armed: bool,
}

impl<'a> Temporary<'a> {
    fn new(handle: &'a Handle) -> io::Result<Self> {
        let name = temporary_name()?;
        let file = handle.create(&name)?;
        Ok(Self {
            handle,
            name,
            file,
            armed: true,
        })
    }

    fn verify(&mut self, expected: &[u8]) -> Result<(), Problem> {
        self.file.sync_all().map_err(storage)?;
        if self.file.metadata().map_err(storage)?.len() != expected.len() as u64 {
            return Err(Problem::Verification);
        }
        self.file.rewind().map_err(storage)?;
        let mut buffer = [0; 16 * 1024];
        for chunk in expected.chunks(buffer.len()) {
            let read = &mut buffer[..chunk.len()];
            self.file.read_exact(read).map_err(storage)?;
            if read != chunk {
                return Err(Problem::Verification);
            }
        }
        Ok(())
    }

    fn discard(&mut self) -> io::Result<()> {
        if self.armed {
            self.armed = false;
            self.handle.discard(&self.file, &self.name)?;
        }
        Ok(())
    }
}

impl Drop for Temporary<'_> {
    fn drop(&mut self) {
        let _ = self.discard();
    }
}
