// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

use super::*;
use crate::ui::tests::TempDir;
use KeyCode::{Backspace, Char, Down, Enter, Esc, Up};

#[test]
fn command_history_survives_reopening_the_overlay() {
    let mut c = ctx();
    let mut ws = Workspace::new(&c);
    for name in ["/about", "/help"] {
        for ch in name.chars() {
            ws.on_key(&mut c, key(Char(ch)));
        }
        ws.on_key(&mut c, key(Enter));
        ws.on_key(&mut c, key(Esc));
    }
    for code in [Char('/'), Backspace, Up, Up] {
        ws.on_key(&mut c, key(code));
    }
    assert!(drawn(&mut ws, &c, 80, 24).contains("› /about"));
    ws.on_key(&mut c, key(Down));
    assert!(drawn(&mut ws, &c, 80, 24).contains("› /help"));
}

#[test]
fn escape_at_home_needs_two_presses_and_moving_disarms_it() {
    let mut c = ctx();
    let mut ws = Workspace::new(&c);
    assert_eq!(ws.on_key(&mut c, key(Esc)), EventOut::None);
    assert!(ws.exit_armed());
    ws.on_key(&mut c, key(Down));
    assert!(!ws.exit_armed());
    assert!(ws.status_line(&c).0.is_empty());
    assert_eq!(ws.on_key(&mut c, key(Esc)), EventOut::None);
    ws.exit_armed_at = Some(Instant::now() - EXIT_WINDOW);
    assert!(ws.status_line(&c).0.is_empty());
    assert_eq!(ws.on_key(&mut c, key(Esc)), EventOut::None);
    assert_eq!(ws.on_key(&mut c, key(Esc)), EventOut::Exit);
}

#[test]
fn changing_language_refreshes_home_from_either_entry_point() {
    for panel in [true, false] {
        let t = TempDir::new();
        let mut c = ctx();
        let mut ws = Workspace::new(&c);
        c.dir = Some(t.0.clone());
        if panel {
            for code in [Char('4'), Enter, Down, Down, Enter, Esc] {
                ws.on_key(&mut c, key(code));
            }
        } else {
            ws.run_line(&mut c, "/settings language id");
        }
        assert_eq!(ws.tab(), Tab::Home);
        let text = drawn(&mut ws, &c, 80, 24);
        assert!(text.contains("1. Foto") && !text.contains("1. Photo"));
        assert!(text.contains(c.msgs.get("cmd.photo")));
    }
}

#[test]
fn about_shows_the_version_in_the_title_in_both_languages() {
    for locale in ["en_US", "id_ID"] {
        let mut c = Ctx::new(None, Some(locale.into()), None);
        let mut ws = Workspace::new(&c);
        ws.on_key(&mut c, key(Char('6')));
        let text = drawn(&mut ws, &c, 80, 24);
        assert!(!text.contains("{version}"));
        assert!(text.contains(&format!("XSpace {VERSION}")));
        assert!(text.contains(xspace_core::COPYRIGHT));
        assert!(text.contains(c.msgs.get("about.warranty")));
        assert!(text.contains(xspace_core::LICENSE_URL));
    }
}
