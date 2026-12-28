// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

use std::{fs, path::Path};

use super::*;
use crate::photo::tests::{batch, image};
use KeyCode::{Char, Down, Enter, Esc, Up};

pub(super) fn press(ws: &mut Workspace, c: &mut Ctx, codes: &[KeyCode]) {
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
fn the_check_keeps_counts_and_warnings_and_the_question_keeps_both_paths() {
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
            let n = count.to_string();
            let mut ws = settings(&mut c, &dir);
            for step in ["photo.step.preview", "photo.step.confirm"] {
                press(&mut ws, &mut c, &[Enter]);
                let screen = drawn(&mut ws, &c, 80, 24);
                let m = &c.msgs;
                assert!(screen.contains(m.get(step)), "{locale} {count}: {step}");
                for k in ["photo.source", "photo.output"] {
                    assert!(screen.contains(&format!("{}: ", m.get(k))), "{step}: {k}");
                }
                assert!(screen.contains("Edited"));
                assert!(screen.contains(&m.plural("photo.process", count)));
                let warnings = ["photo.notice", "photo.omitted", "photo.safe"];
                if step == "photo.step.preview" {
                    for k in warnings {
                        assert!(screen.contains(m.get(k)), "{locale} {count}: {k}");
                    }
                    let ready = [("photo.count.ready", &n), ("photo.count.assumed", &n)]
                        .map(|(k, v)| m.fmt(k, &[("n", v)]))
                        .join(" · ");
                    assert!(screen.contains(&ready), "{screen}");
                    for k in [
                        "photo.count.resize",
                        "photo.count.existing",
                        "photo.count.rejected",
                    ] {
                        let label = m.get(k).split(':').next().unwrap();
                        assert!(!screen.contains(label), "{locale}: {k} is zero");
                    }
                } else {
                    assert!(
                        screen.contains(&m.plural("photo.confirm", count)),
                        "{screen}"
                    );
                    assert!(
                        warnings.iter().all(|k| !screen.contains(m.get(k))),
                        "{screen}"
                    );
                }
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
    assert!(screen.contains(c.msgs.get("photo.saved_none")), "{screen}");
    assert!(!screen.contains(c.msgs.get("photo.done_hint")));
    assert!(!screen.contains("copies saved"));
}

#[test]
fn the_result_names_the_copies_and_leaves_out_counts_of_zero() {
    let mut c = ctx();
    let (_temp, dir) = batch();
    let mut ws = settings(&mut c, &dir);
    press(&mut ws, &mut c, &[Enter, Enter, Down, Enter]);
    let screen = drawn(&mut ws, &c, 80, 24);
    assert!(screen.contains("2 copies saved · "), "{screen}");
    assert!(screen.contains(c.msgs.get("photo.done_hint")), "{screen}");
    for word in ["Skipped", "Failed", "Not started", "Over 45 MB", "Saved: "] {
        assert!(!screen.contains(word), "{word}: {screen}");
    }
    assert!(dir.join("Edited").join("one.jpg").exists());
}
