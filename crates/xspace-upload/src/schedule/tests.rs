// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

mod dreamstime;

use std::fs;

use tokio::time::{advance, timeout};

use super::*;
use crate::{
    agency::find,
    check::tests::{ftps_server, target, trust},
    scan::{Source, scan, tests::TempDir},
    testing::{Behavior, Ca, SftpBehavior, SftpServer},
};

struct Batch {
    dir: TempDir,
    files: Arc<[File]>,
}

impl Batch {
    fn new(entries: &[(&str, usize)]) -> Self {
        let dir = TempDir::new();
        let sources: Vec<_> = entries
            .iter()
            .enumerate()
            .map(|(i, &(name, len))| Source {
                path: dir.write(name, &vec![i as u8 + 1; len]),
                subfolders: false,
            })
            .collect();
        Self {
            dir,
            files: scan(&sources).files.into(),
        }
    }

    fn dest(&self, id: &str, port: u16) -> Destination {
        let agency = find(id).unwrap();
        let targets = vec![vec![agency]; self.files.len()];
        let preview = preview::preview(&self.files, &targets).pop().unwrap();
        Destination {
            preview,
            target: target(agency.protocol, port),
        }
    }

    fn run(&self, ca: Option<&Ca>, destinations: Vec<Destination>, options: Options) -> Running {
        start(
            Arc::new(trust(&self.dir, ca)),
            self.files.clone(),
            destinations,
            options,
        )
        .unwrap()
    }

    fn ftp(&self, ca: &Ca, port: u16) -> Running {
        self.run(Some(ca), vec![self.dest("dreamstime", port)], serial())
    }

    fn ssh(&self, port: u16, options: Options) -> Running {
        self.run(None, vec![self.dest("adobe", port)], options)
    }
}

#[test]
fn connections_outside_one_to_the_most_are_refused() {
    let batch = Batch::new(&[("one.mp4", 3)]);
    for connections in [0, MAX_CONNECTIONS + 1] {
        let started = start(
            Arc::new(trust(&batch.dir, None)),
            batch.files.clone(),
            vec![batch.dest("adobe", 1)],
            Options {
                connections,
                ..Options::default()
            },
        );
        assert_eq!(
            started.err().map(|e| e.kind()),
            Some(io::ErrorKind::InvalidInput),
            "{connections}"
        );
    }
}

fn serial() -> Options {
    Options {
        connections: 1,
        ..Options::default()
    }
}

#[tokio::test]
async fn the_most_connections_are_allowed() {
    let batch = Batch::new(&[("one.mp4", 3)]);
    let server = SftpServer::start(SftpBehavior::default()).await;
    let options = Options {
        connections: MAX_CONNECTIONS,
        ..Options::default()
    };
    let events = finish(&batch.ssh(server.port, options)).await;
    assert_eq!(results(&events), [("adobe", 0, 1, "sent")]);
}

async fn until(run: &Running, done: impl Fn(&Event) -> bool) -> Vec<Event> {
    until_within(run, Duration::from_secs(30), done).await
}

async fn until_within(run: &Running, limit: Duration, done: impl Fn(&Event) -> bool) -> Vec<Event> {
    let mut events = vec![];
    let wait = async {
        loop {
            match run.events.try_recv() {
                Ok(event) => {
                    let end = done(&event);
                    events.push(event);
                    if end {
                        return;
                    }
                }
                Err(mpsc::TryRecvError::Empty) => sleep(Duration::from_millis(5)).await,
                Err(mpsc::TryRecvError::Disconnected) => panic!("upload ended early: {events:?}"),
            }
        }
    };
    if timeout(limit, wait).await.is_err() {
        panic!("timed out: {events:?}");
    }
    events
}

async fn finish(run: &Running) -> Vec<Event> {
    until(run, |e| matches!(e, Event::Finished)).await
}

fn results(events: &[Event]) -> Vec<(&'static str, usize, u8, &'static str)> {
    events
        .iter()
        .filter_map(|event| {
            let Event::File {
                agency,
                index,
                attempt,
                state: State::Done { outcome, .. },
            } = event
            else {
                return None;
            };
            let reason = match outcome {
                Outcome::Sent { by_size: true, .. } => "verified",
                Outcome::Sent { .. } => "sent",
                Outcome::Failed(error) => error.reason(),
                Outcome::Stopped => "stopped",
            };
            Some((*agency, *index, *attempt, reason))
        })
        .collect()
}

/// The cause and what was found, for each held file.
fn held(events: &[Event]) -> Vec<(&'static str, &'static str)> {
    events
        .iter()
        .filter_map(|event| match event {
            Event::File {
                state:
                    State::Done {
                        outcome: Outcome::Failed(error),
                        ..
                    },
                ..
            } => error.held().map(|h| (h.cause, h.found)),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn largest_first_then_by_name_over_one_connection() {
    let batch = Batch::new(&[("z.mp4", 5), ("a.mov", 5), ("c.mp4", 9), ("x.txt", 15)]);
    let (ca, server) = ftps_server(Behavior::default()).await;
    let events = finish(&batch.ftp(&ca, server.port)).await;
    assert_eq!(
        results(&events),
        [
            ("dreamstime", 2, 1, "sent"),
            ("dreamstime", 1, 1, "sent"),
            ("dreamstime", 0, 1, "sent")
        ]
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::Connected { tls: Some(_), .. }))
    );
    assert!(events.iter().any(|e| matches!(
        e,
        Event::File {
            state: State::Done {
                outcome: Outcome::Sent {
                    resumed: Some(true),
                    ..
                },
                ..
            },
            ..
        }
    )));
    let state = server.state();
    assert_eq!(
        state.whole,
        ["/video/c.mp4", "/video/a.mov", "/video/z.mp4"]
    );
    assert_eq!(state.files["/video/c.mp4"], [3; 9]);
    assert_eq!(state.commands.iter().filter(|s| *s == "PASS").count(), 1);
}

#[tokio::test]
async fn four_slots_per_agency_and_only_the_chosen_files() {
    let batch = Batch::new(&[
        ("a.mp4", 1),
        ("b.mp4", 1),
        ("c.mp4", 1),
        ("d.mp4", 1),
        ("e.mp4", 1),
        ("f.mp4", 1),
    ]);
    let (ca, ftp) = ftps_server(Behavior {
        stall: true,
        ..Behavior::default()
    })
    .await;
    let ssh = SftpServer::start(SftpBehavior {
        stall_after: Some(1),
        ..SftpBehavior::default()
    })
    .await;
    let mut ds = batch.dest("dreamstime", ftp.port);
    ds.preview.send.remove(0);
    let mut adobe = batch.dest("adobe", ssh.port);
    adobe.preview.send.pop();
    let run = batch.run(Some(&ca), vec![ds, adobe], Options::default());
    timeout(Duration::from_secs(8), async {
        // OPEN creates an empty file. Wait for the writes, not just OPEN:
        // a stop in between would correctly remove the empty partials.
        while ftp.state().data_handshakes < 4
            || ssh.state().files.values().filter(|f| !f.is_empty()).count() < 4
        {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(!ftp.state().commands.iter().any(|s| s.ends_with("/a.mp4")));
    assert!(!ssh.state().files.contains_key("f.mp4"));
    run.stop(Stop::Now);
    let events = finish(&run).await;
    assert_eq!(results(&events).len(), 8);
    assert_eq!(ftp.state().data_handshakes, 4);
    let files = ssh.state().files.len();
    assert_eq!(files, 4);
}

#[tokio::test]
async fn a_bad_login_blocks_only_its_agency_and_is_not_retried() {
    let batch = Batch::new(&[("a.mp4", 6), ("b.mp4", 6)]);
    let (ca, ftp) = ftps_server(Behavior::default()).await;
    let ssh = SftpServer::start(SftpBehavior::default()).await;
    let mut adobe = batch.dest("adobe", ssh.port);
    adobe.target.password = "wrong".into();
    let mut ss = batch.dest("shutterstock", ftp.port);
    ss.preview.send = vec![1];
    let events = finish(&batch.run(Some(&ca), vec![adobe, ss], Options::default())).await;
    assert_eq!(results(&events), [("shutterstock", 1, 1, "sent")]);
    assert_eq!(ftp.state().whole, ["b.mp4"]);
    assert!(events.iter().any(|e| matches!(
        e,
        Event::Learned {
            agency: "adobe",
            ..
        }
    )));
    assert!(events.iter().any(
        |e| matches!(e, Event::Blocked { agency: "adobe", error } if error.reason() == "login")
    ));
    assert_eq!(ssh.state().logins, 1);
    assert!(ssh.state().requests.is_empty());
}

#[test]
fn refuse_two_writers_or_a_mismatched_preview() {
    let batch = Batch::new(&[("one/a.mp4", 1), ("two/A.mp4", 2)]);
    let dest = || batch.dest("adobe", 22);
    let ok = |ds: Vec<Destination>| valid(&batch.files, &ds, false);
    assert!(ok(vec![dest()]));
    assert!(!ok(vec![dest(), dest()]));
    assert!(Reservation::take(&[dest(), batch.dest("vecteezy", 22)]).is_err());
    let mut duplicate = dest();
    duplicate.preview.send.push(1);
    assert!(!ok(vec![duplicate]));
    let mut missing = dest();
    missing.preview.send.push(2);
    assert!(!ok(vec![missing]));
    let mut mismatch = dest();
    mismatch.target.protocol = crate::agency::Protocol::Ftps;
    assert!(!ok(vec![mismatch]));
    let mut files = batch.files.to_vec();
    files[0].name = Some("../a.mp4".into());
    assert!(!valid(&files, &[dest()], false));
}

#[tokio::test]
async fn a_changed_or_missing_source_never_opens_a_remote_file() {
    let batch = Batch::new(&[("short.mp4", 2), ("gone.mp4", 1)]);
    batch.dir.write("short.mp4", b"x");
    fs::remove_file(&batch.files[1].path).unwrap();
    let server = SftpServer::start(SftpBehavior::default()).await;
    let events = finish(&batch.ssh(server.port, serial())).await;
    assert_eq!(
        results(&events),
        [("adobe", 0, 1, "changed"), ("adobe", 1, 1, "source")]
    );
    assert!(server.state().requests.is_empty());
}

#[tokio::test]
async fn a_link_substituted_after_the_preview_is_not_followed() {
    let batch = Batch::new(&[("a.mp4", 3)]);
    let path = &batch.files[0].path;
    let original = batch.dir.0.join("original");
    fs::rename(path, &original).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(original, path).unwrap();
    #[cfg(windows)]
    if let Err(e) = std::os::windows::fs::symlink_file(original, path) {
        assert_eq!(e.raw_os_error(), Some(1314)); // No symlink privilege.
        return;
    }
    let server = SftpServer::start(SftpBehavior::default()).await;
    let events = finish(&batch.ssh(server.port, serial())).await;
    assert!(matches!(
        results(&events).as_slice(),
        [("adobe", 0, 1, "source" | "changed")]
    ));
    assert!(server.state().requests.is_empty());
}

#[tokio::test]
async fn replacing_a_parent_cannot_substitute_another_file_of_the_same_size() {
    for link in [false, true] {
        let batch = Batch::new(&[("sub/a.mp4", 3)]);
        let parent = batch.dir.0.join("sub");
        let modified = fs::metadata(&batch.files[0].path)
            .unwrap()
            .modified()
            .unwrap();
        fs::rename(&parent, batch.dir.0.join("original")).unwrap();
        let replacement = batch
            .dir
            .write(if link { "other/a.mp4" } else { "sub/a.mp4" }, b"xyz");
        fs::OpenOptions::new()
            .write(true)
            .open(&replacement)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        if link {
            #[cfg(unix)]
            std::os::unix::fs::symlink(replacement.parent().unwrap(), parent).unwrap();
            #[cfg(windows)]
            if let Err(e) = std::os::windows::fs::symlink_dir(replacement.parent().unwrap(), parent)
            {
                assert_eq!(e.raw_os_error(), Some(1314));
                return;
            }
        }
        let server = SftpServer::start(SftpBehavior::default()).await;
        let events = finish(&batch.ssh(server.port, serial())).await;
        assert_eq!(results(&events), [("adobe", 0, 1, "changed")]);
        assert!(server.state().requests.is_empty());
    }
}

#[tokio::test]
async fn an_older_file_is_neither_truncated_nor_removed() {
    let batch = Batch::new(&[("a.mp4", 10)]);
    let server = SftpServer::start(SftpBehavior::default()).await;
    server
        .state()
        .files
        .insert("a.mp4".into(), b"older".to_vec());
    let events = finish(&batch.ssh(server.port, serial())).await;
    assert_eq!(results(&events), [("adobe", 0, 1, "exists")]);
    assert!(server.state().requests.is_empty());
    assert_eq!(server.state().files["a.mp4"], b"older");
}

#[tokio::test]
async fn a_refused_open_is_not_a_partial_upload() {
    let batch = Batch::new(&[("a.mp4", 10)]);
    let server = SftpServer::start(SftpBehavior {
        refuse_open: true,
        ..SftpBehavior::default()
    })
    .await;
    let events = finish(&batch.ssh(server.port, serial())).await;
    assert_eq!(results(&events), [("adobe", 0, 1, "refused")]);
    assert_eq!(server.state().logins, 1);
    assert_eq!(server.state().requests, ["open a.mp4"]);
}

fn stopped_for_failing(events: &[Event]) -> bool {
    events.iter().any(|e| {
        matches!(e, Event::Blocked { error, .. } if matches!(error.as_ref(), check::Error::Failing))
    })
}

#[tokio::test]
async fn files_refused_one_after_another_stop_the_agency_on_one_login() {
    let batch = Batch::new(&[
        ("a.mp4", 50),
        ("b.mp4", 40),
        ("c.mp4", 30),
        ("d.mp4", 20),
        ("e.mp4", 10),
    ]);
    let server = SftpServer::start(SftpBehavior {
        refuse_open: true,
        ..SftpBehavior::default()
    })
    .await;
    let events = finish(&batch.ssh(server.port, serial())).await;
    assert_eq!(
        results(&events),
        [
            ("adobe", 0, 1, "refused"),
            ("adobe", 1, 1, "refused"),
            ("adobe", 2, 1, "refused")
        ]
    );
    assert!(stopped_for_failing(&events));
    let state = server.state();
    assert_eq!(state.logins, 1);
    assert_eq!(state.requests, ["open a.mp4", "open b.mp4", "open c.mp4"]);
}

#[tokio::test]
async fn refused_stors_keep_the_login_and_stop_after_three_files() {
    let batch = Batch::new(&[("a.mp4", 40), ("b.mp4", 30), ("c.mp4", 20), ("d.mp4", 10)]);
    let (ca, server) = ftps_server(Behavior {
        refuse_store: Some(553),
        ..Behavior::default()
    })
    .await;
    let events = finish(&batch.ftp(&ca, server.port)).await;
    assert_eq!(
        results(&events),
        [
            ("dreamstime", 0, 1, "refused"),
            ("dreamstime", 1, 1, "refused"),
            ("dreamstime", 2, 1, "refused")
        ]
    );
    assert!(stopped_for_failing(&events));
    let state = server.state();
    let count = |command: &str| {
        state
            .commands
            .iter()
            .filter(|c| c.starts_with(command))
            .count()
    };
    assert_eq!((count("PASS"), count("STOR")), (1, 3));
}

#[tokio::test]
async fn a_failed_data_connection_is_retried_on_a_new_login_after_removing_any_leftover() {
    let batch = Batch::new(&[("a.mp4", 40)]);
    let (ca, server) = ftps_server(Behavior {
        refuse_store: Some(425),
        empty_on_refusal: true,
        ..Behavior::default()
    })
    .await;
    let events = finish(&batch.ftp(&ca, server.port)).await;
    assert_eq!(results(&events), [("dreamstime", 0, 3, "refused")]);
    let state = server.state();
    let count = |command: &str| {
        state
            .commands
            .iter()
            .filter(|c| c.starts_with(command))
            .count()
    };
    assert_eq!((count("PASS"), count("STOR"), count("DELE")), (4, 3, 3));
    assert!(state.files.is_empty());
}

#[tokio::test]
async fn a_data_connection_that_never_opened_needs_no_cleanup() {
    let batch = Batch::new(&[("a.mp4", 40)]);
    let (ca, server) = ftps_server(Behavior {
        close_passive: true,
        ..Behavior::default()
    })
    .await;
    let events = finish(&batch.ftp(&ca, server.port)).await;
    assert_eq!(results(&events), [("dreamstime", 0, 3, "connect")]);
    let state = server.state();
    let count = |command: &str| {
        state
            .commands
            .iter()
            .filter(|c| c.starts_with(command))
            .count()
    };
    // Three attempts on the one login, and no STOR ever went out.
    assert_eq!((count("PASS"), count("STOR"), count("SIZE")), (1, 0, 3));
}

#[tokio::test]
async fn a_name_taken_after_the_first_attempt_is_held_not_called_existing() {
    let batch = Batch::new(&[("a.mp4", 40)]);
    let (ca, server) = ftps_server(Behavior {
        refuse_store: Some(451),
        empty_on_refusal: true,
        ..Behavior::default()
    })
    .await;
    let events = finish(&batch.ftp(&ca, server.port)).await;
    assert_eq!(results(&events), [("dreamstime", 0, 2, "cleanup")]);
    assert_eq!(held(&events), [("refused", "partial")]);
    let state = server.state();
    assert_eq!(state.commands.iter().filter(|c| *c == "PASS").count(), 1);
    assert!(state.files["/video/a.mp4"].is_empty());
}

#[tokio::test]
async fn a_success_resets_the_count_of_files_failed_in_a_row() {
    let batch = Batch::new(&[
        ("a.mp4", 50),
        ("b.mp4", 40),
        ("c.mp4", 30),
        ("d.mp4", 20),
        ("e.mp4", 10),
    ]);
    let (ca, server) = ftps_server(Behavior {
        refuse_store: Some(553),
        store_ok: &["/video/c.mp4"],
        ..Behavior::default()
    })
    .await;
    let events = finish(&batch.ftp(&ca, server.port)).await;
    assert_eq!(
        results(&events),
        [
            ("dreamstime", 0, 1, "refused"),
            ("dreamstime", 1, 1, "refused"),
            ("dreamstime", 2, 1, "sent"),
            ("dreamstime", 3, 1, "refused"),
            ("dreamstime", 4, 1, "refused")
        ]
    );
    assert!(!events.iter().any(|e| matches!(e, Event::Blocked { .. })));
}

#[tokio::test]
async fn stopping_now_does_not_count_against_the_agency() {
    let batch = Batch::new(&[
        ("a.mp4", 4 << 20),
        ("b.mp4", 4 << 20),
        ("c.mp4", 4 << 20),
        ("d.mp4", 4 << 20),
    ]);
    let server = SftpServer::start(SftpBehavior {
        write_pause: Some(Duration::from_millis(100)),
        hide_partial: true,
        ..SftpBehavior::default()
    })
    .await;
    let mut options = Options {
        connections: 3,
        ..Options::default()
    };
    options.sftp.requests = 1;
    let run = batch.ssh(server.port, options);
    let sending = std::cell::RefCell::new(HashSet::new());
    let mut events = until(&run, |e| {
        if let Event::File {
            index,
            state: State::Progress { bytes, .. },
            ..
        } = e
            && *bytes > 0
        {
            sending.borrow_mut().insert(*index);
        }
        sending.borrow().len() == 3
    })
    .await;
    run.stop(Stop::Now);
    events.extend(finish(&run).await);
    assert!(!events.iter().any(|e| matches!(e, Event::Blocked { .. })));
    // AWS may store the cut parts later, so they are held, not stopped.
    let results = results(&events);
    assert_eq!(
        results.iter().filter(|r| r.3 == "cleanup").count(),
        3,
        "{results:?}"
    );
}

#[tokio::test]
async fn files_already_at_the_agency_are_not_failures_of_the_agency() {
    let batch = Batch::new(&[("a.mp4", 40), ("b.mp4", 30), ("c.mp4", 20), ("d.mp4", 10)]);
    let server = SftpServer::start(SftpBehavior::default()).await;
    for name in ["a.mp4", "b.mp4", "c.mp4", "d.mp4"] {
        server.state().files.insert(name.into(), b"older".to_vec());
    }
    let events = finish(&batch.ssh(server.port, serial())).await;
    let results = results(&events);
    assert_eq!(results.len(), 4);
    assert!(results.iter().all(|r| r.3 == "exists"), "{results:?}");
    assert!(!events.iter().any(|e| matches!(e, Event::Blocked { .. })));
}

#[tokio::test]
async fn two_cuts_then_success_from_zero_after_each_delete() {
    let batch = Batch::new(&[("a.mp4", 256 << 10)]);
    let (ca, server) = ftps_server(Behavior {
        refuse_overwrite: true,
        cut_after: Some(16_384),
        faults: Some(2),
        ..Behavior::default()
    })
    .await;
    let events = finish(&batch.ftp(&ca, server.port)).await;
    assert_eq!(results(&events), [("dreamstime", 0, 3, "sent")]);
    let delays: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            Event::File {
                state: State::Retrying { after, .. },
                ..
            } => Some(after.as_secs()),
            _ => None,
        })
        .collect();
    assert_eq!(delays, [1, 2]);
    let state = server.state();
    let commands: Vec<_> = state
        .commands
        .iter()
        .map(String::as_str)
        .filter(|line| matches!(*line, "PASS" | "STOR /video/a.mp4" | "DELE /video/a.mp4"))
        .collect();
    assert_eq!(
        commands,
        [
            "PASS",
            "STOR /video/a.mp4",
            "PASS",
            "DELE /video/a.mp4",
            "STOR /video/a.mp4",
            "PASS",
            "DELE /video/a.mp4",
            "STOR /video/a.mp4"
        ]
    );
    assert_eq!(state.files["/video/a.mp4"], vec![1; 256 << 10]);
}

#[tokio::test]
async fn stop_after_three_attempts_and_clean_up_even_the_last_one() {
    let batch = Batch::new(&[("a.mp4", 256 << 10)]);
    let (ca, server) = ftps_server(Behavior {
        cut_after: Some(16_384),
        ..Behavior::default()
    })
    .await;
    let events = finish(&batch.ftp(&ca, server.port)).await;
    assert_eq!(results(&events), [("dreamstime", 0, 3, "transfer")]);
    assert_eq!(server.state().aborted, 3);
    assert!(server.state().files.is_empty());
}

#[tokio::test]
async fn an_ineffective_delete_blocks_the_retry_even_after_a_250() {
    let batch = Batch::new(&[("a.mp4", 256 << 10)]);
    for code in [550, 250] {
        let (ca, server) = ftps_server(Behavior {
            cut_after: Some(16_384),
            ignore_delete: Some(code),
            ..Behavior::default()
        })
        .await;
        let events = finish(&batch.ftp(&ca, server.port)).await;
        assert_eq!(results(&events), [("dreamstime", 0, 1, "cleanup")]);
        assert_eq!(held(&events), [("transfer", "partial")]);
        assert_eq!(server.state().aborted, 1);
        assert_eq!(server.state().files.len(), 1);
    }
}

#[tokio::test]
async fn a_refused_delete_holds_the_file_and_the_worker_goes_on() {
    let batch = Batch::new(&[("a.mp4", 256 << 10), ("b.mp4", 128 << 10)]);
    let (ca, server) = ftps_server(Behavior {
        cut_after: Some(16_384),
        faults: Some(1),
        ignore_delete: Some(450),
        ..Behavior::default()
    })
    .await;
    let events = finish(&batch.ftp(&ca, server.port)).await;
    assert_eq!(
        results(&events),
        [
            ("dreamstime", 0, 1, "cleanup"),
            ("dreamstime", 1, 1, "sent")
        ]
    );
    assert!(!events.iter().any(|e| matches!(e, Event::Blocked { .. })));
    let state = server.state();
    // The connection that tried the delete took the next file.
    assert_eq!(state.commands.iter().filter(|c| *c == "PASS").count(), 2);
    assert!(state.files["/video/a.mp4"].len() < 256 << 10);
    assert_eq!(state.files["/video/b.mp4"], vec![2; 128 << 10]);
}

#[tokio::test]
async fn a_busy_server_can_recover_on_login_and_during_cleanup() {
    let batch = Batch::new(&[("a.mp4", 256 << 10)]);
    let (ca, server) = ftps_server(Behavior {
        cut_after: Some(16384),
        faults: Some(1),
        ..Behavior::default()
    })
    .await;
    server.state().logins.extend([421, 230, 421, 230]);
    let events = finish(&batch.ftp(&ca, server.port)).await;
    assert_eq!(results(&events), [("dreamstime", 0, 2, "sent")]);
    assert_eq!(
        server
            .state()
            .commands
            .iter()
            .filter(|s| *s == "PASS")
            .count(),
        4
    );
}

#[tokio::test]
async fn a_refused_reconnect_does_not_try_the_password_for_the_rest_of_the_queue() {
    let batch = Batch::new(&[("a.mp4", 256 << 10), ("b.mp4", 1)]);
    let (ca, server) = ftps_server(Behavior {
        cut_after: Some(16384),
        ..Behavior::default()
    })
    .await;
    server.state().logins.extend([230, 530]);
    let events = finish(&batch.ftp(&ca, server.port)).await;
    assert_eq!(results(&events), [("dreamstime", 0, 1, "cleanup")]);
    assert_eq!(held(&events), [("transfer", "unknown")]);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::Blocked { error, .. } if error.reason() == "login"))
    );
    assert_eq!(
        server
            .state()
            .commands
            .iter()
            .filter(|s| *s == "PASS")
            .count(),
        2
    );
}

#[tokio::test]
async fn ftps_cleanup_waits_for_the_server_to_finish_draining_after_a_reset() {
    let batch = Batch::new(&[("a.mp4", 12 << 20)]);
    let (ca, server) = ftps_server(Behavior {
        read_pause: Some(Duration::from_millis(10)),
        abort_pause: Some(Duration::from_millis(1500)),
        ..Behavior::default()
    })
    .await;
    let run = batch.ftp(&ca, server.port);
    until(
        &run,
        |e| matches!(e, Event::File { state: State::Progress { bytes, .. }, .. } if *bytes > 0),
    )
    .await;
    run.stop(Stop::Now);
    let events = finish(&run).await;
    assert_eq!(results(&events), [("dreamstime", 0, 1, "stopped")]);
    let state = server.state();
    assert_eq!(state.aborted, 1);
    assert!(state.commands.iter().any(|s| s == "DELE /video/a.mp4"));
    assert!(state.files.is_empty());
}

#[tokio::test]
async fn lost_226_is_checked_on_a_new_connection_and_never_duplicated() {
    let batch = Batch::new(&[("a.mp4", 5)]);
    for (move_files, expected) in [(false, "verified"), (true, "unconfirmed")] {
        let (ca, server) = ftps_server(Behavior {
            lose_final: true,
            move_files,
            ..Behavior::default()
        })
        .await;
        let events = finish(&batch.ftp(&ca, server.port)).await;
        assert_eq!(results(&events), [("dreamstime", 0, 1, expected)]);
        if move_files {
            assert_eq!(held(&events), [("network", "absent")]);
        }
        let state = server.state();
        assert_eq!(state.whole, ["/video/a.mp4"]);
        assert_eq!(state.commands.iter().filter(|s| *s == "PASS").count(), 2);
        assert!(!state.commands.iter().any(|s| s.starts_with("DELE")));
    }
}

#[tokio::test]
async fn a_shorter_replacement_after_a_lost_close_is_never_deleted_or_retried() {
    let batch = Batch::new(&[("a.mp4", 256)]);
    let server = SftpServer::start(SftpBehavior {
        close_pause: Some(Duration::from_secs(5)),
        ..SftpBehavior::default()
    })
    .await;
    let mut options = serial();
    options.sftp.close = Duration::from_secs(1);
    let run = batch.ssh(server.port, options);
    assert!(
        server
            .saw(|s| s.requests.iter().any(|r| r == "close a.mp4"))
            .await
    );
    server
        .state()
        .files
        .insert("a.mp4".into(), b"other".to_vec());
    let events = finish(&run).await;
    assert_eq!(results(&events), [("adobe", 0, 1, "unconfirmed")]);
    assert_eq!(held(&events), [("timeout", "partial")]);
    assert_eq!(server.state().requests, ["open a.mp4", "close a.mp4"]);
    assert_eq!(server.state().files["a.mp4"], b"other");
}

#[tokio::test]
async fn a_stop_after_the_last_write_is_not_proof_of_close() {
    let batch = Batch::new(&[("a.mp4", 256)]);
    let server = SftpServer::start(SftpBehavior {
        close_pause: Some(Duration::from_secs(5)),
        ..SftpBehavior::default()
    })
    .await;
    let run = batch.ssh(server.port, serial());
    assert!(
        server
            .saw(|s| s.requests.iter().any(|r| r == "close a.mp4"))
            .await
    );
    run.stop(Stop::Now);
    let events = finish(&run).await;
    assert_eq!(results(&events), [("adobe", 0, 1, "unconfirmed")]);
    assert_eq!(held(&events), [("stopped", "whole")]);
    assert_eq!(server.state().files["a.mp4"].len(), 256);
}

#[tokio::test]
async fn lost_close_is_checked_without_another_open() {
    let batch = Batch::new(&[("a.mp4", 5)]);
    let server = SftpServer::start(SftpBehavior {
        close_pause: Some(Duration::from_secs(5)),
        ..SftpBehavior::default()
    })
    .await;
    let mut options = serial();
    options.sftp.close = Duration::from_millis(150);
    let events = finish(&batch.ssh(server.port, options)).await;
    assert_eq!(results(&events), [("adobe", 0, 1, "verified")]);
    assert_eq!(server.state().logins, 2);
    assert_eq!(server.state().requests, ["open a.mp4", "close a.mp4"]);
    assert_eq!(server.state().files["a.mp4"], [1; 5]);
}

#[tokio::test]
async fn an_sftp_partial_that_appears_late_is_removed_before_the_retry() {
    let batch = Batch::new(&[("a.mp4", 256 << 10)]);
    let server = SftpServer::start(SftpBehavior {
        cut_after: Some(32768),
        faults: Some(1),
        late_partial: true,
        ..SftpBehavior::default()
    })
    .await;
    let events = finish(&batch.ssh(server.port, serial())).await;
    assert_eq!(results(&events), [("adobe", 0, 2, "sent")], "{events:?}");
    let state = server.state();
    assert_eq!(state.logins, 2);
    assert_eq!(
        state.requests,
        ["open a.mp4", "remove a.mp4", "open a.mp4", "close a.mp4"]
    );
    assert_eq!(state.files["a.mp4"], vec![1; 256 << 10]);
}

#[tokio::test]
async fn an_sftp_cut_with_no_part_in_sight_is_held_rather_than_sent_again() {
    let batch = Batch::new(&[("a.mp4", 256 << 10), ("b.mp4", 128 << 10)]);
    let server = SftpServer::start(SftpBehavior {
        cut_after: Some(32768),
        faults: Some(1),
        hide_partial: true,
        ..SftpBehavior::default()
    })
    .await;
    let events = finish(&batch.ssh(server.port, serial())).await;
    assert_eq!(
        results(&events),
        [("adobe", 0, 1, "cleanup"), ("adobe", 1, 1, "sent")],
        "{events:?}"
    );
    assert_eq!(held(&events), [("network", "absent")]);
    let state = server.state();
    assert_eq!(state.requests, ["open a.mp4", "open b.mp4", "close b.mp4"]);
    assert!(!state.files.contains_key("a.mp4"));
}

#[tokio::test]
async fn an_extra_session_refused_with_421_leaves_the_queue_for_the_first() {
    let batch = Batch::new(&[("a.mp4", 320 << 10), ("b.mp4", 2), ("c.mp4", 1)]);
    let (ca, server) = ftps_server(Behavior {
        read_pause: Some(Duration::from_millis(200)),
        ..Behavior::default()
    })
    .await;
    server.state().logins.extend([230, 421, 421, 421]);
    let run = batch.run(
        Some(&ca),
        vec![batch.dest("dreamstime", server.port)],
        Options {
            connections: 2,
            ..Options::default()
        },
    );
    let events = finish(&run).await;
    assert!(!events.iter().any(|e| matches!(e, Event::Blocked { .. })));
    assert_eq!(
        server.state().whole,
        ["/video/a.mp4", "/video/b.mp4", "/video/c.mp4"]
    );
    assert_eq!(
        server
            .state()
            .commands
            .iter()
            .filter(|s| *s == "PASS")
            .count(),
        2
    );
}

#[tokio::test]
async fn a_soft_stop_while_size_is_pending_honors_the_started_event() {
    let batch = Batch::new(&[("a.mp4", 6), ("b.mp4", 5)]);
    let (ca, server) = ftps_server(Behavior {
        size_pause: Some(Duration::from_millis(500)),
        ..Behavior::default()
    })
    .await;
    let run = batch.ftp(&ca, server.port);
    timeout(Duration::from_secs(5), async {
        while !server
            .state()
            .commands
            .iter()
            .any(|s| s == "SIZE /video/a.mp4")
        {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    run.stop(Stop::AfterCurrent);
    let events = finish(&run).await;
    assert_eq!(results(&events), [("dreamstime", 0, 1, "sent")]);
    assert_eq!(server.state().whole, ["/video/a.mp4"]);
}

#[tokio::test]
async fn another_upload_cannot_start_in_the_same_folder_during_cleanup() {
    let batch = Batch::new(&[("a.mp4", 1 << 20)]);
    let server = SftpServer::start(SftpBehavior {
        stall_after: Some(1),
        ..SftpBehavior::default()
    })
    .await;
    let run = batch.ssh(server.port, serial());
    assert!(
        server
            .saw(|s| s.files.get("a.mp4").is_some_and(|f| !f.is_empty()))
            .await
    );
    run.stop(Stop::Now);
    let reserve = || Reservation::take(&[batch.dest("adobe", server.port)]);
    assert_eq!(reserve().err().unwrap().kind(), io::ErrorKind::WouldBlock);
    finish(&run).await;
    assert!(reserve().is_ok());
}

#[tokio::test]
async fn soft_stop_finishes_current_files_but_takes_no_more() {
    let batch = Batch::new(&[("a.mp4", 256 << 10), ("b.mp4", 1)]);
    let server = SftpServer::start(SftpBehavior {
        write_pause: Some(Duration::from_millis(60)),
        ..SftpBehavior::default()
    })
    .await;
    let run = batch.ssh(server.port, serial());
    assert!(server.saw(|s| s.files.contains_key("a.mp4")).await);
    run.stop(Stop::AfterCurrent);
    let events = finish(&run).await;
    assert_eq!(results(&events), [("adobe", 0, 1, "sent")]);
    assert_eq!(server.state().requests, ["open a.mp4", "close a.mp4"]);
}

#[tokio::test]
async fn hard_stop_overrides_a_soft_stop_even_before_the_first_ack() {
    let batch = Batch::new(&[("a.mp4", 1 << 20), ("b.mp4", 5)]);
    let server = SftpServer::start(SftpBehavior {
        stall_after: Some(1),
        ..SftpBehavior::default()
    })
    .await;
    let run = batch.ssh(server.port, serial());
    assert!(
        server
            .saw(|s| s.files.get("a.mp4").is_some_and(|f| !f.is_empty()))
            .await
    );
    run.stop(Stop::AfterCurrent);
    run.stop(Stop::Now);
    run.stop(Stop::AfterCurrent);
    let events = timeout(Duration::from_secs(8), finish(&run)).await.unwrap();
    assert_eq!(results(&events), [("adobe", 0, 1, "stopped")]);
    assert_eq!(server.state().logins, 2);
    assert_eq!(server.state().requests, ["open a.mp4", "remove a.mp4"]);
    assert!(server.state().files.is_empty());
}

#[tokio::test]
async fn dropping_the_handle_still_cleans_up() {
    let batch = Batch::new(&[("a.mp4", 1 << 20)]);
    let server = SftpServer::start(SftpBehavior {
        stall_after: Some(1),
        ..SftpBehavior::default()
    })
    .await;
    let run = batch.ssh(server.port, serial());
    assert!(
        server
            .saw(|s| s.files.get("a.mp4").is_some_and(|f| !f.is_empty()))
            .await
    );
    drop(run);
    assert!(server.saw(|s| s.logins == 2 && s.files.is_empty()).await);
}

#[tokio::test]
async fn stopping_during_backoff_starts_nothing_else() {
    let batch = Batch::new(&[("a.mp4", 256 << 10), ("b.mp4", 1)]);
    let (ca, server) = ftps_server(Behavior {
        cut_after: Some(16_384),
        ..Behavior::default()
    })
    .await;
    let run = batch.ftp(&ca, server.port);
    until(&run, |e| {
        matches!(
            e,
            Event::File {
                state: State::Retrying { .. },
                ..
            }
        )
    })
    .await;
    run.stop(Stop::AfterCurrent);
    let events = finish(&run).await;
    assert_eq!(results(&events), [("dreamstime", 0, 1, "stopped")]);
    assert_eq!(server.state().data_handshakes, 1);
    assert!(server.state().files.is_empty());
}

#[tokio::test(start_paused = true)]
async fn only_restart_after_a_full_window_with_a_live_reference() {
    let mut window = pace::Window::default();
    let mut reference = Reference::default();
    let delay = Duration::from_secs(2);
    window.sample(0, 12_000, reference, delay);
    advance(Duration::from_secs(12)).await;
    assert!(!window.sample(12_000, 24_000, reference, delay).restart);
    advance(Duration::from_secs(12)).await;
    assert!(!window.sample(12_000, 24_000, reference, delay).restart);
    reference.sent(12_000, Duration::from_secs(10));
    let pace = window.sample(12_000, 24_000, reference, delay);
    assert!(pace.slow && pace.restart);
    assert_eq!(pace.bps, 0);
    assert!(!window.sample(24_000, 24_000, reference, delay).restart);
}

#[tokio::test(start_paused = true)]
async fn compare_remaining_time_with_three_times_the_full_retry_cost() {
    let mut reference = Reference::default();
    reference.connected(Duration::from_secs(1));
    reference.sent(12_000, Duration::from_secs(10));
    let delay = Duration::from_secs(2);
    for (sent, slow, restart) in [
        (2400, true, true),
        (3000, true, false),
        (6000, false, false),
    ] {
        let mut window = pace::Window::default();
        window.sample(0, 12_000, reference, delay);
        advance(Duration::from_secs(11)).await;
        assert!(!window.sample(0, 12_000, reference, delay).restart);
        advance(Duration::from_secs(1)).await;
        let pace = window.sample(sent, 12_000, reference, delay);
        assert_eq!(
            (pace.bps, pace.slow, pace.restart),
            (sent / 12, slow, restart)
        );
    }
}

#[tokio::test]
async fn one_trickling_connection_is_replaced_while_its_peer_finishes() {
    let batch = Batch::new(&[("a.mp4", 4 << 20), ("b.mp4", 3 << 20)]);
    let server = SftpServer::start(SftpBehavior {
        write_pause: Some(Duration::from_millis(300)),
        faults: Some(1),
        ..SftpBehavior::default()
    })
    .await;
    let mut options = Options {
        connections: 2,
        restart_slow: true,
        ..Options::default()
    };
    options.sftp.requests = 1;
    let events = finish(&batch.ssh(server.port, options)).await;
    assert!(events.iter().any(|e| matches!(
        e,
        Event::File {
            state: State::Progress { slow: true, .. },
            ..
        }
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        Event::File {
            state: State::Retrying {
                error: Failure::Trickle,
                ..
            },
            ..
        }
    )));
    let results = results(&events);
    assert_eq!(results.len(), 2);
    assert_eq!((results[0].2, results[0].3), (1, "sent"));
    assert_eq!((results[1].2, results[1].3), (2, "sent"));
    let state = server.state();
    assert_eq!(state.logins, 3);
    assert_eq!(state.whole.len(), 2);
    assert_eq!(
        state
            .requests
            .iter()
            .filter(|s| s.starts_with("remove "))
            .count(),
        1
    );
    assert_eq!(state.files["a.mp4"].len(), 4 << 20);
    assert_eq!(state.files["b.mp4"].len(), 3 << 20);
}

#[tokio::test]
async fn a_trickling_transfer_is_only_marked_unless_restarts_are_on() {
    // Big, so that the rule calls for a restart as soon as it finds the file
    // slow, unless b took several seconds.
    let batch = Batch::new(&[("a.mp4", 16 << 20), ("b.mp4", 3 << 20)]);
    let server = SftpServer::start(SftpBehavior {
        write_pause: Some(Duration::from_millis(300)),
        faults: Some(1),
        ..SftpBehavior::default()
    })
    .await;
    let mut options = Options {
        connections: 2,
        ..Options::default()
    };
    options.sftp.requests = 1;
    let run = batch.ssh(server.port, options);
    // The rule needs a full window and a finished file to compare with.
    let mut events = until(&run, |e| {
        matches!(
            e,
            Event::File {
                state: State::Progress { slow: true, .. },
                ..
            }
        )
    })
    .await;
    // A restart would clean up and announce its retry within about 2 s.
    let quiet = tokio::time::Instant::now() + Duration::from_secs(6);
    let mut finished = false;
    while tokio::time::Instant::now() < quiet && !finished {
        match run.events.try_recv() {
            Ok(event) => {
                finished = matches!(event, Event::Finished);
                events.push(event);
            }
            Err(_) => sleep(Duration::from_millis(5)).await,
        }
    }
    run.stop(Stop::Now);
    if !finished {
        events.extend(finish(&run).await);
    }
    assert!(!events.iter().any(|e| matches!(
        e,
        Event::File {
            state: State::Retrying { .. },
            ..
        }
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        Event::File {
            index: 0,
            state: State::Done {
                outcome: Outcome::Stopped,
                trickled: true,
                ..
            },
            ..
        }
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        Event::File {
            index: 1,
            state: State::Done {
                outcome: Outcome::Sent { .. },
                trickled: false,
                ..
            },
            ..
        }
    )));
    let state = server.state();
    assert_eq!(
        state.requests.iter().filter(|r| *r == "open a.mp4").count(),
        1
    );
}

/// How fast files go out over loopback, to compare builds, such as musl's
/// against glibc's. Client and servers share the process and its C library,
/// so a slower allocator slows both ends: the gap between builds is an upper
/// bound, and neither rate is what an agency sees.
#[tokio::test]
#[ignore = "a measurement: run it alone, in a release build, with --ignored --nocapture"]
async fn loopback_rate() {
    const FILES: usize = 8;
    const MIB: usize = 32;
    const ROUNDS: usize = 3;
    let names: Vec<String> = (0..FILES).map(|i| format!("{i}.mp4")).collect();
    let entries: Vec<(&str, usize)> = names.iter().map(|n| (n.as_str(), MIB << 20)).collect();
    let batch = Batch::new(&entries);
    let (ca, ftp) = ftps_server(Behavior::default()).await;
    // One server per protocol for every round: a new SFTP server has a new
    // host key, which a port used again would turn into a changed key.
    let ssh = SftpServer::start(SftpBehavior::default()).await;
    let connections = Options::default().connections;
    for protocol in ["FTPS", "SFTP"] {
        let mut rates = vec![];
        for _ in 0..ROUNDS {
            ftp.state().files.clear();
            ssh.state().files.clear();
            let started = Instant::now();
            let run = match protocol {
                "FTPS" => batch.run(
                    Some(&ca),
                    vec![batch.dest("dreamstime", ftp.port)],
                    Options::default(),
                ),
                _ => batch.ssh(ssh.port, Options::default()),
            };
            let events = until_within(&run, Duration::from_secs(300), |e| {
                matches!(e, Event::Finished)
            })
            .await;
            let took = started.elapsed().as_secs_f64();
            let results = results(&events);
            // A retried file adds time without adding size.
            assert!(
                results.len() == FILES
                    && results
                        .iter()
                        .all(|&(.., attempt, reason)| attempt == 1 && reason == "sent"),
                "{events:?}"
            );
            rates.push((FILES * MIB) as f64 / took);
        }
        let shown: Vec<String> = rates.iter().map(|r| format!("{r:.1}")).collect();
        rates.sort_by(f64::total_cmp);
        println!(
            "loopback_rate {protocol}: {FILES} files of {MIB} MiB over {connections} connections, \
             MiB/s by round: {}; median {:.1}",
            shown.join(", "),
            rates[ROUNDS / 2]
        );
    }
}
