// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Check the videos still going to Dreamstime, after history and retry filters.
//! Only the CSV recipe and evidence about each source belong in the record.

use std::{
    io::Read,
    sync::atomic::{AtomicBool, Ordering},
};

use sha2::{Digest, Sha256};

use super::*;
use crate::{
    agency::Kind,
    metadata::{self, CsvError, MAX_CSV_BYTES, mp4},
    preview::{Refusal, Video},
};

// Bump this if the same CSV and source would produce different bytes.
const WRITER: u32 = 1;

/// All video indexes, including those in CSV errors, refer to the scan.
#[derive(Debug, PartialEq)]
pub enum MetadataError {
    Cancelled,
    ReadCsv(io::ErrorKind),
    CsvPath,
    Csv(CsvError),
    CsvInBatch { index: usize },
    CsvChanged,
    DifferentCsv,
    UnsupportedWriter,
    ProfileConflict { index: usize },
    SourceChanged { index: usize },
    Video { index: usize, error: mp4::Error },
    Refused { index: usize, reason: Refusal },
}

pub(super) struct CheckedCsv {
    profile: CsvProfile,
    unused: usize,
}

impl VideoSource {
    pub(super) fn new(file: &scan::File, video: &Video) -> Self {
        Self {
            size: file.size,
            identity: file.identity.expect("checked against the open video"),
            prefix_sha256: video.source_sha256,
        }
    }
}

fn cancelled(stop: &AtomicBool) -> Result<(), MetadataError> {
    if stop.load(Ordering::Relaxed) {
        return Err(MetadataError::Cancelled);
    }
    Ok(())
}

fn csv_bytes(path: &Path) -> Result<(Vec<u8>, scan::Identity), MetadataError> {
    let read = |e: io::Error| MetadataError::ReadCsv(e.kind());
    let (mut file, size, id) = scan::open_regular(path).map_err(read)?;
    if size > MAX_CSV_BYTES as u64 {
        return Err(MetadataError::Csv(CsvError::TooLarge));
    }
    let mut bytes = Vec::with_capacity(size as usize + 1);
    file.by_ref()
        .take(MAX_CSV_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(read)?;
    if bytes.len() as u64 != size || scan::details(&file).map_err(read)? != (size, id) {
        return Err(MetadataError::CsvChanged);
    }
    Ok((bytes, id))
}

fn prepare_video(
    file: &scan::File,
    index: usize,
    row: metadata::Metadata,
    agency: &Agency,
) -> Result<Video, MetadataError> {
    let problem = |error| MetadataError::Video { index, error };
    let read = |e: io::Error| problem(mp4::Error::Read(e.kind()));
    let (mut body, size, id) = scan::open_regular(&file.path).map_err(read)?;
    if size != file.size || Some(id) != file.identity {
        return Err(MetadataError::SourceChanged { index });
    }
    let prefix = mp4::prepare(&mut body, size, &row).map_err(problem)?;
    if scan::details(&body).map_err(read)? != (size, id) {
        return Err(MetadataError::SourceChanged { index });
    }
    preview::check_size(file, &agency.rules, prefix.size)
        .map_err(|reason| MetadataError::Refused { index, reason })?;
    Ok(Video {
        row,
        size: prefix.size,
        source_sha256: prefix.source_sha256,
    })
}

fn match_videos(
    bytes: &[u8],
    files: &[scan::File],
    indices: &[usize],
) -> Result<metadata::Matches, MetadataError> {
    let names: Vec<_> = indices
        .iter()
        .map(|&i| files[i].name.as_deref().unwrap())
        .collect();
    metadata::match_csv(bytes, &names).map_err(|e| {
        MetadataError::Csv(match e {
            CsvError::MissingVideo { index } => CsvError::MissingVideo {
                index: indices[index],
            },
            CsvError::DuplicateVideo { first, second } => CsvError::DuplicateVideo {
                first: indices[first],
                second: indices[second],
            },
            other => other,
        })
    })
}

impl Upload {
    /// A takeover can finish an older upload and turn it into a reminder.
    /// Keep proof of sent videos even when this upload can't carry their recipe.
    pub(super) fn inherit_receipts(
        &mut self,
        related: &[Upload],
        selected: Option<&HashSet<PathBuf>>,
    ) {
        let mut sent: HashSet<&PathBuf> = HashSet::new();
        for old in related.iter().filter(|u| !u.finished()) {
            sent.extend(&old.dreamstime_receipts);
            if self.dreamstime_csv.is_some() || old.dreamstime_csv.is_some() {
                sent.extend(
                    old.files
                        .get(DREAMSTIME)
                        .into_iter()
                        .flatten()
                        .filter(|e| e.status == Status::Sent && e.dreamstime_video(DREAMSTIME))
                        .map(|e| &e.path),
                );
            }
        }
        if sent.is_empty() {
            return;
        }
        // A real entry already records the latest attempt. Only keep receipts
        // for paths in this selection, including those taken by other agencies.
        for entry in self.files.get(DREAMSTIME).into_iter().flatten() {
            sent.remove(&entry.path);
        }
        let members = self.files.values().flatten().map(|e| &e.path);
        for path in members.chain(selected.into_iter().flatten()) {
            if sent.remove(path) {
                self.dreamstime_receipts.insert(path.clone());
            }
        }
    }
}

impl Plan {
    /// Videos still due after filtering, including formats sent only as originals.
    pub fn has_dreamstime_videos(&self) -> bool {
        self.previews.iter().any(|p| {
            p.agency.id == DREAMSTIME
                && p.send
                    .iter()
                    .any(|&i| self.scan.files[i].kind == Some(Kind::Video))
        })
    }

    /// A separate, cancellable read-only step after new, resume or retry.
    /// None means originals for a new batch, the recorded choice on resume.
    /// A failed review blocks the entire reservation, including other agencies.
    pub fn check_metadata(
        &mut self,
        requested: Option<&Path>,
        stop: &AtomicBool,
    ) -> Result<(), &MetadataError> {
        self.clear_videos();
        self.csv = self.prepare_csv(requested, stop).and_then(|csv| {
            self.check_profiles(csv.as_ref())?;
            cancelled(stop)?;
            Ok(csv)
        });
        if self.csv.is_err() {
            self.clear_videos();
        }
        self.csv.as_ref().map(|_| ())
    }

    /// The checked path and number of unused rows, if this run needs the CSV.
    pub fn dreamstime_csv(&self) -> Result<Option<(&Path, usize)>, &MetadataError> {
        self.csv
            .as_ref()
            .map(|csv| csv.as_ref().map(|c| (c.profile.path.as_path(), c.unused)))
    }

    /// A read-only check for the confirmation screen, before opening any
    /// passwords. Keep the review available while the check runs off-thread.
    pub fn csv_recheck(&self) -> Option<impl FnOnce() -> bool + use<>> {
        let profile = self.csv.as_ref().ok()?.as_ref()?.profile.clone();
        Some(move || {
            csv_bytes(&profile.path).is_ok_and(|(bytes, _)| {
                let sha256: [u8; 32] = Sha256::digest(&bytes).into();
                sha256 == profile.recipe.sha256
            })
        })
    }

    /// A failed confirmation invalidates both the displayed matches and the
    /// ability to reserve them, even if the CSV later reappears.
    pub fn invalidate_csv(&mut self) {
        self.clear_videos();
        self.csv = Err(MetadataError::CsvChanged);
    }

    fn clear_videos(&mut self) {
        for p in &mut self.previews {
            if !p.videos.is_empty() {
                p.videos.clear();
                p.recount(&self.scan.files);
            }
        }
    }

    fn exclude_csv(&self, path: &Path, id: Option<scan::Identity>) -> Result<(), MetadataError> {
        for &index in self.previews.iter().flat_map(|p| &p.send) {
            let file = &self.scan.files[index];
            if file.path == path || (id.is_some() && file.identity == id) {
                return Err(MetadataError::CsvInBatch { index });
            }
        }
        Ok(())
    }

    fn prepare_csv(
        &mut self,
        requested: Option<&Path>,
        stop: &AtomicBool,
    ) -> Result<Option<CheckedCsv>, MetadataError> {
        cancelled(stop)?;
        let stored = self
            .original
            .as_ref()
            .and_then(|u| u.dreamstime_csv.as_ref());
        let Some(path) = requested.or_else(|| stored.map(|c| c.path.as_path())) else {
            return Ok(None);
        };
        let files = &self.scan.files;
        let Some((pos, p)) = self
            .previews
            .iter()
            .enumerate()
            .find(|(_, p)| p.agency.id == DREAMSTIME)
        else {
            return Err(MetadataError::Csv(CsvError::NoVideos));
        };
        let indices: Vec<_> = p
            .send
            .iter()
            .copied()
            .filter(|&i| files[i].kind == Some(Kind::Video))
            .take(metadata::MAX_ROWS + 1)
            .collect();
        let Some(&first) = indices.first() else {
            // A repeated command can still name the CSV after the last video.
            // Don't require it to exist, but never send it as another file.
            if requested.is_some() {
                if !self.selected_mp4 {
                    return Err(MetadataError::Csv(CsvError::NoVideos));
                }
                self.exclude_csv(path, scan::path_identity(path))?;
            }
            return Ok(None);
        };
        if indices.len() > metadata::MAX_ROWS {
            return Err(MetadataError::Csv(CsvError::TooManyVideos));
        }
        if self.original.is_some() && stored.is_none() {
            return Err(MetadataError::ProfileConflict { index: first });
        }
        if stored.is_some_and(|c| c.recipe.writer != WRITER) {
            return Err(MetadataError::UnsupportedWriter);
        }
        // The ordinary preview drops the second name. A spreadsheet cannot
        // tell which of the two sources its single row was meant for.
        for (second, reason) in &p.refused {
            if let Refusal::SameName { first } = reason
                && files[*second].kind == Some(Kind::Video)
            {
                return Err(MetadataError::Csv(CsvError::DuplicateVideo {
                    first: *first,
                    second: *second,
                }));
            }
        }
        if let Some(&index) = indices.iter().find(|&&i| files[i].ext != ".mp4") {
            return Err(MetadataError::Video {
                index,
                error: mp4::Error::Unsupported,
            });
        }
        let path = std::path::absolute(path).map_err(|e| MetadataError::ReadCsv(e.kind()))?;
        // The path must round-trip through the upload record, not just open.
        if path.to_str().is_none() {
            return Err(MetadataError::CsvPath);
        }
        let (bytes, id) = csv_bytes(&path)?;
        self.exclude_csv(&path, Some(id))?;
        let recipe = Recipe {
            writer: WRITER,
            sha256: Sha256::digest(&bytes).into(),
        };
        if stored.is_some_and(|c| c.recipe != recipe) {
            return Err(MetadataError::DifferentCsv);
        }
        cancelled(stop)?;
        let matches = match_videos(&bytes, files, &indices)?;
        drop(bytes);
        let mut videos = BTreeMap::new();
        for (i, row) in indices.into_iter().zip(matches.videos) {
            cancelled(stop)?;
            videos.insert(i, prepare_video(&files[i], i, row, p.agency)?);
        }
        let p = &mut self.previews[pos];
        p.videos = videos;
        p.recount(files);
        Ok(Some(CheckedCsv {
            profile: CsvProfile { path, recipe },
            unused: matches.unused,
        }))
    }

    /// A takeover may change the owner and CSV location, not the bytes due.
    /// Check even an ordinary plan which never asked for a CSV review.
    fn check_profiles(&self, csv: Option<&CheckedCsv>) -> Result<(), MetadataError> {
        if csv.is_none() && !self.related.iter().any(|u| u.dreamstime_csv.is_some()) {
            return Ok(());
        }
        let Some(p) = self.previews.iter().find(|p| p.agency.id == DREAMSTIME) else {
            return Ok(());
        };
        let files = &self.scan.files;
        let selected: HashMap<_, _> = p
            .send
            .iter()
            .copied()
            .filter(|&i| files[i].kind == Some(Kind::Video))
            .map(|i| (&files[i].path, i))
            .collect();
        for old in self.related.iter().filter(|u| !u.finished()) {
            let resuming = self.original.as_ref().is_some_and(|u| u.id == old.id);
            for entry in old.files.get(DREAMSTIME).into_iter().flatten() {
                if !resuming && entry.status == Status::Sent {
                    continue;
                }
                let Some(&index) = selected.get(&entry.path) else {
                    continue;
                };
                if old.recipe() != csv.map(|c| c.profile.recipe) {
                    return Err(MetadataError::ProfileConflict { index });
                }
                if let Some(expected) = entry.video {
                    let Some(video) = p.videos.get(&index) else {
                        return Err(MetadataError::ProfileConflict { index });
                    };
                    // The prefix fingerprint doesn't cover the media. Even a
                    // same-sized replacement can preserve that prefix and mtime.
                    if expected != VideoSource::new(&files[index], video)
                        || entry.size != video.size
                    {
                        return Err(MetadataError::SourceChanged { index });
                    }
                }
            }
        }
        Ok(())
    }

    pub(super) fn confirm_metadata(&self) -> io::Result<Option<CsvProfile>> {
        let csv = self.csv.as_ref().map_err(|_| invalid())?.as_ref();
        self.check_profiles(csv).map_err(|_| invalid())?;
        // A password prompt may have kept the user waiting since confirmation.
        if self.csv_recheck().is_some_and(|check| !check()) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok(csv.map(|c| c.profile.clone()))
    }
}

#[cfg(test)]
mod tests;
