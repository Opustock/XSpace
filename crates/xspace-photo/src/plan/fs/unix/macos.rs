// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Darwin can grant access independently of the Unix permission bits.
//! Allow deny-only ACLs, but do not stage under an extended grant, even
//! one inherited only by new entries.

use std::{ffi::c_void, fs::File, io, os::fd::AsRawFd, ptr};

// Darwin <sys/acl.h>. ACL entries are borrowed from the owning ACL.
const ACL_TYPE_EXTENDED: i32 = 0x100;
const ACL_FIRST_ENTRY: i32 = 0;
const ACL_NEXT_ENTRY: i32 = -1;
const ACL_EXTENDED_DENY: i32 = 2;

unsafe extern "C" {
    fn acl_get_fd_np(fd: i32, kind: i32) -> *mut c_void;
    fn acl_get_entry(acl: *mut c_void, index: i32, entry: *mut *mut c_void) -> i32;
    fn acl_get_tag_type(entry: *mut c_void, tag: *mut i32) -> i32;
    fn acl_free(acl: *mut c_void) -> i32;
}

struct Acl(*mut c_void);

impl Drop for Acl {
    fn drop(&mut self) {
        // Only a successful acl_get_fd_np constructs an Acl.
        unsafe {
            acl_free(self.0);
        }
    }
}

pub(super) fn check(file: &File) -> io::Result<()> {
    // The borrowed descriptor stays open throughout inspection.
    let raw = unsafe { acl_get_fd_np(file.as_raw_fd(), ACL_TYPE_EXTENDED) };
    if raw.is_null() {
        let error = io::Error::last_os_error();
        return if error.raw_os_error() == Some(libc::ENOENT) {
            Ok(())
        } else {
            Err(error)
        };
    }
    let acl = Acl(raw);
    let mut index = ACL_FIRST_ENTRY;
    loop {
        let mut entry = ptr::null_mut();
        // Darwin returns 0 on success and EINVAL at the end of the list.
        if unsafe { acl_get_entry(acl.0, index, &mut entry) } != 0 {
            let error = io::Error::last_os_error();
            return if error.raw_os_error() == Some(libc::EINVAL) {
                Ok(())
            } else {
                Err(error)
            };
        }
        let mut tag = 0;
        // The ACL is live and the output slot holds one Darwin acl_tag_t.
        if unsafe { acl_get_tag_type(entry, &mut tag) } != 0 {
            return Err(io::Error::last_os_error());
        }
        if tag != ACL_EXTENDED_DENY {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        index = ACL_NEXT_ENTRY;
    }
}
