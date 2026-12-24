// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

use std::{
    process::{Command, Output, Stdio},
    sync::{Arc, PoisonError, RwLock},
    time::Duration,
};

use super::*;
use crate::{
    agency::find,
    check::tests::{target, trust},
    scan::tests::TempDir,
    schedule::{Event, Failure, Held, Options, Outcome, Running, Stop},
    testing::{SftpBehavior, SftpServer},
};

const HELD: Held = Held {
    cause: "timeout",
    found: "absent",
};

fn source(path: PathBuf) -> Source {
    Source {
        path,
        subfolders: false,
    }
}

pub(super) fn review(dir: &TempDir, ids: &[&str], mode: Mode) -> Plan {
    Plan::new(
        Some(&dir.0),
        &[source(dir.0.join("batch"))],
        &[ids.iter().map(|id| find(id).unwrap()).collect()],
        mode,
    )
    .unwrap()
}

pub(super) fn batch() -> (TempDir, Records) {
    let mut dir = TempDir::new();
    dir.0 = dir.0.canonicalize().unwrap();
    dir.write("batch/a.mp4", b"aaaa");
    dir.write("batch/b.mp4", b"bb");
    let records = Records::new(&dir.0);
    (dir, records)
}

fn create(dir: &TempDir, records: &Records) -> Upload {
    drop(review(dir, &["adobe"], Mode::Remaining).reserve().unwrap());
    records.unfinished().unwrap().remove(0)
}

fn save(records: &Records, upload: &mut Upload) {
    let _lock = records.lock_upload(upload.id).unwrap();
    records.save(upload).unwrap();
}

/// Read by every lock attempt and written while a child process runs: see
/// `Records::lock`.
pub(super) static CHILDREN: RwLock<()> = RwLock::new(());

fn run_alone(command: &mut Command) -> Output {
    let _alone = CHILDREN.write().unwrap_or_else(PoisonError::into_inner);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
        .wait_with_output()
        .unwrap()
}

#[test]
fn only_reserving_writes_a_record_and_it_is_private() {
    let (dir, records) = batch();
    let plan = review(&dir, &["adobe", "dreamstime"], Mode::Remaining);
    assert!(!records.dir.exists());
    drop(plan.reserve().unwrap());
    let upload = records.unfinished().unwrap().remove(0);
    assert_eq!(upload.files.len(), 2);
    for entries in upload.files.values() {
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].path, dir.0.join("batch/a.mp4"));
        assert_eq!(entries[0].size, 4);
        assert_eq!(entries[1].status, Status::Pending);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(records.path(upload.id)), 0o600);
        assert_eq!(mode(records.dir.clone()), 0o700);
    }
}

#[test]
fn resume_uses_new_sizes_but_only_the_original_files_and_agencies() {
    let (dir, records) = batch();
    dir.write("extra/a.mp4", b"other");
    let sources = [source(dir.0.join("batch")), source(dir.0.join("extra"))];
    let targets = [
        vec![find("adobe").unwrap()],
        vec![find("dreamstime").unwrap()],
    ];
    drop(
        Plan::new(Some(&dir.0), &sources, &targets, Mode::Remaining)
            .unwrap()
            .reserve()
            .unwrap(),
    );
    let mut old = records.unfinished().unwrap().remove(0);
    let files = old.files.get_mut("adobe").unwrap();
    files[0].status = Status::Sent;
    files[1].status = Status::Failed("network".into());
    save(&records, &mut old);
    dir.write("batch/b.mp4", b"changed");
    dir.write("batch/B.mp4.new", b"new");
    dir.write("batch/c.mp4", b"unrelated");
    let rest = records.resume(&old, Mode::Remaining).unwrap();
    let sent = &rest.previews()[0].send;
    assert_eq!(sent.len(), 1);
    assert_eq!(rest.scan().files[sent[0]].path, dir.0.join("batch/b.mp4"));
    assert_eq!(rest.previews()[0].bytes, 7);
    assert_eq!(rest.previews()[1].bytes, 5);
    assert!(rest.previews()[0].refused.is_empty());
    let all = records.resume(&old, Mode::All).unwrap();
    assert_eq!(all.previews()[0].bytes, 11);
    assert_eq!(
        review(&dir, &["adobe"], Mode::Remaining).previews()[0].bytes,
        16
    );
    assert_eq!(review(&dir, &["adobe"], Mode::All).previews()[0].bytes, 20);
    drop(rest.reserve().unwrap());
    assert_eq!(records.unfinished().unwrap()[0].files["adobe"][1].size, 7);
}

#[test]
fn rescan_rechecks_rules_and_subfolders_before_retrying() {
    let (dir, records) = batch();
    let child = dir.write("batch/sub/clip.mp4", b"clip");
    let sources = [Source {
        path: dir.0.join("batch"),
        subfolders: true,
    }];
    let targets = [vec![find("adobe").unwrap()]];
    drop(
        Plan::new(Some(&dir.0), &sources, &targets, Mode::Remaining)
            .unwrap()
            .reserve()
            .unwrap(),
    );
    let upload = records.unfinished().unwrap().remove(0);
    fs::write(&child, []).unwrap();
    let plan = records.resume(&upload, Mode::Remaining).unwrap();
    assert_eq!(plan.previews()[0].send.len(), 2);
    assert_eq!(plan.previews()[0].refused.len(), 1);
    fs::write(child, b"valid").unwrap();
    assert_eq!(
        records.resume(&upload, Mode::Remaining).unwrap().previews()[0]
            .send
            .len(),
        3
    );
}

#[test]
fn missing_files_can_return_or_be_forgotten_without_deleting_sources() {
    let (dir, records) = batch();
    let old = create(&dir, &records);
    let path = &old.files["adobe"][0].path;
    fs::remove_file(path).unwrap();
    let missing = records.inspect(&old).unwrap();
    assert_eq!(missing.missing(), 1);
    assert_eq!(
        records.unfinished().unwrap(),
        std::slice::from_ref(&missing)
    );
    assert!(records.discard(&old).is_err());
    fs::write(path, b"back").unwrap();
    assert!(records.discard_missing(&missing).is_err());
    let returned = records.inspect(&missing).unwrap();
    assert_eq!(returned.missing(), 0);
    fs::remove_file(path).unwrap();
    let plan = records.resume(&returned, Mode::Remaining).unwrap();
    assert_eq!(plan.notes(find("adobe").unwrap()).missing, 1);
    records.discard_missing(plan.original().unwrap()).unwrap();
    let last = records.unfinished().unwrap().remove(0);
    assert_eq!(last.files["adobe"].len(), 1);
    records.discard(&last).unwrap();
    assert_eq!(fs::read(&last.files["adobe"][0].path).unwrap(), b"bb");
    assert!(records.unfinished().unwrap().is_empty());
}

#[test]
fn completion_is_a_reminder_for_thirty_days_not_a_block() {
    let (dir, records) = batch();
    let mut old = create(&dir, &records);
    old.created = now_ms() - 2 * RETENTION_MS;
    save(&records, &mut old);
    assert_eq!(records.unfinished().unwrap().len(), 1);
    let sent = now_ms();
    for entry in old.files.values_mut().flatten() {
        entry.status = Status::Sent;
        entry.sent_ms = Some(sent);
    }
    save(&records, &mut old);
    assert!(records.unfinished().unwrap().is_empty());
    let plan = review(&dir, &["adobe", "dreamstime"], Mode::Remaining);
    assert_eq!(plan.notes(find("adobe").unwrap()).recent_ms, Some(sent));
    assert_eq!(plan.notes(find("dreamstime").unwrap()).recent_ms, None);
    assert_eq!(plan.previews()[0].send.len(), 2);
    old.completed = Some(now_ms() - RETENTION_MS);
    save(&records, &mut old);
    assert!(records.all().unwrap().is_empty());
    assert!(!records.path(old.id).exists());
}

#[test]
fn unsafe_outcomes_are_never_automatic_retries_or_takeovers() {
    let (dir, records) = batch();
    let mut old = create(&dir, &records);
    let files = old.files.get_mut("adobe").unwrap();
    files[0].status = Status::from(&Outcome::Failed(Failure::Unconfirmed(HELD)));
    files[1].status = Status::from(&Outcome::Failed(Failure::Cleanup(HELD, None)));
    save(&records, &mut old);
    for mode in [Mode::Remaining, Mode::All] {
        for plan in [
            records.resume(&old, mode).unwrap(),
            review(&dir, &["adobe"], mode),
        ] {
            let notes = plan.notes(find("adobe").unwrap());
            assert_eq!((notes.unconfirmed, notes.cleanup), (1, 1));
            assert!(plan.previews()[0].send.is_empty());
            assert_eq!(plan.previews()[0].bytes, 0);
            assert!(plan.reserve().is_err());
        }
    }
    fs::remove_file(&old.files["adobe"][0].path).unwrap();
    assert_eq!(records.inspect(&old).unwrap(), old);
    assert_eq!(
        Status::from(&Outcome::Failed(Failure::Exists)),
        Status::Failed("exists".into())
    );
}

#[test]
fn a_held_file_is_settled_alone_as_arrived_or_to_send_again() {
    let (dir, records) = batch();
    let mut old = create(&dir, &records);
    let files = old.files.get_mut("adobe").unwrap();
    files[0].status = Status::Unconfirmed;
    files[1].status = Status::Cleanup;
    save(&records, &mut old);
    let [a, b] = &old.files["adobe"][..] else {
        unreachable!()
    };
    let next = records.settle(&old, "adobe", &b.path, false).unwrap();
    assert_eq!(next.files["adobe"][0], *a);
    assert_eq!(next.files["adobe"][1].status, Status::Pending);
    let plan = records.resume(&next, Mode::Remaining).unwrap();
    assert_eq!(plan.previews()[0].send, [1]);
    assert_eq!(plan.notes(find("adobe").unwrap()).unconfirmed, 1);

    let last = records.settle(&next, "adobe", &a.path, true).unwrap();
    assert_eq!(last.files["adobe"][0].status, Status::Sent);
    assert_eq!(last.files["adobe"][0].sent_ms, Some(old.created));
    assert!(last.completed.is_none());
}

#[test]
fn only_a_held_file_in_the_current_record_can_be_settled() {
    let (dir, records) = batch();
    let mut old = create(&dir, &records);
    old.files.get_mut("adobe").unwrap()[0].status = Status::Unconfirmed;
    save(&records, &mut old);
    let [a, b] = &old.files["adobe"][..] else {
        unreachable!()
    };
    assert!(records.settle(&old, "adobe", &b.path, true).is_err());
    assert!(!Status::Failed("timeout".into()).unsettled());
    assert!(records.settle(&old, "dreamstime", &a.path, true).is_err());
    let lock = records.lock_upload(old.id).unwrap();
    assert!(records.settle(&old, "adobe", &a.path, true).is_err());
    drop(lock);
    let next = records.settle(&old, "adobe", &a.path, false).unwrap();
    assert!(records.settle(&old, "adobe", &a.path, true).is_err());
    assert_eq!(records.unfinished().unwrap(), [next]);
}

#[test]
fn settling_the_last_file_finishes_the_upload() {
    let (dir, records) = batch();
    let mut old = create(&dir, &records);
    let files = old.files.get_mut("adobe").unwrap();
    files[0].status = Status::Sent;
    files[1].status = Status::Unconfirmed;
    old.created -= 86_400_000;
    save(&records, &mut old);
    let path = &old.files["adobe"][1].path;
    let done = records.settle(&old, "adobe", path, true).unwrap();
    assert!(done.finished());
    assert!(records.unfinished().unwrap().is_empty());
    let plan = review(&dir, &["adobe"], Mode::Remaining);
    assert_eq!(
        plan.notes(find("adobe").unwrap()).recent_ms,
        Some(old.created)
    );
}

#[test]
fn ownership_moves_only_for_the_same_path_and_agency_on_confirmation() {
    let (dir, records) = batch();
    drop(
        review(&dir, &["adobe", "dreamstime"], Mode::Remaining)
            .reserve()
            .unwrap(),
    );
    let mut old = records.unfinished().unwrap().remove(0);
    old.files.get_mut("adobe").unwrap()[0].status = Status::Sent;
    save(&records, &mut old);
    let plan = review(&dir, &["adobe"], Mode::Remaining);
    assert_eq!(plan.previews()[0].send, [1]);
    assert_eq!(records.unfinished().unwrap(), std::slice::from_ref(&old));
    drop(plan.reserve().unwrap());
    let uploads = records.unfinished().unwrap();
    assert_eq!(uploads.len(), 2);
    let prior = uploads.iter().find(|u| u.id == old.id).unwrap();
    assert_eq!(prior.files["dreamstime"].len(), 2);
    assert_eq!(prior.files["adobe"].len(), 1);
    assert_eq!(prior.files["adobe"][0].status, Status::Sent);
    assert!(records.resume(prior, Mode::All).unwrap().previews()[0].send == [0]);
    let next = uploads.iter().find(|u| u.id != old.id).unwrap();
    assert_eq!(
        records.resume(next, Mode::Remaining).unwrap().previews()[0].send,
        [1]
    );
    assert_eq!(next.files["adobe"].len(), 2);
}

#[test]
fn a_parent_component_cannot_bypass_a_retry_hold() {
    let (dir, records) = batch();
    let mut old = create(&dir, &records);
    old.files.get_mut("adobe").unwrap()[0].status = Status::Cleanup;
    save(&records, &mut old);
    let alias = source(dir.0.join("batch/../batch"));
    let plan = Plan::new(
        Some(&dir.0),
        &[alias],
        &[vec![find("adobe").unwrap()]],
        Mode::All,
    )
    .unwrap();
    assert_eq!(plan.previews()[0].bytes, 2);
    drop(plan.reserve().unwrap());
    let uploads = records.unfinished().unwrap();
    let prior = uploads.iter().find(|u| u.id == old.id).unwrap();
    assert_eq!(prior.files["adobe"].len(), 1);
    assert_eq!(prior.files["adobe"][0].status, Status::Cleanup);
}

#[cfg(unix)]
#[test]
fn a_link_selected_as_a_source_is_not_resolved_into_an_upload() {
    let (dir, _) = batch();
    let link = dir.0.join("link");
    std::os::unix::fs::symlink(dir.0.join("batch"), &link).unwrap();
    let plan = Plan::new(
        Some(&dir.0),
        &[source(link)],
        &[vec![find("adobe").unwrap()]],
        Mode::Remaining,
    )
    .unwrap();
    assert!(plan.scan().files.is_empty());
}

#[test]
fn a_directory_cannot_stand_in_for_a_missing_file() {
    let (dir, records) = batch();
    let old = create(&dir, &records);
    let path = &old.files["adobe"][0].path;
    fs::remove_file(path).unwrap();
    fs::create_dir(path).unwrap();
    let updated = records.inspect(&old).unwrap();
    assert_eq!(updated.missing(), 1);
    records.discard_missing(&updated).unwrap();
    assert!(path.is_dir());
    assert_eq!(records.unfinished().unwrap()[0].files["adobe"].len(), 1);
}

#[test]
fn reminders_date_the_send_not_the_discard_of_missing_files() {
    let (dir, records) = batch();
    let mut old = create(&dir, &records);
    let sent_at = now_ms() - 7 * 86_400_000;
    let entries = old.files.get_mut("adobe").unwrap();
    entries[0].status = Status::Sent;
    fs::remove_file(&entries[1].path).unwrap();
    entries[1].status = Status::Missing;
    entries[0].sent_ms = Some(sent_at);
    save(&records, &mut old);
    records.discard_missing(&old).unwrap();
    let plan = review(&dir, &["adobe"], Mode::Remaining);
    assert_eq!(plan.notes(find("adobe").unwrap()).recent_ms, Some(sent_at));
    assert!(records.all().unwrap()[0].completed.unwrap() > sent_at);
}

#[test]
fn a_preview_neither_replays_a_move_nor_expires_a_record() {
    let (dir, records) = batch();
    let old = create(&dir, &records);
    let mut expired = old.clone();
    expired.id += 1;
    for e in expired.files.values_mut().flatten() {
        e.status = Status::Sent;
    }
    expired.completed = Some(now_ms() - RETENTION_MS);
    save(&records, &mut expired);
    let mut next = old.clone();
    next.id += 2;
    next.taking_from.push(old.id);
    save(&records, &mut next);
    let plan = review(&dir, &["adobe"], Mode::Remaining);
    assert_eq!(plan.notes(find("adobe").unwrap()).recent_ms, None);
    for untouched in [old, next, expired] {
        assert_eq!(records.load(untouched.id).unwrap(), untouched);
    }
    assert_eq!(records.unfinished().unwrap().len(), 1);
}

#[test]
fn recovery_finishes_an_interrupted_move_before_listing() {
    let (dir, records) = batch();
    let old = create(&dir, &records);
    let mut next = old.clone();
    next.id += 1;
    next.taking_from.push(old.id);
    save(&records, &mut next);
    let list = records.unfinished().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, next.id);
    assert!(list[0].taking_from.is_empty());
    assert!(!records.path(old.id).exists());
    assert_eq!(records.unfinished().unwrap(), list);
}

#[test]
fn stale_previews_cannot_claim_a_file_that_has_since_been_sent() {
    let (dir, records) = batch();
    let stale = review(&dir, &["adobe"], Mode::Remaining);
    let mut upload = create(&dir, &records);
    for entry in upload.files.values_mut().flatten() {
        entry.status = Status::Sent;
    }
    save(&records, &mut upload);
    assert_eq!(
        stale.reserve().err().unwrap().kind(),
        io::ErrorKind::WouldBlock
    );
    assert!(records.unfinished().unwrap().is_empty());
}

#[test]
fn a_corrupt_record_does_not_mean_nothing_has_been_sent() {
    let (dir, records) = batch();
    let stale = review(&dir, &["adobe"], Mode::Remaining);
    let upload = create(&dir, &records);
    fs::write(records.path(upload.id), b"{").unwrap();
    assert_eq!(
        records.unfinished().unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    assert!(stale.reserve().is_err());
    assert!(records.discard(&upload).is_err());
    assert_eq!(fs::read(records.path(upload.id)).unwrap(), b"{");
}

#[test]
fn choices_remember_folders_not_files_and_keep_other_folders() {
    let (dir, records) = batch();
    let extra = dir.write("extra/f.mp4", b"x");
    let targets = [
        vec![find("adobe").unwrap()],
        vec![find("dreamstime").unwrap()],
    ];
    records
        .remember(&[source(dir.0.join("batch")), source(extra)], &targets)
        .unwrap();
    records
        .remember(&[source(dir.0.join("extra"))], &targets[1..])
        .unwrap();
    let choices = records.choices().unwrap();
    assert_eq!(choices.len(), 2);
    assert_eq!(choices[&dir.0.join("batch")], ["adobe"]);
    assert_eq!(choices[&dir.0.join("extra")], ["dreamstime"]);
}

#[test]
fn another_process_cannot_reserve_the_same_upload_or_agency() {
    const CHILD: &str = "XSPACE_TEST_LOCK_DIR";
    if let Some(dir) = std::env::var_os(CHILD) {
        let records = Records::new(Path::new(&dir));
        let upload = records.unfinished().unwrap().remove(0);
        assert_eq!(
            records.current(&upload).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        assert_eq!(
            records
                .lock_agency(find("adobe").unwrap())
                .unwrap_err()
                .kind(),
            io::ErrorKind::WouldBlock
        );
        assert!(records.lock_agency(find("dreamstime").unwrap()).is_ok());
        return;
    }
    let (dir, records) = batch();
    let held = review(&dir, &["adobe"], Mode::Remaining).reserve().unwrap();
    let child = run_alone(
        Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "record::tests::another_process_cannot_reserve_the_same_upload_or_agency",
            ])
            .env(CHILD, &dir.0),
    );
    assert!(child.status.success(), "{child:?}");
    assert!(String::from_utf8_lossy(&child.stdout).contains("1 passed"));
    let plan = review(&dir, &["adobe", "dreamstime"], Mode::Remaining);
    assert!(plan.notes(find("adobe").unwrap()).busy);
    assert!(plan.previews()[0].send.is_empty());
    let other = plan.reserve().unwrap();
    assert_eq!(records.unfinished().unwrap().len(), 2);
    drop((held, other));
    assert!(records.lock_agency(find("adobe").unwrap()).is_ok());
}

#[cfg(unix)]
#[test]
fn a_starting_child_process_cannot_keep_a_released_lock() {
    use std::{
        io::{Read, Write},
        os::unix::process::CommandExt,
    };
    let (dir, _) = batch();
    let held = review(&dir, &["adobe"], Mode::Remaining).reserve().unwrap();
    let (mut forked, writer) = std::io::pipe().unwrap();
    let runner = std::thread::spawn(move || {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args(["--exact", "none"]);
        // SAFETY: after fork the child only writes one byte and sleeps, both
        // plain system calls. The sleep keeps our descriptors open in it.
        unsafe {
            command.pre_exec(move || {
                (&writer).write_all(b"x")?;
                std::thread::sleep(Duration::from_millis(300));
                Ok(())
            });
        }
        run_alone(&mut command)
    });
    forked.read_exact(&mut [0]).unwrap();
    drop(held);
    drop(review(&dir, &["adobe"], Mode::Remaining).reserve().unwrap());
    assert!(runner.join().unwrap().status.success());
}

fn run(dir: &TempDir, server: &SftpServer) -> Running {
    let plan = review(dir, &["adobe"], Mode::Remaining);
    let target = target(find("adobe").unwrap().protocol, server.port);
    plan.reserve()
        .unwrap()
        .start(
            Arc::new(trust(dir, None)),
            BTreeMap::from([("adobe", target)]),
            Options {
                connections: 1,
                ..Options::default()
            },
        )
        .unwrap()
}

async fn finish(run: &Running) -> Vec<Event> {
    tokio::time::timeout(Duration::from_secs(12), async {
        let mut events = Vec::new();
        loop {
            match run.events.try_recv() {
                Ok(Event::Finished) => return events,
                Ok(event) => events.push(event),
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    tokio::time::sleep(Duration::from_millis(5)).await
                }
                Err(_) => panic!("no Finished"),
            }
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn finished_means_the_results_are_on_disk_and_locks_released() {
    for refuse_open in [true, false] {
        let (dir, records) = batch();
        let server = SftpServer::start(SftpBehavior {
            refuse_open,
            ..Default::default()
        })
        .await;
        let running = run(&dir, &server);
        finish(&running).await;
        let upload = records.all().unwrap().remove(0);
        let expected = if refuse_open {
            Status::Failed("refused".into())
        } else {
            Status::Sent
        };
        assert!(upload.files["adobe"].iter().all(|e| e.status == expected));
        assert_eq!(upload.completed.is_some(), !refuse_open);
        assert!(records.lock_upload(upload.id).is_ok());
        assert!(records.lock_agency(find("adobe").unwrap()).is_ok());
    }
}

#[tokio::test]
async fn a_failed_checkpoint_stops_before_the_first_remote_write() {
    let (dir, records) = batch();
    let server = SftpServer::start(SftpBehavior::default()).await;
    let reserved = review(&dir, &["adobe"], Mode::Remaining).reserve().unwrap();
    let path = records.path(records.unfinished().unwrap()[0].id);
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    let target = target(find("adobe").unwrap().protocol, server.port);
    let running = reserved
        .start(
            Arc::new(trust(&dir, None)),
            BTreeMap::from([("adobe", target)]),
            Options {
                connections: 1,
                ..Options::default()
            },
        )
        .unwrap();
    let events = finish(&running).await;
    assert!(events.iter().any(|e| matches!(e, Event::RecordError(_))));
    assert!(!events.iter().any(|e| matches!(e, Event::File { .. })));
    assert!(server.state().requests.is_empty());
    assert!(path.is_dir());
}

#[tokio::test]
async fn cleanup_keeps_both_locks_even_without_a_receiver() {
    for dropped in [false, true] {
        let (dir, records) = batch();
        dir.write("batch/a.mp4", &vec![1; 1 << 20]);
        let server = SftpServer::start(SftpBehavior {
            stall_after: Some(1),
            ..Default::default()
        })
        .await;
        let mut running = Some(run(&dir, &server));
        assert!(
            server
                .saw(|s| s.files.get("a.mp4").is_some_and(|f| !f.is_empty()))
                .await
        );
        let active = records.unfinished().unwrap().remove(0);
        assert_eq!(active.files["adobe"][0].status, Status::Unconfirmed);
        if dropped {
            drop(running.take());
        } else {
            running.as_ref().unwrap().stop(Stop::Now);
        }
        assert!(server.saw(|s| s.logins == 2).await);
        assert!(records.lock_upload(active.id).is_err());
        assert!(records.lock_agency(find("adobe").unwrap()).is_err());
        assert!(records.discard(&active).is_err());
        if let Some(running) = running {
            finish(&running).await;
        }
        tokio::time::timeout(Duration::from_secs(8), async {
            while records.lock_upload(active.id).is_err() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert!(server.state().files.is_empty());
        assert!(
            records.unfinished().unwrap()[0].files["adobe"]
                .iter()
                .all(|e| e.status == Status::Pending)
        );
    }
}
