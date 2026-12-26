// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

use std::{fs, sync::mpsc, time::Duration};

use jpeg_encoder::{ColorType, Encoder};
use xspace_photo::{Outcome, Problem, Report, Stop};

use super::*;
use crate::ui::tests::TempDir;

pub(crate) fn image() -> Vec<u8> {
    let mut bytes = Vec::new();
    Encoder::new(&mut bytes, 97)
        .encode(&[128; 32 * 16 * 3], 32, 16, ColorType::Rgb)
        .unwrap();
    bytes
}

pub(crate) fn batch() -> (TempDir, PathBuf) {
    let t = TempDir::new();
    let folder = t.0.canonicalize().unwrap().join("new photos");
    fs::create_dir(&folder).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).unwrap();
    }
    fs::write(folder.join("one.jpg"), image()).unwrap();
    fs::write(folder.join("two.jpeg"), image()).unwrap();
    (t, folder)
}

fn request(source: PathBuf) -> Request {
    Request {
        source,
        output: None,
        yes: false,
        dry_run: false,
        max_mp: None,
    }
}

fn context() -> Ctx {
    Ctx::new(None, Some("en_US".into()), None)
}

/// Pause the real writer at the start of its first file, not at a guessed time.
pub(crate) fn paused(plan: Arc<Plan>) -> (Writer, mpsc::Sender<()>) {
    let (ready, started) = mpsc::channel();
    let (go, wait) = mpsc::channel();
    let job = Writer::spawn(Arc::new(AtomicBool::new(false)), move |stop, tx| {
        plan.write(&stop, |event| {
            tx.send(event).unwrap();
            if event == Event::Started(0) {
                ready.send(()).unwrap();
                wait.recv_timeout(Duration::from_secs(10)).unwrap();
            }
        })
    })
    .unwrap();
    started.recv_timeout(Duration::from_secs(10)).unwrap();
    (job, go)
}

#[test]
fn confirmation_is_explicit_and_uses_the_current_language() {
    for (locale, yes, wrong) in [("en_US", "YES", "ya"), ("id_ID", "ya", "yes")] {
        let ctx = Ctx::new(None, Some(locale.into()), None);
        let (_temp, dir) = batch();
        let req = request(dir.clone());
        for reply in ["", "y", wrong] {
            assert_eq!(
                run_with(
                    &ctx,
                    &req,
                    true,
                    Arc::default(),
                    |_| Ok(()),
                    |_| {},
                    |_, _| Ok(reply.into())
                ),
                1
            );
            assert!(!dir.join("Edited").exists());
        }
        let asked = std::cell::Cell::new(false);
        let rc = run_with(
            &ctx,
            &req,
            true,
            Arc::default(),
            |_| Ok(()),
            |lines| {
                if lines
                    .iter()
                    .any(|line| line.text == ctx.msgs.get("photo.prompt"))
                {
                    asked.set(true);
                }
            },
            |show, _| {
                assert!(!asked.get());
                show();
                assert!(asked.get());
                assert!(!dir.join("Edited").exists());
                Ok(format!("{yes}\n"))
            },
        );
        assert_eq!(rc, 0);
        assert!(dir.join("Edited/one.jpg").is_file());
    }
}

#[test]
fn replacing_a_source_in_the_prompt_does_not_change_the_review() {
    let ctx = context();
    let (_temp, dir) = batch();
    let file = dir.join("one.jpg");
    let req = request(file.clone());
    let mut printed = String::new();
    let rc = run_with(
        &ctx,
        &req,
        true,
        Arc::default(),
        |_| Ok(()),
        |lines| {
            for line in lines {
                printed.push_str(&line.text);
            }
        },
        |_, _| {
            fs::rename(&file, dir.join("old.jpg"))?;
            fs::write(&file, image())?;
            Ok("yes".into())
        },
    );
    assert_eq!(rc, 1);
    assert!(printed.contains("Source changed"), "{printed}");
    assert!(!dir.join("Edited").exists());
}

#[test]
fn a_failed_listener_or_an_early_interrupt_prevents_writes() {
    let ctx = context();
    let (_temp, dir) = batch();
    let mut req = request(dir.clone());
    req.yes = true;
    for listener in [Ok(()), Err(io::Error::other("unavailable"))] {
        assert_eq!(
            run_with(
                &ctx,
                &req,
                false,
                Arc::default(),
                |stop| {
                    if listener.is_ok() {
                        stop.store(true, Ordering::Relaxed);
                    }
                    listener
                },
                |_| {},
                |_, _| panic!()
            ),
            1
        );
        assert!(!dir.join("Edited").exists());
    }
    req.yes = false;
    let rc = run_with(
        &ctx,
        &req,
        true,
        Arc::default(),
        |_| Ok(()),
        |_| {},
        |_, stop| {
            stop.store(true, Ordering::Relaxed);
            Ok("yes".to_owned())
        },
    );
    assert_eq!(rc, 1);
    assert!(!dir.join("Edited").exists());
}

#[test]
fn interrupting_while_printing_the_review_does_not_prompt_or_start_a_writer() {
    let ctx = context();
    let (_temp, dir) = batch();
    for yes in [false, true] {
        let mut req = request(dir.clone());
        req.yes = yes;
        let stop = Arc::new(AtomicBool::new(false));
        let rc = run_with(
            &ctx,
            &req,
            true,
            stop.clone(),
            |_| Ok(()),
            |lines| {
                if lines.iter().any(|l| l.text.contains("two.jpeg")) {
                    stop.store(true, Ordering::Relaxed);
                }
            },
            |_, _| panic!("asked after cancellation"),
        );
        assert_eq!(rc, 1);
        assert!(!dir.join("Edited").exists());
    }
}

#[test]
fn failing_to_display_the_question_prevents_writes_even_with_a_yes_reply() {
    let ctx = context();
    let (_temp, dir) = batch();
    let req = request(dir.clone());
    let stop = Arc::new(AtomicBool::new(false));
    let rc = run_with(
        &ctx,
        &req,
        true,
        stop.clone(),
        |_| Ok(()),
        |lines| {
            if lines.iter().any(|l| l.text == ctx.msgs.get("photo.prompt")) {
                stop.store(true, Ordering::Relaxed);
            }
        },
        |show, _| {
            show();
            Ok("yes".into())
        },
    );
    assert!(stop.load(Ordering::Relaxed));
    assert_eq!(rc, 1);
    assert!(!dir.join("Edited").exists());
}

#[test]
fn an_interrupted_final_preview_line_is_not_success() {
    let ctx = context();
    let (_temp, dir) = batch();
    let mut req = request(dir.clone());
    req.dry_run = true;
    req.yes = true;
    let stop = Arc::new(AtomicBool::new(false));
    let rc = run_with(
        &ctx,
        &req,
        false,
        stop.clone(),
        |_| Ok(()),
        |lines| {
            if lines
                .iter()
                .any(|l| l.text == ctx.msgs.get("photo.preview"))
            {
                stop.store(true, Ordering::Relaxed);
            }
        },
        |_, _| panic!("asked during a preview"),
    );
    assert!(stop.load(Ordering::Relaxed));
    assert_eq!(rc, 1);
    assert!(!dir.join("Edited").exists());
}

#[test]
fn a_failed_summary_does_not_claim_success_or_remove_saved_copies() {
    let ctx = context();
    let (_temp, dir) = batch();
    let mut req = request(dir.clone());
    req.yes = true;
    let stop = Arc::new(AtomicBool::new(false));
    let rc = run_with(
        &ctx,
        &req,
        false,
        stop.clone(),
        |_| Ok(()),
        |lines| {
            if lines.iter().any(|l| l.text.contains("Skipped: 0")) {
                stop.store(true, Ordering::Relaxed);
            }
        },
        |_, _| panic!("asked despite --yes"),
    );
    assert!(stop.load(Ordering::Relaxed));
    assert_eq!(rc, 1);
    assert_eq!(dir.join("Edited").read_dir().unwrap().count(), 2);
}

#[test]
fn the_cli_waits_for_the_active_file_after_ctrl_c() {
    let ctx = context();
    let (_temp, dir) = batch();
    let plan = Arc::new(Plan::review(&dir, None, Size::Original).unwrap());
    let (job, release) = paused(plan.clone());
    job.request_stop();
    let mut output = Vec::new();
    let rc = drive(&ctx, &plan, job, |lines| {
        if lines
            .iter()
            .any(|l| l.text == ctx.msgs.get("photo.stopping"))
        {
            release.send(()).unwrap();
        }
        output.extend(lines.iter().map(|line| line.text.clone()));
    });
    assert_eq!(rc, 1);
    assert!(plan.output().join("one.jpg").is_file());
    assert!(!plan.output().join("two.jpeg").exists());
    assert!(
        output.iter().any(|s| s.contains("Not started: 1")),
        "{output:?}"
    );
}

#[test]
fn summary_counts_metadata_failures_and_warns_about_large_results() {
    let ctx = context();
    let (_temp, dir) = batch();
    let plan = Plan::review(&dir, None, Size::Original).unwrap();
    let report = Report {
        outcomes: vec![
            Outcome::Saved { bytes: 45_000_001 },
            Outcome::Failed(Problem::Cleanup(io::ErrorKind::PermissionDenied)),
        ],
        stop: Some(Stop::Destination),
    };
    let lines = text::summary(&ctx.msgs, &plan, &report);
    assert!(lines.iter().any(|l| l.text.contains("Over 45 MB: 1")));
    assert!(lines.iter().any(|l| l.text.contains("Failed: 1")));
    assert!(lines.iter().any(|l| l.text.contains("Stopped:")));
    let detail = text::detail(&ctx.msgs, &plan.entries()[1], Some(report.outcomes[1]));
    assert!(detail.text.contains("temporary file"));
}

#[cfg(unix)]
#[test]
fn escape_sequences_and_literal_file_names_stay_distinguishable() {
    use std::path::Path;
    for (raw, literal) in [("out\tdir", r"out\tdir"), ("a\u{200f}b", r"a\u{200f}b")] {
        assert_ne!(text::path(Path::new(raw)), text::path(Path::new(literal)));
    }
}

#[test]
fn untrusted_names_cannot_inject_terminal_commands_or_line_breaks() {
    let value = text::path(std::path::Path::new(
        "a\u{1b}[31m\n\u{061c}\u{200e}\u{200f}\u{202e}jpg",
    ));
    assert!(!value.chars().any(char::is_control));
    assert!(!value.contains(['\u{061c}', '\u{200e}', '\u{200f}', '\u{202e}']));
    assert!(value.contains("jpg"));
}
