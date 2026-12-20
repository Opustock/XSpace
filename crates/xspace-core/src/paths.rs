// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Where XSpace keeps its files, and how it writes them.

use std::{
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

/// Puts XSpace's folder somewhere else, for tests or for people who keep it elsewhere.
pub const CONFIG_DIR_ENV: &str = "XSPACE_CONFIG_DIR";

/// XSpace's folder: `~/Library/Application Support/xspace` on macOS,
/// `~/.config/xspace` (or `$XDG_CONFIG_HOME/xspace`) on Linux, and
/// `%APPDATA%\xspace` on Windows.
pub fn config_dir() -> Option<PathBuf> {
    if let Some(dir) = env::var_os(CONFIG_DIR_ENV).filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    dirs::config_dir().map(|d| d.join("xspace"))
}

pub fn config_file(dir: &Path) -> PathBuf {
    dir.join("config.toml")
}

pub fn logs_dir(dir: &Path) -> PathBuf {
    dir.join("logs")
}

pub fn uploads_dir(dir: &Path) -> PathBuf {
    dir.join("uploads")
}

pub fn crash_dir(dir: &Path) -> PathBuf {
    dir.join("crash")
}

/// XSpace's record of the SSH host keys of the servers it has connected to.
pub fn known_hosts_file(dir: &Path) -> PathBuf {
    dir.join("known_hosts")
}

/// When the shell last asked for the latest release, and what it heard.
pub fn update_file(dir: &Path) -> PathBuf {
    dir.join("update.json")
}

/// A path as XSpace shows it, with the home folder written as `~`, so the
/// account's name stays off screenshots and bug reports.
pub fn display(path: &Path) -> String {
    // canonicalize adds a verbatim prefix to Windows drive paths. Strip it
    // for display only, so a path under the home folder still matches.
    #[cfg(windows)]
    let path = path
        .to_str()
        .and_then(|s| s.strip_prefix(r"\\?\"))
        .map(Path::new)
        .filter(|p| p.is_absolute())
        .unwrap_or(path);
    if let Some(home) = dirs::home_dir()
        && let Ok(rest) = path.strip_prefix(&home)
    {
        if rest.as_os_str().is_empty() {
            return "~".into();
        }
        return format!("~{}{}", std::path::MAIN_SEPARATOR, rest.display());
    }
    path.display().to_string()
}

/// A path as people type it, with `~` for the home folder.
pub fn expand_home(text: &str) -> PathBuf {
    if let Some(rest) = text.strip_prefix('~')
        && (rest.is_empty() || rest.starts_with(['/', '\\']))
        && let Some(home) = dirs::home_dir()
    {
        return home.join(rest.trim_start_matches(['/', '\\']));
    }
    PathBuf::from(text)
}

/// Creates a folder that only its owner can open (0700 on macOS and Linux).
/// The folder will hold the names of agency accounts and files.
pub fn ensure_private_dir(path: &Path) -> io::Result<()> {
    fs::create_dir_all(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Opens a file for writing that only its owner can read (0600 on macOS and Linux).
pub fn open_private(path: &Path, append: bool) -> io::Result<fs::File> {
    let mut opts = fs::OpenOptions::new();
    opts.create(true);
    if append {
        opts.append(true);
    } else {
        opts.write(true).truncate(true);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)
}

/// Replaces a file in one step: a crash halfway leaves the old file, never half a new one.
pub fn write_private(path: &Path, data: &[u8]) -> io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("no parent folder"))?;
    ensure_private_dir(dir)?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    // Never truncate a leftover temporary file or follow a link in its place.
    let mut opts = fs::OpenOptions::new();
    opts.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let stem = format!(".{name}.{}", std::process::id());
    let mut tmp = dir.join(format!("{stem}.tmp"));
    let mut suffix = 0_u64;
    let mut f = loop {
        match opts.open(&tmp) {
            Ok(f) => break f,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                suffix += 1;
                tmp = dir.join(format!("{stem}.{suffix}.tmp"));
            }
            Err(e) => return Err(e),
        }
    };
    let written = f.write_all(data).and_then(|()| f.sync_all());
    drop(f);
    if let Err(err) = written.and_then(|()| fs::rename(&tmp, path)) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A fresh folder under the system's temporary folder, removed when dropped.
    pub struct TempDir(pub PathBuf);

    impl TempDir {
        pub fn new() -> TempDir {
            static N: AtomicUsize = AtomicUsize::new(0);
            let path = env::temp_dir().join(format!(
                "xspace-core-test-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::SeqCst)
            ));
            fs::create_dir_all(&path).unwrap();
            TempDir(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn private_writes_leave_existing_temporary_files_alone() {
        let dir = TempDir::new();
        let tmp = dir.0.join(format!(".record.{}.tmp", std::process::id()));
        fs::write(&tmp, b"previous").unwrap();
        let path = dir.0.join("record");
        write_private(&path, b"new").unwrap();
        assert_eq!(fs::read(tmp).unwrap(), b"previous");
        assert_eq!(fs::read(path).unwrap(), b"new");
    }

    #[cfg(windows)]
    #[test]
    fn a_canonical_home_path_still_displays_as_a_tilde() {
        let home = dirs::home_dir().unwrap();
        let verbatim = PathBuf::from(format!(r"\\?\{}", home.display()));
        assert_eq!(display(&verbatim.join("batch")), r"~\batch");
    }

    #[test]
    fn the_home_folder_is_expanded_only_at_the_start() {
        let home = dirs::home_dir().unwrap();
        assert_eq!(expand_home("~"), home);
        assert_eq!(
            expand_home("~/Downloads/UP"),
            home.join("Downloads").join("UP")
        );
        assert_eq!(expand_home("~other/x"), PathBuf::from("~other/x"));
        assert_eq!(expand_home("a/~/b"), PathBuf::from("a/~/b"));
    }

    #[test]
    fn write_private_replaces_the_file_and_leaves_no_temporary_file() {
        let t = TempDir::new();
        let file = t.0.join("sub").join("config.toml");
        write_private(&file, b"one").unwrap();
        write_private(&file, b"two").unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "two");
        let names: Vec<_> = fs::read_dir(file.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, vec![std::ffi::OsString::from("config.toml")]);
    }

    #[cfg(unix)]
    #[test]
    fn private_files_and_folders_are_closed_to_other_users() {
        use std::os::unix::fs::PermissionsExt;
        let t = TempDir::new();
        let file = t.0.join("sub").join("config.toml");
        write_private(&file, b"x").unwrap();
        assert_eq!(
            fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(file.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
    }
}
