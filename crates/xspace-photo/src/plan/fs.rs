// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! File and directory identities shared by review and publication.

mod output;
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

pub(super) use output::Destination;

use std::{
    fs::{self, File, Metadata},
    io,
    path::{Component, Path, PathBuf},
    time::SystemTime,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Id(u64, u64);

#[cfg(unix)]
fn id(meta: &Metadata) -> Id {
    use std::os::unix::fs::MetadataExt;
    Id(meta.dev(), meta.ino())
}

#[cfg(windows)]
fn id(file: &File) -> io::Result<Id> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };

    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // The borrowed file stays open for the call and info is writable.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(Id(
        info.dwVolumeSerialNumber.into(),
        (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
    ))
}

pub(super) fn link(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(unix)]
    {
        meta.is_symlink()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Stamp {
    id: Id,
    pub len: u64,
    modified: SystemTime,
}

pub(super) fn stamp(file: &File) -> io::Result<Stamp> {
    let meta = file.metadata()?;
    if !meta.is_file() || link(&meta) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(Stamp {
        #[cfg(unix)]
        id: id(&meta),
        #[cfg(windows)]
        id: id(file)?,
        len: meta.len(),
        modified: meta.modified()?,
    })
}

pub(super) fn open(path: &Path) -> io::Result<(File, Stamp)> {
    let mut options = File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // A FIFO or a link might have replaced a file since it was listed.
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    let details = stamp(&file)?;
    Ok((file, details))
}

fn directory_id(path: &Path) -> io::Result<Id> {
    #[cfg(unix)]
    let meta = fs::symlink_metadata(path)?;
    #[cfg(windows)]
    let (file, meta) = {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        };
        let file = File::options()
            .access_mode(0)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        let meta = file.metadata()?;
        (file, meta)
    };
    if !meta.is_dir() || link(&meta) {
        return Err(io::ErrorKind::NotADirectory.into());
    }
    #[cfg(unix)]
    {
        Ok(id(&meta))
    }
    #[cfg(windows)]
    {
        id(&file)
    }
}

/// If the destination does not exist yet, remember its nearest existing
/// ancestor. A new directory at the same path needs a new review too.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Directory {
    pub path: PathBuf,
    anchor: Id,
    missing: usize,
}

impl Directory {
    pub fn inspect(path: &Path) -> io::Result<Self> {
        let absolute = std::path::absolute(path)?;
        let mut path = PathBuf::new();
        let mut missing = 0;
        for part in absolute.components() {
            match part {
                Component::CurDir => continue,
                Component::ParentDir => {
                    // Do not normalize away a link or a missing component.
                    if missing != 0 {
                        return Err(io::ErrorKind::NotFound.into());
                    }
                    path.pop();
                }
                Component::Normal(name) => {
                    path.push(name);
                    if missing != 0 {
                        missing += 1;
                        continue;
                    }
                    match fs::symlink_metadata(&path) {
                        Ok(m) if m.is_dir() && !link(&m) => {}
                        Ok(_) => return Err(io::ErrorKind::NotADirectory.into()),
                        Err(e) if e.kind() == io::ErrorKind::NotFound => missing = 1,
                        Err(e) => return Err(e),
                    }
                }
                _ => path.push(part),
            }
        }
        let ancestor = path
            .ancestors()
            .nth(missing)
            .ok_or(io::ErrorKind::InvalidInput)?;
        Ok(Self {
            anchor: directory_id(ancestor)?,
            path,
            missing,
        })
    }

    pub fn exists(&self) -> bool {
        self.missing == 0
    }

    pub fn same_as(&self, other: &Self) -> bool {
        self.exists() && other.exists() && self.anchor == other.anchor
    }

    pub fn current(&self) -> bool {
        Self::inspect(&self.path).is_ok_and(|now| now == *self)
    }
}
