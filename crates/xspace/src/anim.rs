// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Lightweight Matrix-style rain and ASCII branding. Ticks never panic, even
//! on a 0×0 or 1×1 terminal, and drawing stays inside the given area.

use ratatui::{
    buffer::Buffer,
    layout::Rect,
    text::{Line, Span},
};

use crate::ui::Styles;

/// Glyphs that stay one column wide on every supported terminal.
const GLYPHS: &[u8] = b"01|/\\:;+*=<>";

const LOGO: &[&str] = &[
    " __  __                       ",
    " \\ \\/ / ___ _ __   __ _  ___ ___ ",
    "  \\  / / __| '_ \\ / _` |/ __/ _ \\",
    "  /  \\ \\__ \\ |_) | (_| | (_|  __/",
    " /_/\\_\\___/ .__/ \\__,_|\\___\\___|",
    "          |_|                   ",
];

const LOGO_COMPACT: &str = "X S P A C E";

/// One falling stream. Positions are signed so a head can start above the pane.
#[derive(Clone, Copy)]
struct Stream {
    head: i16,
    speed: u8,
    len: u8,
    glyph: u8,
}

/// Falling code rain sized to a pane. Safe to tick and draw at any size.
pub struct Rain {
    streams: Vec<Stream>,
    width: u16,
    height: u16,
    tick: u64,
    seed: u64,
}

impl Rain {
    pub fn new() -> Rain {
        Rain {
            streams: Vec::new(),
            width: 0,
            height: 0,
            tick: 0,
            seed: 0x9E37_79B9_7F4A_7C15,
        }
    }

    pub fn tick(&mut self) {
        self.tick = self.tick.wrapping_add(1);
        if self.width == 0 || self.height == 0 {
            return;
        }
        let height = i16::try_from(self.height).unwrap_or(i16::MAX);
        let tick = self.tick;
        let seed = self.seed;
        for (i, stream) in self.streams.iter_mut().enumerate() {
            if !tick.is_multiple_of(u64::from(stream.speed.max(1))) {
                continue;
            }
            stream.head = stream.head.saturating_add(1);
            stream.glyph = stream.glyph.wrapping_add(1);
            let tail = i16::from(stream.len);
            if stream.head - tail > height {
                stream.head = -((mix(seed, tick, i) % 8) as i16);
                stream.len = 3 + (mix(seed, tick, i + 3) % 6) as u8;
                stream.speed = 1 + (mix(seed, tick, i + 7) % 3) as u8;
            }
        }
    }

    pub fn fit(&mut self, width: u16, height: u16) {
        if width == self.width && height == self.height {
            return;
        }
        self.width = width;
        self.height = height;
        self.streams.clear();
        if width == 0 || height == 0 {
            return;
        }
        // Every other column, so the rain stays sparse and the text stays readable.
        let cols = usize::from(width.div_ceil(2));
        self.streams.reserve(cols);
        for i in 0..cols {
            self.streams.push(Stream {
                head: -((self.next(i) % u64::from(height.max(1))) as i16),
                speed: 1 + (self.next(i + 11) % 3) as u8,
                len: 3 + (self.next(i + 5) % 6) as u8,
                glyph: (self.next(i + 2) % GLYPHS.len() as u64) as u8,
            });
        }
    }

    pub fn draw(&self, area: Rect, buf: &mut Buffer, s: &Styles) {
        if area.width == 0 || area.height == 0 || self.streams.is_empty() {
            return;
        }
        let max_x = area.x.saturating_add(area.width);
        let max_y = area.y.saturating_add(area.height);
        for (i, stream) in self.streams.iter().enumerate() {
            let x = area.x.saturating_add((i as u16).saturating_mul(2));
            if x >= max_x {
                break;
            }
            for step in 0..stream.len {
                let y = stream.head - i16::from(step);
                if y < 0 {
                    continue;
                }
                let y = area.y.saturating_add(y as u16);
                if y >= max_y {
                    continue;
                }
                let glyph = GLYPHS
                    [(usize::from(stream.glyph).wrapping_add(usize::from(step))) % GLYPHS.len()];
                let style = if step == 0 { s.rain_head } else { s.rain };
                if let Some(cell) = buf.cell_mut((x, y)) {
                    // Leave cells that already hold text alone.
                    if cell.symbol() == " " {
                        cell.set_char(glyph as char).set_style(style);
                    }
                }
            }
        }
    }

    fn next(&self, n: usize) -> u64 {
        mix(self.seed, self.tick, n)
    }
}

impl Default for Rain {
    fn default() -> Self {
        Self::new()
    }
}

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

/// A small spinner for reading and processing states.
pub fn spinner(tick: u64) -> char {
    const FRAMES: &[char] = &['|', '/', '-', '\\'];
    FRAMES[(tick as usize) % FRAMES.len()]
}

/// Header mark that shifts with the tick, used in the workspace banner.
pub fn header_mark(tick: u64) -> &'static str {
    const MARKS: &[&str] = &["⟨/⟩", "⟨|⟩", "⟨\\⟩", "⟨-⟩"];
    MARKS[(tick as usize) % MARKS.len()]
}

/// Draw a dim rain field, then leave the caller to paint text on top.
pub fn paint_rain(rain: &Rain, area: Rect, buf: &mut Buffer, s: &Styles) {
    rain.draw(area, buf, s);
}

fn mix(seed: u64, tick: u64, n: usize) -> u64 {
    let mut x = seed
        .wrapping_add(tick)
        .wrapping_add(n as u64)
        .wrapping_mul(0x9E37_79B9_7F4A_7C15);
    x ^= x >> 30;
    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^= x >> 27;
    x
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend};

    #[test]
    fn rain_ticks_and_draws_on_tiny_and_empty_panes() {
        let mut rain = Rain::new();
        rain.fit(0, 0);
        rain.tick();
        rain.fit(1, 1);
        for _ in 0..50 {
            rain.tick();
        }
        rain.fit(80, 24);
        for _ in 0..200 {
            rain.tick();
        }
        rain.fit(3, 2);
        rain.tick();

        let styles = Styles::new(false);
        for (w, h) in [(1, 1), (2, 2), (8, 3), (40, 12), (80, 24)] {
            let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
            term.draw(|frame| {
                paint_rain(&rain, frame.area(), frame.buffer_mut(), &styles);
            })
            .unwrap();
        }
        // A zero-sized backend isn't valid; fitting to zero must still be safe.
        rain.fit(0, 0);
        rain.tick();
    }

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
    fn spinner_and_header_mark_cycle_without_panicking() {
        for tick in 0..32 {
            let _ = spinner(tick);
            let _ = header_mark(tick);
        }
        assert_ne!(spinner(0), spinner(1));
    }
}
