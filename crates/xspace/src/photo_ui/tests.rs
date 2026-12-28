// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

use std::{
    fs,
    time::{Duration, Instant},
};

use ratatui::crossterm::event::KeyModifiers;
use xspace_photo::Stop;

use super::*;
use crate::{
    commands::Open,
    dialog::Dialog,
    photo::tests::{batch, image, paused},
    ui::{
        Styles,
        tests::{drawn_at, key},
    },
};

fn ctx(locale: &str) -> Ctx {
    Ctx::new(None, Some(locale.into()), None)
}

fn shown(w: &PhotoWizard, ctx: &Ctx) -> String {
    drawn_at(w.view(ctx, &Styles::new(false), 80), 80, 24)
}

fn press(w: &mut PhotoWizard, ctx: &Ctx, code: KeyCode) {
    assert!(!w.on_key(ctx, key(code)).close);
}

fn settle(w: &mut PhotoWizard, ctx: &Ctx) {
    let start = Instant::now();
    while w.busy() {
        assert!(
            start.elapsed() < Duration::from_secs(15),
            "{}",
            shown(w, ctx)
        );
        assert!(!w.tick(ctx).close);
        thread::sleep(Duration::from_millis(2));
    }
}

fn review(ctx: &Ctx, dir: &std::path::Path) -> PhotoWizard {
    let mut w = PhotoWizard::new(ctx, dir.to_str().unwrap());
    press(&mut w, ctx, KeyCode::Enter);
    press(&mut w, ctx, KeyCode::Enter);
    assert!(matches!(w.screen, Screen::Reading(_)));
    settle(&mut w, ctx);
    assert!(matches!(w.screen, Screen::Preview(_)), "{}", shown(&w, ctx));
    w
}

#[test]
fn paste_size_review_details_and_summary_fit_the_box_in_both_languages() {
    for lang in ["en_US", "id_ID"] {
        let c = ctx(lang);
        let m = &c.msgs;
        let (_temp, dir) = batch();
        let mut w = PhotoWizard::new(&c, "");
        assert!(shown(&w, &c).contains(m.get("photo.source_hint")));
        w.on_paste(&c, &format!("\"{}\"", dir.display()));
        press(&mut w, &c, KeyCode::Enter);
        let screen = shown(&w, &c);
        for option in ["photo.original", "photo.limit", "photo.limit_hint"] {
            assert!(screen.contains(m.get(option)), "{screen}");
        }
        assert!(screen.contains(m.get("photo.continue")), "{screen}");
        press(&mut w, &c, KeyCode::Char('2'));
        press(&mut w, &c, KeyCode::Enter);
        assert!(shown(&w, &c).contains(m.get("photo.reading")));
        settle(&mut w, &c);
        let screen = shown(&w, &c);
        for needle in [
            "Edited-50MP",
            "4:4:4",
            m.get("photo.step.preview"),
            m.get("photo.notice"),
            m.get("photo.omitted"),
            m.get("photo.safe"),
            m.get("photo.change_settings"),
        ] {
            assert!(screen.contains(needle), "{needle}: {screen}");
        }
        press(&mut w, &c, KeyCode::Char('2'));
        let screen = shown(&w, &c);
        assert!(
            screen.contains("one.jpg") && screen.contains("32×16 → 32×16"),
            "{screen}"
        );
        press(&mut w, &c, KeyCode::Down);
        assert!(shown(&w, &c).contains("two.jpeg"));
        press(&mut w, &c, KeyCode::Esc);
        assert!(!dir.join("Edited-50MP").exists());
        press(&mut w, &c, KeyCode::Char('1'));
        let ready = w.plan().counts().ready as u64;
        assert!(shown(&w, &c).contains(&m.plural("photo.confirm", ready)));
        assert!(!dir.join("Edited-50MP").exists());
        press(&mut w, &c, KeyCode::Char('2'));
        assert!(w.writing());
        assert!(shown(&w, &c).contains(m.get("photo.stop")));
        settle(&mut w, &c);
        assert!(shown(&w, &c).contains(m.get("photo.summary")));
        assert!(
            w.report
                .as_ref()
                .unwrap()
                .outcomes
                .iter()
                .all(|r| matches!(r, Outcome::Saved { .. }))
        );
        press(&mut w, &c, KeyCode::Char('1'));
        assert!(shown(&w, &c).contains(m.get("photo.saved").split("{size}").next().unwrap()));
        press(&mut w, &c, KeyCode::Esc);
        let closed = w.on_key(&c, key(KeyCode::Esc));
        assert!(closed.close && !closed.print.is_empty());
        assert_eq!(dir.join("Edited-50MP").read_dir().unwrap().count(), 2);
        assert!(!dir.join("Edited").exists());
        assert_eq!(fs::read(dir.join("one.jpg")).unwrap(), image());
    }
}

#[test]
fn repeated_enter_never_confirms_or_creates_a_copy() {
    let c = ctx("en_US");
    let (_temp, dir) = batch();
    let mut w = review(&c, &dir);
    for _ in 0..4 {
        press(&mut w, &c, KeyCode::Enter);
        assert!(!w.writing());
    }
    assert!(!dir.join("Edited").exists());
}

#[test]
fn a_late_name_collision_is_explained_in_the_results() {
    let c = ctx("en_US");
    let (_temp, dir) = batch();
    let out = dir.join("Edited");
    fs::create_dir(&out).unwrap();
    let mut w = review(&c, &dir);
    press(&mut w, &c, KeyCode::Char('1'));
    fs::write(out.join("one.jpg"), b"existing").unwrap();
    press(&mut w, &c, KeyCode::Char('2'));
    settle(&mut w, &c);
    assert!(shown(&w, &c).contains("Skipped: 1"));
    press(&mut w, &c, KeyCode::Char('1'));
    let screen = shown(&w, &c);
    assert!(screen.contains("Already there, skipped"), "{screen}");
    assert_eq!(fs::read(out.join("one.jpg")).unwrap(), b"existing");
}

#[test]
fn rejected_files_require_an_explicit_choice_before_processing_the_rest() {
    let c = ctx("id_ID");
    let (_temp, dir) = batch();
    fs::write(dir.join("bad.jpg"), b"invalid").unwrap();
    let mut w = review(&c, &dir);
    assert!(shown(&w, &c).contains("Ditolak: 1"));
    press(&mut w, &c, KeyCode::Enter);
    assert!(shown(&w, &c).contains("Lewati 1 yang ditolak"));
    press(&mut w, &c, KeyCode::Enter);
    assert!(matches!(w.screen, Screen::Preview(_)));
    assert!(!dir.join("Edited").exists());
    press(&mut w, &c, KeyCode::Char('1'));
    press(&mut w, &c, KeyCode::Char('2'));
    settle(&mut w, &c);
    let screen = shown(&w, &c);
    assert!(
        screen.contains("2 salinan tersimpan") && screen.contains("Gagal: 1"),
        "{screen}"
    );
    assert!(!dir.join("Edited/bad.jpg").exists());
}

#[test]
fn a_review_with_no_ready_images_cannot_write() {
    let c = ctx("en_US");
    let (_temp, dir) = batch();
    fs::create_dir(dir.join("Edited")).unwrap();
    for name in ["one.jpg", "two.jpeg"] {
        fs::write(dir.join("Edited").join(name), b"old").unwrap();
    }
    let mut w = review(&c, &dir);
    let screen = shown(&w, &c);
    assert!(
        screen.contains("Already there: 2") && !screen.contains("Process 0"),
        "{screen}"
    );
    press(&mut w, &c, KeyCode::Char('1'));
    assert!(matches!(w.screen, Screen::Details(_)));
    assert!(shown(&w, &c).contains("Already there, skipped"));
    assert_eq!(fs::read(dir.join("Edited/one.jpg")).unwrap(), b"old");
    let empty = dir.join("empty");
    fs::create_dir(&empty).unwrap();
    let mut w = review(&c, &empty);
    press(&mut w, &c, KeyCode::Char('1'));
    assert!(shown(&w, &c).contains(c.msgs.get("photo.empty")));
    assert!(!empty.join("Edited").exists());
}

#[test]
fn edits_cancel_or_replace_the_review_without_carrying_over_old_files() {
    let c = ctx("en_US");
    let (_tmp, dir) = batch();
    let mut w = review(&c, &dir);
    press(&mut w, &c, KeyCode::Char('3'));
    assert!(shown(&w, &c).contains(c.msgs.get("photo.output_hint")));
    press(&mut w, &c, KeyCode::Enter);
    settle(&mut w, &c);
    assert_eq!(w.plan().output(), dir.join("Edited"));
    let dest = dir.join("custom results");
    press(&mut w, &c, KeyCode::Char('3'));
    // Focus starts on Continue; one step up is the output line.
    press(&mut w, &c, KeyCode::Up);
    press(&mut w, &c, KeyCode::Enter);
    w.on_paste(&c, dest.to_str().unwrap());
    press(&mut w, &c, KeyCode::Enter);
    press(&mut w, &c, KeyCode::Down);
    press(&mut w, &c, KeyCode::Enter);
    assert!(w.plan.is_none());
    settle(&mut w, &c);
    assert_eq!(w.plan().output(), dest);
    fs::remove_file(dir.join("two.jpeg")).unwrap();
    press(&mut w, &c, KeyCode::Char('4'));
    assert!(w.plan.is_none());
    settle(&mut w, &c);
    assert_eq!(w.plan().counts().ready, 1);
    press(&mut w, &c, KeyCode::Char('3'));
    assert!(w.plan.is_none());
    press(&mut w, &c, KeyCode::Char('2'));
    press(&mut w, &c, KeyCode::Enter);
    settle(&mut w, &c);
    assert_eq!(w.plan().output(), dest);
    assert_eq!(w.size, Size::Max50Mp);
    press(&mut w, &c, KeyCode::Char('3'));
    press(&mut w, &c, KeyCode::Esc);
    assert!(w.plan.is_none());
    assert!(w.on_key(&c, key(KeyCode::Esc)).close);
    assert!(!dest.exists());
}

#[test]
fn an_invalid_folder_cannot_fall_back_to_the_previous_destination() {
    let c = ctx("en_US");
    let (_tmp, dir) = batch();
    let mut w = review(&c, &dir);
    press(&mut w, &c, KeyCode::Char('3'));
    press(&mut w, &c, KeyCode::Up);
    press(&mut w, &c, KeyCode::Enter);
    w.on_paste(&c, dir.to_str().unwrap());
    press(&mut w, &c, KeyCode::Enter);
    press(&mut w, &c, KeyCode::Down);
    press(&mut w, &c, KeyCode::Enter);
    settle(&mut w, &c);
    assert!(shown(&w, &c).contains(c.msgs.get("photo.same")));
    assert!(w.plan.is_none());
    assert!(!dir.join("Edited").exists());
}

#[test]
fn cancelling_a_scan_discards_the_result_even_if_it_has_just_finished() {
    let c = ctx("en_US");
    let (_tmp, dir) = batch();
    let mut w = review(&c, &dir);
    press(&mut w, &c, KeyCode::Char('4'));
    let Screen::Reading(task) = &w.screen else {
        panic!()
    };
    let stop = task.stop.clone();
    press(&mut w, &c, KeyCode::Esc);
    assert!(stop.load(Ordering::Relaxed));
    assert!(!w.tick(&c).close);
    assert!(!w.busy() && w.plan.is_none());
    assert!(matches!(w.screen, Screen::Settings(_)));
    assert!(!dir.join("Edited").exists());
}

#[test]
fn ctrl_c_and_esc_wait_for_the_active_writer_and_enter_does_not_interrupt_it() {
    let mut c = ctx("en_US");
    let (_tmp, dir) = batch();
    let mut wizard = review(&c, &dir);
    let (job, release) = paused(wizard.plan.as_ref().unwrap().clone());
    wizard.screen = Screen::Writing(Writing::new(job));
    let mut dialog = Dialog::Photo(Box::new(wizard));
    dialog.tick(&c);
    let screen = drawn_at(dialog.view(&c, &Styles::new(false), 80), 80, 24);
    assert!(
        screen.contains("Processing 1 of 2") && screen.contains("one.jpg"),
        "{screen}"
    );
    for stroke in [KeyCode::Enter, KeyCode::Char(' ')] {
        assert!(!dialog.on_key(&mut c, key(stroke)).close);
    }
    let screen = drawn_at(dialog.view(&c, &Styles::new(false), 80), 80, 24);
    assert!(screen.contains(c.msgs.get("photo.stop")), "{screen}");
    let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
    for stroke in [ctrl_c, key(KeyCode::Esc), key(KeyCode::Enter), ctrl_c] {
        assert!(!dialog.on_key(&mut c, stroke).close);
        assert!(dialog.busy());
        let screen = drawn_at(dialog.view(&c, &Styles::new(false), 80), 80, 24);
        assert!(screen.contains(c.msgs.get("photo.stopping")), "{screen}");
    }
    release.send(()).unwrap();
    let Dialog::Photo(mut w) = dialog else {
        panic!()
    };
    settle(&mut w, &c);
    assert_eq!(w.report.as_ref().unwrap().stop, Some(Stop::Requested));
    assert!(shown(&w, &c).contains("Not started: 1"));
    assert!(dir.join("Edited/one.jpg").is_file());
    assert!(!dir.join("Edited/two.jpeg").exists());
}

#[test]
fn ctrl_c_preserves_the_results_in_scrollback() {
    let mut c = ctx("en_US");
    let (_tmp, dir) = batch();
    let mut wizard = review(&c, &dir);
    press(&mut wizard, &c, KeyCode::Char('1'));
    press(&mut wizard, &c, KeyCode::Char('2'));
    settle(&mut wizard, &c);
    let mut dialog = Dialog::Photo(Box::new(wizard));
    let step = dialog.on_key(
        &mut c,
        KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
    );
    assert!(step.close);
    assert!(step.print.iter().any(|line| line.text.contains("Saved: 2")));
    assert!(step.print.iter().any(|line| line.text.ends_with("Edited")));
}

#[cfg(unix)]
#[test]
fn reopening_quoted_paths_preserves_both_directories() {
    let c = ctx("en_US");
    let (_tmp, dir) = batch();
    let source = dir.with_file_name("shots\"draft\"");
    fs::rename(&dir, &source).unwrap();
    fs::create_dir(dir.with_file_name("shotsdraft")).unwrap();
    let output = source.with_file_name("results\"draft\"");
    let mut w = PhotoWizard::new(&c, &format!("'{}'", source.display()));
    press(&mut w, &c, KeyCode::Enter);
    assert_eq!(w.source, source);
    press(&mut w, &c, KeyCode::Esc);
    press(&mut w, &c, KeyCode::Enter);
    assert_eq!(w.source, source);
    press(&mut w, &c, KeyCode::Enter);
    settle(&mut w, &c);
    press(&mut w, &c, KeyCode::Char('3'));
    press(&mut w, &c, KeyCode::Up);
    press(&mut w, &c, KeyCode::Enter);
    w.on_paste(&c, &format!("'{}'", output.display()));
    press(&mut w, &c, KeyCode::Enter);
    press(&mut w, &c, KeyCode::Down);
    press(&mut w, &c, KeyCode::Enter);
    settle(&mut w, &c);
    assert_eq!(w.plan().output(), output);
    press(&mut w, &c, KeyCode::Char('3'));
    press(&mut w, &c, KeyCode::Enter);
    settle(&mut w, &c);
    assert_eq!(w.plan().output(), output);
    assert!(!output.exists());
}

#[cfg(unix)]
#[test]
fn tab_completes_literal_characters_but_an_edit_replaces_the_choice() {
    let c = ctx("en_US");
    let (_tmp, dir) = batch();
    let path = dir.with_file_name("quotes\"here\"");
    fs::create_dir(&path).unwrap();
    let mut w = PhotoWizard::new(&c, dir.with_file_name("quo").to_str().unwrap());
    press(&mut w, &c, KeyCode::Tab);
    press(&mut w, &c, KeyCode::Enter);
    assert_eq!(w.source, path);
    press(&mut w, &c, KeyCode::Esc);
    w.on_key(&c, KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
    w.on_paste(&c, dir.to_str().unwrap());
    press(&mut w, &c, KeyCode::Enter);
    assert_eq!(w.source, dir);
}

#[test]
fn confirmation_shows_both_paths_without_writing() {
    let c = ctx("id_ID");
    let (_tmp, dir) = batch();
    let dest = dir.join("new folder with a very long name".repeat(3));
    let mut w = review(&c, &dir);
    press(&mut w, &c, KeyCode::Char('3'));
    press(&mut w, &c, KeyCode::Up);
    press(&mut w, &c, KeyCode::Enter);
    w.on_paste(&c, dest.to_str().unwrap());
    press(&mut w, &c, KeyCode::Enter);
    press(&mut w, &c, KeyCode::Down);
    press(&mut w, &c, KeyCode::Enter);
    settle(&mut w, &c);
    press(&mut w, &c, KeyCode::Char('1'));
    let screen = shown(&w, &c);
    let ready = w.plan().counts().ready as u64;
    assert!(
        screen.contains(&c.msgs.plural("photo.confirm", ready)),
        "{screen}"
    );
    assert!(
        screen.contains("new folder")
            || screen.contains(&text::path(&dest)[..12.min(text::path(&dest).len())]),
        "{screen}"
    );
    assert!(matches!(w.screen, Screen::Confirm(_)));
    assert!(!dest.exists());
}

#[test]
fn a_dropped_photo_source_can_end_with_a_terminal_separator() {
    let c = ctx("id_ID");
    let (_tmp, batch) = batch();
    let dir = batch.with_file_name("shots");
    fs::rename(batch, &dir).unwrap();
    for (path, ready) in [(dir.clone(), 2), (dir.join("one.jpg"), 1)] {
        let mut w = PhotoWizard::new(&c, "");
        w.on_paste(&c, &format!("{} ", path.display()));
        press(&mut w, &c, KeyCode::Enter);
        press(&mut w, &c, KeyCode::Char('2'));
        press(&mut w, &c, KeyCode::Enter);
        settle(&mut w, &c);
        assert!(matches!(w.screen, Screen::Preview(_)), "{}", shown(&w, &c));
        assert_eq!(w.source, path);
        assert_eq!(w.plan().counts().ready, ready);
        assert!(!dir.join("Edited-50MP").exists());
    }
}

#[cfg(unix)]
#[test]
fn a_separator_is_not_removed_from_an_output_or_a_literal_source() {
    let (_tmp, dir) = batch();
    let spaced = format!("{} ", dir.display());
    assert_eq!(single_path(&spaced, true), Some(PathBuf::from(&spaced)));
    assert_eq!(
        single_path(&format!("'{spaced}'"), false),
        Some(PathBuf::from(&spaced))
    );
    assert_eq!(single_path(&spaced, false), Some(dir.clone()));
    std::os::unix::fs::symlink(dir.join("missing"), &spaced).unwrap();
    assert_eq!(single_path(&spaced, false), Some(PathBuf::from(spaced)));
}

#[cfg(unix)]
#[test]
fn pasted_trailing_spaces_do_not_select_a_different_folder() {
    let c = ctx("en_US");
    let (_temp, dir) = batch();
    let other = dir.with_file_name("new photos ");
    fs::create_dir(&other).unwrap();
    let mut w = PhotoWizard::new(&c, "");
    w.on_paste(&c, other.to_str().unwrap());
    press(&mut w, &c, KeyCode::Enter);
    assert_eq!(w.source, other);
    let escaped = other.to_str().unwrap().replace(' ', "\\ ");
    assert_eq!(single_path(&format!("{escaped} "), false), Some(other));
    let quoted = format!("'{}'", dir.display());
    assert_eq!(single_path(&quoted, false), Some(dir));
}

#[test]
fn multi_path_pastes_are_rejected_and_the_dialog_has_no_saved_defaults() {
    let mut c = ctx("en_US");
    let mut dialog = Dialog::open(&c, Open::Photo(String::new()));
    dialog.on_paste(&c, "first.jpg\nsecond.jpg");
    let screen = drawn_at(dialog.view(&c, &Styles::new(false), 80), 80, 24);
    assert!(screen.contains(c.msgs.get("photo.single")));
    assert!(dialog.on_key(&mut c, key(KeyCode::Esc)).close);
    assert!(single_path("'one.jpg' 'two.jpg'", false).is_none());
    assert!(single_path("'one' 'two'", true).is_none());
    assert_eq!(
        single_path("./'new folder'", true),
        Some(PathBuf::from("./new folder"))
    );
    assert!(single_path("file://bad%0Apath", false).is_none());
    let fresh = PhotoWizard::new(&c, "");
    assert_eq!(fresh.size, Size::Original);
    assert!(fresh.output.is_none() && fresh.plan.is_none());
}

#[test]
fn the_photo_flow_shows_each_step_on_a_full_screen_pane() {
    let c = ctx("en_US");
    let (_tmp, dir) = batch();
    let mut w = PhotoWizard::new(&c, dir.to_str().unwrap());
    let source = shown(&w, &c);
    assert!(
        source.contains("1/3") && source.contains("Choose photos"),
        "{source}"
    );
    press(&mut w, &c, KeyCode::Enter);
    let settings = shown(&w, &c);
    assert!(
        settings.contains("2/3") && settings.contains("Edited"),
        "{settings}"
    );
    press(&mut w, &c, KeyCode::Enter);
    settle(&mut w, &c);
    let preview = shown(&w, &c);
    assert!(
        preview.contains("3/3 Check") && preview.contains("one.jpg"),
        "{preview}"
    );
    press(&mut w, &c, KeyCode::Char('1'));
    let confirm = shown(&w, &c);
    assert!(
        confirm.contains("3/3 Confirm") && confirm.contains("Create 2 copies"),
        "{confirm}"
    );
}
