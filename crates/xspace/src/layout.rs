// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! The shared full-screen chrome: header, tool tabs, content pane, status and
//! footer. Every tool draws inside `Chrome::content`.

use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::Modifier,
    text::{Line, Span},
    widgets::{Block, BorderType, Paragraph},
};
use xspace_core::VERSION;

use crate::{
    anim::{self, Rain},
    context::Ctx,
    ui::{Styles, width},
};

/// Named tools shown in the tab bar, in order.
pub const TABS: &[Tab] = &[
    Tab::Home,
    Tab::Photo,
    Tab::Upload,
    Tab::Accounts,
    Tab::Settings,
    Tab::Help,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Home,
    Photo,
    Upload,
    Accounts,
    Settings,
    Help,
}

impl Tab {
    pub fn label_key(self) -> &'static str {
        match self {
            Tab::Home => "nav.home",
            Tab::Photo => "nav.photo",
            Tab::Upload => "nav.upload",
            Tab::Accounts => "nav.accounts",
            Tab::Settings => "nav.settings",
            Tab::Help => "nav.help",
        }
    }
}

/// Areas of one frame. Small terminals drop the tab bar and shrink the header.
pub struct Chrome {
    pub header: Rect,
    pub tabs: Rect,
    pub content: Rect,
    pub status: Rect,
    pub footer: Rect,
    pub compact: bool,
}

impl Chrome {
    pub fn split(area: Rect) -> Chrome {
        let compact = area.height < 12 || area.width < 40;
        if area.height == 0 || area.width == 0 {
            return Chrome {
                header: area,
                tabs: area,
                content: area,
                status: area,
                footer: area,
                compact: true,
            };
        }
        if compact {
            let [header, content, footer] = Layout::vertical([
                Constraint::Length(1),
                Constraint::Min(1),
                Constraint::Length(1),
            ])
            .areas(area);
            return Chrome {
                header,
                tabs: Rect {
                    height: 0,
                    ..header
                },
                content,
                status: footer,
                footer,
                compact: true,
            };
        }
        let [header, tabs, content, status, footer] = Layout::vertical([
            Constraint::Length(2),
            Constraint::Length(1),
            Constraint::Min(3),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .areas(area);
        Chrome {
            header,
            tabs,
            content,
            status,
            footer,
            compact: false,
        }
    }
}

pub fn draw_header(frame: &mut Frame, area: Rect, ctx: &Ctx, tab: Tab, tick: u64, s: &Styles) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let mark = anim::header_mark(tick);
    let tool = ctx.msgs.get(tab.label_key());
    let title = Line::from(vec![
        Span::styled(format!(" {mark} "), s.accent),
        Span::styled("XSpace", s.selected()),
        Span::styled(format!(" {VERSION}"), s.dim),
        Span::styled("  ·  ", s.dim),
        Span::styled(ctx.msgs.get("app.tagline").to_string(), s.dim),
    ]);
    let right = Line::from(vec![
        Span::styled(tool.to_string(), s.selected()),
        Span::raw(" "),
    ]);
    if area.height == 1 {
        frame.render_widget(Paragraph::new(title), area);
        return;
    }
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(s.accent)
        .title(title)
        .title(right.right_aligned());
    frame.render_widget(block, area);
}

pub fn draw_tabs(frame: &mut Frame, area: Rect, ctx: &Ctx, current: Tab, s: &Styles) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let mut spans = vec![Span::raw(" ")];
    for (i, tab) in TABS.iter().enumerate() {
        if i > 0 {
            spans.push(Span::styled("  ", s.dim));
        }
        let label = ctx.msgs.get(tab.label_key());
        let style = if *tab == current {
            s.selected().add_modifier(Modifier::UNDERLINED)
        } else {
            s.dim
        };
        spans.push(Span::styled(label.to_string(), style));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

pub fn draw_status(frame: &mut Frame, area: Rect, text: &str, warn: bool, s: &Styles) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let style = if warn { s.warn } else { s.dim };
    let shown = if width(text) > usize::from(area.width) {
        crate::ui::fit_left(text, usize::from(area.width))
    } else {
        text.to_string()
    };
    frame.render_widget(Paragraph::new(Line::styled(shown, style)), area);
}

pub fn draw_footer(frame: &mut Frame, area: Rect, keys: &str, s: &Styles) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let shown = if width(keys) + 2 > usize::from(area.width) {
        crate::ui::fit_left(keys, usize::from(area.width.saturating_sub(1)))
    } else {
        format!(" {keys}")
    };
    frame.render_widget(Paragraph::new(Line::styled(shown, s.dim)), area);
}

/// Rain behind the home pane. Drawn first so later text covers it.
pub fn draw_home_rain(frame: &mut Frame, area: Rect, rain: &Rain, s: &Styles) {
    if area.width < 40 || area.height < 10 {
        return;
    }
    anim::paint_rain(rain, area, frame.buffer_mut(), s);
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend};

    fn screen(w: u16, h: u16) -> String {
        let ctx = Ctx::new(None, Some("en_US".into()), None);
        let styles = Styles::new(false);
        let mut rain = Rain::new();
        rain.fit(w, h);
        rain.tick();
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(|frame| {
            let chrome = Chrome::split(frame.area());
            draw_home_rain(frame, chrome.content, &rain, &styles);
            draw_header(frame, chrome.header, &ctx, Tab::Home, 0, &styles);
            draw_tabs(frame, chrome.tabs, &ctx, Tab::Home, &styles);
            draw_status(frame, chrome.status, "ready", false, &styles);
            draw_footer(frame, chrome.footer, "Enter open · Esc back", &styles);
        })
        .unwrap();
        term.backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect()
    }

    #[test]
    fn chrome_draws_on_full_and_tiny_terminals() {
        let full = screen(80, 24);
        assert!(full.contains("XSpace"), "{full}");
        assert!(full.contains("Home"), "{full}");
        assert!(full.contains("Photo"), "{full}");
        assert!(full.contains("Enter open"), "{full}");
        let tiny = screen(20, 6);
        assert!(tiny.contains("XSpace"), "{tiny}");
        let empty = Chrome::split(Rect::new(0, 0, 0, 0));
        assert_eq!(empty.content.width, 0);
        let small = Chrome::split(Rect::new(0, 0, 30, 8));
        assert!(small.compact);
        assert!(small.content.height >= 1);
    }
}
