// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! The interactive shell: an input box under the output, which goes into the
//! terminal's normal scrollback, and `/` opening the list of commands under the
//! box. It draws inline, without taking over the screen, and the area under the
//! output is only as tall as what it shows: the box and a hint, or the box and
//! the list while it's open.

use std::{
    io::{self, Stdout},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use ratatui::{
    Frame, Terminal, TerminalOptions, Viewport,
    backend::CrosstermBackend,
    crossterm::{
        cursor::Show,
        event::{
            self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyEvent,
            KeyEventKind, KeyModifiers,
        },
        execute,
        terminal::{disable_raw_mode, enable_raw_mode},
    },
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Paragraph, Widget, Wrap},
};
use xspace_core::VERSION;

use crate::{
    commands::{self, COMMANDS, Outcome},
    context::Ctx,
    output::{self, ACCENT},
};

/// The input box: one line of input between two borders.
const BOX_HEIGHT: u16 = 3;
/// The most commands the list shows at once.
const LIST_ROWS: usize = 5;
/// How long a first Ctrl+C on an empty line waits for the second.
const EXIT_WINDOW: Duration = Duration::from_secs(2);
const PROMPT: &str = "› ";

static ACTIVE: AtomicBool = AtomicBool::new(false);

#[derive(Default)]
pub struct Input {
    text: String,
    /// In characters, not bytes.
    cursor: usize,
}

impl Input {
    fn byte_index(&self) -> usize {
        self.text
            .char_indices()
            .nth(self.cursor)
            .map(|(i, _)| i)
            .unwrap_or(self.text.len())
    }

    fn len(&self) -> usize {
        self.text.chars().count()
    }

    pub fn insert(&mut self, c: char) {
        let i = self.byte_index();
        self.text.insert(i, c);
        self.cursor += 1;
    }

    fn backspace(&mut self) {
        if self.cursor > 0 {
            self.cursor -= 1;
            let i = self.byte_index();
            self.text.remove(i);
        }
    }

    fn delete(&mut self) {
        if self.cursor < self.len() {
            let i = self.byte_index();
            self.text.remove(i);
        }
    }

    fn set(&mut self, text: &str) {
        self.text = text.to_string();
        self.cursor = self.len();
    }

    fn take(&mut self) -> String {
        self.cursor = 0;
        std::mem::take(&mut self.text)
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    fn before_cursor(&self) -> &str {
        &self.text[..self.byte_index()]
    }
}

#[derive(Debug, PartialEq)]
pub enum Action {
    None,
    Run(String),
    Exit,
}

#[derive(Default)]
pub struct State {
    pub input: Input,
    selected: usize,
    history: Vec<String>,
    history_pos: Option<usize>,
    exit_armed_at: Option<Instant>,
}

impl State {
    /// The commands matching what's typed: all of them for `/`, none once the name is followed by a space.
    pub fn matches(&self) -> Vec<(&'static str, &'static str)> {
        let typed = self.input.text().to_ascii_lowercase();
        if !typed.starts_with('/') || typed.contains(char::is_whitespace) {
            return Vec::new();
        }
        COMMANDS
            .iter()
            .copied()
            .filter(|(name, _)| name.starts_with(&typed))
            .collect()
    }

    fn selected(&self, count: usize) -> usize {
        self.selected.min(count.saturating_sub(1))
    }

    pub fn exit_armed(&self) -> bool {
        self.exit_armed_at
            .is_some_and(|t| t.elapsed() < EXIT_WINDOW)
    }

    fn edited(&mut self) {
        self.selected = 0;
        self.history_pos = None;
    }

    pub fn paste(&mut self, text: &str) {
        for c in text.chars() {
            self.input
                .insert(if c == '\n' || c == '\r' { ' ' } else { c });
        }
        self.edited();
    }

    fn history_back(&mut self) {
        if self.history.is_empty() {
            return;
        }
        let pos = match self.history_pos {
            None => self.history.len() - 1,
            Some(p) => p.saturating_sub(1),
        };
        self.history_pos = Some(pos);
        self.input.set(&self.history[pos]);
    }

    fn history_forward(&mut self) {
        let Some(p) = self.history_pos else { return };
        if p + 1 < self.history.len() {
            self.history_pos = Some(p + 1);
            self.input.set(&self.history[p + 1]);
        } else {
            self.history_pos = None;
            self.input.take();
        }
    }

    pub fn on_key(&mut self, key: KeyEvent) -> Action {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let is_ctrl_c = ctrl && key.code == KeyCode::Char('c');
        if !is_ctrl_c {
            self.exit_armed_at = None;
        }
        let list = self.matches();
        match key.code {
            KeyCode::Char('c') if ctrl => {
                if !self.input.text().is_empty() {
                    self.input.take();
                    self.edited();
                } else if self.exit_armed() {
                    return Action::Exit;
                } else {
                    self.exit_armed_at = Some(Instant::now());
                }
            }
            KeyCode::Char('d') if ctrl && self.input.text().is_empty() => return Action::Exit,
            KeyCode::Char('a') if ctrl => self.input.cursor = 0,
            KeyCode::Char('e') if ctrl => self.input.cursor = self.input.len(),
            KeyCode::Char('u') if ctrl => {
                self.input.take();
                self.edited();
            }
            KeyCode::Char(c) if !ctrl => {
                self.input.insert(c);
                self.edited();
            }
            KeyCode::Backspace => {
                self.input.backspace();
                self.edited();
            }
            KeyCode::Delete => {
                self.input.delete();
                self.edited();
            }
            KeyCode::Left => self.input.cursor = self.input.cursor.saturating_sub(1),
            KeyCode::Right => self.input.cursor = (self.input.cursor + 1).min(self.input.len()),
            KeyCode::Home => self.input.cursor = 0,
            KeyCode::End => self.input.cursor = self.input.len(),
            KeyCode::Esc => {
                self.input.take();
                self.edited();
            }
            // The arrows pick from the list, except while walking the history: a line
            // brought back from it can be a bare command, which opens the list too.
            KeyCode::Up if !list.is_empty() && self.history_pos.is_none() => {
                self.selected = (self.selected(list.len()) + list.len() - 1) % list.len()
            }
            KeyCode::Down if !list.is_empty() && self.history_pos.is_none() => {
                self.selected = (self.selected(list.len()) + 1) % list.len()
            }
            KeyCode::Up => self.history_back(),
            KeyCode::Down => self.history_forward(),
            KeyCode::Tab if !list.is_empty() => {
                let (name, _) = list[self.selected(list.len())];
                self.input.set(&format!("{name} "));
                self.edited();
            }
            KeyCode::Enter => {
                // While the list is open, Enter runs the command picked in it.
                let line = match list.get(self.selected(list.len())) {
                    Some((name, _)) => (*name).to_string(),
                    None => self.input.text().trim().to_string(),
                };
                self.input.take();
                self.edited();
                if line.is_empty() {
                    return Action::None;
                }
                if self.history.last() != Some(&line) {
                    self.history.push(line.clone());
                }
                return Action::Run(line);
            }
            _ => {}
        }
        Action::None
    }
}

fn width(text: &str) -> usize {
    Span::raw(text).width()
}

/// The part of the input that fits in `room` columns while keeping the cursor in view,
/// and the cursor's column within it.
fn visible(input: &Input, room: usize) -> (&str, usize) {
    let text = input.text();
    let before = input.before_cursor();
    if width(before) < room {
        return (text, width(before));
    }
    let mut start = 0;
    for (i, _) in before.char_indices() {
        if width(&before[i..]) < room {
            start = i;
            break;
        }
    }
    (&text[start..], width(&before[start..]))
}

struct Styles {
    accent: Style,
    dim: Style,
    warn: Style,
}

impl Styles {
    fn new(color: bool) -> Styles {
        if color {
            Styles {
                accent: Style::default().fg(ACCENT),
                dim: Style::default().fg(Color::DarkGray),
                warn: Style::default().fg(Color::Yellow),
            }
        } else {
            Styles {
                accent: Style::default(),
                dim: Style::default(),
                warn: Style::default(),
            }
        }
    }
}

pub fn render(frame: &mut Frame, state: &State, ctx: &Ctx, color: bool) {
    let s = Styles::new(color);
    let [input_area, below] =
        Layout::vertical([Constraint::Length(3), Constraint::Min(0)]).areas(frame.area());
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(s.accent);
    let inner = block.inner(input_area);
    let room = (inner.width as usize).saturating_sub(width(PROMPT));
    let (shown, cursor) = visible(&state.input, room);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(PROMPT, s.accent),
            Span::raw(shown),
        ]))
        .block(block),
        input_area,
    );
    frame.set_cursor_position((inner.x + (width(PROMPT) + cursor) as u16, inner.y));

    let list = state.matches();
    if list.is_empty() {
        let hint = if state.exit_armed() {
            Span::styled(ctx.msgs.get("shell.exit_again"), s.warn)
        } else {
            Span::styled(ctx.msgs.get("shell.hint"), s.dim)
        };
        frame.render_widget(
            Paragraph::new(Line::from(vec![Span::raw("  "), hint])),
            below,
        );
        return;
    }
    let selected = state.selected(list.len());
    let first = selected.saturating_sub(LIST_ROWS - 1);
    let lines: Vec<Line> = list
        .iter()
        .enumerate()
        .skip(first)
        .take(LIST_ROWS)
        .map(|(i, (name, key))| {
            let (mark, style) = if i == selected {
                ("› ", s.accent.add_modifier(Modifier::BOLD))
            } else {
                ("  ", Style::default())
            };
            Line::from(vec![
                Span::styled(format!("{mark}{name:<11}"), style),
                Span::styled(ctx.msgs.get(key).to_string(), s.dim),
            ])
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), below);
}

type Term = Terminal<CrosstermBackend<Stdout>>;

/// The rows the area under the output needs: the box, then the open list or one hint line.
pub fn area_height(state: &State) -> u16 {
    let below = state.matches().len().clamp(1, LIST_ROWS);
    BOX_HEIGHT + below as u16
}

fn open_terminal(height: u16) -> io::Result<Term> {
    Terminal::with_options(
        CrosstermBackend::new(io::stdout()),
        TerminalOptions {
            viewport: Viewport::Inline(height),
        },
    )
}

/// Gives the area under the output the height it needs. ratatui can't resize an inline
/// viewport, so the old one is cleared and a new one opens where it started.
fn fit(term: &mut Term, height: &mut u16, needed: u16) -> io::Result<()> {
    if *height != needed {
        term.clear()?;
        *term = open_terminal(needed)?;
        *height = needed;
    }
    Ok(())
}

/// Prints lines into the scrollback above the input box.
fn print_above(term: &mut Term, lines: Vec<Line<'static>>) -> io::Result<()> {
    if lines.is_empty() {
        return Ok(());
    }
    let cols = term.size()?.width.max(1);
    let paragraph = Paragraph::new(lines).wrap(Wrap { trim: false });
    let height = paragraph.line_count(cols).clamp(1, u16::MAX as usize) as u16;
    term.insert_before(height, |buf| paragraph.render(buf.area, buf))
}

fn welcome(term: &mut Term, ctx: &Ctx, color: bool) -> io::Result<()> {
    let s = Styles::new(color);
    let title = Line::from(vec![
        Span::styled("XSpace", s.accent.add_modifier(Modifier::BOLD)),
        Span::styled(format!(" {VERSION}"), s.dim),
    ]);
    let lines = vec![
        title,
        Line::raw(ctx.msgs.get("app.tagline").to_string()),
        Line::styled(ctx.msgs.get("shell.welcome").to_string(), s.dim),
    ];
    let cols = term.size()?.width;
    let box_width = (lines.iter().map(Line::width).max().unwrap_or(0) as u16 + 4).min(cols);
    let height = lines.len() as u16 + 2;
    term.insert_before(height + 1, |buf| {
        let area = Rect {
            width: box_width,
            height,
            ..buf.area
        };
        Paragraph::new(lines)
            .block(
                Block::bordered()
                    .border_type(BorderType::Rounded)
                    .border_style(s.accent),
            )
            .render(area, buf);
    })
}

fn echo(line: &str, color: bool) -> Line<'static> {
    let s = Styles::new(color);
    Line::from(vec![
        Span::styled(PROMPT, s.accent),
        Span::styled(line.to_string(), s.dim),
    ])
}

/// Puts the terminal back as it was. Safe to call more than once, and from the panic hook.
pub fn restore() {
    if ACTIVE.swap(false, Ordering::SeqCst) {
        let _ = execute!(io::stdout(), DisableBracketedPaste, Show);
        let _ = disable_raw_mode();
    }
}

pub fn run(ctx: &mut Ctx) -> io::Result<()> {
    let color = output::color_enabled(true);
    enable_raw_mode()?;
    ACTIVE.store(true, Ordering::SeqCst);
    let _ = execute!(io::stdout(), EnableBracketedPaste);
    let result = run_loop(ctx, color);
    restore();
    result
}

fn run_loop(ctx: &mut Ctx, color: bool) -> io::Result<()> {
    let mut state = State::default();
    let mut height = area_height(&state);
    let mut term = open_terminal(height)?;
    welcome(&mut term, ctx, color)?;
    let mut armed = false;
    loop {
        fit(&mut term, &mut height, area_height(&state))?;
        term.draw(|frame| render(frame, &state, ctx, color))?;
        // Wake up now and then only to let the "press Ctrl+C again" hint expire.
        while !event::poll(Duration::from_millis(250))? {
            if armed && !state.exit_armed() {
                break;
            }
        }
        armed = state.exit_armed();
        if !event::poll(Duration::ZERO)? {
            continue;
        }
        match event::read()? {
            Event::Key(key) if key.kind == KeyEventKind::Press => match state.on_key(key) {
                Action::None => {}
                Action::Exit => break,
                Action::Run(line) => {
                    // Close the list first, so the output lands right above the box.
                    fit(&mut term, &mut height, area_height(&state))?;
                    let mut lines = vec![echo(&line, color)];
                    match commands::run_line(ctx, &line) {
                        Outcome::Exit => {
                            print_above(&mut term, lines)?;
                            break;
                        }
                        Outcome::Show(output) => {
                            lines.extend(output.iter().map(|l| l.to_line(color)));
                            lines.push(Line::raw(""));
                            print_above(&mut term, lines)?;
                        }
                    }
                }
            },
            Event::Paste(text) => state.paste(&text),
            Event::Resize(..) => term.autoresize()?,
            _ => {}
        }
        armed = state.exit_armed();
    }
    // Clear the input box; the shell's prompt comes back right under the output.
    term.clear()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn ctrl(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
    }

    fn typed(text: &str) -> State {
        let mut s = State::default();
        for c in text.chars() {
            s.on_key(key(KeyCode::Char(c)));
        }
        s
    }

    fn names(s: &State) -> Vec<&'static str> {
        s.matches().iter().map(|(n, _)| *n).collect()
    }

    #[test]
    fn slash_lists_every_command_and_typing_narrows_it() {
        assert_eq!(names(&typed("/")).len(), COMMANDS.len());
        assert_eq!(names(&typed("/d")), ["/doctor"]);
        assert_eq!(names(&typed("/D")), ["/doctor"]);
        assert!(names(&typed("/settings language")).is_empty());
        assert!(names(&typed("doctor")).is_empty());
    }

    #[test]
    fn enter_runs_the_command_picked_in_the_list() {
        let mut s = typed("/");
        s.on_key(key(KeyCode::Down));
        s.on_key(key(KeyCode::Down));
        assert_eq!(s.on_key(key(KeyCode::Enter)), Action::Run("/doctor".into()));
        assert_eq!(s.input.text(), "");
        let mut s = typed("/settings language id");
        assert_eq!(
            s.on_key(key(KeyCode::Enter)),
            Action::Run("/settings language id".into())
        );
    }

    #[test]
    fn tab_completes_and_up_wraps_around() {
        let mut s = typed("/he");
        s.on_key(key(KeyCode::Tab));
        assert_eq!(s.input.text(), "/help ");
        let mut s = typed("/");
        s.on_key(key(KeyCode::Up));
        assert_eq!(s.on_key(key(KeyCode::Enter)), Action::Run("/exit".into()));
    }

    #[test]
    fn up_and_down_walk_the_history() {
        let mut s = typed("/about");
        s.on_key(key(KeyCode::Enter));
        for c in "/settings language en".chars() {
            s.on_key(key(KeyCode::Char(c)));
        }
        s.on_key(key(KeyCode::Enter));
        s.on_key(key(KeyCode::Up));
        assert_eq!(s.input.text(), "/settings language en");
        s.on_key(key(KeyCode::Up));
        assert_eq!(s.input.text(), "/about");
        s.on_key(key(KeyCode::Down));
        s.on_key(key(KeyCode::Down));
        assert_eq!(s.input.text(), "");
    }

    #[test]
    fn ctrl_c_clears_first_and_exits_on_the_second_press() {
        let mut s = typed("/abo");
        assert_eq!(s.on_key(ctrl('c')), Action::None);
        assert_eq!(s.input.text(), "");
        assert_eq!(s.on_key(ctrl('c')), Action::None);
        assert!(s.exit_armed());
        assert_eq!(s.on_key(ctrl('c')), Action::Exit);
        let mut s = State::default();
        s.on_key(ctrl('c'));
        s.on_key(key(KeyCode::Char('x')));
        assert!(!s.exit_armed(), "typing disarms the exit");
    }

    #[test]
    fn editing_handles_wide_characters() {
        let mut s = typed("héllo");
        s.on_key(key(KeyCode::Left));
        s.on_key(key(KeyCode::Backspace));
        assert_eq!(s.input.text(), "hélo");
        s.paste("a\nb");
        assert_eq!(s.input.text(), "héla bo");
    }

    #[test]
    fn long_input_keeps_the_cursor_in_view() {
        let s = typed("/settings language indonesian-but-much-longer-than-the-box");
        let (shown, col) = visible(&s.input, 20);
        assert!(width(shown) >= col && col < 20);
        assert!(s.input.text().ends_with(shown));
    }

    #[test]
    fn the_area_is_only_as_tall_as_what_it_shows() {
        assert_eq!(area_height(&State::default()), BOX_HEIGHT + 1);
        assert_eq!(
            area_height(&typed("/")),
            BOX_HEIGHT + COMMANDS.len().min(LIST_ROWS) as u16
        );
        assert_eq!(area_height(&typed("/do")), BOX_HEIGHT + 1);
        assert_eq!(area_height(&typed("/settings language")), BOX_HEIGHT + 1);
        let mut s = typed("/");
        s.on_key(key(KeyCode::Enter));
        assert_eq!(
            area_height(&s),
            BOX_HEIGHT + 1,
            "running a command closes the list"
        );
    }

    fn screen(state: &State, ctx: &Ctx) -> String {
        let mut term = Terminal::new(TestBackend::new(70, area_height(state))).unwrap();
        term.draw(|f| render(f, state, ctx, false)).unwrap();
        term.backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect()
    }

    #[test]
    fn the_box_shows_the_hint_and_the_list() {
        let ctx = Ctx::new(None, Some("en_US".into()), None);
        let idle = screen(&State::default(), &ctx);
        assert!(idle.contains("Ctrl+C to exit"), "{idle}");
        let listing = screen(&typed("/do"), &ctx);
        assert!(listing.contains("/doctor"), "{listing}");
        assert!(
            listing.contains("Check that XSpace can run here"),
            "{listing}"
        );
        let all = screen(&typed("/"), &ctx);
        for (name, _) in COMMANDS {
            assert!(all.contains(name), "{name} missing: {all}");
        }
        let ctx = Ctx::new(None, Some("id_ID".into()), None);
        assert!(screen(&State::default(), &ctx).contains("untuk keluar"));
    }
}
