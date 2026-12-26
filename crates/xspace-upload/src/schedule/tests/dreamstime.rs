// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

use super::*;
use crate::{
    metadata::mp4,
    record::{Mode, Plan, Records, Reserved},
    testing::{FtpsServer, ReadGate},
};

const DS: &str = "dreamstime";
const NAME: &str = "/video/a.mp4";
const CSV: &[u8] = b"Filename,Title,Description,Keywords\na.mp4,Sunset,Evening sky,red;blue\nb.mp4,A much longer title for sorting,Afternoon,trees;clouds";

fn clip(len: usize) -> Vec<u8> {
    let mut bytes = mp4::fixture::extended_header(len as u32);
    bytes.resize(len, 0x7a);
    bytes
}

fn batch(len: usize) -> TempDir {
    let dir = TempDir::new();
    dir.write("batch/a.mp4", &clip(len));
    dir.write("input.csv", CSV);
    dir
}

fn plan(dir: &TempDir, agencies: &[&str]) -> Plan {
    let mut plan = Plan::new(
        Some(&dir.0),
        &[Source {
            path: dir.0.join("batch"),
            subfolders: false,
        }],
        &[agencies.iter().map(|id| find(id).unwrap()).collect()],
        Mode::Remaining,
    )
    .unwrap();
    plan.check_metadata(Some(&dir.0.join("input.csv")), &AtomicBool::new(false))
        .unwrap();
    plan
}

fn expected(plan: &Plan, index: usize) -> Vec<u8> {
    let file = &plan.scan().files[index];
    let preview = &plan.previews()[0];
    let bytes = fs::read(&file.path).unwrap();
    let mut media = bytes.as_slice();
    let mut out = mp4::prepare(&mut media, file.size, preview.metadata(index).unwrap())
        .unwrap()
        .bytes;
    out.extend_from_slice(media);
    assert_eq!(out.len() as u64, preview.size(&plan.scan().files, index));
    out
}

fn launch(dir: &TempDir, reserved: Reserved, ca: &Ca, ports: &[(&str, u16)]) -> Running {
    let targets = ports
        .iter()
        .map(|&(id, port)| (id, target(find(id).unwrap().protocol, port)))
        .collect();
    reserved
        .start(Arc::new(trust(dir, Some(ca))), targets, serial())
        .unwrap()
}

fn send(dir: &TempDir, ca: &Ca, server: &FtpsServer) -> Running {
    let reserved = plan(dir, &[DS]).reserve().unwrap();
    launch(dir, reserved, ca, &[(DS, server.port)])
}

#[tokio::test]
async fn only_dreamstime_receives_the_reviewed_mp4_and_nothing_reopens_the_csv() {
    let dir = batch(1 << 20);
    let (ca, ds) = ftps_server(Behavior::default()).await;
    let (cert, key) = ca.server(None);
    let ss = FtpsServer::start(vec![cert, ca.intermediate()], key, Behavior::default()).await;
    let adobe = SftpServer::start(SftpBehavior::default()).await;
    let vz = SftpServer::start(SftpBehavior::default()).await;
    let plan = plan(&dir, &[DS, "shutterstock", "adobe", "vecteezy"]);
    let wire = expected(&plan, 0);
    let original = clip(1 << 20);
    assert!(wire.len() > original.len());
    let reserved = plan.reserve().unwrap();
    fs::remove_file(dir.0.join("input.csv")).unwrap();
    let run = launch(
        &dir,
        reserved,
        &ca,
        &[
            (DS, ds.port),
            ("shutterstock", ss.port),
            ("adobe", adobe.port),
            ("vecteezy", vz.port),
        ],
    );
    let events = finish(&run).await;
    let mut done = results(&events);
    done.sort();
    assert_eq!(
        done,
        [
            ("adobe", 0, 1, "sent"),
            (DS, 0, 1, "sent"),
            ("shutterstock", 0, 1, "sent"),
            ("vecteezy", 0, 1, "sent")
        ]
    );
    for event in &events {
        if let Event::File {
            agency,
            state: State::Done { size, .. },
            ..
        } = event
        {
            let expected = if *agency == DS {
                wire.len()
            } else {
                original.len()
            };
            assert_eq!(*size, expected as u64);
        }
    }
    assert!(ds.state().files[NAME] == wire);
    assert!(ss.state().files["a.mp4"] == original);
    assert!(adobe.state().files["a.mp4"] == original);
    assert!(vz.state().files["a.mp4"] == original);
    assert!(fs::read(dir.0.join("batch/a.mp4")).unwrap() == original);
    assert!(Records::new(&dir.0).unfinished().unwrap().is_empty());
}

#[tokio::test]
async fn an_original_can_retry_after_dreamstime_finished_and_the_csv_was_removed() {
    let dir = batch(4096);
    let (ca, ds) = ftps_server(Behavior::default()).await;
    let refused = SftpServer::start(SftpBehavior {
        refuse_open: true,
        ..SftpBehavior::default()
    })
    .await;
    let plan = plan(&dir, &[DS, "adobe"]);
    let path = plan.scan().files[0].path.clone();
    let reserved = plan.reserve().unwrap();
    let id = reserved.run_id();
    let run = launch(
        &dir,
        reserved,
        &ca,
        &[(DS, ds.port), ("adobe", refused.port)],
    );
    let mut done = results(&finish(&run).await);
    done.sort();
    assert_eq!(done, [("adobe", 0, 1, "refused"), (DS, 0, 1, "sent")]);
    fs::remove_file(dir.0.join("input.csv")).unwrap();
    let records = Records::new(&dir.0);
    let mut retry = records
        .retry(id, &HashSet::from([("adobe", path)]))
        .unwrap();
    retry.check_metadata(None, &AtomicBool::new(false)).unwrap();
    let ssh = SftpServer::start(SftpBehavior::default()).await;
    let run = launch(&dir, retry.reserve().unwrap(), &ca, &[("adobe", ssh.port)]);
    assert_eq!(results(&finish(&run).await), [("adobe", 0, 1, "sent")]);
    assert!(ssh.state().files["a.mp4"] == clip(4096));
    assert_eq!(ds.state().whole, [NAME]);
    assert!(records.unfinished().unwrap().is_empty());
}

#[tokio::test]
async fn wire_length_controls_order_and_a_soft_stop_finishes_only_the_first_video() {
    let dir = batch(4096);
    dir.write("batch/b.mp4", &clip(4095));
    let (ca, server) = ftps_server(Behavior {
        size_pause: Some(Duration::from_millis(500)),
        ..Behavior::default()
    })
    .await;
    let plan = plan(&dir, &[DS]);
    let wire = expected(&plan, 1);
    assert!(wire.len() > expected(&plan, 0).len());
    let run = launch(&dir, plan.reserve().unwrap(), &ca, &[(DS, server.port)]);
    let events = until(&run, |e| {
        matches!(
            e,
            Event::File {
                state: State::Started,
                ..
            }
        )
    })
    .await;
    assert!(matches!(events.last(), Some(Event::File { index: 1, .. })));
    run.stop(Stop::AfterCurrent);
    assert_eq!(results(&finish(&run).await), [(DS, 1, 1, "sent")]);
    assert_eq!(server.state().whole, ["/video/b.mp4"]);
    assert!(server.state().files["/video/b.mp4"] == wire);
    let upload = Records::new(&dir.0).unfinished().unwrap().remove(0);
    assert_eq!(upload.files()[DS][0].status, Status::Pending);
    assert_eq!(upload.files()[DS][1].status, Status::Sent);
}

#[tokio::test]
async fn cuts_in_the_prefix_and_media_restart_with_the_same_reviewed_bytes() {
    for cut in [32, 128 << 10] {
        let dir = batch(256 << 10);
        let (ca, server) = ftps_server(Behavior {
            refuse_overwrite: true,
            cut_after: Some(cut),
            faults: Some(1),
            ..Behavior::default()
        })
        .await;
        let plan = plan(&dir, &[DS]);
        let wire = expected(&plan, 0);
        let run = launch(&dir, plan.reserve().unwrap(), &ca, &[(DS, server.port)]);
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
        dir.write("input.csv", b"now a different file");
        assert_eq!(results(&finish(&run).await), [(DS, 0, 2, "sent")]);
        let state = server.state();
        assert_eq!(state.aborted, 1);
        assert_eq!(state.whole, [NAME]);
        assert_eq!(
            state
                .commands
                .iter()
                .filter(|s| s.starts_with("DELE"))
                .count(),
            1
        );
        assert!(state.files[NAME] == wire);
    }
}

#[tokio::test]
async fn a_cut_at_the_source_length_is_still_partial() {
    let size = 256 << 10;
    let dir = batch(size);
    let (ca, server) = ftps_server(Behavior {
        cut_after: Some(size),
        ignore_delete: Some(450),
        ..Behavior::default()
    })
    .await;
    let events = finish(&send(&dir, &ca, &server)).await;
    assert_eq!(results(&events), [(DS, 0, 1, "cleanup")]);
    assert_eq!(held(&events), [("transfer", "partial")]);
    assert_eq!(server.state().files[NAME].len(), size);
    let upload = Records::new(&dir.0).unfinished().unwrap().remove(0);
    let file = &upload.files()[DS][0];
    assert_eq!(file.status, Status::Cleanup);
    assert!(file.size > size as u64);
}

#[tokio::test]
async fn the_original_appearing_during_backoff_is_not_ours_to_delete() {
    let dir = batch(4096);
    let (ca, server) = ftps_server(Behavior {
        refuse_store: Some(451),
        ..Behavior::default()
    })
    .await;
    let run = send(&dir, &ca, &server);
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
    server.state().files.insert(NAME.into(), clip(4096));
    let events = finish(&run).await;
    assert_eq!(results(&events), [(DS, 0, 2, "cleanup")]);
    assert_eq!(held(&events), [("refused", "partial")]);
    let state = server.state();
    assert!(state.files[NAME] == clip(4096));
    assert_eq!(
        state
            .commands
            .iter()
            .filter(|c| c.starts_with("STOR"))
            .count(),
        1
    );
    assert!(!state.commands.iter().any(|c| c.starts_with("DELE")));
}

#[tokio::test]
async fn an_abort_at_the_exact_wire_length_is_held_without_deletion() {
    let dir = batch(4096);
    let plan = plan(&dir, &[DS]);
    let wire = expected(&plan, 0);
    let (ca, server) = ftps_server(Behavior {
        cut_after: Some(wire.len()),
        ..Behavior::default()
    })
    .await;
    let run = launch(&dir, plan.reserve().unwrap(), &ca, &[(DS, server.port)]);
    let events = finish(&run).await;
    assert_eq!(results(&events), [(DS, 0, 1, "unconfirmed")]);
    assert_eq!(held(&events), [("transfer", "whole")]);
    let state = server.state();
    assert!(state.files[NAME] == wire);
    assert!(!state.commands.iter().any(|c| c.starts_with("DELE")));
}

#[tokio::test]
async fn a_lost_final_reply_can_only_confirm_the_whole_rewritten_video() {
    let dir = batch(4096);
    let (ca, server) = ftps_server(Behavior {
        lose_final: true,
        ..Behavior::default()
    })
    .await;
    let plan = plan(&dir, &[DS]);
    let wire = expected(&plan, 0);
    let run = launch(&dir, plan.reserve().unwrap(), &ca, &[(DS, server.port)]);
    let events = finish(&run).await;
    assert_eq!(results(&events), [(DS, 0, 1, "verified")]);
    let state = server.state();
    assert_eq!(state.whole, [NAME]);
    assert!(state.files[NAME] == wire);
    assert!(!state.commands.iter().any(|c| c.starts_with("DELE")));
}

#[tokio::test]
async fn stop_after_the_last_byte_never_deletes_a_shorter_replacement() {
    let dir = batch(4096);
    let (ca, server) = ftps_server(Behavior {
        final_pause: Some(Duration::from_secs(15)),
        ..Behavior::default()
    })
    .await;
    let run = send(&dir, &ca, &server);
    timeout(Duration::from_secs(10), async {
        while server.state().whole.is_empty() {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    let wire = server.state().files[NAME].len() as u64;
    assert!(wire > 4096);
    until_within(&run, Duration::from_secs(3), |event| {
        matches!(event, Event::File { state: State::Progress { bytes, .. }, .. } if *bytes == wire)
    }).await;
    server.state().files.insert(NAME.into(), clip(4096));
    run.stop(Stop::AfterCurrent);
    run.stop(Stop::Now);
    let events = finish(&run).await;
    assert_eq!(results(&events), [(DS, 0, 1, "unconfirmed")]);
    assert_eq!(held(&events), [("stopped", "partial")]);
    assert!(
        !server
            .state()
            .commands
            .iter()
            .any(|c| c.starts_with("DELE"))
    );
    assert!(server.state().files[NAME] == clip(4096));
}

#[tokio::test]
async fn an_immediate_stop_removes_only_the_partial_and_keeps_the_recipe() {
    let dir = batch(12 << 20);
    let gate = Arc::new(ReadGate::default());
    let (ca, server) = ftps_server(Behavior {
        read_gate: Some(gate.clone()),
        ..Behavior::default()
    })
    .await;
    let plan = plan(&dir, &[DS]);
    let size = plan.previews()[0].size(&plan.scan().files, 0);
    let run = launch(&dir, plan.reserve().unwrap(), &ca, &[(DS, server.port)]);
    // A pause on every read also delays the abort reply while the server
    // drains buffered data. Only hold it until we can stop mid-transfer.
    timeout(Duration::from_secs(10), gate.received.notified())
        .await
        .expect("the server never received the first block");
    until(&run, |event| match event {
        Event::File {
            state: State::Progress { bytes, .. },
            ..
        } => {
            assert!(*bytes < size, "the whole video was already sent");
            *bytes > 0
        }
        _ => false,
    })
    .await;
    run.stop(Stop::AfterCurrent);
    run.stop(Stop::Now);
    gate.resume.notify_one();
    assert_eq!(results(&finish(&run).await), [(DS, 0, 1, "stopped")]);
    let state = server.state();
    assert_eq!(state.aborted, 1);
    assert!(state.files.is_empty());
    assert_eq!(
        state
            .commands
            .iter()
            .filter(|c| c.starts_with("DELE "))
            .collect::<Vec<_>>(),
        ["DELE /video/a.mp4"]
    );
    let upload = Records::new(&dir.0).unfinished().unwrap().remove(0);
    assert_eq!(upload.files()[DS][0].status, Status::Pending);
    assert!(upload.dreamstime_csv().is_some());
}

#[tokio::test]
async fn a_video_that_grows_or_shrinks_after_prefix_preparation_is_not_confirmed() {
    for len in [4095, 4097] {
        let dir = batch(4096);
        let (ca, server) = ftps_server(Behavior {
            size_pause: Some(Duration::from_millis(500)),
            ..Behavior::default()
        })
        .await;
        let run = send(&dir, &ca, &server);
        // SIZE follows prefix preparation but precedes the first body read.
        timeout(Duration::from_secs(10), async {
            while !server
                .state()
                .commands
                .iter()
                .any(|c| c.starts_with("SIZE"))
            {
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        fs::OpenOptions::new()
            .write(true)
            .open(dir.0.join("batch/a.mp4"))
            .unwrap()
            .set_len(len)
            .unwrap();
        let events = finish(&run).await;
        assert_eq!(results(&events), [(DS, 0, 1, "changed")]);
        assert!(server.state().files.is_empty());
        assert!(server.state().whole.is_empty());
    }
}

fn change_prefix(dir: &TempDir) {
    let path = dir.0.join("batch/a.mp4");
    let modified = fs::metadata(&path).unwrap().modified().unwrap();
    let mut bytes = fs::read(&path).unwrap();
    // Change the minor version without changing the MP4 layout or file identity.
    bytes[12] ^= 1;
    fs::write(&path, bytes).unwrap();
    fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(modified)
        .unwrap();
    assert_eq!(fs::metadata(path).unwrap().modified().unwrap(), modified);
}

#[tokio::test]
async fn a_changed_prefix_never_reaches_stor_even_with_the_same_timestamp() {
    let dir = batch(4096);
    let (ca, server) = ftps_server(Behavior::default()).await;
    let reserved = plan(&dir, &[DS]).reserve().unwrap();
    change_prefix(&dir);
    let run = launch(&dir, reserved, &ca, &[(DS, server.port)]);
    assert_eq!(results(&finish(&run).await), [(DS, 0, 1, "changed")]);
    assert!(
        !server
            .state()
            .commands
            .iter()
            .any(|c| c.starts_with("STOR"))
    );
    assert!(server.state().files.is_empty());
}

#[tokio::test]
async fn a_retry_reopens_and_verifies_the_source_again() {
    let dir = batch(256 << 10);
    let (ca, server) = ftps_server(Behavior {
        cut_after: Some(32),
        faults: Some(1),
        ..Behavior::default()
    })
    .await;
    let run = send(&dir, &ca, &server);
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
    change_prefix(&dir);
    assert_eq!(results(&finish(&run).await), [(DS, 0, 2, "changed")]);
    let state = server.state();
    assert_eq!(
        state
            .commands
            .iter()
            .filter(|c| c.starts_with("STOR"))
            .count(),
        1
    );
    assert!(state.files.is_empty());
}
