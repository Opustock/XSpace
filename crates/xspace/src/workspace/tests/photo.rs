// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

use std::{fs, path::Path};

use super::*;
use crate::photo::tests::{batch, image};
use KeyCode::{Char, Down, Enter, Esc, Up};

fn press(ws: &mut Workspace, c: &mut Ctx, codes: &[KeyCode]) {
    for &code in codes {
        assert_eq!(ws.on_key(c, key(code)), EventOut::None);
        let start = Instant::now();
        while ws.busy() {
            assert!(start.elapsed() < Duration::from_secs(10));
            ws.poll_background(c);
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

fn settings(c: &mut Ctx, dir: &Path) -> Workspace {
    let mut ws = Workspace::new(c);
    press(&mut ws, c, &[Char('1')]);
    ws.on_paste(c, dir.to_str().unwrap());
    press(&mut ws, c, &[Enter]);
    ws
}

#[test]
fn cancelling_a_pasted_output_restores_the_default_or_the_accepted_folder() {
    let mut c = ctx();
    let (_temp, dir) = batch();
    let mut ws = settings(&mut c, &dir);
    for expected in ["Edited", "accepted"] {
        if expected == "accepted" {
            ws.on_paste(&mut c, dir.join(expected).to_str().unwrap());
            press(&mut ws, &mut c, &[Enter, Down]);
        }
        press(&mut ws, &mut c, &[Up, Enter]);
        ws.on_paste(&mut c, dir.join("cancelled").to_str().unwrap());
        press(&mut ws, &mut c, &[Esc, Down, Enter]);
        let preview = drawn(&mut ws, &c, 80, 24);
        assert!(preview.contains(c.msgs.get("photo.step.preview")));
        assert!(!preview.contains("cancelled") && preview.contains(expected));
        press(&mut ws, &mut c, &[Esc]);
    }
    ws.on_paste(&mut c, "\"first\" \"second\"");
    press(&mut ws, &mut c, &[Enter]);
    assert!(drawn(&mut ws, &c, 80, 24).contains(c.msgs.get("photo.single")));
    assert!(!dir.join("cancelled").exists());
}

#[test]
fn settings_follow_the_selected_line_in_short_terminals() {
    let mut c = ctx();
    let (_temp, dir) = batch();
    let mut ws = settings(&mut c, &dir);
    for height in [18, 21, 22, 24] {
        for (label, next) in [("Continue", Down), ("Back", Up)] {
            let screen = drawn(&mut ws, &c, 80, height);
            assert!(screen.contains(&format!("› {label}")), "{height}: {label}");
            press(&mut ws, &mut c, &[next]);
        }
    }
}

#[test]
fn review_and_confirmation_keep_both_paths_counts_and_warnings_above_the_menu() {
    for locale in ["en_US", "id_ID"] {
        let mut c = Ctx::new(None, Some(locale.into()), None);
        let (_temp, dir) = batch();
        let jpeg = image();
        let mut previous = 2;
        for count in [2, 3, 12, 20] {
            for i in previous..count {
                fs::write(dir.join(format!("{i}.jpg")), &jpeg).unwrap();
            }
            previous = count;
            let mut ws = settings(&mut c, &dir);
            for step in ["photo.step.preview", "photo.step.confirm"] {
                press(&mut ws, &mut c, &[Enter]);
                let screen = drawn(&mut ws, &c, 80, 24);
                let m = &c.msgs;
                for k in [step, "photo.notice", "photo.omitted", "photo.safe"] {
                    assert!(screen.contains(m.get(k)), "{locale} {count} {step}: {k}");
                }
                for k in ["photo.source", "photo.output"] {
                    assert!(screen.contains(&format!("{}: ", m.get(k))), "{step}: {k}");
                }
                assert!(screen.contains("Edited"));
                assert!(screen.contains(&m.plural("photo.process", count)));
                assert!(screen.contains(&m.fmt(
                    "photo.ready",
                    &[
                        ("ready", &count.to_string()),
                        ("resize", "0"),
                        ("assumed", &count.to_string())
                    ]
                )));
            }
            press(&mut ws, &mut c, &[Enter]);
            assert!(!dir.join("Edited").exists());
        }
    }
}

#[test]
fn shutdown_before_a_queued_confirmation_does_not_start_a_writer() {
    let mut c = ctx();
    let (_temp, dir) = batch();
    let mut ws = settings(&mut c, &dir);
    press(&mut ws, &mut c, &[Enter, Enter, Down]);
    c.shutdown.request();
    ws.on_key(&mut c, key(Enter));
    assert!(!ws.busy());
    assert!(!dir.join("Edited").exists());
}

#[test]
fn a_missing_source_does_not_produce_a_success_banner() {
    let mut c = ctx();
    let (_temp, dir) = batch();
    let mut ws = settings(&mut c, &dir);
    press(&mut ws, &mut c, &[Enter, Enter]);
    fs::rename(&dir, dir.with_file_name("moved")).unwrap();
    press(&mut ws, &mut c, &[Char('2')]);
    let screen = drawn(&mut ws, &c, 80, 24);
    assert!(screen.contains("Saved: 0"));
    assert!(!screen.contains(c.msgs.get("photo.done_hint")));
    assert!(!screen.contains(c.msgs.get("photo.steps.done")));
}
