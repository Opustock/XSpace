// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! What commands say, written once and shown either in the shell or on stdout.

use std::io::Write;

use ratatui::{
    crossterm::style::{self as ct, Stylize},
    style::{Color, Modifier, Style},
    text::{Line, Span},
};

/// XSpace's accent, the violet of its other tools.
pub const ACCENT: Color = Color::Rgb(167, 139, 250);
const ACCENT_CT: ct::Color = ct::Color::Rgb {
    r: 167,
    g: 139,
    b: 250,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Title,
    Plain,
    Ok,
    Warn,
    Fail,
    Dim,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OutLine {
    pub tone: Tone,
    pub text: String,
}

pub type Output = Vec<OutLine>;

/// Keep control characters and Unicode direction marks out of the terminal.
/// Only escape the displayed text, never the path passed to the filesystem.
pub fn escaped(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    for ch in text.chars() {
        // On Unix a backslash can be part of a name, so distinguish a
        // literal escape sequence from the character it represents.
        if ch.is_control()
            || (cfg!(unix) && ch == '\\')
            || matches!(ch, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        {
            result.extend(ch.escape_default());
        } else {
            result.push(ch);
        }
    }
    result
}

pub fn out(tone: Tone, text: impl Into<String>) -> OutLine {
    OutLine {
        tone,
        text: text.into(),
    }
}

impl OutLine {
    fn mark(&self) -> &'static str {
        match self.tone {
            Tone::Ok => "✓ ",
            Tone::Warn => "! ",
            Tone::Fail => "✗ ",
            _ => "",
        }
    }

    /// The line without color, as it goes to a file or a pipe.
    pub fn plain(&self) -> String {
        format!("{}{}", self.mark(), self.text)
    }

    /// The line for the shell. Only the mark of a check is colored, so its text stays easy to read.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn to_line(&self, color: bool) -> Line<'static> {
        let style = match (color, self.tone) {
            (false, _) | (true, Tone::Plain) => Style::default(),
            (true, Tone::Title) => Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
            (true, Tone::Ok) => Style::default().fg(Color::Green),
            (true, Tone::Warn) => Style::default().fg(Color::Yellow),
            (true, Tone::Fail) => Style::default().fg(Color::Red),
            (true, Tone::Dim) => Style::default().fg(Color::DarkGray),
        };
        match self.tone {
            Tone::Ok | Tone::Warn | Tone::Fail => Line::from(vec![
                Span::styled(self.mark(), style),
                Span::raw(self.text.clone()),
            ]),
            _ => Line::from(Span::styled(self.text.clone(), style)),
        }
    }

    fn to_ansi(&self) -> String {
        match self.tone {
            Tone::Title => self.text.as_str().with(ACCENT_CT).bold().to_string(),
            Tone::Plain => self.text.clone(),
            Tone::Ok => format!("{}{}", self.mark().green(), self.text),
            Tone::Warn => format!("{}{}", self.mark().yellow(), self.text),
            Tone::Fail => format!("{}{}", self.mark().red(), self.text),
            Tone::Dim => self.text.as_str().dark_grey().to_string(),
        }
    }
}

/// Color only on a terminal, and never when NO_COLOR is set (https://no-color.org).
pub fn color_enabled(is_terminal: bool) -> bool {
    is_terminal && std::env::var_os("NO_COLOR").is_none_or(|v| v.is_empty())
}

pub fn print(output: &Output, color: bool) {
    let _ = try_print(output, color);
}

pub fn try_print(output: &Output, color: bool) -> std::io::Result<()> {
    let mut text = String::new();
    for line in output {
        text.push_str(&if color { line.to_ansi() } else { line.plain() });
        text.push('\n');
    }
    let mut stdout = std::io::stdout().lock();
    stdout.write_all(text.as_bytes())?;
    stdout.flush()
}
