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
    assert!(ws.status_line(&c, 80).0.is_empty());
    assert_eq!(ws.on_key(&mut c, key(Esc)), EventOut::None);
    ws.exit_armed_at = Some(Instant::now() - EXIT_WINDOW);
    assert!(ws.status_line(&c, 80).0.is_empty());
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
        ws.on_key(&mut c, key(Char('7')));
        let text = drawn(&mut ws, &c, 80, 24);
        assert!(!text.contains("{version}"));
        assert!(text.contains(&format!("XSpace {VERSION}")));
        assert!(text.contains(xspace_core::COPYRIGHT));
        assert!(text.contains(c.msgs.get("about.warranty")));
        assert!(text.contains(xspace_core::LICENSE_URL));
    }
}

#[test]
fn home_uses_the_terminal_foreground_for_descriptions_and_keys() {
    use ratatui::{Terminal, backend::TestBackend, style::Color};

    for locale in ["en_US", "id_ID"] {
        let c = Ctx::new(None, Some(locale.into()), None);
        let mut ws = Workspace::new(&c);
        let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
        term.draw(|f| ws.render(f, &c, true)).unwrap();
        let buf = term.backend().buffer();
        for (row, label) in [(4, "cmd.photo"), (23, "home.keys")] {
            let cells = &buf.content()[row * 80..(row + 1) * 80];
            let text: String = cells.iter().map(|cell| cell.symbol()).collect();
            let (before, _) = text.split_once(c.msgs.get(label)).unwrap();
            let start = ui::width(before);
            assert!(
                cells[start..start + ui::width(c.msgs.get(label))]
                    .iter()
                    .all(|cell| cell.fg == Color::Reset),
                "{label}"
            );
        }
    }
}

#[test]
fn home_fits_in_80x24_with_its_menu_in_three_groups() {
    for locale in ["en_US", "id_ID"] {
        let c = Ctx::new(None, Some(locale.into()), None);
        let mut ws = Workspace::new(&c);
        let home = drawn(&mut ws, &c, 80, 24);
        let m = &c.msgs;
        let rows: Vec<&str> = home.lines().collect();
        assert!(!rows[0].contains('↑'), "{home}");
        assert!(!rows[21].contains('↓'), "{home}");
        assert_eq!(home.matches(m.get("app.tagline")).count(), 1, "{home}");
        assert!(!home.contains("/_/") && !home.contains("__"), "{home}");
        let mut at = 0;
        for key in [
            "home.group.work",
            "nav.photo",
            "nav.upload",
            "home.group.setup",
            "nav.accounts",
            "nav.settings",
            "home.group.info",
            "nav.help",
            "nav.doctor",
            "nav.about",
        ] {
            let found = home[at..]
                .find(m.get(key))
                .unwrap_or_else(|| panic!("{key}: {home}"));
            at += found;
        }
        assert!(
            home.contains(&format!("6. {}", m.get("nav.doctor"))),
            "{home}"
        );
    }
    let id = Ctx::new(None, Some("id_ID".into()), None);
    assert_eq!(id.msgs.get("nav.doctor"), "Cek sistem");
}

#[test]
fn esc_closes_the_command_box_at_once_and_drops_what_was_typed() {
    let mut c = Ctx::new(None, Some("en_US".into()), None);
    let mut ws = Workspace::new(&c);
    for ch in "/abo".chars() {
        ws.on_key(&mut c, key(Char(ch)));
    }
    assert!(ws.command_open);
    ws.on_key(&mut c, key(Esc));
    assert!(!ws.command_open);
    assert!(!ws.exit_armed());
    ws.on_key(&mut c, key(Char('/')));
    assert!(drawn(&mut ws, &c, 80, 24).contains("› / "));
}

#[test]
fn the_command_list_follows_the_home_menu() {
    let c = Ctx::new(None, Some("en_US".into()), None);
    let home: Vec<String> = home_menu(&c)
        .items
        .iter()
        .map(|i| i.detail.clone())
        .collect();
    let listed: Vec<String> = commands::COMMANDS
        .iter()
        .filter(|(name, _)| *name != "/exit")
        .map(|(_, key)| c.msgs.get(key).to_owned())
        .collect();
    assert_eq!(home, listed);
}

#[test]
fn esc_is_called_back_wherever_it_goes_back() {
    for (catalog, allowed) in [
        (
            include_str!("../../../../xspace-core/locales/en.toml"),
            ["back", "leave", "stop", "or", "asks", "closes"],
        ),
        (
            include_str!("../../../../xspace-core/locales/id.toml"),
            [
                "kembali", "keluar", "hentikan", "atau", "meminta", "menutup",
            ],
        ),
    ] {
        for line in catalog.lines() {
            for (at, _) in line.match_indices("Esc ") {
                let word = line[at + 4..].split([' ', '"', ',', '.']).next().unwrap();
                assert!(allowed.contains(&word), "{line}");
            }
        }
    }
}
