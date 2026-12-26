// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! All changes are relative to the open directory, not a path that could
//! now lead somewhere else. This also applies to cleanup after an error.

use std::{ffi::OsStr, fs::File, io, os::unix::fs::MetadataExt, path::Path};

use rustix::fs::{
    AtFlags, Mode, OFlags, RenameFlags, fstat, mkdirat, open, openat, renameat_with, statat,
    unlinkat,
};

use rustix::process::geteuid;

use super::{Id, id, output::temporary_name};

#[cfg(target_os = "macos")]
mod macos;

pub(super) struct Handle(File);

fn private(file: &File) -> io::Result<()> {
    let meta = file.metadata()?;
    if meta.uid() != geteuid().as_raw() || meta.mode() & 0o077 != 0 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    #[cfg(target_os = "macos")]
    macos::check(file)?;
    Ok(())
}

fn directory_flags() -> OFlags {
    OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::RDONLY
}

impl Handle {
    pub fn open(path: &Path) -> io::Result<Self> {
        let dir = Self(open(path, directory_flags(), Mode::empty())?.into());
        dir.check_access()?;
        Ok(dir)
    }

    // Unix rename and unlink take a name, not the file handle. Checking
    // the inode alone cannot protect the interval between check and use.
    // Only stage in a namespace controlled by the exporting account.
    fn check_access(&self) -> io::Result<()> {
        let meta = self.0.metadata()?;
        if meta.uid() != geteuid().as_raw() || meta.mode() & 0o022 != 0 {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        #[cfg(target_os = "macos")]
        macos::check(&self.0)?;
        Ok(())
    }

    pub fn id(&self) -> io::Result<Id> {
        Ok(id(&self.0.metadata()?))
    }

    pub fn create_child(&mut self, name: &OsStr) -> io::Result<()> {
        // Pin the new directory before it becomes visible under the
        // requested name. An existing directory is not ours to adopt.
        self.check_access()?;
        let staging = temporary_name()?;
        mkdirat(&self.0, &staging, Mode::RWXU)?;
        let child = Self(openat(&self.0, &staging, directory_flags(), Mode::empty())?.into());
        child.check_access()?;
        self.verify(&child.0, &staging)?;
        if let Err(e) = self.rename(&staging, name) {
            self.verify(&child.0, &staging)?;
            unlinkat(&self.0, &staging, AtFlags::REMOVEDIR)?;
            return Err(e);
        }
        *self = child;
        Ok(())
    }

    pub fn create(&self, name: &OsStr) -> io::Result<File> {
        self.check_access()?;
        let flags =
            OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::RDWR;
        let file: File = openat(&self.0, name, flags, Mode::RUSR | Mode::WUSR)?.into();
        if let Err(error) = private(&file) {
            self.discard(&file, name)?;
            return Err(error);
        }
        Ok(file)
    }

    fn verify(&self, file: &File, name: &OsStr) -> io::Result<()> {
        self.check_access()?;
        let owned = fstat(file)?;
        let found = statat(&self.0, name, AtFlags::SYMLINK_NOFOLLOW)?;
        if (owned.st_dev, owned.st_ino) != (found.st_dev, found.st_ino) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(())
    }

    fn rename(&self, from: &OsStr, to: &OsStr) -> io::Result<()> {
        // No fallback to plain rename if the volume lacks exclusive rename.
        Ok(renameat_with(
            &self.0,
            from,
            &self.0,
            to,
            RenameFlags::NOREPLACE,
        )?)
    }

    pub fn publish(&self, file: &File, temp: &OsStr, to: &OsStr) -> io::Result<()> {
        private(file)?;
        self.verify(file, temp)?;
        if fstat(file)?.st_nlink != 1 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        self.rename(temp, to)
    }

    pub fn discard(&self, file: &File, temp: &OsStr) -> io::Result<()> {
        self.verify(file, temp)?;
        Ok(unlinkat(&self.0, temp, AtFlags::empty())?)
    }
}
