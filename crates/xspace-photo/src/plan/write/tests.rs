// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

use std::{
    fs::{self, FileTimes},
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
    time::Duration,
};

use tempfile::TempDir;

use super::*;
use crate::{Error, Size, color, tests::sample};

struct Batch {
    _temp: TempDir,
    src: PathBuf,
    out: PathBuf,
    image: Vec<u8>,
}

impl Batch {
    fn new(names: &[&str]) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let src = root.join("batch");
        let out = root.join("results");
        fs::create_dir(&src).unwrap();
        let image = sample(false, &[(11, b"source metadata")]);
        for name in names {
            fs::write(src.join(name), &image).unwrap();
        }
        Self {
            _temp: temp,
            src,
            out,
            image,
        }
    }

    fn review(&self) -> Plan {
        Plan::review(&self.src, Some(&self.out), Size::Original).unwrap()
    }

    fn unchanged(&self, name: &str) {
        assert_eq!(fs::read(self.src.join(name)).unwrap(), self.image);
    }
}

fn run(plan: &Plan) -> Report {
    plan.write(&AtomicBool::new(false), |_| {})
}

fn only_file(dir: &Path) -> PathBuf {
    let paths = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect::<Vec<_>>();
    assert_eq!(paths.len(), 1);
    paths.into_iter().next().unwrap()
}

fn saved(path: &Path) -> Outcome {
    let data = fs::read(path).unwrap();
    let mut decoder = zune_jpeg::JpegDecoder::new(zune_core::bytestream::ZCursor::new(&data));
    decoder.decode().unwrap();
    assert_eq!(decoder.dimensions(), Some((96, 64)));
    assert_eq!(decoder.icc_profile().unwrap(), color::srgb().unwrap());
    assert!(!data.windows(15).any(|s| s == b"source metadata"));
    Outcome::Saved {
        bytes: data.len() as u64,
    }
}

#[test]
fn writes_only_confirmed_entries_into_new_directories() {
    let mut b = Batch::new(&["a.JpEg", "b.jpg"]);
    b.out = b.out.join("day").join("ready");
    fs::write(b.src.join("c.csv"), b"other").unwrap();
    let plan = b.review();
    fs::write(b.src.join("late.jpg"), &b.image).unwrap();
    let mut events = Vec::new();
    let report = plan.write(&AtomicBool::new(false), |event| events.push(event));
    let a = saved(&b.out.join("a.JpEg"));
    let second = saved(&b.out.join("b.jpg"));
    assert_eq!(report.outcomes, [a, second, Outcome::Skipped]);
    assert_eq!(report.stop, None);
    assert_eq!(
        events,
        [
            Event::Started(0),
            Event::Finished(0, a),
            Event::Started(1),
            Event::Finished(1, second)
        ]
    );
    assert_eq!(fs::read_dir(&b.out).unwrap().count(), 2);
    b.unchanged("a.JpEg");
    b.unchanged("b.jpg");
    b.unchanged("late.jpg");
}

#[test]
fn no_work_means_no_destination() {
    let b = Batch::new(&["photo.jpg"]);
    let plan = b.review();
    let report = plan.write(&AtomicBool::new(true), |_| panic!("started after stop"));
    assert_eq!(report.outcomes, [Outcome::NotStarted]);
    assert_eq!(report.stop, Some(Stop::Requested));
    assert!(!b.out.exists());
    fs::write(b.src.join("photo.jpg"), b"bad").unwrap();
    assert_eq!(run(&b.review()).outcomes, [Outcome::Skipped]);
    assert!(!b.out.exists());
    fs::write(b.src.join("photo.jpg"), &b.image[..b.image.len() - 2]).unwrap();
    assert_eq!(
        run(&b.review()).outcomes,
        [Outcome::Failed(Problem::Image(Error::InvalidJpeg))]
    );
    assert!(!b.out.exists());
}

#[test]
fn a_stop_during_a_write_finishes_only_that_photo_and_a_new_review_picks_up_the_rest() {
    let b = Batch::new(&["a.jpg", "b.jpg"]);
    let stop = AtomicBool::new(false);
    let mut events = Vec::new();
    let report = b.review().write_with(
        &stop,
        |event| events.push(event),
        |file, bytes| {
            let (first, second) = bytes.split_at(bytes.len() / 2);
            file.write_all(first)?;
            let path = only_file(&b.out);
            assert_eq!(path.extension().unwrap(), "part");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(file.metadata()?.permissions().mode() & 0o077, 0);
            }
            stop.store(true, Ordering::Relaxed);
            file.write_all(second)
        },
    );
    let path = b.out.join("a.jpg");
    let first = saved(&path);
    assert_eq!(only_file(&b.out), path);
    assert_eq!(report.stop, Some(Stop::Requested));
    assert_eq!(report.outcomes, [first, Outcome::NotStarted]);
    assert_eq!(events, [Event::Started(0), Event::Finished(0, first)]);
    fs::write(&path, b"already there").unwrap();
    let next = run(&b.review());
    assert_eq!(
        next.outcomes,
        [Outcome::Existing, saved(&b.out.join("b.jpg"))]
    );
    assert_eq!(fs::read(path).unwrap(), b"already there");
    b.unchanged("a.jpg");
    b.unchanged("b.jpg");
}

#[test]
fn bad_or_changed_sources_do_not_stop_the_other_photos() {
    let b = Batch::new(&["a.jpg", "b.jpg", "c.jpg"]);
    fs::write(b.src.join("a.jpg"), &b.image[..b.image.len() - 2]).unwrap();
    let plan = b.review();
    fs::remove_file(b.src.join("b.jpg")).unwrap();
    let report = run(&plan);
    assert_eq!(report.stop, None);
    assert_eq!(
        report.outcomes,
        [
            Outcome::Failed(Problem::Image(Error::InvalidJpeg)),
            Outcome::Failed(Problem::SourceChanged),
            saved(&b.out.join("c.jpg"))
        ]
    );
    assert_eq!(only_file(&b.out), b.out.join("c.jpg"));
}

#[test]
fn changed_header_during_write_is_not_published_even_with_the_same_timestamp() {
    let b = Batch::new(&["a.jpg"]);
    let path = b.src.join("a.jpg");
    let time = path.metadata().unwrap().modified().unwrap();
    let report = b.review().write_with(
        &AtomicBool::new(false),
        |_| {},
        |file, bytes| {
            file.write_all(bytes)?;
            let replacement = sample(false, &[(11, b"edited metadata")]);
            assert_eq!(replacement.len(), b.image.len());
            fs::write(&path, replacement)?;
            File::options()
                .write(true)
                .open(&path)?
                .set_times(FileTimes::new().set_modified(time))?;
            assert_eq!(path.metadata()?.modified()?, time);
            Ok(())
        },
    );
    assert_eq!(report.outcomes, [Outcome::Failed(Problem::SourceChanged)]);
    assert_eq!(fs::read_dir(&b.out).unwrap().count(), 0);
}

#[test]
fn a_new_or_replaced_output_directory_is_never_adopted() {
    let b = Batch::new(&["a.jpg", "b.jpg"]);
    let missing = b.review();
    fs::create_dir(&b.out).unwrap();
    let existing = b.review();
    fs::rename(&b.out, b.out.with_file_name("old")).unwrap();
    fs::create_dir(&b.out).unwrap();
    for plan in [missing, existing] {
        let report = run(&plan);
        assert_eq!(report.stop, Some(Stop::Destination));
        assert_eq!(
            report.outcomes,
            [Outcome::Failed(Problem::OutputChanged), Outcome::NotStarted]
        );
        assert_eq!(fs::read_dir(&b.out).unwrap().count(), 0);
    }
}

#[test]
fn an_output_that_appears_during_encoding_is_skipped_without_replacing_it() {
    let b = Batch::new(&["a.jpg", "b.jpg"]);
    let path = b.out.join("a.jpg");
    let report = b.review().write_with(
        &AtomicBool::new(false),
        |_| {},
        |file, bytes| {
            if !path.exists() {
                fs::hard_link(b.src.join("a.jpg"), &path)?;
            }
            file.write_all(bytes)
        },
    );
    assert_eq!(report.stop, None);
    assert_eq!(
        report.outcomes,
        [Outcome::Existing, saved(&b.out.join("b.jpg"))]
    );
    assert_eq!(fs::read(path).unwrap(), b.image);
    b.unchanged("a.jpg");
    assert_eq!(fs::read_dir(&b.out).unwrap().count(), 2);
}

#[test]
fn two_writers_cannot_both_publish_the_same_name() {
    let b = Batch::new(&["shared.jpg"]);
    fs::create_dir(&b.out).unwrap();
    let plan = b.review();
    let (tx_a, rx_a) = mpsc::channel();
    let (tx_b, rx_b) = mpsc::channel();
    let race = |tx: mpsc::Sender<()>, rx: mpsc::Receiver<()>| {
        plan.write_with(
            &AtomicBool::new(false),
            |_| {},
            |file, bytes| {
                file.write_all(bytes)?;
                tx.send(()).unwrap();
                rx.recv_timeout(Duration::from_secs(10)).unwrap();
                Ok(())
            },
        )
    };
    let reports = thread::scope(|s| {
        let a = s.spawn(|| race(tx_a, rx_b));
        let b = race(tx_b, rx_a);
        [a.join().unwrap(), b]
    });
    let winner = saved(&only_file(&b.out));
    assert_eq!(reports.iter().filter(|r| r.outcomes == [winner]).count(), 1);
    assert_eq!(
        reports
            .iter()
            .filter(|r| r.outcomes == [Outcome::Existing])
            .count(),
        1
    );
    b.unchanged("shared.jpg");
}

#[test]
fn write_errors_stop_the_batch_and_clean_only_the_current_temporary() {
    for kind in [
        ErrorKind::StorageFull,
        ErrorKind::PermissionDenied,
        ErrorKind::Unsupported,
    ] {
        let b = Batch::new(&["a.jpg", "b.jpg"]);
        fs::create_dir(&b.out).unwrap();
        let unrelated = b.out.join(".xspace-old.part");
        fs::write(&unrelated, b"keep").unwrap();
        let report = b.review().write_with(
            &AtomicBool::new(false),
            |_| {},
            |file, bytes| {
                file.write_all(&bytes[..100])?;
                Err(kind.into())
            },
        );
        assert_eq!(
            report.outcomes,
            [Outcome::Failed(Problem::Storage(kind)), Outcome::NotStarted]
        );
        assert_eq!(report.stop, Some(Stop::Destination));
        assert_eq!(only_file(&b.out), unrelated);
        assert_eq!(fs::read(unrelated).unwrap(), b"keep");
        b.unchanged("a.jpg");
        b.unchanged("b.jpg");
    }
}

#[test]
fn short_or_corrupted_writes_do_not_get_a_final_name() {
    for short in [true, false] {
        let b = Batch::new(&["photo.jpg"]);
        let report = b.review().write_with(
            &AtomicBool::new(false),
            |_| {},
            |file, bytes| {
                let mut damaged = bytes.to_vec();
                if short {
                    damaged.pop();
                } else {
                    damaged[100] ^= 1;
                }
                file.write_all(&damaged)
            },
        );
        assert_eq!(report.outcomes, [Outcome::Failed(Problem::Verification)]);
        assert_eq!(report.stop, Some(Stop::Destination));
        assert_eq!(fs::read_dir(&b.out).unwrap().count(), 0);
        b.unchanged("photo.jpg");
    }
}

#[cfg(unix)]
#[test]
fn a_swapped_directory_cannot_redirect_publication_or_cleanup() {
    let b = Batch::new(&["a.jpg", "b.jpg"]);
    let old = b.out.with_file_name("moved");
    let report = b.review().write_with(
        &AtomicBool::new(false),
        |_| {},
        |file, bytes| {
            let temp = only_file(&b.out);
            fs::rename(&b.out, &old)?;
            fs::create_dir(&b.out)?;
            fs::write(temp, b"not ours")?;
            file.write_all(bytes)
        },
    );
    assert_eq!(
        report.outcomes,
        [Outcome::Failed(Problem::OutputChanged), Outcome::NotStarted]
    );
    assert_eq!(report.stop, Some(Stop::Destination));
    assert_eq!(fs::read_dir(old).unwrap().count(), 0);
    assert_eq!(fs::read(only_file(&b.out)).unwrap(), b"not ours");
}

#[cfg(unix)]
#[test]
fn a_substituted_temporary_is_neither_published_nor_deleted() {
    let b = Batch::new(&["a.jpg"]);
    let report = b.review().write_with(
        &AtomicBool::new(false),
        |_| {},
        |file, bytes| {
            file.write_all(bytes)?;
            let temp = only_file(&b.out);
            fs::remove_file(&temp)?;
            fs::hard_link(b.src.join("a.jpg"), temp)
        },
    );
    assert_eq!(report.stop, Some(Stop::Destination));
    assert_eq!(
        report.outcomes,
        [Outcome::Failed(Problem::Cleanup(ErrorKind::InvalidData))]
    );
    let left = only_file(&b.out);
    assert_eq!(left.extension().unwrap(), "part");
    assert_eq!(fs::read(left).unwrap(), b.image);
    b.unchanged("a.jpg");
}

#[cfg(unix)]
#[test]
fn a_dangling_link_that_claims_the_name_is_not_replaced() {
    use std::os::unix::fs::symlink;
    let b = Batch::new(&["one.jpg"]);
    let path = b.out.join("one.jpg");
    let report = b.review().write_with(
        &AtomicBool::new(false),
        |_| {},
        |file, bytes| {
            symlink("missing", &path)?;
            file.write_all(bytes)
        },
    );
    assert_eq!(report.outcomes, [Outcome::Existing]);
    assert_eq!(
        fs::read_link(only_file(&b.out)).unwrap(),
        Path::new("missing")
    );
}

#[test]
fn an_existing_spelling_on_the_destination_volume_keeps_its_contents() {
    let b = Batch::new(&["Café.JPG"]);
    fs::create_dir(&b.out).unwrap();
    let old = b.out.join("cafe\u{301}.jpg");
    fs::write(&old, b"earlier").unwrap();
    let target = b.out.join("Café.JPG");
    let same = target.exists();
    let report = run(&b.review());
    if same {
        assert_eq!(report.outcomes, [Outcome::Existing]);
    } else {
        assert_eq!(report.outcomes, [saved(&target)]);
    }
    assert_eq!(fs::read(old).unwrap(), b"earlier");
    b.unchanged("Café.JPG");
}

#[test]
fn an_existing_result_is_not_recreated_if_removed_after_review() {
    let b = Batch::new(&["a.jpg"]);
    fs::create_dir(&b.out).unwrap();
    let file = b.out.join("a.jpg");
    fs::write(&file, b"old").unwrap();
    let plan = b.review();
    fs::remove_file(&file).unwrap();
    assert_eq!(run(&plan).outcomes, [Outcome::Existing]);
    assert!(!file.exists());
}

#[test]
fn a_moved_source_folder_stops_the_batch() {
    let b = Batch::new(&["a.jpg", "b.jpg"]);
    let plan = b.review();
    let old = b.src.with_file_name("old");
    fs::rename(&b.src, &old).unwrap();
    fs::create_dir(&b.src).unwrap();
    let report = run(&plan);
    assert_eq!(report.stop, Some(Stop::SourceDirectory));
    assert_eq!(
        report.outcomes,
        [Outcome::Failed(Problem::SourceChanged), Outcome::NotStarted]
    );
    assert!(!b.out.exists());
    assert_eq!(fs::read(old.join("a.jpg")).unwrap(), b.image);
}

#[cfg(unix)]
#[test]
fn the_newly_created_folder_stays_bound_for_the_entire_run() {
    let b = Batch::new(&["a.jpg", "b.jpg"]);
    let moved = b.out.with_file_name("moved");
    let report = b.review().write(&AtomicBool::new(false), |event| {
        if matches!(event, Event::Finished(0, Outcome::Saved { .. })) {
            fs::rename(&b.out, &moved).unwrap();
            fs::create_dir(&b.out).unwrap();
        }
    });
    assert_eq!(report.stop, Some(Stop::Destination));
    assert_eq!(
        report.outcomes,
        [saved(&moved.join("a.jpg")), Outcome::NotStarted]
    );
    assert_eq!(fs::read_dir(&b.out).unwrap().count(), 0);
}

#[cfg(unix)]
#[test]
fn a_temporary_with_an_additional_link_is_not_published() {
    let b = Batch::new(&["one.jpg"]);
    let other = b.out.join("another-name");
    let report = b.review().write_with(
        &AtomicBool::new(false),
        |_| {},
        |file, bytes| {
            file.write_all(bytes)?;
            fs::hard_link(only_file(&b.out), &other)
        },
    );
    assert_eq!(report.stop, Some(Stop::Destination));
    assert_eq!(
        report.outcomes,
        [Outcome::Failed(Problem::Storage(ErrorKind::InvalidData))]
    );
    assert_eq!(only_file(&b.out), other);
    b.unchanged("one.jpg");
}

#[test]
fn a_second_run_can_pin_the_folder_while_its_creator_still_holds_it() {
    let b = Batch::new(&["first.jpg", "second.jpg"]);
    let first = Plan::review(&b.src.join("first.jpg"), Some(&b.out), Size::Original).unwrap();
    let report = first.write(&AtomicBool::new(false), |event| {
        if matches!(event, Event::Finished(0, Outcome::Saved { .. })) {
            let second =
                Plan::review(&b.src.join("second.jpg"), Some(&b.out), Size::Original).unwrap();
            assert_eq!(run(&second).outcomes, [saved(&b.out.join("second.jpg"))]);
        }
    });
    assert_eq!(report.outcomes, [saved(&b.out.join("first.jpg"))]);
    assert_eq!(fs::read_dir(&b.out).unwrap().count(), 2);
}

#[test]
fn a_move_after_the_first_commit_keeps_the_success_and_stops_before_the_next_photo() {
    let b = Batch::new(&["a.jpg", "b.jpg"]);
    let old = b.src.with_file_name("old");
    let report = b.review().write(&AtomicBool::new(false), |event| {
        if matches!(event, Event::Finished(0, Outcome::Saved { .. })) {
            fs::rename(&b.src, &old).unwrap();
        }
    });
    assert_eq!(report.stop, Some(Stop::SourceDirectory));
    assert_eq!(
        report.outcomes,
        [saved(&b.out.join("a.jpg")), Outcome::NotStarted]
    );
    assert!(!b.out.join("b.jpg").exists());
}

#[cfg(unix)]
#[test]
fn a_directory_writable_by_other_accounts_cannot_host_staging_names() {
    use std::os::unix::fs::PermissionsExt;
    for nested in [false, true] {
        let mut b = Batch::new(&["first.jpg", "second.jpg"]);
        let shared = b.out.clone();
        fs::create_dir(&shared).unwrap();
        fs::set_permissions(&shared, fs::Permissions::from_mode(0o777)).unwrap();
        if nested {
            b.out.push("results");
        }
        let report = run(&b.review());
        assert_eq!(report.stop, Some(Stop::Destination));
        assert_eq!(
            report.outcomes,
            [
                Outcome::Failed(Problem::Storage(ErrorKind::PermissionDenied)),
                Outcome::NotStarted
            ]
        );
        assert_eq!(fs::read_dir(shared).unwrap().count(), 0);
    }
}

#[cfg(target_os = "macos")]
#[test]
fn inherited_acl_grants_are_not_hidden_by_private_mode_bits() {
    use std::os::unix::fs::PermissionsExt;
    let b = Batch::new(&["a.jpg"]);
    fs::create_dir(&b.out).unwrap();
    fs::set_permissions(&b.out, fs::Permissions::from_mode(0o700)).unwrap();
    let status = std::process::Command::new("chmod")
        .args([
            "+a",
            "everyone allow add_file,delete_child,file_inherit,directory_inherit",
        ])
        .arg(&b.out)
        .status()
        .unwrap();
    assert!(status.success());
    assert_eq!(
        b.out.metadata().unwrap().permissions().mode() & 0o777,
        0o700
    );
    let report = run(&b.review());
    assert_eq!(
        report.outcomes,
        [Outcome::Failed(Problem::Storage(
            ErrorKind::PermissionDenied
        ))]
    );
    assert_eq!(fs::read_dir(&b.out).unwrap().count(), 0);
}

#[cfg(unix)]
#[test]
fn a_competing_result_does_not_hide_a_changed_directory() {
    let b = Batch::new(&["a.jpg", "b.jpg"]);
    fs::create_dir(&b.out).unwrap();
    let plan = b.review();
    let old = b.out.with_file_name("moved");
    let report = plan.write_with(
        &AtomicBool::new(false),
        |event| {
            if event == Event::Finished(0, Outcome::Existing) {
                fs::rename(&b.out, &old).unwrap();
                fs::create_dir(&b.out).unwrap();
            }
        },
        |file, bytes| {
            fs::write(b.out.join("a.jpg"), b"other writer")?;
            file.write_all(bytes)
        },
    );
    assert_eq!(report.stop, Some(Stop::Destination));
    assert_eq!(report.outcomes, [Outcome::Existing, Outcome::NotStarted]);
    assert_eq!(fs::read(only_file(&old)).unwrap(), b"other writer");
    assert_eq!(fs::read_dir(&b.out).unwrap().count(), 0);
}

#[test]
fn the_large_result_warning_uses_decimal_megabytes() {
    assert!(!Outcome::Saved { bytes: 45_000_000 }.over_45_mb());
    assert!(Outcome::Saved { bytes: 45_000_001 }.over_45_mb());
    assert!(!Outcome::Existing.over_45_mb());
}
