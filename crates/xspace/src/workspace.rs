// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! The full-screen workspace: home, help, and every tool drawn in one chrome.
//! State and keys are plain code, tested with `TestBackend` and without a
//! terminal.

use std::time::{Duration, Instant};

use ratatui::{
    Frame,
    crossterm::event::{KeyCode, KeyEvent, KeyModifiers},
    layout::Rect,
    style::Style,
    text::{Line, Span},
};
use xspace_core::VERSION;

use crate::{
    anim::{self, Rain},
    commands::{self, COMMANDS, Open, Outcome},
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
    Help,
    About,
    Doctor(Output),
    Tool(Dialog),
}

pub struct Workspace {
    page: Page,
    home: Menu,
    command: Option<CommandState>,
    status: Option<(Tone, String)>,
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
            command: None,
            status: None,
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
            Page::Help | Page::About | Page::Doctor(_) => Tab::Help,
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
        matches!(self.page, Page::Home)
            || matches!(&self.page, Page::Tool(dialog) if dialog.busy())
            || self.exit_armed()
    }

    pub fn tick_anim(&mut self, area: Rect) {
        self.tick = self.tick.wrapping_add(1);
        self.rain.fit(area.width, area.height);
        self.rain.tick();
    }

    pub fn poll_background(&mut self, ctx: &mut Ctx) {
        if let Some(said) = self.check.as_ref().and_then(|c| c.poll(ctx)) {
            self.check = None;
            self.absorb(said);
        }
        if let Page::Tool(dialog) = &mut self.page {
            let step = dialog.tick(ctx);
            self.apply_step(step);
        }
    }

    fn apply_step(&mut self, step: ui::Step) {
        self.absorb(step.print);
        if step.close {
            self.page = Page::Home;
        }
    }

    fn absorb(&mut self, output: Output) {
        if output.is_empty() {
            return;
        }
        let tone = output
            .iter()
            .map(|l| l.tone)
            .find(|t| matches!(t, Tone::Fail | Tone::Warn | Tone::Ok))
            .unwrap_or(Tone::Plain);
        let text = output
            .iter()
            .map(|l| l.plain())
            .collect::<Vec<_>>()
            .join(" · ");
        self.status = Some((tone, text));
    }

    fn exit_armed(&self) -> bool {
        self.exit_armed_at
            .is_some_and(|t| t.elapsed() < EXIT_WINDOW)
    }

    fn open_tool(&mut self, ctx: &Ctx, open: Open) {
        self.command = None;
        self.page = Page::Tool(Dialog::open(ctx, open));
        self.status = None;
    }

    fn go_home(&mut self, ctx: &Ctx) {
        self.page = Page::Home;
        self.home = home_menu(ctx);
        self.command = None;
    }

    pub fn on_paste(&mut self, ctx: &mut Ctx, text: &str) {
        if let Some(command) = &mut self.command {
            command.paste(text);
            return;
        }
        if let Page::Tool(dialog) = &mut self.page {
            let step = dialog.on_paste(ctx, text);
            self.apply_step(step);
        }
    }

    pub fn on_key(&mut self, ctx: &mut Ctx, key: KeyEvent) -> EventOut {
        let ctrl_c = ui::is_ctrl(&key, 'c');
        if !ctrl_c {
            self.exit_armed_at = None;
        }

        if let Some(command) = &mut self.command {
            match command.on_key(key) {
                Action::None => return EventOut::None,
                Action::Exit => return EventOut::Exit,
                Action::Run(line) => {
                    self.command = None;
                    if line.is_empty() {
                        return EventOut::None;
                    }
                    return self.run_line(ctx, &line);
                }
            }
        }

        if ctrl_c {
            if let Page::Tool(dialog) = &mut self.page {
                let step = dialog.on_key(ctx, key);
                let close = step.close;
                self.apply_step(step);
                if close {
                    return EventOut::None;
                }
                return EventOut::None;
            }
            if self.exit_armed() {
                return EventOut::Exit;
            }
            self.exit_armed_at = Some(Instant::now());
            self.status = Some((Tone::Warn, ctx.msgs.get("shell.exit_again").to_string()));
            return EventOut::None;
        }

        if key.code == KeyCode::Char('/')
            && !matches!(self.page, Page::Tool(_))
            && key.modifiers == KeyModifiers::NONE
        {
            let mut state = CommandState::default();
            state.on_key(key);
            self.command = Some(state);
            return EventOut::None;
        }

        if matches!(self.page, Page::Home) && key.code == KeyCode::Char('?') {
            self.page = Page::Help;
            return EventOut::None;
        }

        match &mut self.page {
            Page::Home => self.home_key(ctx, key),
            Page::Help | Page::About | Page::Doctor(_) => {
                if matches!(key.code, KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q')) {
                    self.go_home(ctx);
                }
                EventOut::None
            }
            Page::Tool(dialog) => {
                if key.code == KeyCode::Esc && !dialog.busy() {
                    // Let the tool walk back first; it closes from its first screen.
                }
                let step = dialog.on_key(ctx, key);
                self.apply_step(step);
                EventOut::None
            }
        }
    }

    fn home_key(&mut self, ctx: &mut Ctx, key: KeyEvent) -> EventOut {
        match self.home.on_key(key) {
            Pick::Chose(i) => {
                self.activate_home(ctx, i);
                EventOut::None
            }
            Pick::Back => {
                if self.exit_armed() {
                    EventOut::Exit
                } else {
                    self.exit_armed_at = Some(Instant::now());
                    self.status = Some((Tone::Warn, ctx.msgs.get("shell.exit_again").to_string()));
                    EventOut::None
                }
            }
            Pick::None => {
                if let KeyCode::Char(c) = key.code
                    && c.is_ascii_digit()
                {
                    let i = (c as usize).wrapping_sub('1' as usize);
                    if i < self.home.items.len() {
                        self.home.selected = i;
                        self.activate_home(ctx, i);
                    }
                }
                EventOut::None
            }
        }
    }

    fn activate_home(&mut self, ctx: &mut Ctx, i: usize) {
        match i {
            0 => self.open_tool(ctx, Open::Photo(String::new())),
            1 => self.open_tool(ctx, Open::Upload(String::new())),
            2 => self.open_tool(ctx, Open::Accounts),
            3 => self.open_tool(ctx, Open::Settings),
            4 => self.page = Page::Help,
            5 => self.page = Page::About,
            6 => self.page = Page::Doctor(commands::doctor(ctx, true).0),
            _ => {}
        }
    }

    fn run_line(&mut self, ctx: &mut Ctx, line: &str) -> EventOut {
        match commands::run_line(ctx, line) {
            Outcome::Exit => EventOut::Exit,
            Outcome::Show(output) => {
                let name = line.trim_start().trim_start_matches('/');
                let name = name.split_whitespace().next().unwrap_or("");
                match name {
                    "help" | "" => self.page = Page::Help,
                    "about" => self.page = Page::About,
                    "doctor" => self.page = Page::Doctor(output),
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

    pub fn render(&self, frame: &mut Frame, ctx: &Ctx, color: bool) {
        let s = Styles::new(color);
        let chrome = Chrome::split(frame.area());
        layout::draw_header(frame, chrome.header, ctx, self.tab(), self.tick, &s);
        if !chrome.compact {
            layout::draw_tabs(frame, chrome.tabs, ctx, self.tab(), &s);
        }
        match &self.page {
            Page::Home => self.draw_home(frame, chrome.content, ctx, &s),
            Page::Help => draw_page(frame, chrome.content, help_view(ctx, &s), &s),
            Page::About => draw_page(
                frame,
                chrome.content,
                output_view(ctx, "about.title", commands::about(ctx), &s),
                &s,
            ),
            Page::Doctor(out) => {
                draw_page(
                    frame,
                    chrome.content,
                    output_view(ctx, "nav.doctor", out.clone(), &s),
                    &s,
                );
            }
            Page::Tool(dialog) => {
                let view = dialog.view(ctx, &s, chrome.content.width);
                view.draw_area(frame, chrome.content, &s, chrome.compact);
            }
        }
        if let Some(command) = &self.command {
            draw_command(frame, chrome.content, command, ctx, &s);
        }
        let (status, warn) = self.status_line(ctx);
        if !chrome.compact {
            layout::draw_status(frame, chrome.status, &status, warn, &s);
            layout::draw_footer(frame, chrome.footer, &self.footer_keys(ctx), &s);
        } else {
            let line = if status.is_empty() {
                self.footer_keys(ctx)
            } else {
                status
            };
            layout::draw_footer(frame, chrome.footer, &line, &s);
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

    fn footer_keys(&self, ctx: &Ctx) -> String {
        if self.command.is_some() {
            return ctx.msgs.get("shell.hint").to_string();
        }
        match &self.page {
            Page::Home => ctx.msgs.get("home.keys").to_string(),
            Page::Help | Page::About | Page::Doctor(_) => ctx.msgs.get("page.keys").to_string(),
            Page::Tool(dialog) => {
                let view = dialog.view(ctx, &Styles::new(false), 80);
                format!("{}  ·  {}", view.keys, ctx.msgs.get("workspace.home"))
            }
        }
    }

    fn status_line(&self, ctx: &Ctx) -> (String, bool) {
        if self.exit_armed() {
            return (ctx.msgs.get("shell.exit_again").to_string(), true);
        }
        match &self.status {
            Some((tone, text)) => (text.clone(), matches!(tone, Tone::Warn | Tone::Fail)),
            None => (String::new(), false),
        }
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

fn help_view(ctx: &Ctx, s: &Styles) -> View {
    let m = &ctx.msgs;
    let mut body = vec![Line::styled(m.get("help.title").to_string(), s.selected())];
    body.push(Line::raw(""));
    for (name, key) in COMMANDS {
        body.push(Line::from(vec![
            Span::styled(format!("  {name:<10}"), s.accent),
            Span::raw(m.get(key).to_string()),
        ]));
    }
    body.push(Line::raw(""));
    body.push(Line::styled(m.get("help.keys").to_string(), s.dim));
    body.push(Line::styled(m.get("help.workspace").to_string(), s.dim));
    body.push(Line::styled(m.get("help.cli").to_string(), s.dim));
    View {
        title: m.get("help.title").into(),
        body,
        keys: m.get("page.keys").into(),
        cursor: None,
        focus: None,
        pinned: 0,
    }
}

fn output_view(ctx: &Ctx, title_key: &str, output: Output, s: &Styles) -> View {
    let body = output
        .into_iter()
        .map(|line| {
            let style = match line.tone {
                Tone::Title | Tone::Ok => s.accent,
                Tone::Dim => s.dim,
                Tone::Fail => s.fail,
                Tone::Warn => s.warn,
                Tone::Plain => Style::default(),
            };
            Line::styled(line.plain(), style)
        })
        .collect();
    View {
        title: ctx.msgs.get(title_key).into(),
        body,
        keys: ctx.msgs.get("page.keys").into(),
        cursor: None,
        focus: None,
        pinned: 0,
    }
}

fn draw_page(frame: &mut Frame, area: Rect, view: View, s: &Styles) {
    view.draw_area(frame, area, s, false);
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
    // Reuse the command box drawing by rendering into the overlay through a
    // nested view of the same state.
    let inner = overlay;
    let _ = (inner, state, ctx, s);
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
