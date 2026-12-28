// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

use std::{
    fs,
    sync::Arc,
    time::{Duration, Instant},
};

use ratatui::crossterm::event::KeyModifiers;
use tokio::runtime::Runtime;
use xspace_core::{config, credentials::Store};
use xspace_upload::{
    agency::find,
    ftps::TlsVersion,
    record::Status,
    schedule::{Event, Failure, Held, MAX_CONNECTIONS, Outcome, State, Stop},
    testing::{PASSWORD, SftpBehavior, SftpServer, USER},
};

use super::*;
use crate::{
    dialog::Dialog,
    output::Output,
    ui::tests::{TempDir, key},
};

fn local(behavior: SftpBehavior) -> (Runtime, SftpServer) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let server = runtime.block_on(SftpServer::start(behavior));
    (runtime, server)
}

fn context(t: &TempDir, port: u16, lang: &str) -> Ctx {
    let mut ctx = Ctx::new(Some(t.0.clone()), Some(lang.into()), None);
    accounts::save(
        &mut ctx,
        find("adobe").unwrap(),
        USER,
        PASSWORD,
        &format!("127.0.0.1:{port}"),
        false,
    )
    .unwrap();
    ctx.config.upload = Some(config::Upload {
        connections: Some(1),
        ..config::Upload::default()
    });
    ctx
}

fn review(ctx: &Ctx, t: &TempDir) -> UploadWizard {
    let mut w = UploadWizard::new(ctx, t.0.join("batch").to_str().unwrap());
    w.on_key(ctx, key(KeyCode::Enter));
    if !w.grid.as_ref().unwrap().any() {
        w.on_key(ctx, key(KeyCode::Char(' ')));
    }
    w.on_key(ctx, key(KeyCode::Down));
    w.on_key(ctx, key(KeyCode::Enter));
    assert_eq!(w.screen, Screen::Review);
    w
}

fn confirmation(w: &mut UploadWizard, ctx: &Ctx) -> String {
    assert_eq!(w.screen, Screen::ConfirmSend);
    draw(w.frame_view(ctx, &Styles::new(false), Rect::new(0, 0, 80, 22)))
}

fn confirm_send(w: &mut UploadWizard, ctx: &Ctx) -> Step {
    confirmation(w, ctx);
    w.on_key(ctx, key(KeyCode::Char('2')))
}

fn draw(view: View) -> String {
    assert!(view.body.iter().all(|l| l.width() <= 76), "{:?}", view.body);
    let (text, height) = tests::drawn(view);
    assert!(height <= 24, "{text}");
    text
}

fn screen(w: &UploadWizard, ctx: &Ctx) -> String {
    draw(w.view(ctx, &Styles::new(false), 80))
}

fn wait(w: &mut UploadWizard, ctx: &Ctx) -> Output {
    let mut lines = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(15);
    while w.busy() {
        assert!(Instant::now() < deadline, "upload didn't finish");
        let step = w.tick(ctx);
        assert!(!step.close);
        lines.extend(step.print);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(w.screen, Screen::Summary);
    assert!(w.tick(ctx).print.is_empty());
    lines
}

fn logs(t: &TempDir) -> String {
    fs::read_dir(paths::logs_dir(&t.0))
        .unwrap()
        .map(|entry| fs::read_to_string(entry.unwrap().path()).unwrap())
        .collect()
}

#[test]
fn a_shutdown_before_upload_keeps_passwords_closed() {
    let t = TempDir::new();
    t.write("batch/test.mp4", b"video");
    let mut ctx = context(&t, 1, "en_US");
    let plan = review(&ctx, &t).plan.unwrap();
    ctx.store = Box::new(NoRead);
    ctx.shutdown.request();
    let (why, _) = send::prepare(&ctx, &plan).err().unwrap();
    assert_eq!(why[0].text, ctx.msgs.get("shell.interrupted"));
}

#[test]
fn a_shutdown_after_password_lookup_prevents_reservation() {
    let (_runtime, server) = local(SftpBehavior::default());
    let t = TempDir::new();
    t.write("batch/test.mp4", b"video");
    let ctx = context(&t, server.port, "en_US");
    let mut w = review(&ctx, &t);
    let plan = w.plan.take().unwrap();
    let ready = send::prepare(&ctx, &plan).unwrap();
    ctx.shutdown.request();
    let Err((why, _)) = ready.start(&ctx, plan) else {
        panic!("started despite shutdown");
    };
    assert_eq!(why, ctx.msgs.get("shell.interrupted"));
    assert!(Records::new(&t.0).unfinished().unwrap().is_empty());
    assert!(server.state().files.is_empty());
}

#[test]
fn a_shutdown_during_reservation_leaves_the_file_pending() {
    let (_runtime, server) = local(SftpBehavior::default());
    let t = TempDir::new();
    t.write("batch/test.mp4", b"video");
    let ctx = context(&t, server.port, "en_US");
    let plan = review(&ctx, &t).plan.unwrap();
    let ready = send::prepare(&ctx, &plan).unwrap();
    let batch = send::Batch::new(&plan);
    let reserved = plan.reserve().unwrap();
    ctx.shutdown.request();
    let why = ready.launch(&ctx, batch, reserved).err().unwrap();
    assert_eq!(why, ctx.msgs.get("shell.interrupted"));
    assert_eq!(server.state().logins, 0);
    let record = Records::new(&t.0).unfinished().unwrap().remove(0);
    assert_eq!(record.files()["adobe"][0].status, Status::Pending);
}

#[test]
fn opening_and_leaving_confirmation_never_reads_a_password_or_reserves_files() {
    use KeyCode::{Char, Down, Enter, Esc};
    for (locale, back, send) in [
        ("en_US", "Back", "Send now"),
        ("id_ID", "Kembali", "Kirim sekarang"),
    ] {
        let t = TempDir::new();
        t.write("batch/one.mp4", b"one");
        let mut ctx = context(&t, 1, locale);
        ctx.store = Box::new(NoRead);
        let mut w = review(&ctx, &t);
        for (open, cancel) in [(Enter, Esc), (Char('1'), Enter), (Enter, Char('1'))] {
            w.on_key(&ctx, key(open));
            // A queued shortcut before the confirmation is drawn does nothing.
            w.on_key(&ctx, key(Char('2')));
            let shown = confirmation(&mut w, &ctx);
            assert!(shown.contains(&format!("› 1. {back}")), "{shown}");
            assert!(shown.contains(&format!("2. {send}")), "{shown}");
            if cancel != Enter {
                w.on_key(&ctx, key(Down));
            }
            w.on_key(&ctx, key(cancel));
            assert_eq!(w.screen, Screen::Review);
            assert!(!w.busy() && w.plan.is_some());
        }
        assert!(Records::new(&t.0).unfinished().unwrap().is_empty());
    }
}

#[test]
fn shrinking_a_confirmation_disarms_send_until_the_counts_fit_again() {
    use KeyCode::{Char, Down, Enter};
    let t = TempDir::new();
    t.write("batch/one.mp4", b"one");
    let mut ctx = context(&t, 1, "en_US");
    ctx.store = Box::new(NoRead);
    let mut w = review(&ctx, &t);
    w.on_key(&ctx, key(Enter));
    for (width, height) in [(16, 22), (80, 5)] {
        assert!(confirmation(&mut w, &ctx).contains("› 1. Back"));
        w.on_key(&ctx, key(Down));
        assert!(confirmation(&mut w, &ctx).contains("› 2. Send now"));
        let view = w.frame_view(&ctx, &Styles::new(false), Rect::new(0, 0, width, height));
        assert!(view.body.iter().any(|l| l.to_string().contains("Enlarge")));
        assert!(!view.keys.contains("1–2"));
        w.on_key(&ctx, key(Char('2')));
        assert_eq!(w.screen, Screen::ConfirmSend);
    }
    assert!(confirmation(&mut w, &ctx).contains("› 1. Back"));
    w.on_key(&ctx, key(Enter));
    assert_eq!(w.screen, Screen::Review);
}

#[test]
fn sending_draws_progress_then_prints_the_same_summary_once() {
    let (_runtime, server) = local(SftpBehavior::default());
    for (lang, sending, finished, counts, name) in [
        (
            "en_US",
            "Sending",
            "Upload finished",
            "1 sent · 0 failed · 1 not sent",
            "first.mp4",
        ),
        (
            "id_ID",
            "Mengirim",
            "Upload selesai",
            "1 terkirim · 0 gagal · 1 tidak dikirim",
            "second.mp4",
        ),
    ] {
        let t = TempDir::new();
        t.write(&format!("batch/{name}"), b"video");
        t.write("batch/notes.txt", b"private");
        let ctx = context(&t, server.port, lang);
        let mut w = review(&ctx, &t);
        assert_eq!(server.state().files.get(name), None);
        w.on_key(&ctx, key(KeyCode::Enter));
        confirmation(&mut w, &ctx);
        w.on_key(&ctx, key(KeyCode::Down));
        w.on_key(&ctx, key(KeyCode::Enter));
        assert!(w.busy());
        let progress = screen(&w, &ctx);
        assert!(
            progress.contains(sending)
                && progress.contains("Adobe Stock")
                && progress.contains("0/1"),
            "{progress}"
        );
        let lines = wait(&mut w, &ctx);
        let summary = screen(&w, &ctx);
        assert!(
            summary.contains(finished) && summary.contains(counts),
            "{summary}"
        );
        assert_eq!(lines.iter().filter(|l| l.text.contains(counts)).count(), 1);
        assert!(lines.iter().any(|l| l.text.contains("SHA256:")));
        assert!(lines.iter().all(|l| !l.text.contains(name)));
        assert_eq!(server.state().files[name], b"video");
        assert!(!server.state().files.contains_key("notes.txt"));
        assert!(Records::new(&t.0).unfinished().unwrap().is_empty());
        assert!(w.on_key(&ctx, key(KeyCode::Enter)).close);
        let log = logs(&t);
        for secret in [
            USER,
            PASSWORD,
            name,
            "127.0.0.1",
            "SHA256:",
            "notes.txt",
            t.0.to_str().unwrap(),
        ] {
            assert!(!log.contains(secret));
        }
        assert!(log.contains("upload_file") && log.contains("upload_end"));
    }
}

#[test]
fn changing_an_account_while_confirming_cannot_redirect_or_start_a_transfer() {
    let t = TempDir::new();
    t.write("batch/clip.mp4", b"video");
    let mut ctx = context(&t, 1, "en_US");
    let mut w = review(&ctx, &t);
    let plan = w.plan.take().unwrap();
    let ready = send::prepare(&ctx, &plan).unwrap();
    config::update(&t.0, |c| {
        c.accounts.get_mut("adobe").unwrap().port = Some(2)
    })
    .unwrap();
    let (why, _) = ready.start(&ctx, plan).err().unwrap();
    assert!(why.contains("account changed"));
    ctx.store = Box::new(NoRead);
    let req = upload::Request {
        yes: true,
        ..request(&t)
    };
    assert_eq!(upload::run(&ctx, &req, false, |_| (), || unreachable!()), 2);
    assert!(Records::new(&t.0).unfinished().unwrap().is_empty());
}

#[test]
fn removing_an_account_during_reservation_blocks_the_cached_target() {
    let (_runtime, server) = local(SftpBehavior::default());
    let t = TempDir::new();
    t.write("batch/one.mp4", b"one");
    let ctx = context(&t, server.port, "en_US");
    let plan = review(&ctx, &t).plan.unwrap();
    let ready = send::prepare(&ctx, &plan).unwrap();
    let batch = send::Batch::new(&plan);
    let reservation = plan.reserve().unwrap();
    config::update(&t.0, |c| c.accounts.clear()).unwrap();
    let result = ready.launch(&ctx, batch, reservation);
    assert!(result.err().unwrap().contains("account changed"));
    assert_eq!(server.state().logins, 0);
    let record = Records::new(&t.0).unfinished().unwrap().remove(0);
    assert_eq!(record.files()["adobe"][0].status, Status::Pending);
}

#[test]
fn the_interrupt_handler_must_be_ready_before_the_cli_claims_any_files() {
    let (runtime, server) = local(SftpBehavior::default());
    let t = TempDir::new();
    t.write("batch/one.mp4", b"one");
    let ctx = context(&t, server.port, "en_US");
    for (listening, says) in [(true, "Cancelled"), (false, "Couldn't listen")] {
        let plan = review(&ctx, &t).plan.unwrap();
        let ready = send::prepare(&ctx, &plan).unwrap();
        let interrupts = if listening {
            Ok(async || ())
        } else {
            Err(std::io::Error::other("no signal handler"))
        };
        let mut printed = String::new();
        let say = |o: &Output| printed.push_str(&o[0].text);
        let rc = runtime.block_on(upload::transmit(&ctx, ready, plan, say, interrupts));
        assert!(printed.contains(says), "{printed}");
        assert_eq!(rc, 1);
        assert_eq!(server.state().logins, 0);
        assert!(Records::new(&t.0).unfinished().unwrap().is_empty());
    }
}

#[test]
fn a_second_cli_interrupt_cuts_the_file_and_a_third_leaves_the_cleanup_alone() {
    let (runtime, server) = local(SftpBehavior {
        stall_after: Some(1),
        ..Default::default()
    });
    let t = TempDir::new();
    t.write("batch/clip.mp4", &vec![1; 1 << 20]);
    let ctx = context(&t, server.port, "en_US");
    let plan = review(&ctx, &t).plan.unwrap();
    let ready = send::prepare(&ctx, &plan).unwrap();
    let mut presses = 0;
    let signal = async || {
        if presses == 3 {
            std::future::pending::<()>().await;
        }
        assert!(
            server
                .saw(|s| s.files.get("clip.mp4").is_some_and(|f| !f.is_empty()))
                .await
        );
        presses += 1;
    };
    let mut printed = Vec::new();
    let rc = runtime.block_on(async {
        tokio::time::timeout(
            Duration::from_secs(15),
            upload::transmit(
                &ctx,
                ready,
                plan,
                |o| printed.extend(o.iter().map(|l| l.text.clone())),
                Ok(signal),
            ),
        )
        .await
        .unwrap()
    });
    assert_eq!((rc, presses), (1, 3));
    assert_eq!(printed.iter().filter(|s| s.contains("Stopping")).count(), 1);
    let line = |text| printed.iter().position(|s| s.contains(text)).unwrap();
    assert!(line("Press Ctrl+C again") < line("Stopping and checking"));
    assert!(line("Stopping and checking") < line("Upload stopped"));
    assert_eq!(
        server.state().requests,
        ["open clip.mp4", "remove clip.mp4"]
    );
    assert!(server.state().files.is_empty());
}

#[test]
fn one_cli_interrupt_finishes_the_file_in_progress_and_starts_no_other() {
    let (runtime, server) = local(SftpBehavior {
        write_pause: Some(Duration::from_millis(20)),
        ..Default::default()
    });
    let t = TempDir::new();
    t.write("batch/first.mp4", &vec![1; 1 << 20]);
    t.write("batch/second.mp4", b"second");
    let ctx = context(&t, server.port, "en_US");
    let plan = review(&ctx, &t).plan.unwrap();
    let ready = send::prepare(&ctx, &plan).unwrap();
    let mut presses = 0;
    let signal = async || {
        if presses == 1 {
            std::future::pending::<()>().await;
        }
        assert!(server.saw(|s| s.files.contains_key("first.mp4")).await);
        presses += 1;
    };
    let mut printed = Vec::new();
    let say = |o: &Output| printed.extend(o.iter().map(|l| l.text.clone()));
    let rc = runtime.block_on(async {
        let sending = upload::transmit(&ctx, ready, plan, say, Ok(signal));
        tokio::time::timeout(Duration::from_secs(15), sending)
            .await
            .unwrap()
    });
    assert_eq!(rc, 1);
    assert_eq!(
        server.state().requests,
        ["open first.mp4", "close first.mp4"]
    );
    assert_eq!(server.state().files["first.mp4"], vec![1; 1 << 20]);
    assert!(printed.iter().any(|s| s.contains("Press Ctrl+C again")));
    assert!(
        !printed.iter().any(|s| s.contains("partial")),
        "{printed:?}"
    );
    let record = Records::new(&t.0).unfinished().unwrap().remove(0);
    let states = record.files()["adobe"].iter().map(|e| &e.status);
    assert!(states.eq([&Status::Sent, &Status::Pending]));
}

#[test]
fn a_blocked_agency_does_not_prevent_a_second_one_from_finishing() {
    let (_first, blocked) = local(SftpBehavior {
        refuse_sftp: true,
        ..Default::default()
    });
    let (_second, server) = local(SftpBehavior::default());
    let t = TempDir::new();
    t.write("batch/clip.mp4", &vec![5; 2_000_000]);
    let mut ctx = context(&t, blocked.port, "en_US");
    accounts::save(
        &mut ctx,
        find("vecteezy").unwrap(),
        USER,
        PASSWORD,
        &format!("127.0.0.1:{}", server.port),
        false,
    )
    .unwrap();
    let req = upload::Request {
        yes: true,
        to: vec!["adobe".into(), "vecteezy".into()],
        ..request(&t)
    };
    let mut lines = Vec::new();
    let rc = upload::run(
        &ctx,
        &req,
        false,
        |o| lines.extend(o.iter().map(|l| l.text.clone())),
        || unreachable!(),
    );
    assert_eq!(rc, 1, "{lines:?}");
    assert_eq!(server.state().whole, ["clip.mp4"]);
    assert!(blocked.state().files.is_empty());
    assert!(
        lines
            .iter()
            .any(|s| s.contains("Adobe Stock") && s.contains("SFTP"))
    );
    assert!(lines.iter().any(|s| s.contains("Vecteezy  1 sent")));
    let record = Records::new(&t.0).unfinished().unwrap().remove(0);
    assert_eq!(record.files()["adobe"][0].status, Status::Pending);
    assert_eq!(record.files()["vecteezy"][0].status, Status::Sent);
    let log = logs(&t);
    assert!(log.lines().any(|line| line.contains("upload_end")
        && line.contains("vecteezy")
        && line.contains("\"ok\"")));
}

#[test]
fn a_retry_cannot_hide_the_files_waiting_at_another_agency() {
    let (_first, blocked) = local(SftpBehavior {
        refuse_sftp: true,
        ..Default::default()
    });
    let (_second, server) = local(SftpBehavior::default());
    server.state().files.insert("taken.mp4".into(), vec![1]);
    let t = TempDir::new();
    t.write("batch/taken.mp4", &vec![7; 2_000_000]);
    let mut ctx = context(&t, blocked.port, "en_US");
    accounts::save(
        &mut ctx,
        find("vecteezy").unwrap(),
        USER,
        PASSWORD,
        &format!("127.0.0.1:{}", server.port),
        false,
    )
    .unwrap();
    let mut w = UploadWizard::new(&ctx, t.0.join("batch").to_str().unwrap());
    for code in [
        KeyCode::Enter,
        KeyCode::Char(' '),
        KeyCode::Down,
        KeyCode::Char(' '),
        KeyCode::Down,
        KeyCode::Enter,
        KeyCode::Enter,
    ] {
        w.on_key(&ctx, key(code));
    }
    confirm_send(&mut w, &ctx);
    wait(&mut w, &ctx);
    server.state().files.remove("taken.mp4");
    w.on_key(&ctx, key(KeyCode::Char('1')));
    w.on_key(&ctx, key(KeyCode::Enter));
    confirm_send(&mut w, &ctx);
    wait(&mut w, &ctx);
    let shown = screen(&w, &ctx);
    assert_eq!(server.state().whole, ["taken.mp4"]);
    assert_eq!(blocked.state().logins, 1);
    assert!(
        shown.contains("Upload incomplete")
            && shown.contains("1 not sent")
            && shown.contains("/upload"),
        "{shown}"
    );
}

#[test]
fn a_later_attempt_invalidates_the_earlier_retry_menu_even_with_the_same_failure() {
    let (_runtime, server) = local(SftpBehavior {
        refuse_open: true,
        ..Default::default()
    });
    let t = TempDir::new();
    t.write("batch/taken.mp4", b"one");
    let ctx = context(&t, server.port, "en_US");
    let mut w = review(&ctx, &t);
    w.on_key(&ctx, key(KeyCode::Enter));
    confirm_send(&mut w, &ctx);
    wait(&mut w, &ctx);
    let mut second = UploadWizard::new(&ctx, "");
    for _ in 0..3 {
        second.on_key(&ctx, key(KeyCode::Enter));
    }
    confirm_send(&mut second, &ctx);
    wait(&mut second, &ctx);
    assert_eq!(server.state().logins, 2);
    let step = w.on_key(&ctx, key(KeyCode::Char('1')));
    assert_eq!(w.screen, Screen::Summary);
    assert!(step.print.iter().any(|l| l.text.contains("changed")));
}

#[test]
fn a_late_stop_does_not_change_a_fully_confirmed_result() {
    let t = TempDir::new();
    let ctx = context(&t, 1, "en_US");
    let mut batch = sample(&t, "adobe");
    let state = State::Done {
        size: 2_000_000,
        outcome: Outcome::Sent {
            resumed: None,
            by_size: false,
        },
        took: Duration::from_secs(1),
        trickled: false,
    };
    batch.event(
        &ctx,
        Event::File {
            agency: "adobe",
            index: 0,
            attempt: 1,
            state,
        },
        false,
        &mut Vec::new(),
    );
    batch.stop = Some(Stop::Now);
    batch.event(&ctx, Event::Finished, false, &mut Vec::new());
    assert!(batch.success());
    assert!(
        batch.summary(&ctx.msgs)[0]
            .text
            .starts_with("Upload finished")
    );
}

#[test]
fn retry_reviews_only_this_runs_failures_without_resending_successes() {
    let (_runtime, server) = local(SftpBehavior::default());
    server.state().files.insert("taken.mp4".into(), vec![42]);
    let t = TempDir::new();
    t.write("batch/taken.mp4", b"retry");
    t.write("batch/other.mp4", b"done");
    let ctx = context(&t, server.port, "en_US");
    let mut w = review(&ctx, &t);
    w.on_key(&ctx, key(KeyCode::Char('1')));
    confirm_send(&mut w, &ctx);
    wait(&mut w, &ctx);
    let shown = screen(&w, &ctx);
    assert!(
        shown.contains("1 sent · 1 failed") && shown.contains("Retry failed files (1)"),
        "{shown}"
    );
    assert_eq!(server.state().files["taken.mp4"], [42]);
    let details = w.on_key(&ctx, key(KeyCode::Char('2')));
    assert!(details.expand);
    assert_eq!(details.print.len(), 1);
    assert!(
        details.print[0].text.contains("taken.mp4")
            && details.print[0].text.contains("already at the agency")
    );
    t.write("batch/new.mp4", b"new");
    w.on_key(&ctx, key(KeyCode::Char('1')));
    assert_eq!(w.screen, Screen::Review);
    assert_eq!(w.plan.as_ref().unwrap().previews()[0].bytes, 5);
    w.on_key(&ctx, key(KeyCode::Enter));
    assert!(screen(&w, &ctx).contains("1 file"));
    w.on_key(&ctx, key(KeyCode::Esc));
    assert_eq!(w.screen, Screen::Review);
    assert_eq!(server.state().logins, 1);
    w.on_key(&ctx, key(KeyCode::Esc));
    assert_eq!(w.screen, Screen::Summary);
    server.state().files.remove("taken.mp4");
    w.on_key(&ctx, key(KeyCode::Char('1')));
    w.on_key(&ctx, key(KeyCode::Enter));
    confirm_send(&mut w, &ctx);
    wait(&mut w, &ctx);
    assert!(screen(&w, &ctx).contains("Upload finished"));
    assert_eq!(server.state().whole, ["other.mp4", "taken.mp4"]);
    assert!(Records::new(&t.0).unfinished().unwrap().is_empty());
}

fn sent_to_dreamstime(t: &TempDir) -> PathBuf {
    let video = t.write("batch/clip.mp4", &xspace_upload::testing::mp4());
    let csv = t.write(
        "rows.csv",
        b"Filename,Title,Description,Keywords\nclip.mp4,Sunrise,Clear sky,light",
    );
    let mut plan = Plan::new(
        Some(&t.0),
        &[Source {
            path: video,
            subfolders: false,
        }],
        &[vec![find("dreamstime").unwrap(), find("adobe").unwrap()]],
        Mode::Remaining,
    )
    .unwrap();
    plan.check_metadata(Some(&csv), &std::sync::atomic::AtomicBool::new(false))
        .unwrap();
    drop(plan.reserve().unwrap());
    let (path, mut record) = tests::record(t);
    record["files"]["dreamstime"][0]["status"] = "sent".into();
    paths::write_private(&path, &serde_json::to_vec(&record).unwrap()).unwrap();
    csv
}

#[test]
fn repeating_the_cli_command_checks_the_csv_only_if_dreamstime_still_needs_it() {
    let (_runtime, server) = local(SftpBehavior::default());
    let t = TempDir::new();
    let ctx = context(&t, server.port, "en_US");
    let csv = sent_to_dreamstime(&t);
    fs::remove_file(&csv).unwrap();
    let mut req = upload::Request {
        to: vec!["dreamstime".into(), "adobe".into()],
        dreamstime_csv: Some(csv),
        yes: true,
        all: true,
        ..request(&t)
    };
    let run =
        |request: &upload::Request| upload::run(&ctx, request, false, |_| (), || unreachable!());
    assert_eq!(run(&req), 2);
    assert_eq!(server.state().logins, 0);
    req.all = false;
    server.state().files.insert("clip.mp4".into(), vec![0]);
    assert_eq!(run(&req), 1);
    server.state().files.remove("clip.mp4");
    assert_eq!(run(&req), 0);
    assert_eq!(server.state().whole, ["clip.mp4"]);
    assert!(Records::new(&t.0).unfinished().unwrap().is_empty());
}

#[test]
fn switching_from_all_to_the_rest_hides_the_unneeded_csv() {
    let t = TempDir::new();
    let mut ctx = context(&t, 1, "en_US");
    accounts::save(
        &mut ctx,
        find("dreamstime").unwrap(),
        USER,
        PASSWORD,
        "127.0.0.1:1",
        false,
    )
    .unwrap();
    let csv = sent_to_dreamstime(&t);
    let mut w = UploadWizard::new(&ctx, t.0.join("batch").to_str().unwrap());
    use KeyCode::*;
    for code in [
        Enter,
        Char(' '),
        Down,
        Char(' '),
        Down,
        Enter,
        Char('2'),
        Char('2'),
        Char('2'),
    ] {
        w.on_key(&ctx, key(code));
    }
    assert_eq!(w.screen, Screen::CsvPath);
    w.on_paste(&ctx, csv.to_str().unwrap());
    w.on_key(&ctx, key(Enter));
    assert!(screen(&w, &ctx).contains("1 MP4 matched"));
    fs::remove_file(csv).unwrap();
    for code in [Esc, Enter, Char('1')] {
        w.on_key(&ctx, key(code));
    }
    let shown = screen(&w, &ctx);
    assert_eq!(w.screen, Screen::Review, "{shown}");
    assert!(w.review.items[SEND].enabled, "{shown}");
    assert!(shown.contains("Already sent: 1"), "{shown}");
    assert!(
        !shown.contains("CSV") && !shown.contains("metadata"),
        "{shown}"
    );
}

#[test]
fn a_retry_for_another_agency_does_not_need_the_finished_dreamstime_csv() {
    let (_runtime, server) = local(SftpBehavior::default());
    let t = TempDir::new();
    let ctx = context(&t, server.port, "en_US");
    let original = xspace_upload::testing::mp4();
    let csv = sent_to_dreamstime(&t);
    fs::remove_file(csv).unwrap();
    server.state().files.insert("clip.mp4".into(), vec![0]);
    let mut w = UploadWizard::new(&ctx, "");
    w.on_key(&ctx, key(KeyCode::Enter));
    for _ in 0..2 {
        w.on_key(&ctx, key(KeyCode::Char('1')));
        let shown = screen(&w, &ctx);
        assert_eq!(w.screen, Screen::Review, "{shown}");
        assert!(
            w.review.items[SEND].enabled && w.review.items.len() == 3,
            "{shown}"
        );
        assert!(
            !shown.contains("CSV") && !shown.contains("rows.csv"),
            "{shown}"
        );
        w.on_key(&ctx, key(KeyCode::Enter));
        confirm_send(&mut w, &ctx);
        wait(&mut w, &ctx);
        assert_eq!(w.screen, Screen::Summary);
        if !w.task.as_ref().unwrap().batch.success() {
            server.state().files.remove("clip.mp4");
        }
    }
    assert!(w.task.as_ref().unwrap().batch.success());
    assert_eq!(server.state().files["clip.mp4"], original);
    assert_eq!(server.state().whole, ["clip.mp4"]);
    assert!(Records::new(&t.0).unfinished().unwrap().is_empty());
}

#[test]
fn ctrl_c_and_escape_offer_choices_and_cleanup_outlives_the_stop_key() {
    let (runtime, server) = local(SftpBehavior {
        stall_after: Some(1),
        ..Default::default()
    });
    let t = TempDir::new();
    t.write("batch/large.mp4", &vec![1; 1 << 20]);
    t.write("batch/small.mp4", b"pending");
    let mut ctx = context(&t, server.port, "id_ID");
    let mut dialog = Dialog::Upload(Box::new(review(&ctx, &t)));
    dialog.on_key(&mut ctx, key(KeyCode::Enter));
    let Dialog::Upload(wizard) = &mut dialog else {
        unreachable!()
    };
    confirmation(wizard, &ctx);
    dialog.on_key(&mut ctx, key(KeyCode::Char('2')));
    assert!(
        runtime.block_on(server.saw(|s| s.files.get("large.mp4").is_some_and(|f| !f.is_empty())))
    );
    let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
    assert!(!dialog.on_key(&mut ctx, ctrl_c).close);
    let stop = draw(dialog.view(&ctx, &Styles::new(false), 80));
    assert!(
        stop.contains("Hentikan upload?") && stop.contains("3. Lanjutkan upload"),
        "{stop}"
    );
    assert!(dialog.busy());
    assert!(!dialog.tick(&ctx).close);
    for code in [
        KeyCode::Esc,
        KeyCode::Esc,
        KeyCode::Char('3'),
        KeyCode::Esc,
        KeyCode::Char('1'),
    ] {
        assert!(!dialog.on_key(&mut ctx, key(code)).close);
    }
    assert!(draw(dialog.view(&ctx, &Styles::new(false), 80)).contains("Menyelesaikan"));
    assert!(!dialog.on_key(&mut ctx, ctrl_c).close);
    assert!(!dialog.on_key(&mut ctx, key(KeyCode::Char('2'))).close);
    assert!(!dialog.on_key(&mut ctx, ctrl_c).close);
    assert!(dialog.busy());
    assert!(draw(dialog.view(&ctx, &Styles::new(false), 80)).contains("memeriksa sisa"));
    let Dialog::Upload(mut w) = dialog else {
        unreachable!()
    };
    let lines = wait(&mut w, &ctx);
    assert!(lines.iter().any(|l| l.text.contains("Upload dihentikan")));
    assert!(server.state().files.is_empty());
    assert_eq!(
        server.state().requests,
        ["open large.mp4", "remove large.mp4"]
    );
    let upload = Records::new(&t.0).unfinished().unwrap().remove(0);
    assert!(
        upload.files()["adobe"]
            .iter()
            .all(|e| e.status == Status::Pending)
    );
    assert!(w.on_key(&ctx, key(KeyCode::Esc)).close);
}

#[test]
fn finishing_while_the_stop_dialog_is_open_replaces_it_with_the_summary() {
    let (_runtime, server) = local(SftpBehavior::default());
    let t = TempDir::new();
    t.write("batch/test.mp4", b"ok");
    let ctx = context(&t, server.port, "en_US");
    let mut w = review(&ctx, &t);
    w.on_key(&ctx, key(KeyCode::Enter));
    confirm_send(&mut w, &ctx);
    w.on_key(&ctx, key(KeyCode::Esc));
    assert!(screen(&w, &ctx).contains("Stop uploading?"));
    wait(&mut w, &ctx);
    assert!(w.task.unwrap().batch.success());
}

#[test]
fn a_soft_stop_finishes_only_the_current_file_and_preserves_the_rest() {
    let (runtime, server) = local(SftpBehavior {
        close_pause: Some(Duration::from_millis(400)),
        ..Default::default()
    });
    let t = TempDir::new();
    t.write("batch/large.mp4", b"larger");
    t.write("batch/small.mp4", b"x");
    let ctx = context(&t, server.port, "en_US");
    let mut w = review(&ctx, &t);
    w.on_key(&ctx, key(KeyCode::Enter));
    confirm_send(&mut w, &ctx);
    assert!(runtime.block_on(server.saw(|s| s.files.contains_key("large.mp4"))));
    w.on_key(&ctx, key(KeyCode::Esc));
    w.on_key(&ctx, key(KeyCode::Enter));
    wait(&mut w, &ctx);
    assert_eq!(server.state().whole, ["large.mp4"]);
    assert_eq!(
        w.task.as_ref().unwrap().batch.stop,
        Some(Stop::AfterCurrent)
    );
    assert!(screen(&w, &ctx).contains("1 sent · 0 failed · 1 not sent"));
    let mut resumed = UploadWizard::new(&ctx, "");
    assert_eq!(resumed.screen, Screen::History);
    resumed.on_key(&ctx, key(KeyCode::Enter));
    resumed.on_key(&ctx, key(KeyCode::Enter));
    assert_eq!(resumed.plan.as_ref().unwrap().previews()[0].bytes, 1);
    resumed.on_key(&ctx, key(KeyCode::Enter));
    let shown = confirmation(&mut resumed, &ctx);
    assert!(
        shown.contains("Adobe Stock") && shown.contains("1 file") && !shown.contains("2 files"),
        "{shown}"
    );
    resumed.on_key(&ctx, key(KeyCode::Char('2')));
    wait(&mut resumed, &ctx);
    assert_eq!(server.state().whole, ["large.mp4", "small.mp4"]);
}

fn request(t: &TempDir) -> upload::Request {
    upload::Request {
        sources: vec![t.0.join("batch")],
        to: vec!["adobe".into()],
        dreamstime_csv: None,
        subfolders: false,
        all: false,
        dry_run: false,
        yes: false,
    }
}

struct NoRead;
impl Store for NoRead {
    fn get(&self, _: &str) -> Result<Option<String>, String> {
        panic!("unexpected password read")
    }
    fn set(&self, _: &str, _: &str) -> Result<(), String> {
        unreachable!()
    }
    fn delete(&self, _: &str) -> Result<(), String> {
        unreachable!()
    }
}

#[test]
fn preview_cancel_invalid_source_and_missing_account_do_not_open_passwords() {
    let t = TempDir::new();
    t.write("batch/one.mp4", b"one");
    let mut ctx = context(&t, 1, "en_US");
    ctx.store = Box::new(NoRead);
    let mut req = request(&t);
    let no_prompt = || -> std::io::Result<String> { panic!("unexpected prompt") };
    assert_eq!(upload::run(&ctx, &req, false, |_| (), no_prompt), 0);
    req.dry_run = true;
    req.yes = true;
    assert_eq!(upload::run(&ctx, &req, true, |_| (), no_prompt), 0);
    req.dry_run = false;
    req.yes = false;
    for answer in ["", "\n", "n", "yes no"] {
        assert_eq!(
            upload::run(&ctx, &req, true, |_| (), || Ok(answer.into())),
            1
        );
    }
    req.yes = true;
    req.to.push("shutterstock".into());
    assert_eq!(upload::run(&ctx, &req, false, |_| (), no_prompt), 2);
    req.to.pop();
    req.sources.push(t.0.join("absent"));
    assert_eq!(upload::run(&ctx, &req, false, |_| (), no_prompt), 2);
    req.sources.pop();
    for connections in [0, 9] {
        ctx.config.upload.as_mut().unwrap().connections = Some(connections);
        assert_eq!(upload::run(&ctx, &req, false, |_| (), no_prompt), 2);
    }
    assert!(!paths::uploads_dir(&t.0).exists());
}

#[test]
fn both_interfaces_send_originals_by_default_and_only_embed_after_confirmation() {
    use xspace_upload::{
        metadata::{match_csv, mp4},
        testing::FtpsServer,
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let bytes = xspace_upload::testing::mp4();
    let sheet = b"Filename,Title,Description,Keywords\nclip.mp4,Coast,Ocean waves,beach;water";
    let row = match_csv(sheet, &["clip.mp4"]).unwrap().videos.remove(0);
    let mut media = bytes.as_slice();
    let mut tagged = mp4::prepare(&mut media, bytes.len() as u64, &row)
        .unwrap()
        .bytes;
    tagged.extend_from_slice(media);
    for (shell, embed) in [(true, false), (true, true), (false, false), (false, true)] {
        let t = TempDir::new();
        let source = t.write("batch/clip.mp4", &bytes);
        let csv = t.write("rows.csv", sheet);
        let mut ctx = Ctx::new(Some(t.0.clone()), Some("en_US".into()), None);
        let server = runtime.block_on(FtpsServer::local(&ctx.trust().unwrap()));
        accounts::save(
            &mut ctx,
            find("dreamstime").unwrap(),
            USER,
            PASSWORD,
            &format!("127.0.0.1:{}", server.port),
            false,
        )
        .unwrap();
        let remote = "/video/clip.mp4";
        if shell {
            let mut w = review(&ctx, &t);
            if embed {
                for code in [KeyCode::Char('2'), KeyCode::Char('2')] {
                    w.on_key(&ctx, key(code));
                }
                w.on_paste(&ctx, csv.to_str().unwrap());
                w.on_key(&ctx, key(KeyCode::Enter));
                assert!(screen(&w, &ctx).contains("1 MP4 matched"));
            }
            assert!(server.uploaded(remote).is_none());
            assert!(Records::new(&t.0).unfinished().unwrap().is_empty());
            w.on_key(&ctx, key(KeyCode::Char('1')));
            confirm_send(&mut w, &ctx);
            wait(&mut w, &ctx);
            assert!(
                w.task.as_ref().unwrap().batch.success(),
                "{}",
                screen(&w, &ctx)
            );
        } else {
            let req = upload::Request {
                dreamstime_csv: embed.then_some(csv),
                to: vec!["dreamstime".into()],
                yes: true,
                ..request(&t)
            };
            assert_eq!(upload::run(&ctx, &req, false, |_| (), || unreachable!()), 0);
        }
        let expected = if embed { &tagged } else { &bytes };
        assert_eq!(server.uploaded(remote).as_ref(), Some(expected));
        assert_eq!(fs::read(source).unwrap(), bytes);
        let logged = logs(&t);
        for value in [
            "clip.mp4",
            "rows.csv",
            "Coast",
            "Ocean waves",
            "beach",
            "sha256",
        ] {
            assert!(!logged.contains(value));
        }
        for event in ["upload_start", "upload_file", "upload_end"] {
            let data: serde_json::Value = logged
                .lines()
                .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
                .find(|v| v["event"] == event)
                .unwrap();
            assert_eq!(data["bytes"], expected.len());
        }
    }
}

#[test]
fn a_csv_error_or_an_edit_during_confirmation_never_reads_a_password() {
    let t = TempDir::new();
    t.write("batch/one.mp4", &xspace_upload::testing::mp4());
    let csv = t.write(
        "rows.csv",
        b"Filename,Title,Description,Keywords\none.mp4,First,Light,day",
    );
    let mut ctx = context(&t, 1, "en_US");
    accounts::save(
        &mut ctx,
        find("dreamstime").unwrap(),
        USER,
        PASSWORD,
        "127.0.0.1:1",
        false,
    )
    .unwrap();
    ctx.store = Box::new(NoRead);
    let mut req = upload::Request {
        to: vec!["dreamstime".into(), "adobe".into()],
        dreamstime_csv: Some(csv.clone()),
        ..request(&t)
    };
    let mut lines = Vec::new();
    let rc = upload::run(
        &ctx,
        &req,
        true,
        |o| lines.extend(o.iter().map(|l| l.text.clone())),
        || {
            fs::write(
                &csv,
                b"Filename,Title,Description,Keywords\none.mp4,Other,Light,day",
            )?;
            Ok("yes".into())
        },
    );
    assert_eq!(rc, 2);
    assert!(lines.last().unwrap().contains("CSV changed"));
    req.yes = true;
    req.dry_run = true;
    assert_eq!(upload::run(&ctx, &req, false, |_| (), || unreachable!()), 0);
    fs::remove_file(csv).unwrap();
    req.dry_run = false;
    assert_eq!(upload::run(&ctx, &req, false, |_| (), || unreachable!()), 2);
    assert!(!paths::uploads_dir(&t.0).exists());
}

#[tokio::test]
async fn a_csv_change_after_password_lookup_is_still_an_input_error() {
    let t = TempDir::new();
    let mut ctx = Ctx::new(Some(t.0.clone()), Some("en_US".into()), None);
    let server = xspace_upload::testing::FtpsServer::local(&ctx.trust().unwrap()).await;
    let ds = find("dreamstime").unwrap();
    accounts::save(
        &mut ctx,
        ds,
        USER,
        PASSWORD,
        &format!("127.0.0.1:{}", server.port),
        false,
    )
    .unwrap();
    let video = t.write("batch/clip.mp4", &xspace_upload::testing::mp4());
    let csv = t.write(
        "rows.csv",
        b"Filename,Title,Description,Keywords\nclip.mp4,Coast,Ocean waves,water",
    );
    let mut plan = Plan::new(
        Some(&t.0),
        &[Source {
            path: video,
            subfolders: false,
        }],
        &[vec![ds]],
        Mode::Remaining,
    )
    .unwrap();
    plan.check_metadata(Some(&csv), &std::sync::atomic::AtomicBool::new(false))
        .unwrap();
    let ready = send::prepare(&ctx, &plan).unwrap();
    fs::remove_file(csv).unwrap();
    let mut printed = String::new();
    let rc = upload::transmit(
        &ctx,
        ready,
        plan,
        |lines| printed.push_str(&lines[0].text),
        Ok(async || std::future::pending().await),
    )
    .await;
    assert!(printed.contains("CSV changed"), "{printed}");
    assert_eq!(rc, 2);
    assert!(!paths::uploads_dir(&t.0).exists());
    assert!(server.uploaded("/video/clip.mp4").is_none());
}

#[test]
fn the_most_connections_are_allowed() {
    let t = TempDir::new();
    t.write("batch/one.mp4", b"one");
    let mut ctx = context(&t, 1, "en_US");
    ctx.config.upload.as_mut().unwrap().connections = Some(MAX_CONNECTIONS);
    let w = review(&ctx, &t);
    assert!(send::prepare(&ctx, w.plan.as_ref().unwrap()).is_ok());
}

#[test]
fn the_last_review_cannot_send_through_a_lock_taken_in_another_window() {
    let (_runtime, server) = local(SftpBehavior::default());
    let t = TempDir::new();
    t.write("batch/one.mp4", b"one");
    let ctx = context(&t, server.port, "en_US");
    let mut first = review(&ctx, &t);
    let lock = review(&ctx, &t).plan.unwrap().reserve().unwrap();
    let release = tests::hold(&mut first);
    first.on_key(&ctx, key(KeyCode::Enter));
    let step = confirm_send(&mut first, &ctx);
    // The new review is made from the second screen: there's no plan to show meanwhile.
    assert_eq!(first.screen, Screen::Targets);
    assert!(screen(&first, &ctx).contains("Reading the files…"));
    drop(release);
    tests::settle(&mut first, &ctx);
    assert!(step.print.iter().any(|l| l.text.contains("in use")));
    assert!(screen(&first, &ctx).contains("Another window"));
    assert!(!first.review.items[SEND].enabled);
    drop(lock);
    first.on_key(&ctx, key(KeyCode::Char('1')));
    assert!(!first.busy());
    assert_eq!(server.state().logins, 0);
}

#[test]
fn cli_confirms_once_then_streams_a_line_for_every_result_before_the_summary() {
    let (_runtime, server) = local(SftpBehavior::default());
    let t = TempDir::new();
    t.write("batch/a.mp4", b"one");
    t.write("batch/b.mp4", b"two");
    let ctx = context(&t, server.port, "id_ID");
    let mut req = request(&t);
    let mut printed = Vec::new();
    let rc = upload::run(
        &ctx,
        &req,
        true,
        |o| printed.extend(o.iter().map(|l| l.text.clone())),
        || {
            assert_eq!(server.state().logins, 0);
            assert!(!paths::uploads_dir(&t.0).exists());
            Ok("YA\n".into())
        },
    );
    assert_eq!(rc, 0, "{printed:?}");
    assert_eq!(printed.iter().filter(|t| t.contains("Ketik ya")).count(), 1);
    assert_eq!(
        printed.iter().filter(|t| t.ends_with("· Terkirim")).count(),
        2
    );
    assert!(printed.last().unwrap().contains("2 terkirim"));
    assert_eq!(server.state().whole, ["a.mp4", "b.mp4"]);
    printed.clear();
    req.yes = true;
    let rc = upload::run(
        &ctx,
        &req,
        false,
        |o| printed.extend(o.iter().map(|l| l.text.clone())),
        || panic!("--yes must not read stdin"),
    );
    assert_eq!(rc, 1, "{printed:?}");
    assert_eq!(printed.iter().filter(|t| t.contains("· Gagal:")).count(), 2);
    assert!(printed.last().unwrap().contains("/upload"));
    assert_eq!(server.state().whole.len(), 2);
}

fn sample(t: &TempDir, agency: &str) -> send::Batch {
    t.write("batch/clip.mp4", &vec![1; 2_000_000]);
    let source = Source {
        path: t.0.join("batch"),
        subfolders: false,
    };
    let plan = Plan::new(
        None,
        &[source],
        &[vec![find(agency).unwrap()]],
        Mode::Remaining,
    )
    .unwrap();
    send::Batch::new(&plan)
}

#[test]
fn progress_is_absolute_retries_reset_it_and_only_codes_reach_the_log() {
    let t = TempDir::new();
    let ctx = context(&t, 1, "id_ID");
    let mut batch = sample(&t, "shutterstock");
    let agency = "shutterstock";
    let took = Duration::from_secs(2);
    let mut lines = Vec::new();
    let file = |attempt, state| Event::File {
        agency,
        index: 0,
        attempt,
        state,
    };
    batch.event(
        &ctx,
        Event::Connected {
            agency,
            took,
            tls: Some(TlsVersion::Tls12),
        },
        true,
        &mut lines,
    );
    for bytes in [500_000, 1_200_000] {
        batch.event(
            &ctx,
            file(
                1,
                State::Progress {
                    bytes,
                    bps: 1000,
                    slow: true,
                },
            ),
            true,
            &mut lines,
        );
    }
    assert_eq!(batch.rows[0].transferred(), 1_200_000);
    let shown = draw(progress::progress(
        &ctx.msgs,
        &batch,
        &Styles::new(false),
        76,
    ));
    assert!(
        shown.contains("Lambat: clip.mp4") && shown.contains("1,2 MB/2,0 MB"),
        "{shown}"
    );
    batch.event(
        &ctx,
        file(
            1,
            State::Retrying {
                error: Failure::Trickle,
                after: Duration::from_secs(1),
            },
        ),
        true,
        &mut lines,
    );
    assert_eq!(batch.rows[0].transferred(), 0);
    batch.event(&ctx, file(2, State::Started), true, &mut lines);
    batch.event(
        &ctx,
        file(
            2,
            State::Done {
                size: 2_000_000,
                outcome: Outcome::Sent {
                    resumed: Some(true),
                    by_size: false,
                },
                took,
                trickled: true,
            },
        ),
        true,
        &mut lines,
    );
    batch.event(&ctx, Event::Finished, true, &mut lines);
    assert_eq!(batch.rows[0].transferred(), 2_000_000);
    assert_eq!(lines.len(), 1);
    assert!(batch.success());
    let log = logs(&t);
    assert!(!log.contains("clip.mp4"));
    let events: Vec<serde_json::Value> = log
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    assert!(events.iter().any(|v| v["tls"] == "1.2"));
    assert!(
        events
            .iter()
            .any(|v| v["reason"] == "trickle" && v["attempt"] == 1)
    );
    assert!(events.iter().any(|v| v["attempt"] == 2
        && v["bytes"] == 2_000_000
        && v["bps"] == 1_000_000
        && v["resumed"] == true
        && v["trickled"] == true));
}

#[test]
fn totals_and_logs_follow_each_agencys_wire_length_not_the_scan() {
    let t = TempDir::new();
    let ctx = context(&t, 1, "en_US");
    let clip = xspace_upload::testing::mp4();
    let path = t.write("batch/clip.mp4", &clip);
    let csv = t.write(
        "input.csv",
        b"Filename,Title,Description,Keywords\nclip.mp4,Clear skies,Blue clouds,summer",
    );
    let mut plan = Plan::new(
        None,
        &[Source {
            path,
            subfolders: false,
        }],
        &[vec![find("dreamstime").unwrap(), find("adobe").unwrap()]],
        Mode::Remaining,
    )
    .unwrap();
    plan.check_metadata(Some(&csv), &std::sync::atomic::AtomicBool::new(false))
        .unwrap();
    let wire = plan.previews()[0].bytes;
    let original = clip.len() as u64;
    assert!(wire > original);
    for failed in [false, true] {
        let mut batch = send::Batch::new(&plan);
        for (i, agency, size) in [(0, "dreamstime", wire), (1, "adobe", original)] {
            let outcome = if failed {
                Outcome::Failed(Failure::Changed)
            } else {
                Outcome::Sent {
                    resumed: None,
                    by_size: false,
                }
            };
            let state = State::Done {
                size,
                outcome,
                took: Duration::from_secs(1),
                trickled: false,
            };
            batch.event(
                &ctx,
                Event::File {
                    agency,
                    index: 0,
                    attempt: 1,
                    state,
                },
                false,
                &mut Vec::new(),
            );
            let row = &batch.rows[i];
            assert_eq!(row.bytes, size);
            assert_eq!(row.sent_bytes, if failed { 0 } else { size });
            assert_eq!(row.failed_bytes, if failed { size } else { 0 });
        }
        batch.event(&ctx, Event::Finished, false, &mut Vec::new());
        assert_eq!(batch.success(), !failed);
    }
    let log = logs(&t);
    for private in [
        "input.csv",
        "clip.mp4",
        "Clear skies",
        "Blue clouds",
        "summer",
    ] {
        assert!(!log.contains(private));
    }
    let events: Vec<serde_json::Value> = log
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    for (agency, size) in [("dreamstime", wire), ("adobe", original)] {
        let files: Vec<_> = events
            .iter()
            .filter(|v| v["event"] == "upload_file" && v["agency"] == agency)
            .collect();
        assert_eq!(files.len(), 2);
        assert!(files.iter().all(|v| v["bytes"] == size));
        assert!(files.iter().any(|v| v["bps"] == size));
        assert!(
            events
                .iter()
                .any(|v| v["event"] == "upload_end" && v["agency"] == agency && v["bytes"] == size)
        );
    }
}

#[test]
fn an_unconfirmed_or_unclean_transfer_is_never_a_retry_choice() {
    let t = TempDir::new();
    let ctx = context(&t, 1, "en_US");
    let held = Held {
        cause: "timeout",
        found: "absent",
    };
    for error in [Failure::Unconfirmed(held), Failure::Cleanup(held, None)] {
        let mut batch = sample(&t, "adobe");
        let state = State::Done {
            size: 2_000_000,
            outcome: Outcome::Failed(error),
            took: Duration::ZERO,
            trickled: false,
        };
        batch.event(
            &ctx,
            Event::File {
                agency: "adobe",
                index: 0,
                attempt: 1,
                state,
            },
            false,
            &mut Vec::new(),
        );
        batch.event(&ctx, Event::Finished, false, &mut Vec::new());
        assert!(batch.retry.is_empty());
        assert_eq!(batch.problems.len(), 1);
        assert!(!batch.problems[0].text.contains("net.reason."));
        assert!(!batch.success());
    }
    let logged = logs(&t);
    let told = logged.matches(r#""cause":"timeout""#).count();
    assert_eq!(told, 2, "{logged}");
    assert_eq!(logged.matches(r#""found":"absent""#).count(), 2);
}

#[test]
fn blocked_record_and_thread_errors_are_not_success_and_never_log_details() {
    let t = TempDir::new();
    let ctx = context(&t, 1, "en_US");
    let mut batch = sample(&t, "adobe");
    let mut lines = Vec::new();
    batch.event(
        &ctx,
        Event::Blocked {
            agency: "adobe",
            error: Arc::new(xspace_upload::check::Error::Internal),
        },
        false,
        &mut lines,
    );
    assert_eq!(batch.problems.len(), 1);
    batch.event(
        &ctx,
        Event::RecordError(std::io::Error::other("private-path")),
        false,
        &mut lines,
    );
    assert!(!batch.done());
    batch.finish(&ctx, true);
    assert!(!batch.success());
    let summary = batch.summary(&ctx.msgs);
    assert!(
        summary
            .iter()
            .any(|l| l.text.contains("couldn't save") || l.text.contains("Couldn't save"))
    );
    assert!(summary.iter().any(|l| l.text.contains("worker stopped")));
    assert!(!logs(&t).contains("private-path"));
}
