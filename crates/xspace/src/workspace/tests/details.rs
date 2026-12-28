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
    assert!(saved.lines().last().unwrap().contains("F1"), "{saved}");
    let narrow = drawn(&mut ws, &c, 40, 10);
    let keys = narrow.lines().last().unwrap();
    assert!(keys.contains("F1") && keys.contains("F2"), "{narrow}");
    ws.on_key(&mut c, key(Down));
    let moved = drawn(&mut ws, &c, 80, 11);
    assert!(moved.contains("Enter atau 1–7 buka"), "{moved}");
    assert!(!moved.contains("Bahasa diganti"));
    ws.on_key(&mut c, key(KeyCode::F(2)));
    assert!(drawn(&mut ws, &c, 80, 11).contains("Bahasa diganti"));
}

#[test]
fn a_short_photo_check_can_be_read_without_choosing_an_action() {
    let (_temp, dir) = crate::photo::tests::batch();
    let mut c = ctx();
    let mut ws = Workspace::new(&c);
    ws.on_key(&mut c, key(Char('1')));
    ws.on_paste(&mut c, dir.to_str().unwrap());
    photo::press(&mut ws, &mut c, &[Enter, Enter]);
    let small = drawn(&mut ws, &c, 80, 11);
    assert!(small.lines().last().unwrap().contains("F1"), "{small}");
    assert!(
        !drawn(&mut ws, &c, 80, 24)
            .lines()
            .last()
            .unwrap()
            .contains("F1")
    );
    ws.on_key(&mut c, key(KeyCode::F(1)));
    let first = drawn(&mut ws, &c, 80, 11);
    assert!(first.contains("P full paths"), "{first}");
    let mut text = first;
    for _ in 0..3 {
        ws.on_key(&mut c, key(PageDown));
        text.push_str(&drawn(&mut ws, &c, 80, 11));
    }
    assert!(text.contains(c.msgs.get("photo.omitted")), "{text}");
    ws.on_key(&mut c, key(Esc));
    assert_eq!(small, drawn(&mut ws, &c, 80, 11));
    assert!(!dir.join("Edited").exists());
}

#[test]
fn a_short_upload_shows_each_destination_before_it_can_start() {
    use crate::ui::tests::TempDir;
    use xspace_upload::agency::AGENCIES;
    for locale in ["en_US", "id_ID"] {
        let t = TempDir::new();
        t.write("batch/video.mp4", &vec![0; 1_200_000]);
        let mut c = Ctx::new(None, Some(locale.into()), None);
        for agency in AGENCIES {
            c.config.accounts.insert(
                agency.id.into(),
                xspace_core::config::Account {
                    username: "test".into(),
                    ..Default::default()
                },
            );
        }
        let mut ws = Workspace::new(&c);
        ws.on_key(&mut c, key(Char('2')));
        ws.on_paste(&mut c, t.0.join("batch").to_str().unwrap());
        ws.on_key(&mut c, key(Enter));
        for _ in AGENCIES {
            ws.on_key(&mut c, key(Char(' ')));
            ws.on_key(&mut c, key(Down));
        }
        ws.on_key(&mut c, key(Enter));
        let review = drawn(&mut ws, &c, 80, 11);
        assert!(review.lines().last().unwrap().contains("F1"), "{review}");
        ws.on_key(&mut c, key(KeyCode::F(1)));
        let mut all = drawn(&mut ws, &c, 80, 11);
        ws.on_key(&mut c, key(PageDown));
        all.push_str(&drawn(&mut ws, &c, 80, 11));
        for agency in AGENCIES {
            assert!(all.contains(agency.name), "{all}");
        }
        ws.on_key(&mut c, key(Esc));
        ws.on_key(&mut c, key(Char('1')));
        for (w, h) in [(80, 11), (40, 10)] {
            let text = drawn(&mut ws, &c, w, h);
            for agency in AGENCIES {
                assert!(
                    text.lines().any(|row| row.contains(agency.name)
                        && row.contains(&c.msgs.plural("upload.files", 1))),
                    "{text}"
                );
            }
            assert!(text.contains(&format!("› 1. {}", c.msgs.get("upload.ui.back"))));
        }
        ws.on_key(&mut c, key(Down));
        let clipped = drawn(&mut ws, &c, 40, 8);
        assert!(clipped.lines().last().unwrap().contains("F1"));
        assert!(clipped.contains(c.msgs.get("upload.ui.enlarge")));
        assert!(
            !clipped.contains(c.msgs.get("upload.ui.send_now")),
            "{clipped}"
        );
        ws.on_key(&mut c, key(Char('2')));
        assert_eq!(drawn(&mut ws, &c, 40, 8), clipped);
        ws.on_key(&mut c, key(KeyCode::F(1)));
        assert!(drawn(&mut ws, &c, 40, 8).contains("Adobe Stock"));
        ws.on_key(&mut c, key(Esc));
        ws.on_key(&mut c, key(Enter));
        assert_eq!(drawn(&mut ws, &c, 80, 11), review);
    }
}

#[test]
fn reading_a_narrow_form_shows_more_than_the_last_eighty_columns() {
    let mut c = ctx();
    let mut ws = Workspace::new(&c);
    let (_temp, dir) = crate::photo::tests::batch();
    ws.on_key(&mut c, key(Char('1')));
    ws.on_paste(&mut c, dir.to_str().unwrap());
    ws.on_key(&mut c, key(Enter));
    let output = dir.join(format!("start-marker-{}-end-marker", "x".repeat(100)));
    ws.on_paste(&mut c, output.to_str().unwrap());
    ws.on_key(&mut c, key(Enter));
    ws.on_key(&mut c, key(KeyCode::F(1)));
    let text: String = drawn(&mut ws, &c, 80, 32)
        .chars()
        .filter(|ch| !ch.is_whitespace() && *ch != '│')
        .collect();
    assert!(text.contains("start-marker-") && text.contains("-end-marker"));
}

#[test]
fn the_screen_reader_keeps_the_password_field_masked() {
    let mut c = ctx();
    let mut ws = Workspace::new(&c);
    for code in [Char('3'), Enter] {
        ws.on_key(&mut c, key(code));
    }
    ws.on_paste(&mut c, "someone");
    ws.on_key(&mut c, key(Enter));
    ws.on_paste(&mut c, "hidden");
    ws.on_key(&mut c, key(KeyCode::F(1)));
    let text = drawn(&mut ws, &c, 80, 24);
    assert!(ws.details.is_some());
    assert!(text.contains("••••••") && !text.contains("hidden"));
}

#[test]
fn a_narrow_screen_keeps_the_read_shortcut_and_the_command_keys_visible() {
    for locale in ["en_US", "id_ID"] {
        let mut c = Ctx::new(None, Some(locale.into()), None);
        let mut ws = Workspace::new(&c);
        for w in [24, 40] {
            let home = drawn(&mut ws, &c, w, 10);
            assert!(home.lines().last().unwrap().contains("F1"), "{home}");
            ws.on_key(&mut c, key(Char('/')));
            let commands = drawn(&mut ws, &c, w, 10);
            let keys = commands.lines().last().unwrap();
            assert!(keys.contains("Tab") && keys.contains("Esc"), "{commands}");
            ws.on_key(&mut c, key(Esc));
        }
    }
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
