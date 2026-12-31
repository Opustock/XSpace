// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

use super::*;
use crate::{
    agency::find,
    check::tests::{target, trust},
    metadata::mp4::fixture::source,
    record::tests::{batch, review},
    scan::tests::TempDir,
};

const CSV: &str = "Filename,Title,Description,Keywords\n\
                   b.mp4,Second clip,Blue sky,clouds\n\
                   a.mp4,First clip,Red sunset,evening\n\
                   c.mp4,Third clip,Green tree,leaves";
const BOTH: &[&str] = &[DREAMSTIME, "shutterstock"];

fn videos() -> (TempDir, Records, PathBuf) {
    let (dir, records) = batch();
    for name in ["batch/a.mp4", "batch/b.mp4"] {
        dir.write(name, &source());
    }
    let csv = dir.write("input.csv", CSV.as_bytes());
    (dir, records, csv)
}

fn check<'a>(plan: &'a mut Plan, path: Option<&Path>) -> Result<(), &'a MetadataError> {
    plan.check_metadata(path, &AtomicBool::new(false))
}

fn checked(dir: &TempDir, agencies: &[&str], path: &Path) -> Plan {
    let mut plan = review(dir, agencies, Mode::Remaining);
    check(&mut plan, Some(path)).unwrap();
    plan
}

#[test]
fn one_scan_index_has_two_lengths_and_review_writes_nothing() {
    let (dir, records, csv) = videos();
    dir.write("batch/0.jpg", b"photo");
    let mut plan = checked(&dir, BOTH, &csv);
    let files = &plan.scan().files;
    let [ds, ss] = plan.previews() else {
        unreachable!()
    };
    assert_eq!(ds.send, [0, 1, 2]);
    assert_eq!(ss.send, ds.send);
    assert_eq!(plan.dreamstime_csv(), Ok(Some((csv.as_path(), 1))));
    assert_eq!(ds.metadata(1).unwrap().line, 3);
    assert_eq!(ds.metadata(2).unwrap().title(), "Second clip");
    assert!(ds.metadata(0).is_none());
    assert_eq!(ds.size(files, 0), 5);
    let original = source();
    let size = original.len() as u64;
    let mut total = 5;
    for i in [1, 2] {
        let prefix = mp4::prepare(&mut original.as_slice(), size, ds.metadata(i).unwrap()).unwrap();
        assert_eq!(files[i].size, size);
        assert_eq!(ss.size(files, i), size);
        assert!(ss.metadata(i).is_none());
        assert!(prefix.size > size);
        assert_eq!(ds.size(files, i), prefix.size);
        total += prefix.size;
        assert_eq!(fs::read(&files[i].path).unwrap(), original);
    }
    assert_eq!(ds.bytes, total);
    assert_eq!(ss.bytes, 5 + 2 * size);
    assert_eq!(plan.scan().sources[0].bytes, ss.bytes);
    check(&mut plan, None).unwrap();
    assert_eq!(plan.dreamstime_csv(), Ok(None));
    assert_eq!(plan.previews()[0].bytes, 5 + 2 * size);
    assert!(plan.previews()[0].metadata(1).is_none());
    assert!(!records.dir.exists());
}

#[test]
fn a_failed_or_cancelled_recheck_invalidates_the_entire_batch() {
    let (dir, records, csv) = videos();
    dir.write("batch/0.jpg", b"photo");
    for cancel in [false, true] {
        let mut plan = checked(&dir, BOTH, &csv);
        let missing = dir.write("subset.csv", CSV.replace("b.mp4", "d.mp4").as_bytes());
        let result = plan.check_metadata(Some(&missing), &AtomicBool::new(cancel));
        let expected = if cancel {
            MetadataError::Cancelled
        } else {
            MetadataError::Csv(CsvError::MissingVideo { index: 2 })
        };
        assert_eq!(result, Err(&expected));
        assert_eq!(plan.dreamstime_csv(), Err(&expected));
        assert!(plan.previews()[0].metadata(1).is_none());
        assert!(plan.reserve().is_err());
        assert!(!records.dir.exists());
    }
}

#[test]
fn the_csv_requires_dreamstime_videos_and_never_falls_back_to_originals() {
    let (dir, records) = batch();
    let csv = dir.write("input.csv", CSV.as_bytes());
    let mut other = review(&dir, &["shutterstock"], Mode::All);
    assert_eq!(
        check(&mut other, Some(&dir.0)),
        Err(&MetadataError::Csv(CsvError::NoVideos))
    );
    let mut plan = review(&dir, BOTH, Mode::All);
    check(&mut plan, None).unwrap();
    assert_eq!(plan.previews()[0].bytes, 6);
    assert!(matches!(
        check(&mut plan, Some(&csv)),
        Err(MetadataError::Video { index: 0, .. })
    ));
    assert!(plan.reserve().is_err());
    dir.write("batch/c.mov", &source());
    let mut plan = review(&dir, BOTH, Mode::All);
    assert_eq!(
        check(&mut plan, Some(&csv)),
        Err(&MetadataError::Video {
            index: 2,
            error: mp4::Error::Unsupported
        })
    );
    assert!(plan.reserve().is_err());
    assert!(!records.dir.exists());
}

#[test]
fn a_second_source_cannot_hide_behind_the_ordinary_name_filter() {
    let (dir, _, csv) = videos();
    let mut sources = vec![Source {
        path: dir.0.join("batch"),
        subfolders: false,
    }];
    sources.push(Source {
        path: dir.write("other/A.MP4", &source()),
        subfolders: false,
    });
    let ds = find(DREAMSTIME).unwrap();
    let mut plan = Plan::new(None, &sources, &[vec![ds], vec![ds]], Mode::All).unwrap();
    assert_eq!(plan.previews()[0].send, [0, 1]);
    assert_eq!(
        check(&mut plan, Some(&csv)),
        Err(&MetadataError::Csv(CsvError::DuplicateVideo {
            first: 0,
            second: 2
        }))
    );
    let mut plan = Plan::new(
        None,
        &sources,
        &[vec![ds], vec![find("shutterstock").unwrap()]],
        Mode::All,
    )
    .unwrap();
    check(&mut plan, Some(&csv)).unwrap();
}

#[test]
fn the_csv_must_be_bounded_regular_and_not_itself_going_to_an_agency() {
    let (dir, _, _) = videos();
    let mut plan = review(&dir, BOTH, Mode::All);
    assert!(matches!(
        check(&mut plan, Some(&dir.0)),
        Err(MetadataError::ReadCsv(_))
    ));
    let big = dir.write("big.csv", b"");
    File::options()
        .write(true)
        .open(&big)
        .unwrap()
        .set_len(MAX_CSV_BYTES as u64 + 1)
        .unwrap();
    assert_eq!(
        check(&mut plan, Some(&big)),
        Err(&MetadataError::Csv(CsvError::TooLarge))
    );
    let disguised = dir.write("batch/0.jpg", CSV.as_bytes());
    let mut plan = review(&dir, BOTH, Mode::All);
    assert_eq!(
        check(&mut plan, Some(&disguised)),
        Err(&MetadataError::CsvInBatch { index: 0 })
    );
}

#[test]
fn a_filtered_csv_cannot_be_sent_as_a_photo() {
    let (dir, _, csv) = videos();
    let reserved = checked(&dir, BOTH, &csv).reserve().unwrap();
    for name in ["a.mp4", "b.mp4"] {
        let path = dir.0.join("batch").join(name);
        reserved
            .session
            .checkpoint(DREAMSTIME, &path, Status::Sent)
            .unwrap();
    }
    drop(reserved);
    let photo = dir.0.join("batch/0.jpg");
    fs::hard_link(&csv, &photo).unwrap();
    for path in [&csv, &photo] {
        let mut plan = review(&dir, BOTH, Mode::Remaining);
        assert_eq!(plan.previews()[0].send, [0]);
        assert_eq!(
            check(&mut plan, Some(path)),
            Err(&MetadataError::CsvInBatch { index: 0 })
        );
        assert!(plan.reserve().is_err());
    }
}

#[cfg(unix)]
#[test]
fn neither_the_csv_nor_a_video_may_be_replaced_with_a_link() {
    use std::os::unix::fs::symlink;
    let (dir, _, csv) = videos();
    let mut plan = review(&dir, BOTH, Mode::All);
    let link = dir.0.join("link.csv");
    symlink(&csv, &link).unwrap();
    assert!(matches!(
        check(&mut plan, Some(&link)),
        Err(MetadataError::ReadCsv(_))
    ));
    let a = dir.0.join("batch/a.mp4");
    let moved = dir.0.join("elsewhere");
    fs::rename(&a, &moved).unwrap();
    symlink(moved, a).unwrap();
    assert!(matches!(
        check(&mut plan, Some(&csv)),
        Err(MetadataError::Video { index: 0, .. })
    ));
}

#[cfg(unix)]
#[test]
fn growth_past_the_agency_limit_blocks_the_batch() {
    use crate::agency::Size;
    let (dir, records, csv) = videos();
    // A sparse last sample brings the source exactly to the limit.
    let limit = 1u32 << 30;
    let bytes = mp4::fixture::extended_header(limit);
    let path = dir.write("batch/a.mp4", &bytes);
    File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_len(limit.into())
        .unwrap();
    let mut plan = review(&dir, BOTH, Mode::All);
    assert_eq!(plan.previews()[0].send, [0, 1]);
    assert_eq!(
        check(&mut plan, Some(&csv)),
        Err(&MetadataError::Refused {
            index: 0,
            reason: Refusal::TooBig(Size::gb(1))
        })
    );
    assert!(plan.reserve().is_err());
    assert!(!records.dir.exists());
}

#[test]
fn confirmation_rechecks_the_csv_even_when_its_length_is_unchanged() {
    let (dir, records, csv) = videos();
    let plan = checked(&dir, BOTH, &csv);
    fs::write(csv, CSV.replace("Red", "Tan")).unwrap();
    assert!(plan.reserve().is_err());
    assert!(!records.dir.exists());
}

#[test]
fn the_sender_rejects_a_missing_misrouted_or_oversized_recipe() {
    for change in 0..3 {
        let (dir, _, csv) = videos();
        let mut reserved = checked(&dir, BOTH, &csv).reserve().unwrap();
        let mut video = reserved.previews[0].videos.remove(&0).unwrap();
        if change == 1 {
            reserved.previews[1].videos.insert(0, video);
            reserved.previews.remove(0);
        } else if change == 2 {
            video.size = (1 << 30) + 1;
            reserved.previews[0].videos.insert(0, video);
        }
        let targets = BOTH
            .iter()
            .map(|&id| (id, target(find(id).unwrap().protocol, 0)))
            .collect();
        let result = reserved.start(Arc::new(trust(&dir, None)), targets, Options::default());
        assert_eq!(result.err().unwrap().kind(), io::ErrorKind::InvalidInput);
    }
}

// The 0.1.1 reader rejects extra upload fields, not extra entry fields.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Legacy {
    id: u64,
    generation: u64,
    created: i64,
    completed: Option<i64>,
    sources: Vec<Source>,
    targets: Vec<Vec<String>>,
    files: BTreeMap<String, Vec<serde_json::Value>>,
    #[serde(default)]
    taking_from: Vec<u64>,
}

fn legacy(records: &Records, upload: &Upload) {
    let old: Legacy = read(&records.path(upload.id)).unwrap();
    assert!(
        old.files
            .values()
            .flatten()
            .all(|e| e.get("video").is_none())
    );
    let restored: Upload = serde_json::from_value(serde_json::to_value(old).unwrap()).unwrap();
    assert_eq!(restored, *upload);
}

#[test]
fn only_unfinished_csv_uploads_require_the_new_reader_and_never_store_text() {
    let (dir, records, csv) = videos();
    let plan = checked(&dir, BOTH, &csv);
    let size = plan.previews()[0].size(&plan.scan().files, 0);
    let reserved = plan.reserve().unwrap();
    let old = records.unfinished().unwrap().remove(0);
    let json = fs::read_to_string(records.path(old.id)).unwrap();
    for text in ["First clip", "Red sunset", "evening", "leaves"] {
        assert!(!json.contains(text));
    }
    assert!(serde_json::from_str::<Legacy>(&json).is_err());
    assert_eq!(old.dreamstime_csv(), Some(csv.as_path()));
    assert_eq!(old.files[DREAMSTIME][0].size, size);
    let original = source().len() as u64;
    assert_eq!(old.files[DREAMSTIME][0].video.unwrap().size, original);
    assert_eq!(old.files["shutterstock"][0].size, original);
    assert!(old.files["shutterstock"][0].video.is_none());
    for (id, files) in &old.files {
        for entry in files {
            reserved
                .session
                .checkpoint(id, &entry.path, Status::Sent)
                .unwrap();
        }
    }
    drop(reserved);
    let done = records.load(old.id).unwrap();
    assert!(done.finished());
    legacy(&records, &done);
    drop(review(&dir, BOTH, Mode::All).reserve().unwrap());
    legacy(&records, &records.unfinished().unwrap()[0]);
}

#[test]
fn a_failed_final_checkpoint_keeps_the_csv_and_the_unconfirmed_file() {
    let (dir, records, csv) = videos();
    let reserved = checked(&dir, &[DREAMSTIME], &csv).reserve().unwrap();
    let session = &reserved.session;
    let first = dir.0.join("batch/a.mp4");
    let last = dir.0.join("batch/b.mp4");
    session
        .checkpoint(DREAMSTIME, &first, Status::Sent)
        .unwrap();
    session
        .checkpoint(DREAMSTIME, &last, Status::Unconfirmed)
        .unwrap();
    let before = records.unfinished().unwrap().remove(0);
    let path = records.path(before.id);
    let backup = path.with_extension("saved");
    fs::rename(&path, &backup).unwrap();
    fs::create_dir(&path).unwrap();
    assert!(session.checkpoint(DREAMSTIME, &last, Status::Sent).is_err());
    assert_eq!(*session.upload.lock().unwrap(), before);
    fs::remove_dir(&path).unwrap();
    fs::rename(backup, &path).unwrap();
    session.checkpoint(DREAMSTIME, &last, Status::Sent).unwrap();
    let done = records.load(before.id).unwrap();
    assert!(done.finished());
    assert!(done.dreamstime_csv().is_none());
    legacy(&records, &done);
}

#[test]
fn incomplete_or_misplaced_proofs_do_not_turn_into_an_original_upload() {
    let (dir, records, csv) = videos();
    drop(checked(&dir, BOTH, &csv).reserve().unwrap());
    let old = records.unfinished().unwrap().remove(0);
    let mut no_csv = old.clone();
    no_csv.dreamstime_csv = None;
    let mut no_video = old.clone();
    no_video.files.get_mut(DREAMSTIME).unwrap()[0].video = None;
    let mut other = old.clone();
    other.files.get_mut("shutterstock").unwrap()[0] = old.files[DREAMSTIME][0].clone();
    for broken in [no_csv, no_video, other] {
        write(&records.path(old.id), &broken).unwrap();
        assert_eq!(
            records.load(old.id).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
}

#[test]
fn resume_pins_the_recipe_but_an_identical_csv_may_move() {
    let (dir, records, csv) = videos();
    drop(checked(&dir, BOTH, &csv).reserve().unwrap());
    let old = records.unfinished().unwrap().remove(0);
    let moved = dir.0.join("moved.csv");
    fs::rename(&csv, &moved).unwrap();
    dir.write("batch/c.mp4", &source());
    assert!(records.resume(&old, Mode::All).unwrap().reserve().is_err());
    let mut plan = records.resume(&old, Mode::Remaining).unwrap();
    assert_eq!(
        check(&mut plan, None),
        Err(&MetadataError::ReadCsv(io::ErrorKind::NotFound))
    );
    let other = dir.write("other.csv", CSV.replace("Red", "Tan").as_bytes());
    assert_eq!(
        check(&mut plan, Some(&other)),
        Err(&MetadataError::DifferentCsv)
    );
    check(&mut plan, Some(&moved)).unwrap();
    assert_eq!(plan.previews()[0].send, [0, 1]);
    assert_eq!(plan.dreamstime_csv(), Ok(Some((moved.as_path(), 1))));
    assert_eq!(records.load(old.id).unwrap(), old);
    drop(plan.reserve().unwrap());
    let updated = records.load(old.id).unwrap();
    assert_eq!(updated.dreamstime_csv(), Some(moved.as_path()));
    assert_eq!(updated.files, old.files);
    let mut plan = records.resume(&updated, Mode::All).unwrap();
    check(&mut plan, None).unwrap();
    assert_eq!(
        plan.previews()[0].metadata(0).unwrap().title(),
        "First clip"
    );
}

#[test]
fn video_times_before_1970_survive_reservation_and_resume() {
    use std::time::{Duration, UNIX_EPOCH};
    let (dir, records, csv) = videos();
    let path = dir.0.join("batch/a.mp4");
    let set = |time| {
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(time)
            .unwrap();
        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), time);
    };
    let second = Duration::from_secs(1);
    set(UNIX_EPOCH - second);
    let plan = checked(&dir, BOTH, &csv);
    drop(plan.reserve().unwrap());
    let upload = records.unfinished().unwrap().remove(0);
    let mut same = records.resume(&upload, Mode::Remaining).unwrap();
    check(&mut same, None).unwrap();
    set(UNIX_EPOCH + second);
    let mut changed = records.resume(&upload, Mode::Remaining).unwrap();
    assert_eq!(
        check(&mut changed, None),
        Err(&MetadataError::SourceChanged { index: 0 })
    );
}

#[cfg(unix)]
#[test]
fn a_csv_path_that_cannot_be_recorded_fails_at_review() {
    use std::os::unix::ffi::OsStrExt;
    let (dir, records, _) = videos();
    let path = dir.0.join(std::ffi::OsStr::from_bytes(b"input-\xff.csv"));
    assert!(serde_json::to_vec(&path).is_err());
    let mut plan = review(&dir, BOTH, Mode::Remaining);
    assert_eq!(check(&mut plan, Some(&path)), Err(&MetadataError::CsvPath));
    assert!(plan.reserve().is_err());
    assert!(!records.dir.exists());
}

#[test]
fn a_replacement_can_match_the_time_size_and_prefix_but_not_the_media() {
    let (dir, records, csv) = videos();
    drop(checked(&dir, BOTH, &csv).reserve().unwrap());
    let old = records.unfinished().unwrap().remove(0);
    let path = &old.files[DREAMSTIME][0].path;
    let time = fs::metadata(path).unwrap().modified().unwrap();
    let mut replacement = fs::read(path).unwrap();
    *replacement.last_mut().unwrap() ^= 1;
    fs::rename(path, dir.0.join("previous")).unwrap();
    fs::write(path, replacement).unwrap();
    File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(time)
        .unwrap();
    assert_eq!(fs::metadata(path).unwrap().modified().unwrap(), time);
    for mut plan in [
        records.resume(&old, Mode::Remaining).unwrap(),
        review(&dir, BOTH, Mode::All),
    ] {
        assert_eq!(
            check(&mut plan, Some(&csv)),
            Err(&MetadataError::SourceChanged { index: 0 })
        );
        assert!(plan.reserve().is_err());
    }
    assert_eq!(records.load(old.id).unwrap(), old);
}

#[test]
fn a_different_volume_cannot_silently_inherit_a_video_recipe() {
    let (dir, records, csv) = videos();
    drop(checked(&dir, BOTH, &csv).reserve().unwrap());
    let old = records.unfinished().unwrap().remove(0);
    let mut value = serde_json::to_value(&old).unwrap();
    let volume = &mut value["files"][DREAMSTIME][0]["video"]["identity"]["volume"];
    *volume = (volume.as_u64().unwrap() ^ 1).into();
    write(&records.path(old.id), &value).unwrap();
    let updated = records.load(old.id).unwrap();
    let mut plan = records.resume(&updated, Mode::Remaining).unwrap();
    assert_eq!(
        check(&mut plan, None),
        Err(&MetadataError::SourceChanged { index: 0 })
    );
    assert!(plan.reserve().is_err());
}

#[test]
fn same_size_is_not_proof_of_the_source_or_the_writer() {
    let (dir, records, csv) = videos();
    drop(checked(&dir, BOTH, &csv).reserve().unwrap());
    let original = records.unfinished().unwrap().remove(0);
    for change in 0..4 {
        let mut old = original.clone();
        let entry = &mut old.files.get_mut(DREAMSTIME).unwrap()[0];
        match change {
            0 => old.dreamstime_csv.as_mut().unwrap().recipe.writer += 1,
            1 => entry.video.as_mut().unwrap().prefix_sha256[0] ^= 1,
            2 => entry.size += 1,
            _ => {
                fs::rename(&entry.path, dir.0.join("previous")).unwrap();
                fs::write(&entry.path, source()).unwrap();
            }
        }
        records.save(&mut old).unwrap();
        let mut plan = records.resume(&old, Mode::Remaining).unwrap();
        let error = if change == 0 {
            MetadataError::UnsupportedWriter
        } else {
            MetadataError::SourceChanged { index: 0 }
        };
        assert_eq!(check(&mut plan, None), Err(&error));
        assert!(plan.reserve().is_err());
    }
}

#[test]
fn repeating_a_batch_keeps_sent_videos_without_reading_their_csv() {
    for repeat_flag in [false, true] {
        let (dir, records, csv) = videos();
        let reserved = checked(&dir, BOTH, &csv).reserve().unwrap();
        for name in ["a.mp4", "b.mp4"] {
            let path = dir.0.join("batch").join(name);
            reserved
                .session
                .checkpoint(DREAMSTIME, &path, Status::Sent)
                .unwrap();
        }
        drop(reserved);
        fs::remove_file(&csv).unwrap();
        let old = records.unfinished().unwrap().remove(0);
        // If the new owner forgets the sent entries, a second retry would
        // send those same videos again as soon as the first owner finishes.
        for _ in 0..2 {
            let mut plan = review(&dir, BOTH, Mode::Remaining);
            assert!(plan.previews()[0].send.is_empty());
            assert_eq!(plan.previews()[1].send, [0, 1]);
            check(&mut plan, repeat_flag.then_some(csv.as_path())).unwrap();
            assert_eq!(plan.dreamstime_csv(), Ok(None));
            assert!(plan.csv_recheck().is_none());
            drop(plan.reserve().unwrap());
        }
        let remaining = records.unfinished().unwrap().remove(0);
        assert_eq!(remaining.dreamstime_csv, old.dreamstime_csv);
        assert_eq!(remaining.files[DREAMSTIME], old.files[DREAMSTIME]);
        let mut all = records.resume(&remaining, Mode::All).unwrap();
        assert!(matches!(
            check(&mut all, None),
            Err(MetadataError::ReadCsv(_))
        ));
        assert!(all.reserve().is_err());
    }
}

#[test]
fn a_csv_flag_for_held_or_busy_videos_does_not_block_another_agency() {
    let (dir, records, csv) = videos();
    let reserved = checked(&dir, &[DREAMSTIME], &csv).reserve().unwrap();
    fs::remove_file(&csv).unwrap();
    let review_others = |busy: bool| {
        let mut plan = review(&dir, BOTH, Mode::All);
        let note = plan.notes(find(DREAMSTIME).unwrap());
        assert_eq!(note.busy, busy);
        assert_eq!(plan.has_held_files(), !busy);
        assert!(plan.previews()[0].send.is_empty());
        assert_eq!(plan.previews()[1].send, [0, 1]);
        check(&mut plan, Some(&csv)).unwrap();
        assert_eq!(plan.dreamstime_csv(), Ok(None));
        plan
    };
    drop(review_others(true));
    for (name, status) in [("a.mp4", Status::Unconfirmed), ("b.mp4", Status::Cleanup)] {
        let path = dir.0.join("batch").join(name);
        reserved
            .session
            .checkpoint(DREAMSTIME, &path, status)
            .unwrap();
    }
    drop(reserved);
    let held = records.unfinished().unwrap().remove(0);
    drop(review_others(false).reserve().unwrap());
    assert_eq!(records.load(held.id).unwrap(), held);
}

fn sent_video(dir: &TempDir, name: &str, csv: Option<&Path>) {
    let path = dir.0.join("batch").join(name);
    let mut plan = Plan::new(
        Some(&dir.0),
        &[Source {
            path: path.clone(),
            subfolders: false,
        }],
        &[BOTH.iter().map(|id| find(id).unwrap()).collect()],
        Mode::Remaining,
    )
    .unwrap();
    check(&mut plan, csv).unwrap();
    let reserved = plan.reserve().unwrap();
    reserved
        .session
        .checkpoint(DREAMSTIME, &path, Status::Sent)
        .unwrap();
}

#[test]
fn different_recipes_do_not_erase_each_others_successes() {
    for original in [true, false] {
        let (dir, records, csv) = videos();
        let other = dir.write("other.csv", CSV.replace("Red", "Tan").as_bytes());
        sent_video(&dir, "a.mp4", Some(&csv));
        sent_video(&dir, "b.mp4", (!original).then_some(other.as_path()));
        for _ in 0..3 {
            let plan = review(&dir, BOTH, Mode::Remaining);
            assert!(plan.previews()[0].send.is_empty());
            assert_eq!(plan.notes(find(DREAMSTIME).unwrap()).sent, 2);
            assert_eq!(plan.previews()[1].send, [0, 1]);
            drop(plan.reserve().unwrap());
        }
        let unfinished = records.unfinished().unwrap();
        assert_eq!(unfinished.len(), 1);
        // No single CSV represents the deliveries in the combined batch.
        assert!(unfinished[0].dreamstime_csv().is_none());
        let ds_only = review(&dir, &[DREAMSTIME], Mode::Remaining);
        assert!(ds_only.previews()[0].send.is_empty());
        assert_eq!(review(&dir, BOTH, Mode::All).previews()[0].send, [0, 1]);
    }
}

#[test]
fn adding_a_video_with_a_new_recipe_does_not_requeue_the_old_one() {
    for embed in [false, true] {
        let (dir, records, csv) = videos();
        sent_video(&dir, "a.mp4", Some(&csv));
        fs::write(&csv, CSV.replace("Red", "Tan")).unwrap();
        let mut plan = review(&dir, BOTH, Mode::Remaining);
        check(&mut plan, embed.then_some(csv.as_path())).unwrap();
        assert_eq!(plan.previews()[0].send, [1]);
        drop(plan.reserve().unwrap());
        let old = records.unfinished().unwrap().remove(0);
        assert_eq!(
            records.resume(&old, Mode::All).unwrap().previews()[0].send,
            [1]
        );
        let mut next = review(&dir, BOTH, Mode::Remaining);
        assert_eq!(next.previews()[0].send, [1]);
        check(&mut next, embed.then_some(csv.as_path())).unwrap();
        let reserved = next.reserve().unwrap();
        let current = records.unfinished().unwrap().remove(0);
        for (id, entries) in current.files() {
            for e in entries {
                reserved
                    .session
                    .checkpoint(id, &e.path, Status::Sent)
                    .unwrap();
            }
        }
        drop(reserved);
        legacy(&records, &records.load(current.id).unwrap());
        assert_eq!(
            review(&dir, BOTH, Mode::Remaining).previews()[0].send,
            [0, 1]
        );
    }
}

#[test]
fn taking_over_only_originals_does_not_forget_an_earlier_dreamstime_delivery() {
    for busy in [true, false] {
        let (dir, records, csv) = videos();
        sent_video(&dir, "a.mp4", Some(&csv));
        let lock = busy.then(|| records.lock_agency(find(DREAMSTIME).unwrap()).unwrap());
        let targets = if busy { BOTH } else { &["shutterstock"] };
        let plan = review(&dir, targets, Mode::Remaining);
        drop(plan.reserve().unwrap());
        drop(lock);
        let later = review(&dir, BOTH, Mode::Remaining);
        assert_eq!(later.previews()[0].send, [1]);
        assert_eq!(later.notes(find(DREAMSTIME).unwrap()).sent, 1);
    }
}

#[test]
fn progress_at_busy_dreamstime_does_not_block_an_unrelated_reservation() {
    let (dir, _, csv) = videos();
    let active = checked(&dir, &[DREAMSTIME], &csv).reserve().unwrap();
    let mut other = review(&dir, BOTH, Mode::Remaining);
    check(&mut other, Some(&csv)).unwrap();
    assert!(other.notes(find(DREAMSTIME).unwrap()).busy);
    active
        .session
        .checkpoint(DREAMSTIME, &dir.0.join("batch/a.mp4"), Status::Sent)
        .unwrap();
    drop(other.reserve().unwrap());
}

#[test]
fn a_busy_mixed_takeover_keeps_videos_only_selected_for_dreamstime() {
    let (dir, records, csv) = videos();
    let other = dir.write("other.csv", CSV.replace("Red", "Tan").as_bytes());
    dir.write("batch/c.mp4", &source());
    sent_video(&dir, "a.mp4", Some(&csv));
    let ds = find(DREAMSTIME).unwrap();
    let ss = find("shutterstock").unwrap();
    let sources = ["a.mp4", "b.mp4", "c.mp4"].map(|name| Source {
        path: dir.0.join("batch").join(name),
        subfolders: false,
    });
    let targets = [vec![ds, ss], vec![ds, ss], vec![ds]];
    let mut second =
        Plan::new(Some(&dir.0), &sources[1..], &targets[1..], Mode::Remaining).unwrap();
    check(&mut second, Some(&other)).unwrap();
    let reserved = second.reserve().unwrap();
    for source in &sources[1..] {
        reserved
            .session
            .checkpoint(DREAMSTIME, &source.path, Status::Sent)
            .unwrap();
    }
    drop(reserved);
    let again = || Plan::new(Some(&dir.0), &sources, &targets, Mode::Remaining).unwrap();
    let lock = records.lock_agency(ds).unwrap();
    for _ in 0..2 {
        let plan = again();
        assert!(plan.notes(ds).busy);
        assert_eq!(plan.previews()[1].send, [0, 1]);
        drop(plan.reserve().unwrap());
    }
    drop(lock);
    let plan = again();
    assert!(plan.previews()[0].send.is_empty());
    assert_eq!(plan.notes(ds).sent, 3);
}

#[test]
fn an_earlier_receipt_never_overrides_a_new_attempt_or_a_hold() {
    let (dir, records, csv) = videos();
    sent_video(&dir, "a.mp4", Some(&csv));
    drop(
        review(&dir, &["shutterstock"], Mode::Remaining)
            .reserve()
            .unwrap(),
    );
    let receipts = records.unfinished().unwrap().remove(0);
    assert_eq!(receipts.dreamstime_receipts.len(), 1);
    let a = dir.0.join("batch/a.mp4");
    let reserved = review(&dir, &[DREAMSTIME], Mode::All).reserve().unwrap();
    reserved
        .session
        .checkpoint(DREAMSTIME, &a, Status::Failed("timeout".into()))
        .unwrap();
    drop(reserved);
    let retry = review(&dir, &[DREAMSTIME], Mode::Remaining);
    assert_eq!(retry.previews()[0].send, [0, 1]);
    let reserved = retry.reserve().unwrap();
    reserved
        .session
        .checkpoint(DREAMSTIME, &a, Status::Unconfirmed)
        .unwrap();
    drop(reserved);
    for mode in [Mode::Remaining, Mode::All] {
        let later = review(&dir, &[DREAMSTIME], mode);
        assert_eq!(later.notes(find(DREAMSTIME).unwrap()).unconfirmed, 1);
        assert_eq!(later.previews()[0].send, [1]);
    }
}

#[test]
fn original_retries_do_not_read_the_csv_or_lose_deferred_videos() {
    let (dir, records, csv) = videos();
    let reserved = checked(&dir, BOTH, &csv).reserve().unwrap();
    let run = reserved.run_id();
    let a = dir.0.join("batch/a.mp4");
    reserved
        .session
        .checkpoint("shutterstock", &a, Status::Failed("timeout".into()))
        .unwrap();
    drop(reserved);
    fs::remove_file(&csv).unwrap();
    let mut plan = records
        .retry(run, &HashSet::from([("shutterstock", a)]))
        .unwrap();
    assert!(plan.previews()[0].send.is_empty());
    assert_eq!(plan.notes(find(DREAMSTIME).unwrap()).deferred, 2);
    check(&mut plan, None).unwrap();
    assert_eq!(plan.dreamstime_csv(), Ok(None));
    let reserved = plan.reserve().unwrap();
    let old = records.unfinished().unwrap().remove(0);
    assert_eq!(old.dreamstime_csv(), Some(csv.as_path()));
    for entry in &old.files[DREAMSTIME] {
        reserved
            .session
            .checkpoint(DREAMSTIME, &entry.path, Status::Sent)
            .unwrap();
    }
    drop(reserved);
    let old = records.load(old.id).unwrap();
    let mut all = records.resume(&old, Mode::All).unwrap();
    assert!(matches!(
        check(&mut all, None),
        Err(MetadataError::ReadCsv(_))
    ));
    let mut rest = records.resume(&old, Mode::Remaining).unwrap();
    check(&mut rest, None).unwrap();
    assert_eq!(rest.previews()[1].send.len(), 2);
    drop(rest.reserve().unwrap());
}

#[test]
fn only_failed_dreamstime_videos_are_prepared_on_retry() {
    let (dir, records, csv) = videos();
    let reserved = checked(&dir, BOTH, &csv).reserve().unwrap();
    let run = reserved.run_id();
    let b = dir.0.join("batch/b.mp4");
    reserved
        .session
        .checkpoint(DREAMSTIME, &b, Status::Failed("timeout".into()))
        .unwrap();
    drop(reserved);
    dir.write("batch/a.mp4", b"no longer valid");
    let mut plan = records
        .retry(run, &HashSet::from([(DREAMSTIME, b)]))
        .unwrap();
    check(&mut plan, None).unwrap();
    let p = &plan.previews()[0];
    assert_eq!(p.send, [1]);
    assert!(p.metadata(0).is_none());
    assert_eq!(p.bytes, p.size(&plan.scan().files, 1));
    assert!(p.bytes > plan.scan().files[1].size);
    assert_eq!(plan.dreamstime_csv(), Ok(Some((csv.as_path(), 2))));
}

#[test]
fn a_takeover_cannot_switch_between_originals_or_csv_versions() {
    for with_csv in [false, true] {
        let (dir, records, csv) = videos();
        let mut plan = review(&dir, BOTH, Mode::All);
        if with_csv {
            check(&mut plan, Some(&csv)).unwrap();
        }
        drop(plan.reserve().unwrap());
        let old = records.unfinished().unwrap().remove(0);
        let other = dir.write("other.csv", CSV.replace("Red", "Tan").as_bytes());
        for mode in [Mode::Remaining, Mode::All] {
            for new in [None, Some(other.as_path())] {
                if new.is_none() && !with_csv {
                    continue;
                }
                let mut plan = review(&dir, BOTH, mode);
                assert_eq!(
                    check(&mut plan, new),
                    Err(&MetadataError::ProfileConflict { index: 0 })
                );
                assert!(plan.reserve().is_err());
            }
            if with_csv {
                assert!(review(&dir, BOTH, mode).reserve().is_err());
            }
        }
        assert_eq!(records.unfinished().unwrap(), std::slice::from_ref(&old));
        let mut same = review(&dir, &[DREAMSTIME], Mode::Remaining);
        if with_csv {
            check(&mut same, Some(&csv)).unwrap();
        }
        drop(same.reserve().unwrap());
        let prior = records.load(old.id).unwrap();
        assert!(!prior.files.contains_key(DREAMSTIME));
        legacy(&records, &prior);
    }
}

#[test]
fn held_and_missing_videos_keep_their_recipe_without_the_csv() {
    let (dir, records, csv) = videos();
    let reserved = checked(&dir, &[DREAMSTIME], &csv).reserve().unwrap();
    let a = dir.0.join("batch/a.mp4");
    let b = dir.0.join("batch/b.mp4");
    reserved
        .session
        .checkpoint(DREAMSTIME, &a, Status::Unconfirmed)
        .unwrap();
    drop(reserved);
    fs::remove_file(&csv).unwrap();
    fs::remove_file(&b).unwrap();
    let old = records.unfinished().unwrap().remove(0);
    let missing = records.inspect(&old).unwrap();
    assert_eq!(missing.missing(), 1);
    assert_eq!(missing.dreamstime_csv(), Some(csv.as_path()));
    records.discard_missing(&missing).unwrap();
    let held = records.load(old.id).unwrap();
    assert_eq!(held.dreamstime_csv(), Some(csv.as_path()));
    let again = records.settle(&held, DREAMSTIME, &a, false).unwrap();
    assert_eq!(
        again.files[DREAMSTIME][0].video,
        old.files[DREAMSTIME][0].video
    );
    let mut plan = records.resume(&again, Mode::Remaining).unwrap();
    assert!(matches!(
        check(&mut plan, None),
        Err(MetadataError::ReadCsv(_))
    ));
    assert!(plan.reserve().is_err());
}

#[test]
fn a_crash_or_manual_settlement_never_enables_a_held_video_in_another_profile() {
    let (dir, records, csv) = videos();
    let reserved = checked(&dir, &[DREAMSTIME], &csv).reserve().unwrap();
    let a = dir.0.join("batch/a.mp4");
    let b = dir.0.join("batch/b.mp4");
    reserved
        .session
        .checkpoint(DREAMSTIME, &a, Status::Unconfirmed)
        .unwrap();
    reserved
        .session
        .checkpoint(DREAMSTIME, &b, Status::Cleanup)
        .unwrap();
    drop(reserved);
    let old = records.unfinished().unwrap().remove(0);
    dir.write("batch/c.mp4", &source());
    let other = dir.write("other.csv", CSV.replace("Red", "Tan").as_bytes());
    for path in [None, Some(csv.as_path()), Some(other.as_path())] {
        let mut plan = review(&dir, &[DREAMSTIME], Mode::All);
        check(&mut plan, path).unwrap();
        assert!(plan.has_held_files());
        assert_eq!(plan.previews()[0].send, [2]);
    }
    fs::remove_file(csv).unwrap();
    let next = records.settle(&old, DREAMSTIME, &a, true).unwrap();
    assert!(next.dreamstime_csv().is_some());
    let done = records.settle(&next, DREAMSTIME, &b, true).unwrap();
    assert!(done.finished());
    legacy(&records, &done);
}

#[test]
fn skipped_videos_cannot_acquire_a_different_recipe_on_a_later_send_all() {
    let (dir, records, csv) = videos();
    let reserved = checked(&dir, BOTH, &csv).reserve().unwrap();
    for name in ["a.mp4", "b.mp4"] {
        let path = dir.0.join("batch").join(name);
        reserved
            .session
            .checkpoint(DREAMSTIME, &path, Status::Sent)
            .unwrap();
    }
    drop(reserved);
    let old = records.unfinished().unwrap().remove(0);
    dir.write("batch/c.mp4", &source());
    let other = dir.write("other.csv", CSV.replace("Red", "Tan").as_bytes());
    let plan = checked(&dir, &[DREAMSTIME], &other);
    assert_eq!(plan.previews()[0].send, [2]);
    drop(plan.reserve().unwrap());
    let new = records
        .unfinished()
        .unwrap()
        .into_iter()
        .find(|u| u.id != old.id)
        .unwrap();
    let mut all = records.resume(&new, Mode::All).unwrap();
    check(&mut all, None).unwrap();
    assert_eq!(all.previews()[0].send, [2]);
    assert_eq!(records.load(old.id).unwrap(), old);
}

#[test]
fn a_replacement_between_scan_and_review_never_gets_the_old_row() {
    let (dir, records, csv) = videos();
    let mut plan = review(&dir, BOTH, Mode::All);
    let path = dir.0.join("batch/a.mp4");
    fs::rename(&path, dir.0.join("old")).unwrap();
    fs::write(path, source()).unwrap();
    assert_eq!(
        check(&mut plan, Some(&csv)),
        Err(&MetadataError::SourceChanged { index: 0 })
    );
    assert!(plan.reserve().is_err());
    assert!(!records.dir.exists());
}

#[test]
fn recovering_a_move_checks_the_recipe_without_opening_the_csv() {
    let (dir, records, csv) = videos();
    drop(checked(&dir, &[DREAMSTIME], &csv).reserve().unwrap());
    let old = records.unfinished().unwrap().remove(0);
    let mut next = old.clone();
    next.id += 1;
    next.taking_from.push(old.id);
    fs::remove_file(csv).unwrap();
    let mut broken = next.clone();
    broken.dreamstime_csv.as_mut().unwrap().recipe.sha256[0] ^= 1;
    records.save(&mut broken).unwrap();
    assert_eq!(
        records.unfinished().unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    assert_eq!(records.load(old.id).unwrap(), old);
    records.save(&mut next).unwrap();
    let list = records.unfinished().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, next.id);
    assert_eq!(list[0].files, old.files);
    assert_eq!(list[0].recipe(), old.recipe());
    assert!(list[0].taking_from.is_empty());
}
