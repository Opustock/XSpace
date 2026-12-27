// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! The full-screen workspace: home, help, and every tool drawn in one chrome.
//! State and keys are plain code, tested with `TestBackend` and without a
//! terminal.

mod reader;

use reader::Reader;
use std::time::{Duration, Instant};

use ratatui::{
    Frame,
    crossterm::event::{KeyCode, KeyEvent, KeyModifiers},
    layout::Rect,
    style::Style,
    text::Line,
};
use xspace_core::VERSION;

use crate::{
    anim::{self, Rain},
    commands::{self, Open, Outcome},
    context::Ctx,
    dialog::Dialog,
    layout::{self, Chrome, Tab},
    output::{Output, Tone},
    shell::{self, Action, State as CommandState},
    ui::{self, Item, Menu, Pick, Styles, View},
    update::{self, Check},
};

const EXIT_WINDOW: Duration = Duration::from_secs(2);

#[derive(Debug, PartialEq)]
pub enum EventOut {
    None,
    Exit,
}

enum Page {
    Home,
    Info(Reader),
    Tool(Dialog),
}

pub struct Workspace {
    page: Page,
    home: Menu,
    command: CommandState,
    command_open: bool,
    status: Output,
    details: Option<Reader>,
    rain: Rain,
    tick: u64,
    exit_armed_at: Option<Instant>,
    pub check: Option<Check>,
}

impl Workspace {
    pub fn new(ctx: &Ctx) -> Workspace {
        let (said, check) = update::start(ctx);
        let mut workspace = Workspace {
            page: Page::Home,
            home: home_menu(ctx),
            command: CommandState::default(),
            command_open: false,
            status: Vec::new(),
            details: None,
            rain: Rain::new(),
            tick: 0,
            exit_armed_at: None,
            check,
        };
        workspace.absorb(said);
        workspace
    }

    pub fn tab(&self) -> Tab {
        match &self.page {
            Page::Home => Tab::Home,
            Page::Info(_) => Tab::Help,
            Page::Tool(Dialog::Photo(_)) => Tab::Photo,
            Page::Tool(Dialog::Upload(_)) => Tab::Upload,
            Page::Tool(Dialog::Accounts(_)) => Tab::Accounts,
            Page::Tool(Dialog::Settings(_)) => Tab::Settings,
        }
    }

    pub fn busy(&self) -> bool {
        matches!(&self.page, Page::Tool(dialog) if dialog.busy()) || self.check.is_some()
    }

    pub fn animating(&self) -> bool {
        (matches!(self.page, Page::Home) && self.details.is_none())
            || (self.command_open && self.command.exit_armed())
            || matches!(&self.page, Page::Tool(dialog) if dialog.busy())
            || self.exit_armed()
    }

    pub fn tick_anim(&mut self, area: Rect) {
        self.tick = self.tick.wrapping_add(1);
        self.rain.fit(area.width, area.height);
        self.rain.tick();
    }

    pub fn poll_background(&mut self, ctx: &mut Ctx) {
        if ctx.shutdown.requested() {
            return;
        }
        if let Some(said) = self.check.as_ref().and_then(|c| c.poll(ctx)) {
            self.check = None;
            self.absorb(said);
        }
        if let Page::Tool(dialog) = &mut self.page
            && !ctx.shutdown.requested()
        {
            let step = dialog.tick(ctx);
            self.apply_step(ctx, step);
        }
    }

    fn apply_step(&mut self, ctx: &Ctx, step: ui::Step) {
        if step.expand {
            self.details = Some(Reader::new(
                ctx.msgs.get("workspace.details").into(),
                step.print,
            ));
        } else {
            self.absorb(step.print);
        }
        if step.close {
            self.go_home(ctx);
        }
    }

    fn absorb(&mut self, output: Output) {
        if !output.is_empty() {
            self.status = output;
        }
    }

    fn exit_armed(&self) -> bool {
        self.exit_armed_at
            .is_some_and(|t| t.elapsed() < EXIT_WINDOW)
    }

    fn open_tool(&mut self, ctx: &Ctx, open: Open) {
        self.command_open = false;
        self.page = Page::Tool(Dialog::open(ctx, open));
        self.status.clear();
    }

    fn go_home(&mut self, ctx: &Ctx) {
        self.page = Page::Home;
        let selected = self.home.selected;
        self.home = home_menu(ctx);
        self.home.selected = selected;
        self.command_open = false;
    }

    pub fn on_paste(&mut self, ctx: &mut Ctx, text: &str) {
        self.exit_armed_at = None;
        if self.details.is_some() {
            return;
        }
        if self.command_open {
            self.command.paste(text);
            return;
        }
        if let Page::Tool(dialog) = &mut self.page {
            let step = dialog.on_paste(ctx, text);
            self.apply_step(ctx, step);
        }
    }

    pub fn on_key(&mut self, ctx: &mut Ctx, key: KeyEvent) -> EventOut {
        let ctrl_c = ui::is_ctrl(&key, 'c');
        if let Some(reader) = &mut self.details {
            if ctrl_c || reader.close_on_key(key.code) {
                self.details = None;
            }
            return EventOut::None;
        }
        let home_esc = matches!(self.page, Page::Home) && key.code == KeyCode::Esc;
        if !ctrl_c && !home_esc {
            self.exit_armed_at = None;
        }

        if self.command_open {
            match self.command.on_key(key) {
                Action::None => return EventOut::None,
                Action::Exit => return EventOut::Exit,
                Action::Run(line) => {
                    self.command_open = false;
                    if line.is_empty() {
                        return EventOut::None;
                    }
                    return self.run_line(ctx, &line);
                }
            }
        }

        if key.code == KeyCode::F(2)
            && !self.status.is_empty()
            && !matches!(&self.page, Page::Tool(dialog) if dialog.busy())
        {
            self.details = Some(Reader::new(
                ctx.msgs.get("workspace.details").into(),
                self.status.clone(),
            ));
            return EventOut::None;
        }

        if (ctrl_c || home_esc) && !matches!(self.page, Page::Tool(_)) {
            if self.exit_armed() {
                return EventOut::Exit;
            }
            self.exit_armed_at = Some(Instant::now());
            return EventOut::None;
        }

        if key.code == KeyCode::Char('/')
            && !matches!(self.page, Page::Tool(_))
            && key.modifiers == KeyModifiers::NONE
        {
            self.command.on_key(key);
            self.command_open = true;
            return EventOut::None;
        }

        if matches!(self.page, Page::Home) && key.code == KeyCode::Char('?') {
            self.page = Page::Info(Reader::page(commands::help(ctx)));
            return EventOut::None;
        }

        match &mut self.page {
            Page::Home => self.home_key(ctx, key),
            Page::Info(reader) => {
                if reader.close_on_key(key.code) {
                    self.go_home(ctx);
                }
                EventOut::None
            }
            Page::Tool(dialog) => {
                let step = dialog.on_key(ctx, key);
                self.apply_step(ctx, step);
                EventOut::None
            }
        }
    }

    fn home_key(&mut self, ctx: &mut Ctx, key: KeyEvent) -> EventOut {
        if let Pick::Chose(i) = self.home.on_key(key) {
            self.activate_home(ctx, i);
        }
        EventOut::None
    }

    fn activate_home(&mut self, ctx: &mut Ctx, i: usize) {
        match i {
            0 => self.open_tool(ctx, Open::Photo(String::new())),
            1 => self.open_tool(ctx, Open::Upload(String::new())),
            2 => self.open_tool(ctx, Open::Accounts),
            3 => self.open_tool(ctx, Open::Settings),
            4 => self.page = Page::Info(Reader::page(commands::help(ctx))),
            5 => self.page = Page::Info(Reader::page(commands::about(ctx))),
            6 => self.page = Page::Info(Reader::page(commands::doctor(ctx, true).0)),
            _ => {}
        }
    }

    fn run_line(&mut self, ctx: &mut Ctx, line: &str) -> EventOut {
        match commands::run_line(ctx, line) {
            Outcome::Exit => EventOut::Exit,
            Outcome::Show(output) => {
                let name = line.trim_start().trim_start_matches('/');
                let name = name.split_whitespace().next().unwrap_or("");
                match name.to_ascii_lowercase().as_str() {
                    "settings" => {
                        self.go_home(ctx);
                        self.absorb(output);
                    }
                    "help" | "" | "about" | "doctor" => {
                        self.page = Page::Info(Reader::page(output))
                    }
                    _ => self.absorb(output),
                }
                EventOut::None
            }
            Outcome::Open(open) => {
                self.open_tool(ctx, open);
                EventOut::None
            }
        }
    }

    pub fn render(&mut self, frame: &mut Frame, ctx: &Ctx, color: bool) {
        let s = Styles::new(color);
        let chrome = Chrome::split(frame.area());
        layout::draw_header(frame, chrome.header, ctx, self.tab(), self.tick, &s);
        if !chrome.compact {
            layout::draw_tabs(frame, chrome.tabs, ctx, self.tab(), &s);
        }
        let mut keys = if let Some(reader) = &mut self.details {
            reader.draw(frame, chrome.content, ctx, &s);
            ctx.msgs.get("workspace.read_keys").to_owned()
        } else {
            match &mut self.page {
                Page::Home => {
                    self.draw_home(frame, chrome.content, ctx, &s);
                    ctx.msgs.get("home.keys").to_owned()
                }
                Page::Info(reader) => {
                    reader.draw(frame, chrome.content, ctx, &s);
                    ctx.msgs.get("workspace.read_keys").to_owned()
                }
                Page::Tool(dialog) => {
                    let view = dialog.view(ctx, &s, chrome.content.width);
                    let keys = view.keys.clone();
                    view.draw_area(frame, chrome.content, &s, false);
                    keys
                }
            }
        };
        if self.command_open {
            draw_command(frame, chrome.content, &self.command, ctx, &s);
            keys = ctx.msgs.get("shell.hint").to_owned();
        }
        let (status, warn) = self.status_line(ctx);
        let reading = self.details.is_some() || matches!(self.page, Page::Info(_));
        if !chrome.compact {
            layout::draw_status(frame, chrome.status, &status, warn, &s);
            layout::draw_footer(frame, chrome.footer, &keys, &s);
        } else if status.is_empty() || (reading && !self.exit_armed()) {
            layout::draw_footer(frame, chrome.footer, &keys, &s);
        } else {
            layout::draw_status(frame, chrome.status, &status, warn, &s);
        }
    }

    fn draw_home(&self, frame: &mut Frame, area: Rect, ctx: &Ctx, s: &Styles) {
        layout::draw_home_rain(frame, area, &self.rain, s);
        let mut lines = anim::logo_lines(area.width, s);
        lines.push(Line::raw(""));
        lines.push(Line::styled(ctx.msgs.get("app.tagline").to_string(), s.dim));
        lines.push(Line::styled(
            ctx.msgs.get("shell.welcome").to_string(),
            Style::default(),
        ));
        lines.push(Line::raw(""));
        lines.extend(self.home.lines(s));
        lines.push(Line::raw(""));
        lines.push(Line::styled(format!("XSpace {VERSION}"), s.dim));
        let view = View {
            title: ctx.msgs.get("nav.home").into(),
            body: lines,
            keys: ctx.msgs.get("home.keys").into(),
            cursor: None,
            focus: Some(
                (anim::logo_lines(area.width, s).len() as u16) + 4 + self.home.selected as u16,
            ),
            pinned: 0,
        };
        view.draw_area(frame, area, s, false);
    }

    fn status_line(&self, ctx: &Ctx) -> (String, bool) {
        if self.exit_armed() {
            let hint = if matches!(self.page, Page::Home) {
                "home.exit_again"
            } else {
                "shell.exit_again"
            };
            return (ctx.msgs.get(hint).to_string(), true);
        }
        if self.details.is_some() || self.command_open || self.status.is_empty() {
            return (String::new(), false);
        }
        let line = self
            .status
            .iter()
            .find(|l| matches!(l.tone, Tone::Fail | Tone::Warn))
            .unwrap_or(&self.status[0]);
        let text = if matches!(&self.page, Page::Tool(dialog) if dialog.busy()) {
            line.plain()
        } else {
            format!(
                "F2 {} · {}",
                ctx.msgs.get("workspace.details"),
                line.plain()
            )
        };
        (text, matches!(line.tone, Tone::Warn | Tone::Fail))
    }
}

fn home_menu(ctx: &Ctx) -> Menu {
    let m = &ctx.msgs;
    Menu::new(
        vec![
            Item::new(m.get("nav.photo")).detail(m.get("cmd.photo")),
            Item::new(m.get("nav.upload")).detail(m.get("cmd.upload")),
            Item::new(m.get("nav.accounts")).detail(m.get("cmd.accounts")),
            Item::new(m.get("nav.settings")).detail(m.get("cmd.settings")),
            Item::new(m.get("nav.help")).detail(m.get("cmd.help")),
            Item::new(m.get("nav.about")).detail(m.get("cmd.about")),
            Item::new(m.get("nav.doctor")).detail(m.get("cmd.doctor")),
        ],
        true,
    )
}

fn draw_command(frame: &mut Frame, area: Rect, state: &CommandState, ctx: &Ctx, s: &Styles) {
    if area.height < 4 || area.width < 10 {
        return;
    }
    let height = 3 + state.matches().len().clamp(1, 8) as u16;
    let overlay = Rect {
        x: area.x,
        y: area.y + area.height.saturating_sub(height.min(area.height)),
        width: area.width,
        height: height.min(area.height),
    };
    shell::render_command(frame, overlay, state, ctx, s);
}

/// Draw a workspace into a test terminal and return the screen as text.
#[cfg(test)]
pub fn drawn(workspace: &mut Workspace, ctx: &Ctx, cols: u16, rows: u16) -> String {
    use ratatui::{Terminal, backend::TestBackend};
    let mut term = Terminal::new(TestBackend::new(cols, rows)).unwrap();
    term.draw(|frame| workspace.render(frame, ctx, false))
        .unwrap();
    let cells: Vec<&str> = term
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|c| c.symbol())
        .collect();
    cells
        .chunks(usize::from(cols.max(1)))
        .map(|row| row.concat())
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::tests::key;

    mod details;
    mod navigation;
    mod photo;

    fn ctx() -> Ctx {
        Ctx::new(None, Some("en_US".into()), None)
    }

    #[test]
    fn doctor_checks_once_on_open_not_on_redraw_or_resize() {
        for from_home in [true, false] {
            let temp = crate::ui::tests::TempDir::new();
            let mut c = ctx();
            let mut ws = Workspace::new(&c);
            c.dir = Some(temp.0.clone());
            c.store = Box::new(xspace_core::credentials::NoStore("test offline".into()));
            if from_home {
                ws.on_key(&mut c, key(KeyCode::Char('7')));
            } else {
                ws.run_line(&mut c, "/doctor");
            }
            assert!(drawn(&mut ws, &c, 160, 32).contains("test offline"));
            let logs = xspace_core::paths::logs_dir(&temp.0);
            std::fs::remove_dir(&logs).unwrap();
            c.store = Box::new(xspace_core::credentials::MemoryStore::default());
            assert!(drawn(&mut ws, &c, 150, 30).contains("test offline"));
            assert!(!logs.exists());
        }
    }

    #[test]
    fn home_lists_every_tool_and_opens_photo() {
        let mut ctx = ctx();
        let mut ws = Workspace::new(&ctx);
        ws.tick_anim(Rect::new(0, 0, 80, 24));
        let home = drawn(&mut ws, &ctx, 80, 24);
        assert!(home.contains("XSpace"), "{home}");
        assert!(home.contains("Photo"), "{home}");
        assert!(home.contains("Upload"), "{home}");
        assert!(home.contains("Settings"), "{home}");
        assert_eq!(ws.on_key(&mut ctx, key(KeyCode::Enter)), EventOut::None);
        assert_eq!(ws.tab(), Tab::Photo);
        let photo = drawn(&mut ws, &ctx, 80, 24);
        assert!(
            photo.contains(ctx.msgs.get("photo.source_hint"))
                || photo.contains(ctx.msgs.get("photo.step.source")),
            "{photo}"
        );
        ws.on_key(&mut ctx, key(KeyCode::Esc));
        assert_eq!(ws.tab(), Tab::Home);
    }

    #[test]
    fn slash_opens_the_command_line_and_help_is_a_page() {
        let mut ctx = ctx();
        let mut ws = Workspace::new(&ctx);
        ws.on_key(&mut ctx, key(KeyCode::Char('/')));
        ws.on_key(&mut ctx, key(KeyCode::Char('h')));
        ws.on_key(&mut ctx, key(KeyCode::Enter));
        assert_eq!(ws.tab(), Tab::Help);
        let help = drawn(&mut ws, &ctx, 80, 24);
        assert!(help.contains("/photo"), "{help}");
        ws.on_key(&mut ctx, key(KeyCode::Esc));
        assert_eq!(ws.tab(), Tab::Home);
    }

    #[test]
    fn animation_ticks_are_safe_on_small_and_large_screens() {
        let ctx = ctx();
        let mut ws = Workspace::new(&ctx);
        for (w, h) in [(1, 1), (20, 6), (40, 12), (80, 24), (120, 40)] {
            for _ in 0..20 {
                ws.tick_anim(Rect::new(0, 0, w, h));
            }
            let _ = drawn(&mut ws, &ctx, w.max(1), h.max(1));
        }
    }

    #[test]
    fn switching_tools_keeps_the_same_chrome() {
        let mut ctx = ctx();
        let mut ws = Workspace::new(&ctx);
        for digit in ['1', '2', '3', '4'] {
            ws.on_key(&mut ctx, key(KeyCode::Char(digit)));
            let screen = drawn(&mut ws, &ctx, 80, 24);
            assert!(screen.contains("XSpace"), "{screen}");
            assert!(screen.contains("Home"), "{screen}");
            ws.on_key(&mut ctx, key(KeyCode::Esc));
            // Some tools need a second Esc from inner screens; keep going home.
            if ws.tab() != Tab::Home {
                ws.on_key(&mut ctx, key(KeyCode::Esc));
            }
        }
    }
}
