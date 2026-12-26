// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! One private record per upload. A short catalog lock covers changes involving
//! several records. During a transfer only the upload and its agencies stay
//! locked, so another window can send to other agencies.

mod plan;

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fs::{self, File},
    io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use xspace_core::{paths, time::now_ms};

use crate::{
    agency::{self, Agency, DREAMSTIME},
    scan::{self, Scan, Source},
};

pub(crate) use plan::Session;
pub use plan::{MetadataError, Mode, Notes, Plan, Reserved, RunId};

const RETENTION_MS: i64 = 30 * 86_400_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Pending,
    Sent,
    /// A reason code, never the text of a server reply or an I/O error.
    Failed(String),
    Missing,
    Unconfirmed,
    Cleanup,
}

impl Status {
    pub fn held(&self) -> bool {
        matches!(self, Self::Unconfirmed | Self::Cleanup)
    }

    /// Only the user can find out what became of it. A name taken at the
    /// agency can be the whole file or a part of it, and sending fails the
    /// same way until the user has looked.
    pub fn unsettled(&self) -> bool {
        self.held() || matches!(self, Self::Failed(code) if code == "exists")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Recipe {
    writer: u32,
    sha256: [u8; 32],
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct CsvProfile {
    path: PathBuf,
    recipe: Recipe,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct VideoSource {
    size: u64,
    identity: scan::Identity,
    prefix_sha256: [u8; 32],
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// The last component is also the name at the agency.
    pub path: PathBuf,
    /// Bytes at the agency, not necessarily the length on disk.
    pub size: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    video: Option<VideoSource>,
    pub status: Status,
    #[serde(skip_serializing_if = "Option::is_none")]
    sent_ms: Option<i64>,
}

fn video_path(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("mp4") || ext.eq_ignore_ascii_case("mov"))
}

impl Entry {
    fn dreamstime_video(&self, agency: &str) -> bool {
        agency == DREAMSTIME && video_path(&self.path)
    }

    fn valid_video(&self, agency: &str, with_csv: bool) -> bool {
        if !with_csv || !self.dreamstime_video(agency) {
            return self.video.is_none();
        }
        self.path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("mp4"))
            && self
                .video
                .is_some_and(|v| v.identity.modified.is_some() && v.size > 0 && v.size < self.size)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Upload {
    id: u64,
    #[serde(default)]
    generation: u64,
    created: i64,
    completed: Option<i64>,
    sources: Vec<Source>,
    targets: Vec<Vec<String>>,
    files: BTreeMap<String, Vec<Entry>>,
    // Older versions reject unknown upload fields, but ignore new entry fields.
    #[serde(skip_serializing_if = "Option::is_none")]
    dreamstime_csv: Option<CsvProfile>,
    // Deliveries from a different profile or an agency not in this run.
    // They suppress duplicates but aren't members that resume can resend.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    dreamstime_receipts: BTreeSet<PathBuf>,
    /// Written with the new owner, cleared after the old owners are updated.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    taking_from: Vec<u64>,
}

impl Upload {
    pub fn created_ms(&self) -> i64 {
        self.created
    }

    pub fn sources(&self) -> &[Source] {
        &self.sources
    }

    fn expired(&self, now: i64) -> bool {
        self.completed
            .is_some_and(|at| now.saturating_sub(at) >= RETENTION_MS)
    }

    pub fn files(&self) -> &BTreeMap<String, Vec<Entry>> {
        &self.files
    }

    pub fn dreamstime_csv(&self) -> Option<&Path> {
        self.dreamstime_csv.as_ref().map(|c| c.path.as_path())
    }

    fn recipe(&self) -> Option<Recipe> {
        self.dreamstime_csv.as_ref().map(|c| c.recipe)
    }

    pub fn finished(&self) -> bool {
        self.completed.is_some()
    }

    pub fn missing(&self) -> usize {
        self.files
            .values()
            .flatten()
            .filter(|e| e.status == Status::Missing)
            .count()
    }

    fn done(&self) -> bool {
        self.files
            .values()
            .flatten()
            .all(|e| e.status == Status::Sent)
    }

    fn has_dreamstime_videos(&self) -> bool {
        self.files
            .get(DREAMSTIME)
            .is_some_and(|entries| entries.iter().any(|e| e.dreamstime_video(DREAMSTIME)))
    }

    fn valid(&self, id: u64) -> bool {
        let covers = |s: &Source, path: &Path| {
            s.path == path
                || path.parent() == Some(&s.path)
                || (s.subfolders && path.starts_with(&s.path))
        };
        let known = |name: &String| agency::find(name).is_some_and(|a| a.id == name);
        self.id == id
            && !self.files.is_empty()
            && self.completed.is_some() == self.done()
            && self.dreamstime_csv.as_ref().is_none_or(|csv| {
                !self.finished() && csv.path.is_absolute() && self.has_dreamstime_videos()
            })
            && self.dreamstime_receipts.iter().all(|path| {
                !self.finished()
                    && path.is_absolute()
                    && video_path(path)
                    && self.sources.iter().any(|s| covers(s, path))
            })
            && self.sources.len() == self.targets.len()
            && self.sources.iter().all(|s| s.path.is_absolute())
            && self.targets.iter().flatten().all(known)
            && self.files.iter().all(|(name, entries)| {
                let mut seen = HashSet::new();
                known(name)
                    && !entries.is_empty()
                    && entries.iter().all(|e| {
                        e.path.is_absolute()
                            && e.valid_video(name, self.dreamstime_csv.is_some())
                            && (name != DREAMSTIME || !self.dreamstime_receipts.contains(&e.path))
                            && seen.insert(&e.path)
                            && self
                                .sources
                                .iter()
                                .zip(&self.targets)
                                .any(|(s, row)| row.contains(name) && covers(s, &e.path))
                    })
            })
    }

    fn refresh(&mut self, scan: &Scan) -> io::Result<bool> {
        let found: HashSet<_> = scan.files.iter().map(|file| &file.path).collect();
        let mut changed = false;
        for entry in self.files.values_mut().flatten() {
            match entry.status {
                Status::Missing if found.contains(&entry.path) => entry.status = Status::Pending,
                Status::Pending | Status::Failed(_)
                    if !found.contains(&entry.path) && !regular_file(&entry.path)? =>
                {
                    entry.status = Status::Missing
                }
                _ => continue,
            }
            changed = true;
        }
        Ok(changed)
    }
}

#[derive(Clone)]
pub struct Records {
    dir: PathBuf,
}

fn regular_file(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(meta.is_file()),
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            Ok(false)
        }
        Err(e) => Err(e),
    }
}

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

fn busy() -> io::Error {
    io::ErrorKind::WouldBlock.into()
}

fn ids(targets: &[Vec<&Agency>]) -> Vec<Vec<String>> {
    targets
        .iter()
        .map(|row| row.iter().map(|a| a.id.to_owned()).collect())
        .collect()
}

fn read<T: serde::de::DeserializeOwned>(path: &Path) -> io::Result<T> {
    if !fs::symlink_metadata(path)?.is_file() {
        return Err(invalid());
    }
    serde_json::from_slice(&fs::read(path)?).map_err(|_| invalid())
}

fn write(path: &Path, value: &impl Serialize) -> io::Result<()> {
    paths::write_private(path, &serde_json::to_vec(value).map_err(|_| invalid())?)
}

impl Records {
    pub fn new(config_dir: &Path) -> Self {
        Self {
            dir: paths::uploads_dir(config_dir),
        }
    }

    fn exists(&self) -> io::Result<bool> {
        match fs::symlink_metadata(&self.dir) {
            Ok(meta) if meta.is_dir() => Ok(true),
            Ok(_) => Err(invalid()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    }

    fn path(&self, id: u64) -> PathBuf {
        self.dir.join(format!("upload-{id}.json"))
    }

    // Locks live on separate, stable files. Renaming a JSON file must not
    // release its lock or leave a second process locking a different inode.
    fn lock(&self, name: &str) -> io::Result<File> {
        // A child process holds copies of our descriptors until it execs, so a
        // lock released meanwhile stays taken. Tests start children alone.
        #[cfg(test)]
        let _no_child = tests::CHILDREN
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let path = self.dir.join(format!("{name}.lock"));
        let mut opts = fs::OpenOptions::new();
        opts.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            opts.custom_flags(
                windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT,
            );
        }
        let file = opts.open(path)?;
        if !file.metadata()?.is_file() {
            return Err(invalid());
        }
        file.try_lock()?;
        Ok(file)
    }

    fn lock_upload(&self, id: u64) -> io::Result<File> {
        self.lock(&format!("upload-{id}"))
    }

    fn lock_agency(&self, agency: &Agency) -> io::Result<File> {
        self.lock(&format!("agency-{}", agency.id))
    }

    fn agency_busy(&self, agency: &Agency) -> io::Result<bool> {
        if !self
            .dir
            .join(format!("agency-{}.lock", agency.id))
            .try_exists()?
        {
            return Ok(false);
        }
        match self.lock_agency(agency) {
            Ok(_) => Ok(false),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(true),
            Err(e) => Err(e),
        }
    }

    fn catalog(&self) -> io::Result<Catalog<'_>> {
        if !self.exists()? {
            paths::ensure_private_dir(&self.dir)?;
        }
        Ok(Catalog {
            records: self,
            _lock: self.lock("catalog")?,
        })
    }

    fn load(&self, id: u64) -> io::Result<Upload> {
        let upload: Upload = read(&self.path(id))?;
        if !upload.valid(id) {
            return Err(invalid());
        }
        Ok(upload)
    }

    fn save(&self, upload: &mut Upload) -> io::Result<()> {
        upload.files.retain(|_, files| !files.is_empty());
        if upload.files.is_empty() {
            return fs::remove_file(self.path(upload.id));
        }
        if upload.done() {
            upload.completed.get_or_insert_with(now_ms);
            upload.dreamstime_csv = None;
            upload.dreamstime_receipts.clear();
            for entry in upload.files.values_mut().flatten() {
                entry.video = None;
            }
        } else {
            upload.completed = None;
            if upload.dreamstime_csv.is_some() && !upload.has_dreamstime_videos() {
                upload.dreamstime_csv = None;
            }
        }
        write(&self.path(upload.id), upload)
    }

    /// Newest first. Finished uploads are only for reminders.
    pub fn unfinished(&self) -> io::Result<Vec<Upload>> {
        let mut records = self.all()?;
        records.retain(|r| r.completed.is_none());
        Ok(records)
    }

    fn all(&self) -> io::Result<Vec<Upload>> {
        if !self.exists()? {
            return Ok(Vec::new());
        }
        self.catalog()?.read()
    }

    /// A dry run must not finish a move, expire records or create lock files.
    fn preview(&self) -> io::Result<Vec<Upload>> {
        if !self.exists()? {
            return Ok(Vec::new());
        }
        let _lock = self
            .dir
            .join("catalog.lock")
            .try_exists()?
            .then(|| self.lock("catalog"))
            .transpose()?;
        let now = now_ms();
        let mut uploads = self.snapshot()?;
        uploads.retain(|upload| !upload.expired(now));
        Ok(uploads)
    }

    /// Don't discard or resume a snapshot that another window has changed.
    fn current(&self, upload: &Upload) -> io::Result<File> {
        let lock = self.lock_upload(upload.id)?;
        if upload.completed.is_some() || self.load(upload.id)? != *upload {
            return Err(busy());
        }
        Ok(lock)
    }

    fn rescan(&self, upload: &Upload) -> io::Result<(Upload, Scan)> {
        let scan = scan::scan(&upload.sources);
        let catalog = self.catalog()?;
        catalog.read()?;
        let _lock = self.current(upload)?;
        let mut updated = upload.clone();
        if updated.refresh(&scan)? {
            self.save(&mut updated)?;
        }
        Ok((updated, scan))
    }

    pub fn inspect(&self, upload: &Upload) -> io::Result<Upload> {
        self.rescan(upload).map(|(record, _)| record)
    }

    pub fn discard(&self, upload: &Upload) -> io::Result<()> {
        let catalog = self.catalog()?;
        catalog.read()?;
        let _lock = self.current(upload)?;
        fs::remove_file(self.path(upload.id))
    }

    pub fn discard_missing(&self, upload: &Upload) -> io::Result<()> {
        let catalog = self.catalog()?;
        catalog.read()?;
        let _lock = self.current(upload)?;
        let mut updated = upload.clone();
        for entries in updated.files.values_mut() {
            for entry in entries.iter() {
                if entry.status == Status::Missing && regular_file(&entry.path)? {
                    return Err(busy());
                }
            }
            entries.retain(|e| e.status != Status::Missing);
        }
        self.save(&mut updated)
    }

    /// Settles one file once the user has looked for it at the agency:
    /// it either arrived or may be sent again. Sending still refuses a name
    /// that is taken there.
    pub fn settle(
        &self,
        upload: &Upload,
        agency: &str,
        path: &Path,
        arrived: bool,
    ) -> io::Result<Upload> {
        let catalog = self.catalog()?;
        catalog.read()?;
        let _lock = self.current(upload)?;
        let mut updated = upload.clone();
        let entry = updated
            .files
            .get_mut(agency)
            .and_then(|entries| entries.iter_mut().find(|e| e.path == path))
            .filter(|e| e.status.unsettled())
            .ok_or_else(invalid)?;
        entry.status = if arrived {
            Status::Sent
        } else {
            Status::Pending
        };
        // The attempt's own time wasn't kept. It can't be before the upload.
        entry.sent_ms = arrived.then_some(upload.created);
        self.save(&mut updated)?;
        Ok(updated)
    }

    /// Folder defaults aren't a history of individual file names.
    pub fn choices(&self) -> io::Result<BTreeMap<PathBuf, Vec<String>>> {
        if !self.exists()? {
            return Ok(BTreeMap::new());
        }
        match read(&self.dir.join("folders.json")) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(BTreeMap::new()),
            result => result,
        }
    }

    pub fn remember(&self, sources: &[Source], targets: &[Vec<&Agency>]) -> io::Result<()> {
        let _catalog = self.catalog()?;
        let mut folders = self.choices()?;
        for (source, row) in sources.iter().zip(ids(targets)) {
            if source.path.is_dir() {
                folders.insert(std::path::absolute(&source.path)?, row);
            }
        }
        write(&self.dir.join("folders.json"), &folders)
    }

    fn snapshot(&self) -> io::Result<Vec<Upload>> {
        let mut uploads = Vec::new();
        for entry in fs::read_dir(&self.dir)? {
            let name = entry?.file_name();
            let Some(id) = name
                .to_str()
                .and_then(|s| s.strip_prefix("upload-"))
                .and_then(|s| s.strip_suffix(".json"))
                .and_then(|s| s.parse::<u64>().ok())
            else {
                continue;
            };
            if name == self.path(id).file_name().unwrap() {
                uploads.push(self.load(id)?);
            }
        }
        uploads.sort_by_key(|u| std::cmp::Reverse(u.id));
        Ok(uploads)
    }
}

struct Catalog<'a> {
    records: &'a Records,
    _lock: File,
}

impl Catalog<'_> {
    fn read(&self) -> io::Result<Vec<Upload>> {
        let mut uploads = self.records.snapshot()?;
        // A writer may have exited between renames. Finish its exact move
        // before either owner can be resumed or discarded.
        while let Some(owner) = uploads.iter_mut().find(|u| !u.taking_from.is_empty()) {
            let _lock = self.records.lock_upload(owner.id)?;
            self.finish_move(owner)?;
            uploads = self.records.snapshot()?;
        }
        let now = now_ms();
        for upload in uploads.iter().filter(|u| u.expired(now)) {
            let _lock = self.records.lock_upload(upload.id)?;
            fs::remove_file(self.records.path(upload.id))?;
        }
        uploads.retain(|u| !u.expired(now));
        Ok(uploads)
    }

    fn finish_move(&self, owner: &mut Upload) -> io::Result<()> {
        for &id in &owner.taking_from {
            let _lock = self.records.lock_upload(id)?;
            let mut old = match self.records.load(id) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                result => result?,
            };
            let same_recipe = old.recipe() == owner.recipe();
            for (agency, entries) in &mut old.files {
                if let Some(taken) = owner.files.get(agency) {
                    let paths: HashMap<_, _> = taken
                        .iter()
                        .filter(|e| e.status == Status::Pending)
                        .map(|e| (&e.path, e))
                        .collect();
                    for entry in entries.iter().filter(|e| e.status != Status::Sent) {
                        if let Some(next) = paths.get(&entry.path)
                            && (entry.status.held()
                                || entry.video != next.video
                                || (entry.video.is_some()
                                    && (!same_recipe || entry.size != next.size)))
                        {
                            return Err(invalid());
                        }
                    }
                    entries.retain(|e| e.status == Status::Sent || !paths.contains_key(&e.path));
                }
            }
            self.records.save(&mut old)?;
        }
        owner.taking_from.clear();
        self.records.save(owner)
    }
}

#[cfg(test)]
mod tests;
