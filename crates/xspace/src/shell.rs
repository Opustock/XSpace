// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! The interactive shell: a full-screen workspace on the alternate screen.
//! `/` still opens the command line. Terminal state is restored on exit,
//! panic, and Unix signals.

use std::{
    io::{self, Stdout},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use ratatui::{
    Frame, Terminal,
    backend::CrosstermBackend,
    crossterm::{
        cursor::{Hide, Show},
        event::{
            self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyEvent,
            KeyEventKind, KeyModifiers,
        },
        execute,
        terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
    },
    layout::{Constraint, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Clear, Paragraph},
};

use crate::{
    commands::COMMANDS,
    context::Ctx,
    output,
    ui::{self, Input, Styles},
    workspace::{EventOut, Workspace},
};

/// How long a first Ctrl+C on an empty line waits for the second.
const EXIT_WINDOW: Duration = Duration::from_secs(2);
const PROMPT: &str = "› ";
const LIST_ROWS: usize = 8;

static ACTIVE: AtomicBool = AtomicBool::new(false);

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
    exit_armed_at: Option<std::time::Instant>,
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
        // Ctrl+Alt is AltGr on Windows, which types characters rather than shortcuts.
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL)
            && !key.modifiers.contains(KeyModifiers::ALT);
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
                    self.exit_armed_at = Some(std::time::Instant::now());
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
                if self.input.text().is_empty() {
                    return Action::Run(String::new());
                }
                self.input.take();
                self.edited();
            }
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
                let line = match list.get(self.selected(list.len())) {
                    Some((name, _)) => (*name).to_string(),
                    None => self.input.text().trim_start().to_string(),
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

/// Draw the command overlay used by the full-screen workspace.
pub fn render_command(frame: &mut Frame, area: Rect, state: &State, ctx: &Ctx, s: &Styles) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    frame.render_widget(Clear, area);
    let [input_area, below] =
        Layout::vertical([Constraint::Length(3.min(area.height)), Constraint::Min(0)]).areas(area);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(s.accent);
    let inner = block.inner(input_area);
    let room = (inner.width as usize).saturating_sub(ui::width(PROMPT));
    let input = state.input.displayed();
    let (shown, cursor) = input.visible(room);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(PROMPT, s.accent),
            Span::raw(shown),
        ]))
        .block(block),
        input_area,
    );
    if inner.width > 0 && inner.height > 0 {
        frame.set_cursor_position((inner.x + (ui::width(PROMPT) + cursor) as u16, inner.y));
    }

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

/// Kept for tests that still draw the command box on its own.
#[cfg_attr(not(test), allow(dead_code))]
pub fn render(frame: &mut Frame, state: &State, ctx: &Ctx, color: bool) {
    render_command(frame, frame.area(), state, ctx, &Styles::new(color));
}

type Term = Terminal<CrosstermBackend<Stdout>>;

/// Puts the terminal back as it was. Safe to call more than once, and from the panic hook.
pub fn restore() {
    if ACTIVE.swap(false, Ordering::SeqCst) {
        let _ = execute!(
            io::stdout(),
            DisableBracketedPaste,
            LeaveAlternateScreen,
            Show
        );
        let _ = disable_raw_mode();
    }
}

struct Guard;

impl Drop for Guard {
    fn drop(&mut self) {
        restore();
    }
}

/// Latch the first signal so checking it at a write boundary cannot consume
/// the event the shell needs to exit. Further signals must not cut off cleanup.
#[derive(Default)]
pub struct Shutdown {
    requested: std::cell::Cell<bool>,
    #[cfg(unix)]
    signals: std::cell::RefCell<Option<signal_hook::iterator::Signals>>,
}

impl Shutdown {
    #[cfg(unix)]
    fn listen(&self, signals: &[libc::c_int]) -> io::Result<()> {
        *self.signals.borrow_mut() = Some(signal_hook::iterator::Signals::new(signals)?);
        Ok(())
    }

    fn signalled(&self) -> bool {
        #[cfg(unix)]
        return self
            .signals
            .borrow_mut()
            .as_mut()
            .is_some_and(|s| s.pending().next().is_some());
        #[cfg(not(unix))]
        false
    }

    pub fn requested(&self) -> bool {
        if !self.requested.get() && self.signalled() {
            self.requested.set(true);
        }
        self.requested.get()
    }

    #[cfg(test)]
    pub fn request(&self) {
        self.requested.set(true);
    }
}

pub fn run(ctx: &mut Ctx) -> io::Result<()> {
    #[cfg(unix)]
    ctx.shutdown
        .listen(&[libc::SIGTERM, libc::SIGHUP, libc::SIGINT])?;

    let color = output::color_enabled(true);
    // Restore the terminal before waiting for writers and transfers to stop.
    let mut workspace = Workspace::new(ctx);
    enable_raw_mode()?;
    ACTIVE.store(true, Ordering::SeqCst);
    let _guard = Guard;
    execute!(
        io::stdout(),
        EnterAlternateScreen,
        EnableBracketedPaste,
        Hide
    )?;
    let mut term: Term = Terminal::new(CrosstermBackend::new(io::stdout()))?;
    loop {
        check_shutdown(ctx)?;
        let size = term.size()?;
        workspace.tick_anim(Rect::new(0, 0, size.width, size.height));
        term.draw(|frame| workspace.render(frame, ctx, color))?;

        let ready = wait_for_input(ctx, &workspace, event::poll)?;
        workspace.poll_background(ctx);
        if !ready {
            continue;
        }
        let event = event::read()?;
        check_shutdown(ctx)?;
        match event {
            Event::Key(key) if key.kind == KeyEventKind::Press => {
                if workspace.on_key(ctx, key) == EventOut::Exit {
                    break;
                }
            }
            Event::Paste(text) => workspace.on_paste(ctx, &text),
            Event::Resize(_, _) => {}
            _ => {}
        }
    }
    term.clear()?;
    Ok(())
}

fn check_shutdown(ctx: &Ctx) -> io::Result<()> {
    if ctx.shutdown.requested() {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            ctx.msgs.get("shell.interrupted").to_owned(),
        ));
    }
    Ok(())
}

fn wait_for_input(
    ctx: &Ctx,
    workspace: &Workspace,
    mut poll: impl FnMut(Duration) -> io::Result<bool>,
) -> io::Result<bool> {
    let animated = workspace.animating();
    let wait = Duration::from_millis(if animated { 80 } else { 250 });
    check_shutdown(ctx)?;
    loop {
        let ready = poll(wait);
        // Do not apply a finished background job or a queued confirmation
        // after a signal. All I/O and cleanup run on the normal return path.
        check_shutdown(ctx)?;
        let ready = ready?;
        if ready || animated || workspace.busy() {
            return Ok(ready);
        }
    }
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
        assert_eq!(names(&typed("/p")), ["/photo"]);
        assert_eq!(names(&typed("/d")), ["/doctor"]);
        assert_eq!(names(&typed("/D")), ["/doctor"]);
        assert!(names(&typed("/settings language")).is_empty());
        assert!(names(&typed("doctor")).is_empty());
    }

    #[test]
    fn enter_runs_the_command_picked_in_the_list() {
        let mut s = typed("/");
        for _ in COMMANDS.iter().take_while(|(name, _)| *name != "/doctor") {
            s.on_key(key(KeyCode::Down));
        }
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
    fn altgr_types_into_the_box_instead_of_clearing_it() {
        let mut s = typed("/upload C:");
        let altgr = KeyModifiers::CONTROL | KeyModifiers::ALT;
        s.on_key(KeyEvent::new(KeyCode::Char('\\'), altgr));
        s.on_key(KeyEvent::new(KeyCode::Char('c'), altgr));
        assert_eq!(s.input.text(), "/upload C:\\c");
        assert!(!s.exit_armed());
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
        let (shown, col) = s.input.visible(20);
        assert!(ui::width(shown) >= col && col < 20);
        assert!(s.input.text().ends_with(shown));
    }

    fn screen(state: &State, ctx: &Ctx) -> String {
        let mut term = Terminal::new(TestBackend::new(70, 12)).unwrap();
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
        assert!(
            idle.contains("Ctrl+C to exit") || idle.contains("/ for commands"),
            "{idle}"
        );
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

    #[test]
    fn a_pending_shutdown_never_waits_for_another_key() {
        let ctx = Ctx::new(None, Some("id_ID".into()), None);
        let ws = Workspace::new(&ctx);
        ctx.shutdown.request();
        let error = wait_for_input(&ctx, &ws, |_| panic!("polled after shutdown")).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        assert_eq!(error.to_string(), ctx.msgs.get("shell.interrupted"));
    }

    #[cfg(unix)]
    #[test]
    fn a_signal_during_an_idle_poll_takes_priority_over_a_queued_key() {
        use signal_hook::low_level::raise;
        for ready in [false, true] {
            let mut ctx = Ctx::new(None, Some("en_US".into()), None);
            ctx.shutdown.listen(&[libc::SIGUSR1]).unwrap();
            let mut ws = Workspace::new(&ctx);
            ws.on_key(&mut ctx, key(KeyCode::Char('?')));
            assert!(!ws.animating() && !ws.busy());
            let mut polls = 0;
            let result = wait_for_input(&ctx, &ws, |_| {
                polls += 1;
                assert_eq!(polls, 1);
                raise(libc::SIGUSR1)?;
                Ok(ready)
            });
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
            assert!(ctx.shutdown.requested());
            assert!(!ctx.shutdown.signalled());
            raise(libc::SIGUSR1).unwrap();
            assert!(ctx.shutdown.signalled());
        }
    }

    #[test]
    fn restore_is_safe_when_the_shell_never_started() {
        restore();
        restore();
    }
}
