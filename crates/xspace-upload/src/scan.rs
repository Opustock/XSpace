// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! The files in the folders and files chosen for an upload.

use std::{
    collections::HashSet,
    fs, io,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use crate::{
    agency::Kind,
    header::{self, ImageInfo},
};

/// A folder or a file chosen for an upload.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Source {
    pub path: PathBuf,
    /// Take the files in its subfolders too.
    pub subfolders: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct File {
    /// Where it is, as an absolute path.
    pub path: PathBuf,
    /// Its name, which it keeps at the agency. None when the name isn't valid UTF-8.
    pub name: Option<String>,
    /// Its extension in lowercase with the dot, or "" without one.
    pub ext: String,
    pub size: u64,
    /// Checked against the open handle before sending.
    pub identity: Option<Identity>,
    pub kind: Option<Kind>,
    /// The size read from an image's header.
    pub image: Option<ImageInfo>,
    /// The source it came from, as an index into the sources.
    pub source: usize,
}

/// The same path and length needn't mean the same file: even an ancestor
/// directory may have been replaced since the preview.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Identity {
    volume: u64,
    number: u64,
    pub(crate) modified: Option<Modified>,
}

// Serde can't store a SystemTime before 1970. Keep the usual shape for
// newer files and preserve the full difference for older ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(untagged)]
pub(crate) enum Modified {
    SinceEpoch(SystemTime),
    Earlier { before_epoch: Duration },
}

fn modified(meta: &fs::Metadata) -> Option<Modified> {
    let time = meta.modified().ok()?;
    Some(match time.duration_since(UNIX_EPOCH) {
        Ok(_) => Modified::SinceEpoch(time),
        Err(delta) => Modified::Earlier {
            before_epoch: delta.duration(),
        },
    })
}

#[cfg(unix)]
pub(crate) fn identity(meta: &fs::Metadata) -> Identity {
    use std::os::unix::fs::MetadataExt;
    Identity {
        volume: meta.dev(),
        number: meta.ino(),
        modified: modified(meta),
    }
}

#[cfg(windows)]
pub(crate) fn identity(
    file: &impl std::os::windows::io::AsRawHandle,
    meta: &fs::Metadata,
) -> Option<Identity> {
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // The file index isn't available on stable MetadataExt. The borrowed
    // handle stays open for the call, and info is a writable output buffer.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return None;
    }
    Some(Identity {
        volume: u64::from(info.dwVolumeSerialNumber),
        number: u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow),
        modified: modified(meta),
    })
}

/// Compare a selected spreadsheet with the upload list without reading it.
/// A hard link can give the spreadsheet an otherwise eligible media name.
pub(crate) fn path_identity(path: &Path) -> Option<Identity> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    #[cfg(unix)]
    {
        Some(identity(&meta))
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let file = fs::OpenOptions::new().access_mode(0).open(path).ok()?;
        identity(&file, &meta)
    }
}

/// For a metadata review both the CSV and each video must still be ordinary
/// files when opened, even if a directory entry changed after the scan.
pub(crate) fn open_regular(path: &Path) -> io::Result<(fs::File, u64, Identity)> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    let (size, id) = details(&file)?;
    Ok((file, size, id))
}

pub(crate) fn details(file: &fs::File) -> io::Result<(u64, Identity)> {
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    #[cfg(unix)]
    let id = identity(&meta);
    #[cfg(windows)]
    let id = identity(file, &meta).ok_or(io::ErrorKind::InvalidData)?;
    if id.modified.is_none() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok((meta.len(), id))
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SourceReport {
    pub files: usize,
    pub bytes: u64,
    /// Subfolders left out, and the files in them.
    pub left_out_folders: usize,
    pub left_out_files: usize,
    /// Entries that couldn't be read.
    pub unreadable: usize,
    pub problem: Option<SourceProblem>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum SourceProblem {
    NotFound,
    NotFileOrFolder,
    Unreadable(String),
}

#[derive(Debug, Default)]
pub struct Scan {
    pub files: Vec<File>,
    /// One report per source, in the same order.
    pub sources: Vec<SourceReport>,
}

/// Files that systems leave in folders and nobody means to upload.
fn is_system_file(name: &str) -> bool {
    name.starts_with('.')
        || name.eq_ignore_ascii_case("thumbs.db")
        || name.eq_ignore_ascii_case("desktop.ini")
        || name == "Icon\r"
}

/// Lists the files in the sources, in order: each folder's entries by name,
/// subfolders where they fall. A file reached twice, through a folder and on
/// its own, is listed once. Links aren't followed, so nothing outside the
/// chosen folders comes along.
pub fn scan(sources: &[Source]) -> Scan {
    list(sources, &AtomicBool::new(false))
}

/// As `scan`, but gives up once `stop` is set: a folder chosen by mistake may
/// hold a whole disk.
pub fn scan_until(sources: &[Source], stop: &AtomicBool) -> Option<Scan> {
    let scan = list(sources, stop);
    (!stop.load(Ordering::Relaxed)).then_some(scan)
}

fn list(sources: &[Source], stop: &AtomicBool) -> Scan {
    let mut scan = Scan::default();
    let mut seen = HashSet::new();
    for (index, source) in sources.iter().enumerate() {
        let mut found = Found {
            files: &mut scan.files,
            seen: &mut seen,
            report: SourceReport::default(),
            source: index,
            stop,
        };
        let path = std::path::absolute(&source.path).unwrap_or_else(|_| source.path.clone());
        match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                found.report.problem = Some(SourceProblem::NotFound)
            }
            Err(e) => found.report.problem = Some(SourceProblem::Unreadable(e.to_string())),
            Ok(meta) if meta.is_file() => found.add(path, &meta),
            Ok(meta) if meta.is_dir() => {
                if let Err(e) = found.walk(&path, source.subfolders) {
                    found.report.problem = Some(SourceProblem::Unreadable(e.to_string()));
                }
            }
            Ok(_) => found.report.problem = Some(SourceProblem::NotFileOrFolder),
        }
        let report = found.report;
        scan.sources.push(report);
    }
    scan
}

struct Found<'a> {
    files: &'a mut Vec<File>,
    seen: &'a mut HashSet<PathBuf>,
    report: SourceReport,
    source: usize,
    stop: &'a AtomicBool,
}

impl Found<'_> {
    fn add(&mut self, path: PathBuf, meta: &fs::Metadata) {
        if !self.seen.insert(path.clone()) {
            return;
        }
        let size = meta.len();
        #[cfg(unix)]
        let identity = Some(identity(meta));
        #[cfg(windows)]
        let identity = fs::File::open(&path)
            .ok()
            .and_then(|file| identity(&file, meta));
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_string);
        let ext = path
            .extension()
            .map(|e| format!(".{}", e.to_string_lossy().to_lowercase()))
            .unwrap_or_default();
        let kind = Kind::of(&ext);
        let image = match kind {
            Some(Kind::Image) => header::read(&path),
            _ => None,
        };
        self.report.files += 1;
        self.report.bytes += size;
        self.files.push(File {
            path,
            name,
            ext,
            size,
            identity,
            kind,
            image,
            source: self.source,
        });
    }

    /// Adds a folder's files. Only a folder that can't be opened at all is an error;
    /// entries that can't be read inside it are counted.
    fn walk(&mut self, dir: &Path, subfolders: bool) -> io::Result<()> {
        for entry in sorted_entries(dir, &mut self.report.unreadable)? {
            if self.stop.load(Ordering::Relaxed) {
                break;
            }
            let Ok(kind) = entry.file_type() else {
                self.report.unreadable += 1;
                continue;
            };
            if kind.is_dir() {
                if subfolders {
                    if self.walk(&entry.path(), true).is_err() {
                        self.report.unreadable += 1;
                    }
                } else {
                    self.report.left_out_folders += 1;
                    self.report.left_out_files += count_files(&entry.path(), self.stop);
                }
            } else if kind.is_file() {
                match entry.metadata() {
                    Ok(meta) => self.add(entry.path(), &meta),
                    Err(_) => self.report.unreadable += 1,
                }
            }
        }
        Ok(())
    }
}

/// A folder's entries by name, without system files and links.
fn sorted_entries(dir: &Path, unreadable: &mut usize) -> io::Result<Vec<fs::DirEntry>> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(dir)? {
        match entry {
            Ok(entry) => entries.push(entry),
            Err(_) => *unreadable += 1,
        }
    }
    entries.retain(|e| {
        !is_system_file(&e.file_name().to_string_lossy())
            && !e.file_type().is_ok_and(|t| t.is_symlink())
    });
    entries.sort_by_key(|e| e.file_name());
    Ok(entries)
}

/// The files in a folder and its subfolders, counted the way a scan would find them.
fn count_files(dir: &Path, stop: &AtomicBool) -> usize {
    if stop.load(Ordering::Relaxed) {
        return 0;
    }
    let mut ignored = 0;
    let Ok(entries) = sorted_entries(dir, &mut ignored) else {
        return 0;
    };
    entries
        .iter()
        .map(|e| match e.file_type() {
            Ok(t) if t.is_dir() => count_files(&e.path(), stop),
            Ok(t) if t.is_file() => 1,
            _ => 0,
        })
        .sum()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::header::tests::{jpeg_bytes, png_bytes};
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A fresh folder under the system's temporary folder, removed when dropped.
    pub struct TempDir(pub PathBuf);

    impl TempDir {
        pub fn new() -> TempDir {
            static N: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "xspace-upload-test-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::SeqCst)
            ));
            fs::create_dir_all(&path).unwrap();
            TempDir(path)
        }

        pub fn write(&self, rel: &str, data: &[u8]) -> PathBuf {
            let path = self.0.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, data).unwrap();
            path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn names(scan: &Scan) -> Vec<String> {
        scan.files.iter().map(|f| f.name.clone().unwrap()).collect()
    }

    fn folder(path: &Path, subfolders: bool) -> Source {
        Source {
            path: path.to_path_buf(),
            subfolders,
        }
    }

    #[test]
    fn a_folder_gives_its_files_by_name_without_system_files() {
        let t = TempDir::new();
        t.write("b.mp4", b"video");
        t.write("a.JPG", &jpeg_bytes(4000, 3000, 3, &[]));
        t.write("c.png", &png_bytes(2000, 1000));
        for junk in [".DS_Store", "._a.JPG", "Thumbs.db", "desktop.ini"] {
            t.write(junk, b"x");
        }
        // macOS's folder icon file. Windows doesn't allow its carriage return in a name.
        if cfg!(not(windows)) {
            t.write("Icon\r", b"x");
        }
        let s = scan(&[folder(&t.0, false)]);
        assert_eq!(names(&s), ["a.JPG", "b.mp4", "c.png"]);
        let a = &s.files[0];
        assert_eq!((a.ext.as_str(), a.kind), (".jpg", Some(Kind::Image)));
        assert_eq!(a.image.map(|i| i.width), Some(4000));
        assert_eq!(s.files[1].kind, Some(Kind::Video));
        assert_eq!(s.files[1].image, None, "videos aren't opened");
        assert_eq!(s.files[2].image.map(|i| i.height), Some(1000));
        let report = &s.sources[0];
        assert_eq!(report.files, 3);
        assert_eq!(report.bytes, s.files.iter().map(|f| f.size).sum::<u64>());
        assert_eq!(report.problem, None);
    }

    #[test]
    fn subfolders_are_counted_but_left_out_unless_asked_for() {
        let t = TempDir::new();
        t.write("top.mp4", b"1");
        t.write("day1/a.mp4", b"1");
        t.write("day1/deeper/b.mp4", b"1");
        t.write("day2/c.mp4", b"1");
        t.write("day2/.hidden.mp4", b"1");
        let s = scan(&[folder(&t.0, false)]);
        assert_eq!(names(&s), ["top.mp4"]);
        assert_eq!(
            (s.sources[0].left_out_folders, s.sources[0].left_out_files),
            (2, 3)
        );
        let s = scan(&[folder(&t.0, true)]);
        assert_eq!(names(&s), ["a.mp4", "b.mp4", "c.mp4", "top.mp4"]);
        assert_eq!(s.sources[0].left_out_folders, 0);
    }

    #[test]
    fn several_sources_and_single_files_are_listed_once() {
        let a = TempDir::new();
        let b = TempDir::new();
        let one = a.write("one.mp4", b"1");
        a.write("two.mp4", b"22");
        b.write("three.mp4", b"333");
        let s = scan(&[
            folder(&a.0, false),
            folder(&b.0, false),
            folder(&one, false),
        ]);
        assert_eq!(names(&s), ["one.mp4", "two.mp4", "three.mp4"]);
        assert_eq!(
            s.files.iter().map(|f| f.source).collect::<Vec<_>>(),
            [0, 0, 1]
        );
        assert_eq!(s.sources[2].files, 0, "already listed through its folder");
        assert_eq!(s.sources[1].bytes, 3);
    }

    #[test]
    fn a_stopped_scan_reads_no_further() {
        let t = TempDir::new();
        t.write("a.mp4", b"1");
        t.write("day1/b.mp4", b"1");
        t.write("day1/deeper/c.mp4", b"1");
        let stop = AtomicBool::new(false);
        let found = scan_until(&[folder(&t.0, false)], &stop).unwrap();
        assert_eq!(names(&found), ["a.mp4"]);
        assert_eq!(count_files(&t.0, &stop), 3);
        stop.store(true, Ordering::Relaxed);
        assert!(scan_until(&[folder(&t.0, false)], &stop).is_none());
        for subfolders in [false, true] {
            let partial = list(&[folder(&t.0, subfolders)], &stop);
            assert!(partial.files.is_empty(), "{subfolders}");
            assert_eq!(partial.sources[0].left_out_files, 0);
        }
        assert_eq!(count_files(&t.0, &stop), 0);
    }

    #[test]
    fn missing_sources_are_reported() {
        let t = TempDir::new();
        let s = scan(&[folder(&t.0.join("nope"), false)]);
        assert!(s.files.is_empty());
        assert_eq!(s.sources[0].problem, Some(SourceProblem::NotFound));
    }

    #[cfg(unix)]
    #[test]
    fn links_are_not_followed() {
        let outside = TempDir::new();
        outside.write("secret.jpg", b"x");
        let t = TempDir::new();
        t.write("real.mp4", b"1");
        std::os::unix::fs::symlink(outside.0.join("secret.jpg"), t.0.join("link.jpg")).unwrap();
        std::os::unix::fs::symlink(&outside.0, t.0.join("linked-folder")).unwrap();
        let s = scan(&[folder(&t.0, true)]);
        assert_eq!(names(&s), ["real.mp4"]);
        assert_eq!(s.sources[0].left_out_folders, 0);
        for link in ["link.jpg", "linked-folder"] {
            let direct = scan(&[folder(&t.0.join(link), true)]);
            assert!(direct.files.is_empty());
            assert_eq!(
                direct.sources[0].problem,
                Some(SourceProblem::NotFileOrFolder)
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn names_that_arent_utf8_are_kept_for_the_preview_to_refuse() {
        use std::os::unix::ffi::OsStrExt;
        let t = TempDir::new();
        let name = std::ffi::OsStr::from_bytes(b"bad\xFFname.mp4");
        // Some file systems (APFS) refuse such names; then there's nothing to check.
        if fs::write(t.0.join(name), b"1").is_err() {
            return;
        }
        let s = scan(&[folder(&t.0, false)]);
        assert_eq!(s.files.len(), 1);
        assert_eq!(s.files[0].name, None);
        assert_eq!(s.files[0].ext, ".mp4");
    }
}
