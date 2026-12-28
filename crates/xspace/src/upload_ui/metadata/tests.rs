// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

use std::{fs, path::Path, sync::atomic::Ordering};

use super::*;
use crate::{
    ui::tests::{TempDir, drawn_at, key},
    upload_ui::tests::{hold, settle},
};
use xspace_upload::testing::mp4;

const CSV: &str = "Filename,Title,Description,Keywords\nb.mp4,Dusk,Red sunset,evening\na.mp4,Sunrise,\"Blue\nsky\",daylight;morning light";

fn context(t: &TempDir, locale: &str) -> Ctx {
    let mut ctx = Ctx::new(Some(t.0.clone()), Some(locale.into()), None);
    for id in ["dreamstime", "shutterstock"] {
        ctx.config.accounts.insert(
            id.into(),
            xspace_core::config::Account {
                username: "someone".into(),
                ..Default::default()
            },
        );
    }
    ctx
}

fn screen(w: &UploadWizard, ctx: &Ctx) -> String {
    let view = w.view(ctx, &Styles::new(false), 80);
    assert!(view.height() <= 24, "{:?}", view.body);
    assert!(
        view.body.iter().all(|line| line.width() <= 76),
        "{:?}",
        view.body
    );
    drawn_at(view, 80, 24)
}

fn keys(w: &mut UploadWizard, ctx: &Ctx, codes: &[KeyCode]) {
    for &code in codes {
        assert!(!w.on_key(ctx, key(code)).close);
    }
}

fn review(t: &TempDir, ctx: &Ctx) -> UploadWizard {
    let mut w = UploadWizard::new(ctx, t.0.join("batch").to_str().unwrap());
    keys(&mut w, ctx, &[KeyCode::Enter]);
    if !w.grid.as_ref().unwrap().any() {
        keys(&mut w, ctx, &[KeyCode::Char(' ')]);
    }
    keys(&mut w, ctx, &[KeyCode::Up, KeyCode::Enter]);
    assert_eq!(w.screen, Screen::Review);
    w
}

fn choose(w: &mut UploadWizard, ctx: &Ctx, csv: &Path) {
    keys(w, ctx, &[KeyCode::Char('2'), KeyCode::Char('2')]);
    assert_eq!(w.screen, Screen::CsvPath);
    w.on_paste(ctx, &format!("'{}' ", csv.display()));
    keys(w, ctx, &[KeyCode::Enter]);
    assert_eq!(w.screen, Screen::Review);
}

#[test]
fn the_csv_is_optional_and_details_show_only_the_requested_row() {
    for (locale, action, original, embed, matched, unused, title, keywords) in [
        (
            "en_US",
            "Dreamstime metadata",
            "Send originals",
            "Embed metadata from CSV",
            "1 MP4 matched",
            "1 unused row",
            "Title",
            "Keywords",
        ),
        (
            "id_ID",
            "Metadata Dreamstime",
            "Kirim asli",
            "Tanam metadata dari CSV",
            "1 MP4 cocok",
            "1 baris tidak terpakai",
            "Judul",
            "Kata kunci",
        ),
    ] {
        let t = TempDir::new();
        let ctx = context(&t, locale);
        let source = mp4();
        t.write("batch/a.mp4", &source);
        let csv = t.write("video rows.csv", CSV.as_bytes());
        let mut w = review(&t, &ctx);
        let shown = screen(&w, &ctx);
        assert!(
            shown.contains(action) && !shown.contains("video rows.csv"),
            "{shown}"
        );
        assert_eq!(
            w.plan.as_ref().unwrap().previews()[0].bytes,
            source.len() as u64
        );
        keys(&mut w, &ctx, &[KeyCode::Char('2')]);
        let menu = screen(&w, &ctx);
        assert!(menu.contains(original) && menu.contains(embed), "{menu}");
        assert_eq!(w.csv_menu.selected, 0);
        keys(&mut w, &ctx, &[KeyCode::Char('2')]);
        assert!(screen(&w, &ctx).contains("Filename, Title"));
        w.on_paste(&ctx, csv.to_str().unwrap());
        keys(&mut w, &ctx, &[KeyCode::Enter]);
        let checked = screen(&w, &ctx);
        for text in ["video rows.csv", matched, unused] {
            assert!(checked.contains(text), "{checked}");
        }
        assert!(!checked.contains("Sunrise"));
        assert!(w.review.items[SEND].enabled);
        assert!(w.plan.as_ref().unwrap().previews()[0].bytes > source.len() as u64);
        assert!(Records::new(&t.0).unfinished().unwrap().is_empty());
        let details = w.on_key(&ctx, key(KeyCode::Char('3')));
        assert!(details.print.iter().all(|l| !l.text.contains("Sunrise")));
        assert_eq!(w.screen, Screen::Review);
        keys(&mut w, &ctx, &[KeyCode::Char('2'), KeyCode::Char('4')]);
        let shown = screen(&w, &ctx);
        for text in [
            "a.mp4",
            "CSV",
            "3",
            title,
            "Sunrise",
            "Blue\\nsky",
            keywords,
            "(2)",
            "daylight, morning light",
        ] {
            assert!(shown.contains(text), "missing {text}: {shown}");
        }
        assert!(!shown.contains("Dusk"));
        keys(&mut w, &ctx, &[KeyCode::Esc, KeyCode::Char('2')]);
        w.on_paste(&ctx, "new.csv");
        keys(&mut w, &ctx, &[KeyCode::Esc, KeyCode::Esc]);
        assert_eq!(w.screen, Screen::Review);
        assert!(screen(&w, &ctx).contains(matched));
        keys(&mut w, &ctx, &[KeyCode::Char('2'), KeyCode::Char('1')]);
        assert_eq!(
            w.plan.as_ref().unwrap().previews()[0].bytes,
            source.len() as u64
        );
        assert!(!screen(&w, &ctx).contains("video rows.csv"));
    }
}

#[test]
fn long_rows_are_bounded_and_a_second_video_can_be_reviewed() {
    let t = TempDir::new();
    let ctx = context(&t, "en_US");
    for name in ["batch/a.mp4", "batch/b.mp4"] {
        t.write(name, &mp4());
    }
    let csv = t.write(
        "rows.csv",
        CSV.replace("Red sunset", &format!("{}\tEnd", "空".repeat(900)))
            .as_bytes(),
    );
    let mut w = review(&t, &ctx);
    choose(&mut w, &ctx, &csv);
    keys(&mut w, &ctx, &[KeyCode::Char('2'), KeyCode::Char('4')]);
    let first = screen(&w, &ctx);
    assert!(
        first.contains("1/2") && first.contains("a.mp4 · CSV line 3"),
        "{first}"
    );
    keys(&mut w, &ctx, &[KeyCode::Down]);
    let second = screen(&w, &ctx);
    assert!(
        second.contains("2/2")
            && second.contains("b.mp4 · CSV line 2")
            && second.contains(ctx.msgs.get("upload.csv.more")),
        "{second}"
    );
    let step = w.on_key(&ctx, key(KeyCode::Enter));
    assert!(step.expand);
    let printed = step.print;
    assert!(
        printed
            .iter()
            .all(|l| ui::width(&l.text) <= 76 && !l.text.chars().any(char::is_control))
    );
    assert!(printed.iter().any(|l| l.text.contains("\\tEnd")));
    assert!(printed.iter().any(|l| l.text.contains("evening")));
    keys(&mut w, &ctx, &[KeyCode::Down]);
    assert_eq!(w.screen, Screen::Pair(0));
    keys(&mut w, &ctx, &[KeyCode::Esc]);
    assert_eq!(w.screen, Screen::Metadata);
}

#[test]
fn no_csv_choice_or_stale_error_without_a_dreamstime_destination() {
    let t = TempDir::new();
    let ctx = context(&t, "en_US");
    t.write("first/a.mp4", &mp4());
    t.write("second/b.mp4", &mp4());
    let bad = t.write("wrong.csv", b"bad");
    let mut w = UploadWizard::new(
        &ctx,
        &format!(
            "'{}' '{}'",
            t.0.join("first").display(),
            t.0.join("second").display()
        ),
    );
    use KeyCode::*;
    // First, only Shutterstock. Then both sources go to Dreamstime as well.
    keys(&mut w, &ctx, &[Enter, Right, Char(' '), Up, Enter]);
    let plain = screen(&w, &ctx);
    assert!(
        plain.contains("Shutterstock") && !plain.contains("Dreamstime") && !plain.contains("CSV"),
        "{plain}"
    );
    keys(
        &mut w,
        &ctx,
        &[Esc, Down, Left, Char(' '), Down, Char(' '), Down, Enter],
    );
    choose(&mut w, &ctx, &bad);
    assert!(screen(&w, &ctx).contains("Missing column"));
    assert!(!w.review.items[SEND].enabled);
    keys(&mut w, &ctx, &[Char('1'), Enter]);
    assert_eq!(w.screen, Screen::Review);
    keys(&mut w, &ctx, &[Esc, Down, Char(' '), Up, Enter]);
    assert!(screen(&w, &ctx).contains("wrong.csv"));
    keys(&mut w, &ctx, &[Esc, Up, Char(' '), Down, Enter]);
    let plain = screen(&w, &ctx);
    for text in ["Dreamstime", "CSV", "wrong.csv", "Missing column"] {
        assert!(!plain.contains(text), "{plain}");
    }
    assert_eq!(w.review.items.len(), 3);
    assert!(w.review.items[SEND].enabled && w.csv.is_none());
}

#[test]
fn a_cancelled_check_never_leaves_a_sendable_old_plan() {
    let t = TempDir::new();
    let ctx = context(&t, "en_US");
    t.write("batch/a.mp4", &mp4());
    let csv = t.write("rows.csv", CSV.as_bytes());
    let mut w = review(&t, &ctx);
    keys(&mut w, &ctx, &[KeyCode::Char('2'), KeyCode::Char('2')]);
    w.on_paste(&ctx, csv.to_str().unwrap());
    let release = hold(&mut w);
    keys(&mut w, &ctx, &[KeyCode::Enter]);
    assert!(w.busy() && w.plan.is_none());
    assert!(screen(&w, &ctx).contains("Esc back"));
    let stop = w.job.as_ref().unwrap().stop.clone().unwrap();
    keys(&mut w, &ctx, &[KeyCode::Esc]);
    assert!(stop.load(Ordering::Relaxed));
    drop(release);
    assert_eq!(w.screen, Screen::Targets);
    assert!(!w.busy() && w.plan.is_none());
    keys(&mut w, &ctx, &[KeyCode::Enter]);
    assert!(screen(&w, &ctx).contains("1 MP4 matched"));
    let release = hold(&mut w);
    keys(&mut w, &ctx, &[KeyCode::Char('1')]);
    assert_eq!(w.screen, Screen::ConfirmSend);
    w.frame_view(&ctx, &Styles::new(false), Rect::new(0, 0, 80, 22));
    assert!(!w.busy());
    keys(&mut w, &ctx, &[KeyCode::Char('2')]);
    assert!(w.busy() && screen(&w, &ctx).contains("Esc back"));
    keys(&mut w, &ctx, &[KeyCode::Esc]);
    drop(release);
    settle(&mut w, &ctx);
    assert_eq!(w.screen, Screen::Review);
    assert!(Records::new(&t.0).unfinished().unwrap().is_empty());
}

#[test]
fn a_missing_or_changed_csv_blocks_send_until_explicitly_checked_again() {
    let t = TempDir::new();
    let ctx = context(&t, "en_US");
    t.write("batch/a.mp4", &mp4());
    let csv = t.write("rows.csv", CSV.as_bytes());
    let mut w = review(&t, &ctx);
    choose(&mut w, &ctx, &csv);
    keys(&mut w, &ctx, &[KeyCode::Enter]);
    let view = w.frame_view(&ctx, &Styles::new(false), Rect::new(0, 0, 80, 22));
    assert!(drawn_at(view, 80, 24).contains("2. Send now"));
    fs::write(&csv, CSV.replace("Sunrise", "Moonset")).unwrap();
    keys(&mut w, &ctx, &[KeyCode::Char('2')]);
    assert_eq!(w.screen, Screen::Review);
    assert!(!w.review.items[SEND].enabled);
    assert_eq!(w.review.items[SEND].label, "Send");
    assert!(screen(&w, &ctx).contains("CSV changed"));
    assert!(!screen(&w, &ctx).contains("MP4 matched"));
    keys(&mut w, &ctx, &[KeyCode::Char('3')]);
    assert_eq!(w.screen, Screen::Review);
    assert!(w.plan.as_ref().unwrap().dreamstime_csv().is_err());
    fs::remove_file(&csv).unwrap();
    keys(&mut w, &ctx, &[KeyCode::Char('2'), KeyCode::Char('3')]);
    assert!(!w.review.items[SEND].enabled);
    assert!(screen(&w, &ctx).contains("read the CSV"));
    fs::write(csv, CSV).unwrap();
    keys(&mut w, &ctx, &[KeyCode::Char('2'), KeyCode::Char('3')]);
    assert!(w.review.items[SEND].enabled);
    assert!(screen(&w, &ctx).contains("1 MP4 matched"));
    assert!(Records::new(&t.0).unfinished().unwrap().is_empty());
}

#[test]
fn resume_locks_the_original_choice_and_accepts_only_an_identical_relocated_csv() {
    let t = TempDir::new();
    let ctx = context(&t, "en_US");
    t.write("batch/a.mp4", &mp4());
    let csv = t.write("rows.csv", CSV.as_bytes());
    let mut w = review(&t, &ctx);
    choose(&mut w, &ctx, &csv);
    drop(w.plan.take().unwrap().reserve().unwrap());
    let moved = t.0.join("moved.csv");
    fs::rename(csv, &moved).unwrap();
    let mut w = UploadWizard::new(&ctx, "");
    keys(&mut w, &ctx, &[KeyCode::Enter, KeyCode::Char('1')]);
    assert!(!w.review.items[SEND].enabled);
    let error = screen(&w, &ctx);
    assert!(
        error.contains("rows.csv") && error.contains("read the CSV"),
        "{error}"
    );
    keys(&mut w, &ctx, &[KeyCode::Char('2'), KeyCode::Char('1')]);
    assert_eq!(w.screen, Screen::Metadata);
    assert!(screen(&w, &ctx).contains("same contents"));
    keys(&mut w, &ctx, &[KeyCode::Esc]);
    let other = t.write("other.csv", CSV.replace("Sunrise", "Moonset").as_bytes());
    choose(&mut w, &ctx, &other);
    assert!(screen(&w, &ctx).contains("same contents"));
    assert!(!w.review.items[SEND].enabled);
    choose(&mut w, &ctx, &moved);
    assert!(screen(&w, &ctx).contains("moved.csv"));
    assert!(w.review.items[SEND].enabled);
    drop(w.plan.take().unwrap().reserve().unwrap());
    let records = Records::new(&t.0);
    assert_eq!(
        records.unfinished().unwrap()[0].dreamstime_csv(),
        Some(moved.as_path())
    );
}

#[test]
fn the_csv_field_requires_one_path_and_a_new_upload_forgets_the_choice() {
    let t = TempDir::new();
    let ctx = context(&t, "en_US");
    t.write("batch/a.mp4", &mp4());
    let csv = t.write("rows.csv", CSV.as_bytes());
    let mut w = review(&t, &ctx);
    keys(&mut w, &ctx, &[KeyCode::Char('2'), KeyCode::Char('2')]);
    w.on_paste(&ctx, "'a.csv' 'b.csv'");
    keys(&mut w, &ctx, &[KeyCode::Enter]);
    assert_eq!(w.screen, Screen::CsvPath);
    assert!(screen(&w, &ctx).contains("one CSV file"));
    keys(&mut w, &ctx, &[KeyCode::Esc, KeyCode::Esc]);
    choose(&mut w, &ctx, &csv);
    fs::remove_file(csv).unwrap();
    let fresh = review(&t, &ctx);
    assert!(fresh.csv.is_none() && fresh.review.items[SEND].enabled);
    assert!(screen(&fresh, &ctx).contains("original videos"));
}

#[test]
fn neither_photos_nor_a_resumed_original_offer_embedding() {
    let t = TempDir::new();
    let ctx = context(&t, "en_US");
    t.write("batch/image.jpg", b"photo");
    let w = review(&t, &ctx);
    assert_eq!(w.review.items.len(), 3);
    assert!(!screen(&w, &ctx).contains("metadata"));
    t.write("batch/a.mp4", b"already tagged");
    let mut w = review(&t, &ctx);
    assert!(w.review.items[SEND].enabled);
    drop(w.plan.take().unwrap().reserve().unwrap());
    let mut w = UploadWizard::new(&ctx, "");
    keys(&mut w, &ctx, &[KeyCode::Enter, KeyCode::Char('2')]);
    assert_eq!(w.review.items.len(), 3);
    assert!(screen(&w, &ctx).contains("original videos"));
    assert!(w.review.items[SEND].enabled);
}
