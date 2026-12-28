// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

use super::*;
use crate::output::out;
use KeyCode::{Char, Down, End, Enter, Esc, Home, PageDown, PageUp, Up};

#[test]
fn a_long_report_is_not_flattened_and_every_page_is_reachable() {
    let mut c = ctx();
    let mut ws = Workspace::new(&c);
    let lines = (1..=64)
        .map(|i| out(Tone::Fail, format!("file-{i:03}.mp4: {}", "a".repeat(52))))
        .collect();
    ws.apply_step(&c, ui::Step::print(lines));
    let status = drawn(&mut ws, &c, 80, 24);
    assert!(status.contains("file-001") && !status.contains("file-064"));
    assert!(status.contains("F2"));
    ws.on_key(&mut c, key(KeyCode::F(2)));
    let first = drawn(&mut ws, &c, 80, 24);
    assert!(first.contains("file-001") && first.contains("file-017"));
    for (code, name) in [
        (PageDown, "021"),
        (PageUp, "001"),
        (End, "064"),
        (Up, "044"),
        (Home, "001"),
        (Down, "021"),
    ] {
        ws.on_key(&mut c, key(code));
        assert!(drawn(&mut ws, &c, 80, 24).contains(&format!("file-{name}")));
    }
    ws.on_key(&mut c, key(Esc));
    assert!(!ws.exit_armed());
    assert!(!drawn(&mut ws, &c, 80, 24).contains("file-017"));
}

#[test]
fn moving_after_a_language_change_restores_the_keys_on_a_short_screen() {
    let temp = crate::ui::tests::TempDir::new();
    let mut c = ctx();
    let mut ws = Workspace::new(&c);
    c.dir = Some(temp.0.clone());
    for code in [Char('4'), Char('1'), Char('3'), Esc] {
        ws.on_key(&mut c, key(code));
    }
    let saved = drawn(&mut ws, &c, 80, 11);
    assert!(saved.contains("Bahasa diganti"));
    ws.on_key(&mut c, key(Down));
    let moved = drawn(&mut ws, &c, 80, 11);
    assert!(moved.contains("Enter atau 1–7 buka"), "{moved}");
    assert!(!moved.contains("Bahasa diganti"));
}

#[test]
fn compact_help_keeps_its_keys_after_a_notice() {
    let mut c = ctx();
    let mut ws = Workspace::new(&c);
    ws.run_line(&mut c, "/unknown");
    ws.run_line(&mut c, "/help");
    let screen = drawn(&mut ws, &c, 80, 11);
    assert!(screen.contains(c.msgs.get("workspace.read_keys")));
}

#[test]
fn about_wraps_the_whole_license_and_handles_resize() {
    for locale in ["en_US", "id_ID"] {
        let mut c = Ctx::new(None, Some(locale.into()), None);
        let mut ws = Workspace::new(&c);
        ws.run_line(&mut c, "/about");
        let screen = drawn(&mut ws, &c, 80, 24);
        let end = c
            .msgs
            .get("about.license")
            .split_whitespace()
            .last()
            .unwrap();
        assert!(screen.contains(end));
        assert!(screen.contains(xspace_core::NOTICE_URL));
        let _ = drawn(&mut ws, &c, 24, 9);
        ws.on_key(&mut c, key(End));
        assert!(drawn(&mut ws, &c, 24, 9).contains(".md"));
        assert!(drawn(&mut ws, &c, 80, 24).contains(xspace_core::COPYRIGHT));
    }
}

#[test]
fn full_photo_paths_are_available_without_changing_the_confirmation() {
    let (_temp, dir) = crate::photo::tests::batch();
    let mut c = ctx();
    let mut ws = Workspace::new(&c);
    ws.on_key(&mut c, key(Char('1')));
    ws.on_paste(&mut c, dir.to_str().unwrap());
    ws.on_key(&mut c, key(Enter));
    let dest = dir.join(format!("first-marker-{}-last-marker", "x".repeat(90)));
    ws.on_paste(&mut c, dest.to_str().unwrap());
    for code in [Enter, Down, Enter] {
        ws.on_key(&mut c, key(code));
    }
    let start = Instant::now();
    while ws.busy() {
        assert!(start.elapsed() < Duration::from_secs(10));
        ws.poll_background(&mut c);
        std::thread::sleep(Duration::from_millis(2));
    }
    for step in ["photo.step.preview", "photo.step.confirm"] {
        if step == "photo.step.confirm" {
            ws.on_key(&mut c, key(Down));
        }
        ws.on_key(&mut c, key(Char('p')));
        let view = drawn(&mut ws, &c, 80, 24);
        let plain: String = view
            .chars()
            .filter(|ch| !ch.is_whitespace() && *ch != '│')
            .collect();
        assert!(plain.contains("first-marker-") && plain.contains("-last-marker"));
        ws.on_key(&mut c, key(Esc));
        assert!(drawn(&mut ws, &c, 80, 24).contains(c.msgs.get(step)));
        ws.on_key(&mut c, key(Enter));
    }
    assert!(!ws.busy());
    assert!(drawn(&mut ws, &c, 80, 24).contains(c.msgs.get("photo.step.preview")));
    assert!(!dest.exists());
}

#[test]
fn f2_is_named_only_when_the_message_is_cut() {
    let mut c = ctx();
    let mut ws = Workspace::new(&c);
    let status_row =
        |ws: &mut Workspace, c: &Ctx| drawn(ws, c, 80, 24).lines().nth(22).unwrap().to_owned();
    ws.apply_step(
        &c,
        ui::Step::print(vec![out(Tone::Plain, "Saved.".to_owned())]),
    );
    let short = status_row(&mut ws, &c);
    assert!(short.contains("Saved.") && !short.contains("F2"), "{short}");
    ws.on_key(&mut c, key(KeyCode::F(2)));
    assert!(ws.details.is_some(), "F2 still opens a short message");
    ws.on_key(&mut c, key(Esc));
    for lines in [
        vec![out(Tone::Plain, "x".repeat(90))],
        vec![
            out(Tone::Plain, "one".to_owned()),
            out(Tone::Plain, "two".to_owned()),
        ],
    ] {
        ws.apply_step(&c, ui::Step::print(lines));
        let cut = status_row(&mut ws, &c);
        assert!(cut.starts_with("F2 "), "{cut}");
    }
}
