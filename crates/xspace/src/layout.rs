// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! The shared full-screen frame: one box whose title says where you are, then
//! a status line and the keys. Every tool draws inside `Chrome::content`.

use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    text::Line,
    widgets::Paragraph,
};

use crate::{
    anim::{self, Rain},
    context::Ctx,
    ui::{Styles, width},
};

/// Where the workspace is, named in the box's title.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Home,
    Photo,
    Upload,
    Accounts,
    Settings,
    Help,
    About,
    Doctor,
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
            Tab::About => "nav.about",
            Tab::Doctor => "nav.doctor",
        }
    }

    /// The box's title: the app, the place, then the screen's own title when
    /// it adds something.
    pub fn crumb(self, ctx: &Ctx, title: &str) -> String {
        if self == Tab::Home {
            return "XSpace".to_owned();
        }
        let label = ctx.msgs.get(self.label_key());
        let title = title.trim();
        if title.is_empty() || title == label {
            format!("XSpace › {label}")
        } else if title.to_lowercase().contains(&label.to_lowercase()) {
            format!("XSpace › {title}")
        } else {
            format!("XSpace › {label} · {title}")
        }
    }
}

/// Areas of one frame. Small terminals share one line for the status and the
/// keys.
pub struct Chrome {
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
                content: area,
                status: area,
                footer: area,
                compact: true,
            };
        }
        if compact {
            let [content, footer] =
                Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(area);
            return Chrome {
                content,
                status: footer,
                footer,
                compact: true,
            };
        }
        let [content, status, footer] = Layout::vertical([
            Constraint::Min(3),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .areas(area);
        Chrome {
            content,
            status,
            footer,
            compact: false,
        }
    }
}

pub fn draw_status(frame: &mut Frame, area: Rect, text: &str, warn: bool, s: &Styles) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let style = if warn { s.warn } else { s.dim };
    frame.render_widget(Paragraph::new(Line::styled(text, style)), area);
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

    #[test]
    fn the_content_box_takes_every_row_but_the_status_and_the_keys() {
        let full = Chrome::split(Rect::new(0, 0, 80, 24));
        assert!(!full.compact);
        assert_eq!((full.content.y, full.content.height), (0, 22));
        assert_eq!((full.status.y, full.footer.y), (22, 23));
        let small = Chrome::split(Rect::new(0, 0, 30, 8));
        assert!(small.compact);
        assert_eq!(small.content.height, 7);
        assert_eq!(small.status, small.footer);
        let empty = Chrome::split(Rect::new(0, 0, 0, 0));
        assert_eq!(empty.content.width, 0);
    }

    #[test]
    fn the_title_names_the_place_once() {
        for (locale, photo, step) in [
            ("en_US", "Photo", "Photo · 1/3 Choose photos"),
            ("id_ID", "Foto", "Foto · 1/3 Pilih foto"),
        ] {
            let ctx = Ctx::new(None, Some(locale.into()), None);
            assert_eq!(Tab::Home.crumb(&ctx, "anything"), "XSpace");
            assert_eq!(Tab::Photo.crumb(&ctx, ""), format!("XSpace › {photo}"));
            assert_eq!(Tab::Photo.crumb(&ctx, photo), format!("XSpace › {photo}"));
            assert_eq!(Tab::Photo.crumb(&ctx, step), format!("XSpace › {step}"));
            let settings = ctx.msgs.get("nav.settings");
            assert_eq!(
                Tab::Settings.crumb(&ctx, "Bahasa"),
                format!("XSpace › {settings} · Bahasa")
            );
        }
    }
}
