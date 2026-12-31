// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! A review is read-only. Only reserving the reviewed files changes ownership.

mod dreamstime;

use std::sync::{Arc, Mutex};

use dreamstime::CheckedCsv;
pub use dreamstime::MetadataError;

use super::*;
use crate::{
    check::{Target, Trust},
    preview::{self, AgencyPreview},
    schedule::{self, Destination, Options, Outcome, Running},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Remaining,
    All,
}

#[derive(Default, Debug)]
pub struct Notes {
    pub busy: bool,
    pub sent: usize,
    pub missing: usize,
    /// Still pending, but not part of this retry.
    pub deferred: usize,
    pub unconfirmed: usize,
    pub cleanup: usize,
    pub recent_ms: Option<i64>,
}

pub struct Plan {
    records: Option<Records>,
    sources: Vec<Source>,
    targets: Vec<Vec<String>>,
    scan: Scan,
    previews: Vec<AgencyPreview>,
    notes: BTreeMap<&'static str, Notes>,
    original: Option<Upload>,
    related: Vec<Upload>,
    selected: BTreeMap<&'static str, HashSet<PathBuf>>,
    carried: Vec<Carried>,
    /// An eligible MP4 before history, busy agencies and retries narrow the batch.
    selected_mp4: bool,
    mode: Mode,
    csv: Result<Option<CheckedCsv>, MetadataError>,
}

struct Carried {
    agency: &'static str,
    entry: Entry,
    /// Index into the review's snapshot of related uploads.
    owner: usize,
}

/// Two windows can see the same file fail for the same reason on different runs.
#[derive(Clone, Copy)]
pub struct RunId {
    upload: u64,
    generation: u64,
}

impl Records {
    /// Only the failures of this run that still belong to it. A later attempt
    /// may have succeeded, become uncertain or moved to another upload.
    pub fn retry(&self, run: RunId, failed: &HashSet<(&'static str, PathBuf)>) -> io::Result<Plan> {
        let upload = self
            .unfinished()?
            .into_iter()
            .find(|u| u.id == run.upload && u.generation == run.generation)
            .ok_or_else(busy)?;
        let mut plan = self.resume(&upload, Mode::Remaining)?;
        let original = plan.original.as_ref().unwrap();
        for p in &mut plan.previews {
            let id = p.agency.id;
            let retry: HashSet<_> = original.files[id]
                .iter()
                .filter(|e| {
                    matches!(e.status, Status::Failed(_)) && failed.contains(&(id, e.path.clone()))
                })
                .map(|e| &e.path)
                .collect();
            let pending = p.send.len();
            p.send.retain(|&i| retry.contains(&plan.scan.files[i].path));
            plan.notes.get_mut(id).unwrap().deferred = pending - p.send.len();
            p.recount(&plan.scan.files);
            p.cautions.retain(|(i, _)| p.send.binary_search(i).is_ok());
        }
        Ok(plan)
    }

    pub fn resume(&self, upload: &Upload, mode: Mode) -> io::Result<Plan> {
        let (updated, scan) = self.rescan(upload)?;
        let targets: Vec<Vec<_>> = updated
            .targets
            .iter()
            .map(|row| row.iter().map(|id| agency::find(id).unwrap()).collect())
            .collect();
        let sources = updated.sources.clone();
        Plan::review(
            Some(self.clone()),
            sources,
            &targets,
            scan,
            Some(updated),
            mode,
        )
    }
}

impl Plan {
    pub fn new(
        config_dir: Option<&Path>,
        sources: &[Source],
        targets: &[Vec<&'static Agency>],
        mode: Mode,
    ) -> io::Result<Self> {
        if sources.len() != targets.len() {
            return Err(invalid());
        }
        let mut sources = sources.to_vec();
        for source in &mut sources {
            let path = std::path::absolute(&source.path)?;
            // Resolve aliases such as batch/../batch before comparing history,
            // but leave a directly selected link for the scanner to reject.
            source.path = match fs::symlink_metadata(&path) {
                Ok(meta) if meta.is_file() || meta.is_dir() => path.canonicalize()?,
                _ => path,
            };
        }
        let scan = scan::scan(&sources);
        Self::review(
            config_dir.map(Records::new),
            sources,
            targets,
            scan,
            None,
            mode,
        )
    }

    fn review(
        records: Option<Records>,
        sources: Vec<Source>,
        targets: &[Vec<&'static Agency>],
        scan: Scan,
        original: Option<Upload>,
        mode: Mode,
    ) -> io::Result<Self> {
        let uploads = match &records {
            Some(records) => records.preview()?,
            None => Vec::new(),
        };
        if let Some(upload) = &original
            && !uploads.contains(upload)
        {
            return Err(busy());
        }
        let members: HashSet<_> = original
            .iter()
            .flat_map(|r| &r.files)
            .flat_map(|(id, entries)| entries.iter().map(move |e| (id.as_str(), &e.path)))
            .collect();
        let mut previews = preview::matching(&scan.files, targets, |agency, file| {
            original.is_none() || members.contains(&(agency.id, &file.path))
        });
        if let Some(upload) = &original {
            previews.retain(|p| upload.files.contains_key(p.agency.id));
        }
        let mut plan = Self {
            records,
            sources,
            targets: ids(targets),
            scan,
            previews,
            original,
            mode,
            related: Vec::new(),
            selected: BTreeMap::new(),
            carried: Vec::new(),
            selected_mp4: false,
            notes: BTreeMap::new(),
            csv: Ok(None),
        };
        for p in &plan.previews {
            let note = plan.notes.entry(p.agency.id).or_default();
            if let Some(records) = &plan.records {
                note.busy = records.agency_busy(p.agency)?;
            }
            // A busy agency won't send anything, but a takeover at another
            // agency can still finish the owner of its Dreamstime receipts.
            if !note.busy || p.agency.id == DREAMSTIME {
                plan.selected.insert(
                    p.agency.id,
                    p.send
                        .iter()
                        .map(|&i| plan.scan.files[i].path.clone())
                        .collect(),
                );
            }
        }
        plan.related = plan.overlap(uploads);
        plan.filter();
        Ok(plan)
    }

    fn overlap(&self, uploads: Vec<Upload>) -> Vec<Upload> {
        // Progress in another window must not invalidate an unrelated review.
        let active = |id: &str| self.selected.get(id).filter(|_| !self.notes[id].busy);
        uploads
            .into_iter()
            .filter(|u| {
                self.original.as_ref().is_some_and(|old| old.id == u.id)
                    || active(DREAMSTIME).is_some_and(|paths| {
                        u.dreamstime_receipts
                            .iter()
                            .any(|path| paths.contains(path))
                    })
                    || u.files.iter().any(|(id, entries)| {
                        active(id)
                            .is_some_and(|paths| entries.iter().any(|e| paths.contains(&e.path)))
                    })
            })
            .collect()
    }

    fn filter(&mut self) {
        for p in &mut self.previews {
            let id = p.agency.id;
            if id == DREAMSTIME {
                self.selected_mp4 = p.send.iter().any(|&i| self.scan.files[i].ext == ".mp4");
            }
            let note = self.notes.get_mut(id).unwrap();
            let mut history = BTreeMap::new();
            let mut receipts: HashSet<&PathBuf> = HashSet::new();
            for (owner, upload) in self.related.iter().enumerate() {
                if id == DREAMSTIME && self.original.is_none() {
                    receipts.extend(&upload.dreamstime_receipts);
                }
                let Some(entries) = upload.files.get(id) else {
                    continue;
                };
                for entry in entries {
                    if upload.completed.is_some() {
                        if self.original.is_none()
                            && self
                                .selected
                                .get(id)
                                .is_some_and(|paths| paths.contains(&entry.path))
                        {
                            note.recent_ms = note.recent_ms.max(entry.sent_ms);
                        }
                        continue;
                    }
                    if let Some(original) = &self.original {
                        if upload.id == original.id {
                            note.missing += usize::from(entry.status == Status::Missing);
                        } else if !entry.status.held() {
                            continue;
                        }
                    }
                    // An outstanding attempt takes precedence over an older success.
                    if entry.status != Status::Sent || !history.contains_key(&entry.path) {
                        history.insert(&entry.path, (entry, owner));
                    }
                }
            }
            for (e, _) in history.values().filter(|(e, _)| e.status.held()) {
                if self
                    .original
                    .as_ref()
                    .is_some_and(|r| r.files[id].iter().any(|f| f.path == e.path))
                    || self
                        .selected
                        .get(id)
                        .is_some_and(|paths| paths.contains(&e.path))
                {
                    note.cleanup += usize::from(e.status == Status::Cleanup);
                    note.unconfirmed += usize::from(e.status == Status::Unconfirmed);
                }
            }
            p.send.retain(|&i| {
                let file = &self.scan.files[i];
                if let Some(&(entry, owner)) = history.get(&file.path) {
                    if entry.status.held() {
                        return false;
                    }
                    if entry.status == Status::Sent && (note.busy || self.mode == Mode::Remaining) {
                        note.sent += usize::from(!note.busy);
                        if self.original.is_none() {
                            self.carried.push(Carried {
                                agency: id,
                                entry: entry.clone(),
                                owner,
                            });
                        }
                        return false;
                    }
                } else if !note.busy
                    && self.mode == Mode::Remaining
                    && receipts.contains(&file.path)
                {
                    note.sent += 1;
                    return false;
                }
                !note.busy
            });
            p.recount(&self.scan.files);
            p.cautions.retain(|(i, _)| p.send.binary_search(i).is_ok());
        }
    }

    /// Don't pick an arbitrary CSV when the selection spans several old
    /// profiles. Their deliveries still count, but cannot share a recipe.
    fn carried_csv(&self) -> Option<CsvProfile> {
        if self.has_dreamstime_videos() {
            return None;
        }
        let mut owners = self
            .carried
            .iter()
            .filter(|c| c.entry.dreamstime_video(c.agency))
            .map(|c| &self.related[c.owner]);
        let csv = owners.next()?.dreamstime_csv.as_ref()?;
        owners
            .all(|u| u.recipe() == Some(csv.recipe))
            .then(|| csv.clone())
    }

    pub fn scan(&self) -> &Scan {
        &self.scan
    }
    pub fn sources(&self) -> &[Source] {
        &self.sources
    }
    pub fn previews(&self) -> &[AgencyPreview] {
        &self.previews
    }
    pub fn notes(&self, agency: &Agency) -> &Notes {
        &self.notes[agency.id]
    }
    pub fn has_held_files(&self) -> bool {
        self.notes.values().any(|n| n.cleanup + n.unconfirmed > 0)
    }
    pub fn original(&self) -> Option<&Upload> {
        self.original.as_ref()
    }

    /// Call only after confirmation. Recheck both the locks and the history:
    /// a second window could have finished an entire upload during review.
    pub fn reserve(self) -> io::Result<Reserved> {
        let records = self.records.as_ref().ok_or_else(invalid)?;
        let mut csv = self.confirm_metadata()?;
        let catalog = records.catalog()?;
        let mut locks = Vec::new();
        let mut todo = HashSet::new();
        for p in self.previews.iter().filter(|p| !p.send.is_empty()) {
            locks.push(records.lock_agency(p.agency)?);
            todo.extend(
                p.send
                    .iter()
                    .map(|&i| (p.agency.id, &self.scan.files[i].path)),
            );
        }
        if todo.is_empty() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        if self.overlap(catalog.read()?) != self.related {
            return Err(busy());
        }
        let mut upload = if let Some(old) = &self.original {
            locks.push(records.current(old)?);
            old.clone()
        } else {
            let mut id = now_ms() as u64;
            while records.dir.join(format!("upload-{id}.lock")).try_exists()?
                || records.path(id).try_exists()?
            {
                id += 1;
            }
            locks.push(records.lock_upload(id)?);
            // The previous owner may finish during takeover. Keep its sent
            // videos on the new record so another retry still skips them.
            csv = csv.or_else(|| self.carried_csv());
            let mut files = BTreeMap::<String, Vec<Entry>>::new();
            for old in self.carried {
                // A later “send all” must not change how a skipped video was sent.
                if old.entry.dreamstime_video(old.agency)
                    && self.related[old.owner].recipe() != csv.as_ref().map(|c| c.recipe)
                {
                    continue;
                }
                files.entry(old.agency.into()).or_default().push(old.entry);
            }
            Upload {
                id,
                generation: 0,
                created: now_ms(),
                completed: None,
                sources: self.sources.clone(),
                targets: self.targets.clone(),
                files,
                dreamstime_csv: None,
                dreamstime_receipts: BTreeSet::new(),
                taking_from: Vec::new(),
            }
        };
        if csv.is_some() {
            upload.dreamstime_csv = csv;
        }
        upload.generation = upload.generation.checked_add(1).ok_or_else(invalid)?;
        for p in &self.previews {
            let id = p.agency.id;
            let entries = upload.files.entry(id.to_owned()).or_default();
            entries.retain(|e| !todo.contains(&(id, &e.path)));
            entries.extend(p.send.iter().map(|&i| {
                let file = &self.scan.files[i];
                Entry {
                    path: file.path.clone(),
                    size: p.size(&self.scan.files, i),
                    video: p.videos.get(&i).map(|v| VideoSource::new(file, v)),
                    status: Status::Pending,
                    sent_ms: None,
                }
            }));
        }
        for old in &self.related {
            if old.id == upload.id || old.completed.is_some() {
                continue;
            }
            if old.files.iter().any(|(id, entries)| {
                entries
                    .iter()
                    .any(|e| e.status != Status::Sent && todo.contains(&(id.as_str(), &e.path)))
            }) {
                // No new session can start while we hold the catalog lock.
                drop(records.current(old)?);
                upload.taking_from.push(old.id);
            }
        }
        if self.original.is_none() {
            upload.inherit_receipts(&self.related, self.selected.get(DREAMSTIME));
        }
        records.save(&mut upload)?;
        if !upload.taking_from.is_empty() {
            catalog.finish_move(&mut upload)?;
        }
        // A takeover can put older entries ahead of new ones. Index their
        // positions once without sorting the record or duplicating its paths.
        let by_path = upload
            .files
            .iter()
            .map(|(agency, entries)| {
                let mut order: Vec<_> = (0..entries.len()).collect();
                order.sort_unstable_by_key(|&i| &entries[i].path);
                (agency.clone(), order)
            })
            .collect();
        let session = Session {
            records: records.clone(),
            by_path,
            upload: Mutex::new(upload),
            _locks: locks,
        };
        Ok(Reserved {
            session,
            files: self.scan.files.into(),
            previews: self.previews,
        })
    }
}

/// Owns the exact files shown in the review and the locks that protect them.
pub struct Reserved {
    session: Session,
    files: Arc<[scan::File]>,
    previews: Vec<AgencyPreview>,
}

impl Reserved {
    pub fn run_id(&self) -> RunId {
        let upload = self.session.upload.lock().unwrap();
        RunId {
            upload: upload.id,
            generation: upload.generation,
        }
    }

    pub fn start(
        self,
        trust: Arc<Trust>,
        mut targets: BTreeMap<&str, Target>,
        options: Options,
    ) -> io::Result<Running> {
        let mut destinations = Vec::new();
        for preview in self.previews.into_iter().filter(|p| !p.send.is_empty()) {
            let target = targets.remove(preview.agency.id).ok_or_else(invalid)?;
            destinations.push(Destination { preview, target });
        }
        schedule::start_recorded(trust, self.files, destinations, options, Some(self.session))
    }
}

pub(crate) struct Session {
    records: Records,
    by_path: BTreeMap<String, Vec<usize>>,
    upload: Mutex<Upload>,
    _locks: Vec<File>,
}

impl Session {
    pub(crate) fn with_csv(&self) -> bool {
        self.upload.lock().unwrap().dreamstime_csv.is_some()
    }

    pub(crate) fn checkpoint(&self, agency: &str, path: &Path, status: Status) -> io::Result<()> {
        let mut upload = self.upload.lock().map_err(|_| invalid())?;
        let order = self.by_path.get(agency).ok_or_else(invalid)?;
        let entries = upload.files.get_mut(agency).ok_or_else(invalid)?;
        let pos = order
            .binary_search_by(|&i| entries[i].path.as_path().cmp(path))
            .map_err(|_| invalid())?;
        let slot = order[pos];
        let entry = &mut entries[slot];
        let previous_ms = entry.sent_ms;
        entry.sent_ms = (status == Status::Sent).then(now_ms);
        let previous = std::mem::replace(&mut entry.status, status);

        // Only completion changes fields outside this entry (CSV, receipts and
        // video proofs). Keep those intact until the atomic write succeeds.
        let result = if upload.done() || upload.finished() {
            let mut next = upload.clone();
            self.records.save(&mut next).map(|()| *upload = next)
        } else {
            write(&self.records.path(upload.id), &*upload)
        };
        if let Err(error) = result {
            let entry = &mut upload.files.get_mut(agency).ok_or_else(invalid)?[slot];
            entry.status = previous;
            entry.sent_ms = previous_ms;
            return Err(error);
        }
        Ok(())
    }
}

impl From<&Outcome> for Status {
    fn from(outcome: &Outcome) -> Self {
        match outcome {
            Outcome::Sent { .. } => Self::Sent,
            Outcome::Stopped => Self::Pending,
            Outcome::Failed(error) => match error.reason() {
                "unconfirmed" => Self::Unconfirmed,
                "cleanup" => Self::Cleanup,
                code => Self::Failed(code.into()),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::tests::{batch, review};

    #[test]
    fn an_intermediate_checkpoint_keeps_other_entries_in_place() {
        let (dir, records) = batch();
        let agency = crate::agency::find("adobe").unwrap();
        let sources = ["b.mp4", "a.mp4"].map(|name| Source {
            path: dir.0.join("batch").join(name),
            subfolders: false,
        });
        let plan = Plan::new(
            Some(&dir.0),
            &sources,
            &[vec![agency], vec![agency]],
            Mode::Remaining,
        )
        .unwrap();
        let reserved = plan.reserve().unwrap();
        let session = &reserved.session;
        let original = records.unfinished().unwrap().remove(0);
        let entries = &original.files["adobe"];
        assert!(entries[0].path > entries[1].path);
        assert!(
            session
                .checkpoint("adobe", &dir.0.join("absent.mp4"), Status::Sent)
                .is_err()
        );
        let before = session.upload.lock().unwrap().files["adobe"].as_ptr();
        session
            .checkpoint("adobe", &entries[1].path, Status::Unconfirmed)
            .unwrap();
        let current = records.load(original.id).unwrap();
        assert_eq!(current.files["adobe"][0], entries[0]);
        assert_eq!(current.files["adobe"][1].status, Status::Unconfirmed);
        assert_eq!(
            session.upload.lock().unwrap().files["adobe"].as_ptr(),
            before
        );
    }

    #[test]
    fn a_failed_start_checkpoint_cannot_leak_into_a_later_save() {
        let (dir, records) = batch();
        let reserved = review(&dir, &["adobe"], Mode::Remaining).reserve().unwrap();
        let original = records.unfinished().unwrap().remove(0);
        let path = records.path(original.id);
        let [first, second] = &original.files["adobe"][..] else {
            unreachable!()
        };
        let backup = path.with_extension("saved");
        fs::rename(&path, &backup).unwrap();
        fs::create_dir(&path).unwrap();
        assert!(
            reserved
                .session
                .checkpoint("adobe", &first.path, Status::Unconfirmed)
                .is_err()
        );
        fs::remove_dir(&path).unwrap();
        fs::rename(backup, &path).unwrap();
        reserved
            .session
            .checkpoint("adobe", &second.path, Status::Sent)
            .unwrap();
        let current = records.load(original.id).unwrap();
        assert_eq!(current.files["adobe"][0].status, Status::Pending);
        assert_eq!(current.files["adobe"][1].status, Status::Sent);
        assert!(current.files["adobe"][1].sent_ms.is_some());
    }
}
