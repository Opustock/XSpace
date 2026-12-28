// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Scrollable output. Reflow only after a width change and draw just one page.

use ratatui::{
    Frame,
    crossterm::event::KeyCode,
    layout::Rect,
    style::Style,
    text::{Line, Span},
};

use crate::{
    context::Ctx,
    output::{Output, Tone, out},
    ui::{self, Styles, View},
};

pub(super) struct Reader {
    title: String,
    lines: Output,
    rows: Vec<(Tone, String)>,
    width: usize,
    height: usize,
    top: usize,
}

impl Reader {
    pub fn new(title: String, lines: Output) -> Self {
        Self {
            title,
            lines,
            rows: Vec::new(),
            width: 0,
            height: 1,
            top: 0,
        }
    }

    /// Read the rendered labels, not the underlying form values.
    pub fn screen(ctx: &Ctx, view: View) -> Self {
        let mut lines = vec![out(Tone::Title, view.title), out(Tone::Plain, view.keys)];
        lines.extend(
            view.body
                .iter()
                .map(|line| out(Tone::Plain, line.to_string().trim_end())),
        );
        Self::new(ctx.msgs.get("workspace.screen").into(), lines)
    }

    /// A whole page, its heading included; the box's title says where it is.
    pub fn page(lines: Output) -> Self {
        Self::new(String::new(), lines)
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn close_on_key(&mut self, code: KeyCode) -> bool {
        self.top = match code {
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Enter => return true,
            KeyCode::Up => self.top.saturating_sub(1),
            KeyCode::Down => self.top + 1,
            KeyCode::PageUp => self.top.saturating_sub(self.height),
            KeyCode::PageDown => self.top + self.height,
            KeyCode::Home => 0,
            KeyCode::End => self.rows.len(),
            _ => self.top,
        }
        .min(self.rows.len().saturating_sub(self.height));
        false
    }

    pub fn draw(&mut self, frame: &mut Frame, area: Rect, ctx: &Ctx, s: &Styles, crumb: &str) {
        let width = ui::inner_width(area.width).max(1);
        if self.width != width {
            self.width = width;
            self.rows.clear();
            for line in &self.lines {
                for text in line.plain().split('\n') {
                    wrap(text, width, |row| self.rows.push((line.tone, row)));
                }
            }
        }
        self.height = usize::from(area.height.saturating_sub(2)).max(1);
        self.top = self.top.min(self.rows.len().saturating_sub(self.height));
        let end = (self.top + self.height).min(self.rows.len());
        let body = self.rows[self.top..end]
            .iter()
            .map(|(tone, row)| {
                let style = match tone {
                    Tone::Title | Tone::Ok => s.accent,
                    Tone::Dim => s.dim,
                    Tone::Fail => s.fail,
                    Tone::Warn => s.warn,
                    Tone::Plain => Style::default(),
                };
                Line::styled(row.clone(), style)
            })
            .collect();
        let mut title = crumb.to_owned();
        if self.rows.len() > self.height {
            let m = &ctx.msgs;
            title.push_str(&format!(
                " · {}–{}/{}",
                m.count(self.top as u64 + 1),
                m.count(end as u64),
                m.count(self.rows.len() as u64)
            ));
        }
        View {
            title,
            body,
            keys: String::new(),
            cursor: None,
            focus: None,
            pinned: 0,
        }
        .draw_framed(frame, area, s, xspace_core::VERSION);
    }
}

fn wrap(text: &str, width: usize, mut push: impl FnMut(String)) {
    if ui::width(text) <= width {
        push(text.to_owned());
        return;
    }
    let mut row = String::new();
    let mut used = 0;
    for word in text.split_inclusive(' ') {
        let size = ui::width(word);
        if used > 0 && used + size > width {
            push(std::mem::take(&mut row));
            used = 0;
        }
        if size <= width {
            row.push_str(word);
            used += size;
            continue;
        }
        // Paths may have no spaces. Never split a composed character.
        for glyph in Span::raw(word).styled_graphemes(Style::default()) {
            let size = ui::width(glyph.symbol);
            if used > 0 && used + size > width {
                push(std::mem::take(&mut row));
                used = 0;
            }
            row.push_str(glyph.symbol);
            used += size;
        }
    }
    push(row);
}
