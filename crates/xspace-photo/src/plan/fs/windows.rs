// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Hold the destination and its ancestors without delete sharing. Publish
//! or discard the temporary through its own handle, never by reopening it.

use std::{
    ffi::OsStr,
    fs::File,
    io,
    mem::{offset_of, size_of},
    os::windows::{
        ffi::OsStrExt,
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle},
    },
    path::{Path, PathBuf},
};

use windows_sys::Wdk::{
    Foundation::OBJECT_ATTRIBUTES,
    Storage::FileSystem::{
        FILE_CREATE, FILE_DIRECTORY_FILE, FILE_OPEN_REPARSE_POINT, FILE_SYNCHRONOUS_IO_NONALERT,
        NtCreateFile,
    },
};
use windows_sys::Win32::{
    Foundation::{
        GENERIC_READ, GENERIC_WRITE, OBJ_CASE_INSENSITIVE, RtlNtStatusToDosError, UNICODE_STRING,
    },
    Storage::FileSystem::{
        DELETE, FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_RENAME_INFO, FILE_SHARE_READ,
        FILE_SHARE_WRITE, FileDispositionInfo, FileRenameInfo, SYNCHRONIZE,
        SetFileInformationByHandle,
    },
    System::IO::IO_STATUS_BLOCK,
};

use super::{Id, id, link};

pub(super) struct Handle {
    path: PathBuf,
    chain: Vec<File>,
}

fn pin(path: &Path) -> io::Result<File> {
    let file = File::options()
        .access_mode(FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_dir() || link(&meta) {
        return Err(io::ErrorKind::NotADirectory.into());
    }
    Ok(file)
}

impl Handle {
    pub fn open(path: &Path) -> io::Result<Self> {
        let ancestors: Vec<_> = path.ancestors().collect();
        let chain = ancestors
            .into_iter()
            .rev()
            .map(pin)
            .collect::<io::Result<_>>()?;
        Ok(Self {
            path: path.to_owned(),
            chain,
        })
    }

    pub fn id(&self) -> io::Result<Id> {
        id(self.chain.last().ok_or(io::ErrorKind::InvalidInput)?)
    }

    pub fn create_child(&mut self, name: &OsStr) -> io::Result<()> {
        // Create and pin this single component in one operation. No DELETE
        // access on the directory, so other runs can also hold a read pin.
        let parent = self.chain.last().ok_or(io::ErrorKind::InvalidInput)?;
        let mut wide: Vec<_> = name.encode_wide().collect();
        let len = u16::try_from(wide.len() * size_of::<u16>())
            .map_err(|_| io::ErrorKind::InvalidInput)?;
        let leaf = UNICODE_STRING {
            Buffer: wide.as_mut_ptr(),
            Length: len,
            MaximumLength: len,
        };
        let attrs = OBJECT_ATTRIBUTES {
            Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
            RootDirectory: parent.as_raw_handle(),
            ObjectName: &leaf,
            Attributes: OBJ_CASE_INSENSITIVE,
            ..Default::default()
        };
        let mut handle = std::ptr::null_mut();
        let mut status = IO_STATUS_BLOCK::default();
        // The parent pin, counted name and both output slots live through
        // the synchronous call. FILE_CREATE never opens an existing entry.
        let result = unsafe {
            NtCreateFile(
                &mut handle,
                FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
                &attrs,
                &mut status,
                std::ptr::null(),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                FILE_CREATE,
                FILE_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
                std::ptr::null(),
                0,
            )
        };
        if result < 0 {
            // This function accepts any NTSTATUS and returns a Win32 error.
            let code = unsafe { RtlNtStatusToDosError(result) };
            return Err(io::Error::from_raw_os_error(code as i32));
        }
        // Success transfers ownership of the new directory handle to us.
        let child = unsafe { File::from_raw_handle(handle) };
        self.chain.push(child);
        self.path.push(name);
        Ok(())
    }

    pub fn create(&self, name: &OsStr) -> io::Result<File> {
        File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .access_mode(GENERIC_READ | GENERIC_WRITE | DELETE)
            .share_mode(0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(self.path.join(name))
    }

    pub fn publish(&self, file: &File, _temp: &OsStr, to: &OsStr) -> io::Result<()> {
        rename(file, &self.path.join(to))
    }

    pub fn discard(&self, file: &File, _temp: &OsStr) -> io::Result<()> {
        discard(file)
    }
}

fn rename(file: &File, to: &Path) -> io::Result<()> {
    let name: Vec<_> = to.as_os_str().encode_wide().collect();
    let bytes = name.len() * size_of::<u16>();
    let offset = offset_of!(FILE_RENAME_INFO, FileName);
    let len = u32::try_from(size_of::<FILE_RENAME_INFO>() + bytes)
        .map_err(|_| io::ErrorKind::InvalidInput)?;
    // FILE_RENAME_INFO ends in a variable-length UTF-16 name. usize gives
    // the header HANDLE alignment. Zero leaves ReplaceIfExists false,
    // RootDirectory null (absolute path), and a trailing NUL after the name.
    let mut buffer = vec![0usize; (len as usize).div_ceil(size_of::<usize>())];
    let ptr = buffer.as_mut_ptr().cast::<u8>();
    // The allocation covers the header and all name bytes. Both the
    // buffer and the file handle live through the synchronous call.
    let ok = unsafe {
        (*ptr.cast::<FILE_RENAME_INFO>()).FileNameLength = bytes as u32;
        std::ptr::copy_nonoverlapping(name.as_ptr().cast::<u8>(), ptr.add(offset), bytes);
        SetFileInformationByHandle(file.as_raw_handle(), FileRenameInfo, ptr.cast(), len)
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[test]
fn a_dangling_directory_link_cannot_redirect_creation() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let missing = root.join("missing");
    let link = root.join("out");
    let mut parent = Handle::open(&root).unwrap();
    if let Err(e) = std::os::windows::fs::symlink_dir(&missing, &link) {
        assert_eq!(e.raw_os_error(), Some(1314)); // No symlink privilege.
        return;
    }
    // read_link can omit the verbatim prefix returned by canonicalize.
    let before = std::fs::read_link(&link).unwrap();
    assert!(parent.create_child(OsStr::new("out")).is_err());
    assert!(!missing.exists());
    assert_eq!(std::fs::read_link(&link).unwrap(), before);
}

fn discard(file: &File) -> io::Result<()> {
    let info = FILE_DISPOSITION_INFO { DeleteFile: true };
    // The handle has DELETE access and the structure lives through the call.
    let ok = unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            std::ptr::from_ref(&info).cast(),
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
