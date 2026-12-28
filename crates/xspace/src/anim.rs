// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! The spinner for work in progress, and the home view's branding. Nothing
//! moves while XSpace waits for you.

use std::{
    sync::OnceLock,
    time::{Duration, Instant},
};

use ratatui::text::{Line, Span};

use crate::ui::Styles;

const LOGO: &[&str] = &[
    " __  __                       ",
    " \\ \\/ / ___ _ __   __ _  ___ ___ ",
    "  \\  / / __| '_ \\ / _` |/ __/ _ \\",
    "  /  \\ \\__ \\ |_) | (_| | (_|  __/",
    " /_/\\_\\___/ .__/ \\__,_|\\___\\___|",
    "          |_|                   ",
];

const LOGO_COMPACT: &str = "X S P A C E";

const FRAMES: &[char] = &['|', '/', '-', '\\'];

/// The branding block for the home view. Compact terminals get a single line.
pub fn logo_lines(width: u16, s: &Styles) -> Vec<Line<'static>> {
    if width < 36 {
        return vec![Line::from(Span::styled(
            LOGO_COMPACT.to_string(),
            s.selected(),
        ))];
    }
    LOGO.iter()
        .map(|row| Line::from(Span::styled((*row).to_string(), s.accent)))
        .collect()
}

/// The spinner's frame `elapsed` after it started: a new one every 100 ms.
pub fn spinner_at(elapsed: Duration) -> char {
    FRAMES[(elapsed.as_millis() / 100 % FRAMES.len() as u128) as usize]
}

/// The spinner's frame now. Busy screens are redrawn every 80 ms, so it turns
/// while work runs and stops with it.
pub fn spinner() -> char {
    static START: OnceLock<Instant> = OnceLock::new();
    spinner_at(START.get_or_init(Instant::now).elapsed())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_logo_fits_narrow_and_wide_terminals() {
        let s = Styles::new(false);
        let wide = logo_lines(80, &s);
        assert!(wide.len() >= 5);
        assert!(wide.iter().any(|l| l.to_string().contains("___")));
        let narrow = logo_lines(20, &s);
        assert_eq!(narrow.len(), 1);
        assert!(narrow[0].to_string().contains("X S P A C E"));
    }

    #[test]
    fn the_spinner_turns_with_time() {
        let frames: Vec<char> = (0..4)
            .map(|i| spinner_at(Duration::from_millis(i * 100 + 50)))
            .collect();
        assert_eq!(frames, FRAMES);
        assert_eq!(spinner_at(Duration::from_millis(430)), FRAMES[0]);
        assert!(FRAMES.contains(&spinner()));
    }
}
