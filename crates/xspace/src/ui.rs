// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! The pieces the shell's dialogs are built from: a box with a title and its
//! keys written under it, a list of choices, a grid of checkboxes, and a text
//! field that suggests paths. Their state and keys are plain code, tested
//! without a terminal.

use std::{
    fs,
    path::{MAIN_SEPARATOR, Path, PathBuf, is_separator},
};

use ratatui::{
    Frame,
    crossterm::event::{KeyCode, KeyEvent, KeyModifiers},
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Padding, Paragraph},
};
use xspace_core::paths;

use crate::output::{ACCENT, Output, escaped};

pub const OK: Color = Color::Rgb(74, 222, 128);

#[derive(Clone, Copy)]
pub struct Styles {
    pub accent: Style,
    pub dim: Style,
    pub disabled: Style,
    pub warn: Style,
    pub fail: Style,
    pub ok: Style,
}

impl Styles {
    pub fn new(color: bool) -> Styles {
        if color {
            Styles {
                accent: Style::default().fg(ACCENT),
                // Terminal palettes can make bright black nearly invisible on dark backgrounds.
                dim: Style::default().fg(Color::Reset),
                disabled: Style::default().fg(Color::DarkGray),
                warn: Style::default().fg(Color::Yellow),
                fail: Style::default().fg(Color::Red),
                ok: Style::default().fg(OK),
            }
        } else {
            Styles {
                accent: Style::default(),
                dim: Style::default(),
                disabled: Style::default(),
                warn: Style::default(),
                fail: Style::default(),
                ok: Style::default(),
            }
        }
    }

    /// The line the cursor is on.
    pub fn selected(&self) -> Style {
        self.accent.add_modifier(Modifier::BOLD)
    }
}

/// How many columns text takes on screen.
pub fn width(text: &str) -> usize {
    Span::raw(text).width()
}

/// Text cut from the left to fit `max` columns, with "…" in front when cut, so
/// the end of a path stays in view.
pub fn fit_left(text: &str, max: usize) -> String {
    if width(text) <= max {
        return text.to_string();
    }
    if max == 0 {
        return String::new();
    }
    let mut start = 0;
    for (i, _) in text.char_indices() {
        if width(&text[i..]) < max {
            start = i;
            break;
        }
    }
    format!("…{}", &text[start..])
}

/// `left`, then `right` ending at column `cols`, or one space after `left` when
/// the line is too narrow.
pub fn spread(left: &str, right: &str, cols: usize) -> String {
    let gap = cols.saturating_sub(width(left) + width(right)).max(1);
    format!("{left}{}{right}", " ".repeat(gap))
}

/// The character a key types, if it types one. Windows reports AltGr, which
/// types `@`, `\\`, `{` and `€` on many layouts, as Ctrl+Alt, so that counts as
/// typing too.
pub fn typed_char(key: &KeyEvent) -> Option<char> {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    match key.code {
        KeyCode::Char(c) if !ctrl || alt => Some(c),
        _ => None,
    }
}

/// A shortcut with Ctrl alone, not the Ctrl+Alt of AltGr.
pub fn is_ctrl(key: &KeyEvent, c: char) -> bool {
    key.code == KeyCode::Char(c)
        && key.modifiers.contains(KeyModifiers::CONTROL)
        && !key.modifiers.contains(KeyModifiers::ALT)
}

/// One line of text being edited, with a cursor counted in characters.
#[derive(Default)]
pub struct Input {
    text: String,
    pub cursor: usize,
}

impl Input {
    fn byte_index(&self) -> usize {
        self.text
            .char_indices()
            .nth(self.cursor)
            .map(|(i, _)| i)
            .unwrap_or(self.text.len())
    }

    pub fn len(&self) -> usize {
        self.text.chars().count()
    }

    pub fn insert(&mut self, c: char) {
        let i = self.byte_index();
        self.text.insert(i, c);
        self.cursor += 1;
    }

    pub fn backspace(&mut self) {
        if self.cursor > 0 {
            self.cursor -= 1;
            let i = self.byte_index();
            self.text.remove(i);
        }
    }

    pub fn delete(&mut self) {
        if self.cursor < self.len() {
            let i = self.byte_index();
            self.text.remove(i);
        }
    }

    pub fn set(&mut self, text: &str) {
        self.text = text.to_string();
        self.cursor = self.len();
    }

    pub fn take(&mut self) -> String {
        self.cursor = 0;
        std::mem::take(&mut self.text)
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn before_cursor(&self) -> &str {
        &self.text[..self.byte_index()]
    }

    /// The editing keys every text field shares. False for a key it leaves alone.
    pub fn edit(&mut self, key: KeyEvent) -> bool {
        if is_ctrl(&key, 'a') {
            self.cursor = 0;
            return true;
        }
        if is_ctrl(&key, 'e') {
            self.cursor = self.len();
            return true;
        }
        if is_ctrl(&key, 'u') {
            self.take();
            return true;
        }
        if let Some(c) = typed_char(&key) {
            self.insert(c);
            return true;
        }
        match key.code {
            KeyCode::Backspace => self.backspace(),
            KeyCode::Delete => self.delete(),
            KeyCode::Left => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Right => self.cursor = (self.cursor + 1).min(self.len()),
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = self.len(),
            _ => return false,
        }
        true
    }

    /// Escape before fitting so the cursor accounts for the visible escapes.
    pub fn displayed(&self) -> Self {
        Self {
            text: escaped(self.text()),
            cursor: escaped(self.before_cursor()).chars().count(),
        }
    }

    /// The part that fits in `room` columns with the cursor in view, and the
    /// cursor's column within it.
    pub fn visible(&self, room: usize) -> (&str, usize) {
        let before = self.before_cursor();
        if width(before) < room {
            return (&self.text, width(before));
        }
        let mut start = 0;
        for (i, _) in before.char_indices() {
            if width(&before[i..]) < room {
                start = i;
                break;
            }
        }
        (&self.text[start..], width(&before[start..]))
    }
}

/// Explicit requests for details open a reader; background notices must not
/// take focus away from a running tool.
#[derive(Default)]
pub struct Step {
    pub print: Output,
    pub expand: bool,
    pub close: bool,
}

impl Step {
    pub fn stay() -> Step {
        Step::default()
    }

    pub fn close() -> Step {
        Step {
            close: true,
            ..Self::default()
        }
    }

    pub fn print(print: Output) -> Step {
        Step {
            print,
            ..Self::default()
        }
    }

    pub fn details(print: Output) -> Step {
        Step {
            print,
            expand: true,
            close: false,
        }
    }
}

/// A dialog as drawn: its title, its lines, the keys under it, and where the
/// text cursor goes when it holds a field (line and column in the box).
pub struct View {
    pub title: String,
    pub body: Vec<Line<'static>>,
    pub keys: String,
    pub cursor: Option<(u16, u16)>,
    /// The line to keep in sight when the body is taller than the screen.
    pub focus: Option<u16>,
    /// Leading lines that stay put when the body scrolls, such as a table's
    /// header.
    pub pinned: u16,
}

impl View {
    /// The rows it needs: the box's borders, its lines and the line of keys.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn height(&self) -> u16 {
        self.body.len() as u16 + 3
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn draw(self, frame: &mut Frame, s: &Styles) {
        self.draw_area(frame, frame.area(), s, true);
    }

    pub fn body_clipped(&self, area: Rect) -> bool {
        self.body.len() > usize::from(area.height.saturating_sub(2))
            || self
                .body
                .iter()
                .any(|line| line.width() > inner_width(area.width))
    }

    /// Draw the view in `area`. The box fills the pane so every tool shares
    /// the same full-screen frame; a body taller than the pane still scrolls.
    pub fn draw_area(self, frame: &mut Frame, area: Rect, s: &Styles, show_keys: bool) {
        self.draw_in(frame, area, s, show_keys, None);
    }

    /// Draws the box with `right` on the top border, such as the version, and
    /// cuts a long title to leave room for it.
    pub fn draw_framed(self, frame: &mut Frame, area: Rect, s: &Styles, right: &str) {
        self.draw_in(frame, area, s, false, Some(right));
    }

    fn draw_in(
        mut self,
        frame: &mut Frame,
        area: Rect,
        s: &Styles,
        show_keys: bool,
        right: Option<&str>,
    ) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        if let Some(right) = right {
            let room = usize::from(area.width).saturating_sub(width(right) + 10);
            self.title = fit_left(&self.title, room);
        }
        let keys_row = show_keys && area.height > 2;
        let box_height = if keys_row {
            area.height.saturating_sub(1)
        } else {
            area.height
        };
        let box_area = Rect {
            x: area.x,
            y: area.y,
            width: area.width,
            height: box_height,
        };
        // A body taller than the screen scrolls under its pinned lines, to keep
        // the focused line, or the field being typed in, near the middle.
        let rows = box_height.saturating_sub(2);
        let total = self.body.len() as u16;
        let pinned = self.pinned.min(rows).min(total);
        let room = rows.saturating_sub(pinned);
        let rest = total.saturating_sub(pinned);
        let offset = match self.focus.or(self.cursor.map(|(line, _)| line)) {
            Some(line) if rest > room && room > 0 => line
                .saturating_sub(pinned)
                .saturating_sub(room / 2)
                .min(rest - room),
            _ => 0,
        };
        let below = rest.saturating_sub(offset + room);
        let mut body = self.body;
        let skip = usize::from(pinned + offset);
        if skip < body.len() {
            body.drain(usize::from(pinned)..skip.min(body.len()));
        }
        body.truncate(usize::from(rows));
        let mut block = Block::bordered()
            .border_type(BorderType::Rounded)
            .border_style(s.accent)
            .padding(Padding::horizontal(1))
            .title(Line::from(vec![
                Span::styled("─ ", s.accent),
                Span::styled(self.title, s.selected()),
                Span::raw(" "),
            ]));
        if let Some(right) = right.filter(|r| !r.is_empty()) {
            let right = Line::from(vec![
                Span::styled(format!(" {right} "), s.dim),
                Span::styled("─", s.accent),
            ]);
            block = block.title_top(right.right_aligned());
        }
        if offset > 0 {
            block = block.title_top(Line::styled(format!(" ↑ {offset} "), s.dim).right_aligned());
        }
        if below > 0 {
            block = block.title_bottom(Line::styled(format!(" ↓ {below} "), s.dim).right_aligned());
        }
        frame.render_widget(Paragraph::new(body).block(block), box_area);
        if keys_row {
            let keys_area = Rect {
                x: area.x,
                y: area.y + box_height,
                height: 1,
                width: area.width,
            };
            frame.render_widget(
                Paragraph::new(Line::styled(format!("  {}", self.keys), s.dim)),
                keys_area,
            );
        }
        let shown = |line: u16| {
            if line < pinned {
                return Some(line);
            }
            let row = line.checked_sub(offset)?;
            (row >= pinned && row < rows).then_some(row)
        };
        if let Some((line, col)) = self.cursor
            && let Some(row) = shown(line)
        {
            let x = area.x.saturating_add(2).saturating_add(col);
            let y = area.y.saturating_add(1).saturating_add(row);
            if x < area.x.saturating_add(area.width) && y < area.y.saturating_add(box_height) {
                frame.set_cursor_position((x, y));
            }
        }
    }
}

/// A text progress bar that stays readable without color: `[████░░░░]`.
pub fn progress_bar(done: usize, total: usize, width: usize) -> String {
    let width = width.max(4);
    let filled = done
        .saturating_mul(width)
        .checked_div(total)
        .unwrap_or(0)
        .min(width);
    format!(
        "[{}{}]",
        "█".repeat(filled),
        "░".repeat(width.saturating_sub(filled))
    )
}

/// The columns inside a dialog box in a terminal this wide.
pub fn inner_width(cols: u16) -> usize {
    usize::from(cols.saturating_sub(4))
}

/// A digit runs the item immediately, just like Enter.
pub fn numbered_keys(m: &xspace_core::i18n::Messages, keys: &str, items: usize) -> String {
    let plain = m.get("keys.pick");
    match keys.strip_prefix(plain) {
        Some(rest) if (2..=9).contains(&items) => {
            let last = items.to_string();
            format!("{}{rest}", m.fmt("keys.pick_numbered", &[("last", &last)]))
        }
        _ => keys.to_owned(),
    }
}

pub struct Item {
    pub label: String,
    pub detail: String,
    pub enabled: bool,
}

impl Item {
    pub fn new(label: impl Into<String>) -> Item {
        Item {
            label: label.into(),
            detail: String::new(),
            enabled: true,
        }
    }

    pub fn detail(mut self, detail: impl Into<String>) -> Item {
        self.detail = detail.into();
        self
    }

    pub fn disabled(mut self) -> Item {
        self.enabled = false;
        self
    }
}

#[derive(Debug, PartialEq)]
pub enum Pick {
    None,
    Chose(usize),
    Back,
}

/// A list of choices: ↑↓ to move, Enter to choose, and, when numbered, a digit
/// to choose straight away. Esc goes back.
pub struct Menu {
    pub items: Vec<Item>,
    pub selected: usize,
    numbered: bool,
}

impl Menu {
    pub fn new(items: Vec<Item>, numbered: bool) -> Menu {
        Menu {
            items,
            selected: 0,
            numbered,
        }
    }

    pub fn on_key(&mut self, key: KeyEvent) -> Pick {
        let n = self.items.len();
        match key.code {
            KeyCode::Esc => return Pick::Back,
            _ if n == 0 => {}
            KeyCode::Up => self.selected = (self.selected + n - 1) % n,
            KeyCode::Down => self.selected = (self.selected + 1) % n,
            KeyCode::Char(c) if self.numbered && c.is_ascii_digit() => {
                let i = (c as usize).wrapping_sub('1' as usize);
                if i < n {
                    self.selected = i;
                    return self.choose();
                }
            }
            KeyCode::Enter => return self.choose(),
            _ => {}
        }
        Pick::None
    }

    fn choose(&self) -> Pick {
        if self.items[self.selected].enabled {
            Pick::Chose(self.selected)
        } else {
            Pick::None
        }
    }

    fn label(&self, i: usize) -> String {
        let mark = if i == self.selected { "› " } else { "  " };
        if self.numbered {
            format!("{mark}{}. {}", i + 1, self.items[i].label)
        } else {
            format!("{mark}{}", self.items[i].label)
        }
    }

    pub fn lines(&self, s: &Styles) -> Vec<Line<'static>> {
        let column = (0..self.items.len())
            .map(|i| width(&self.label(i)))
            .max()
            .unwrap_or(0)
            + 3;
        self.items
            .iter()
            .enumerate()
            .map(|(i, item)| {
                let label = self.label(i);
                let style = if !item.enabled {
                    s.disabled
                } else if i == self.selected {
                    s.selected()
                } else {
                    Style::default()
                };
                let mut spans = vec![Span::styled(label.clone(), style)];
                if !item.detail.is_empty() {
                    spans.push(Span::raw(" ".repeat(column - width(&label))));
                    spans.push(Span::styled(item.detail.clone(), s.dim));
                }
                Line::from(spans)
            })
            .collect()
    }
}

#[derive(Debug, PartialEq)]
pub enum GridKey {
    None,
    Next,
    Back,
}

/// Checkboxes for each row and column, such as each source and each agency,
/// with a "next" line under them. With one row it's a plain list of the
/// columns, one per line.
pub struct Grid {
    pub rows: Vec<String>,
    pub cols: Vec<String>,
    pub checked: Vec<Vec<bool>>,
    row: usize,
    col: usize,
}

impl Grid {
    pub fn new(rows: Vec<String>, cols: Vec<String>, checked: Vec<Vec<bool>>) -> Grid {
        Grid {
            rows,
            cols,
            checked,
            row: 0,
            col: 0,
        }
    }

    pub fn is_list(&self) -> bool {
        self.rows.len() == 1
    }

    /// The lines holding checkboxes; the "next" line comes after them.
    fn box_lines(&self) -> usize {
        if self.is_list() {
            self.cols.len()
        } else {
            self.rows.len()
        }
    }

    pub fn any(&self) -> bool {
        self.checked.iter().flatten().any(|c| *c)
    }

    fn toggle(&mut self) {
        let cell = if self.is_list() {
            &mut self.checked[0][self.row]
        } else {
            &mut self.checked[self.row][self.col]
        };
        *cell = !*cell;
    }

    pub fn on_key(&mut self, key: KeyEvent) -> GridKey {
        let n = self.box_lines();
        let on_boxes = self.row < n;
        match key.code {
            KeyCode::Esc => return GridKey::Back,
            KeyCode::Up => self.row = (self.row + n) % (n + 1),
            KeyCode::Down => self.row = (self.row + 1) % (n + 1),
            KeyCode::Left if on_boxes && !self.is_list() => self.col = self.col.saturating_sub(1),
            KeyCode::Right if on_boxes && !self.is_list() => {
                self.col = (self.col + 1).min(self.cols.len().saturating_sub(1))
            }
            KeyCode::Char(' ') | KeyCode::Enter if on_boxes => self.toggle(),
            KeyCode::Enter => return GridKey::Next,
            _ => {}
        }
        GridKey::None
    }

    /// The line of `lines` the cursor is on.
    pub fn focus(&self) -> usize {
        self.row + usize::from(self.header())
    }

    /// The lines of `lines` that name the columns: a matrix's header.
    pub fn header(&self) -> u16 {
        if self.is_list() { 0 } else { 1 }
    }

    pub fn lines(&self, s: &Styles, cols: usize, next: &str) -> Vec<Line<'static>> {
        let n = self.box_lines();
        let mark = |on: bool| if on { "› " } else { "  " };
        let check = |on: bool| if on { "[x]" } else { "[ ]" };
        let mut lines = Vec::new();
        if self.is_list() {
            for (j, name) in self.cols.iter().enumerate() {
                let here = self.row == j;
                let style = if here { s.selected() } else { Style::default() };
                lines.push(Line::styled(
                    format!("{}{} {name}", mark(here), check(self.checked[0][j])),
                    style,
                ));
            }
        } else {
            let col_widths: Vec<usize> = self.cols.iter().map(|c| width(c) + 2).collect();
            let label_room = cols
                .saturating_sub(2 + col_widths.iter().sum::<usize>())
                .max(8);
            let label_width = self
                .rows
                .iter()
                .map(|r| width(r))
                .max()
                .unwrap_or(0)
                .min(label_room);
            let mut header = " ".repeat(label_width + 2);
            for (name, w) in self.cols.iter().zip(&col_widths) {
                header.push_str(&format!("{name:<w$}"));
            }
            lines.push(Line::styled(header, s.dim));
            for (i, label) in self.rows.iter().enumerate() {
                let here = self.row == i;
                let label = fit_left(label, label_width);
                let pad = " ".repeat(label_width - width(&label));
                let label_style = if here { s.selected() } else { Style::default() };
                let mut spans = vec![Span::styled(
                    format!("{}{label}{pad}", mark(here)),
                    label_style,
                )];
                for (j, w) in col_widths.iter().enumerate() {
                    let cell = check(self.checked[i][j]);
                    // The box sits under the middle of its agency's name.
                    let before = (w - 2).saturating_sub(3) / 2;
                    let after = w - before - 3;
                    let style = if here && self.col == j {
                        s.selected()
                    } else {
                        Style::default()
                    };
                    spans.push(Span::raw(" ".repeat(before)));
                    spans.push(Span::styled(cell, style));
                    spans.push(Span::raw(" ".repeat(after)));
                }
                lines.push(Line::from(spans));
            }
        }
        let here = self.row == n;
        let style = if here { s.selected() } else { Style::default() };
        lines.push(Line::styled(format!("{}{next}", mark(here)), style));
        lines
    }
}

/// A labeled line of input in a form.
pub struct Field {
    pub label: String,
    pub input: Input,
    /// Shown as dots, as passwords are.
    pub masked: bool,
    /// Shown dim while the field is empty.
    pub placeholder: String,
}

impl Field {
    pub fn new(label: impl Into<String>, text: &str) -> Field {
        let mut input = Input::default();
        input.set(text);
        Field {
            label: label.into(),
            input,
            masked: false,
            placeholder: String::new(),
        }
    }

    pub fn masked(mut self) -> Field {
        self.masked = true;
        self
    }

    pub fn placeholder(mut self, text: impl Into<String>) -> Field {
        self.placeholder = text.into();
        self
    }
}

#[derive(Debug, PartialEq)]
pub enum FormKey {
    None,
    Submit,
    Cancel,
}

/// Fields one under the other with a "save" line after them: ↑↓ or Tab move
/// between them, Enter goes to the next one and, on the last line, submits.
pub struct Form {
    pub fields: Vec<Field>,
    focus: usize,
}

impl Form {
    pub fn new(fields: Vec<Field>) -> Form {
        Form { fields, focus: 0 }
    }

    pub fn value(&self, i: usize) -> &str {
        self.fields[i].input.text()
    }

    pub fn on_key(&mut self, key: KeyEvent) -> FormKey {
        let n = self.fields.len();
        match key.code {
            KeyCode::Esc => return FormKey::Cancel,
            KeyCode::Up | KeyCode::BackTab => self.focus = (self.focus + n) % (n + 1),
            KeyCode::Down | KeyCode::Tab => self.focus = (self.focus + 1) % (n + 1),
            KeyCode::Enter if self.focus == n => return FormKey::Submit,
            KeyCode::Enter => self.focus += 1,
            _ if self.focus < n => {
                self.fields[self.focus].input.edit(key);
            }
            _ => {}
        }
        FormKey::None
    }

    pub fn paste(&mut self, text: &str) {
        if let Some(field) = self.fields.get_mut(self.focus) {
            for c in text.chars().filter(|c| *c != '\n' && *c != '\r') {
                field.input.insert(c);
            }
        }
    }

    /// The form's lines and, when a field has the focus, where its cursor is.
    pub fn lines(
        &self,
        s: &Styles,
        cols: usize,
        save: &str,
    ) -> (Vec<Line<'static>>, Option<(u16, u16)>) {
        let label_width = self
            .fields
            .iter()
            .map(|f| width(&f.label))
            .max()
            .unwrap_or(0)
            + 2;
        let mut lines = Vec::new();
        let mut cursor = None;
        for (i, field) in self.fields.iter().enumerate() {
            let here = self.focus == i;
            let mark = if here { "› " } else { "  " };
            let lead = format!("{mark}{:<label_width$}", field.label);
            let room = cols.saturating_sub(width(&lead) + 1);
            let label_style = if here { s.selected() } else { Style::default() };
            let mut spans = vec![Span::styled(lead.clone(), label_style)];
            if field.input.text().is_empty() && !field.placeholder.is_empty() {
                spans.push(Span::styled(field.placeholder.clone(), s.dim));
                if here {
                    cursor = Some((i as u16, width(&lead) as u16));
                }
            } else if field.masked {
                let dots = "•".repeat(field.input.len().min(room));
                if here {
                    cursor = Some((
                        i as u16,
                        (width(&lead) + field.input.cursor.min(room)) as u16,
                    ));
                }
                spans.push(Span::raw(dots));
            } else {
                let (shown, col) = field.input.visible(room);
                if here {
                    cursor = Some((i as u16, (width(&lead) + col) as u16));
                }
                spans.push(Span::raw(shown.to_string()));
            }
            lines.push(Line::from(spans));
        }
        let here = self.focus == self.fields.len();
        let style = if here { s.selected() } else { Style::default() };
        lines.push(Line::styled(
            format!("{}{save}", if here { "› " } else { "  " }),
            style,
        ));
        (lines, cursor)
    }
}

/// How many suggestions a path field shows under itself.
pub const SUGGESTIONS: usize = 4;

#[derive(Debug, PartialEq)]
pub enum FieldKey {
    None,
    Submit(String),
    Cancel,
}

/// A field for a path, with the folders and files that match what's typed
/// listed under it: ↑↓ picks one, Tab completes it.
pub struct PathField {
    pub input: Input,
    literal: Option<PathBuf>,
    suggestions: Vec<String>,
    highlight: Option<usize>,
}

impl PathField {
    pub fn new(text: &str) -> PathField {
        let mut field = PathField {
            input: Input::default(),
            literal: None,
            suggestions: Vec::new(),
            highlight: None,
        };
        field.input.set(text);
        field.refresh();
        field
    }

    pub fn from_path(path: &Path) -> Self {
        let mut field = Self::new(&paths::display(path));
        field.literal = Some(path.to_owned());
        field
    }

    /// A completed or previously accepted name is already a filesystem path,
    /// not pasted shell syntax. Quotes and backslashes are part of the name.
    pub fn literal(&self) -> Option<PathBuf> {
        self.literal.clone()
    }

    fn refresh(&mut self) {
        self.suggestions = suggest(self.input.text(), SUGGESTIONS);
        self.highlight = None;
    }

    pub fn on_key(&mut self, key: KeyEvent) -> FieldKey {
        let n = self.suggestions.len();
        match key.code {
            KeyCode::Esc => return FieldKey::Cancel,
            KeyCode::Enter => return FieldKey::Submit(self.input.text().to_string()),
            KeyCode::Tab if n > 0 => {
                let chosen = self.suggestions[self.highlight.unwrap_or(0)].clone();
                self.input.set(&chosen);
                self.literal = Some(paths::expand_home(&chosen));
                self.refresh();
            }
            KeyCode::Up if n > 0 => {
                self.highlight = Some(match self.highlight {
                    None | Some(0) => n - 1,
                    Some(i) => i - 1,
                })
            }
            KeyCode::Down if n > 0 => {
                self.highlight = Some(self.highlight.map_or(0, |i| (i + 1) % n))
            }
            _ => {
                let len = self.input.len();
                if self.input.edit(key) {
                    if self.input.len() != len {
                        self.literal = None;
                    }
                    self.refresh();
                }
            }
        }
        FieldKey::None
    }

    pub fn paste(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.literal = None;
        for c in text.chars() {
            self.input
                .insert(if c == '\n' || c == '\r' { ' ' } else { c });
        }
        self.refresh();
    }

    /// The field's line and its suggestion lines, and the cursor's column on the
    /// first line.
    pub fn lines(&self, s: &Styles, cols: usize, label: &str) -> (Vec<Line<'static>>, u16) {
        let lead = format!("  {label} › ");
        let room = cols.saturating_sub(width(&lead) + 1);
        let input = self.input.displayed();
        let (shown, cursor) = input.visible(room);
        let mut lines = vec![Line::from(vec![
            Span::styled(lead.clone(), s.accent),
            Span::raw(shown.to_string()),
        ])];
        for i in 0..SUGGESTIONS {
            let Some(suggestion) = self.suggestions.get(i) else {
                lines.push(Line::raw(""));
                continue;
            };
            let here = self.highlight == Some(i);
            let text = fit_left(&escaped(suggestion), cols.saturating_sub(6));
            let style = if here { s.selected() } else { s.dim };
            lines.push(Line::styled(
                format!("    {}{text}", if here { "› " } else { "  " }),
                style,
            ));
        }
        (lines, (width(&lead) + cursor) as u16)
    }
}

/// Up to `limit` folders and files whose path starts with what's typed, folders
/// first, written the way it was typed so far.
pub fn suggest(typed: &str, limit: usize) -> Vec<String> {
    if typed.trim().is_empty() {
        return Vec::new();
    }
    let (shown_dir, prefix) = if typed == "~" {
        (format!("~{MAIN_SEPARATOR}"), "")
    } else {
        match typed.rfind(is_separator) {
            Some(i) => (typed[..=i].to_string(), &typed[i + 1..]),
            None => (String::new(), typed),
        }
    };
    let dir = if shown_dir.is_empty() {
        PathBuf::from(".")
    } else {
        paths::expand_home(&shown_dir)
    };
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let lower = prefix.to_lowercase();
    let mut found: Vec<(bool, String)> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_str()?.to_string();
            if name.starts_with('.') && !prefix.starts_with('.') {
                return None;
            }
            if !name.to_lowercase().starts_with(&lower) {
                return None;
            }
            Some((entry.path().is_dir(), name))
        })
        .collect();
    found.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase()))
    });
    found
        .into_iter()
        .take(limit)
        .map(|(is_dir, name)| {
            let end = if is_dir {
                MAIN_SEPARATOR.to_string()
            } else {
                String::new()
            };
            format!("{shown_dir}{name}{end}")
        })
        .collect()
}

/// The paths in pasted text. A terminal pastes a dragged file as its path, with
/// spaces escaped (`My\ Photos`) or the path quoted, several files separated by
/// spaces, and some paste `file://` addresses. On Windows a backslash separates
/// folders, so it escapes nothing there.
pub fn split_paths(text: &str, windows: bool) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut started = false;
    let mut quote: Option<char> = None;
    // Only unquoted, unescaped whitespace separates paths.
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match quote {
            Some(q) if c == q => quote = None,
            Some('"') if c == '\\' && !windows => {
                if let Some(next) = chars.next() {
                    current.push(next);
                }
            }
            Some(_) => current.push(c),
            None if c == '\'' || c == '"' => {
                quote = Some(c);
                started = true;
            }
            None if c == '\\' && !windows => {
                if let Some(next) = chars.next() {
                    current.push(next);
                    started = true;
                }
            }
            None if c.is_whitespace() => {
                if started {
                    out.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            None => {
                current.push(c);
                started = true;
            }
        }
    }
    if started {
        out.push(current);
    }
    out.into_iter()
        .map(|p| match p.strip_prefix("file://") {
            Some(rest) => decode_percent(rest),
            None => p,
        })
        .filter(|p| !p.is_empty())
        .collect()
}

/// `%20` and the like back to the bytes they stand for.
fn decode_percent(text: &str) -> String {
    let hex = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(high), Some(low)) = (hex(bytes[i + 1]), hex(bytes[i + 2]))
        {
            out.push(high * 16 + low);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    pub fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    /// The screen a view leaves in a terminal of this size, one row per line.
    pub fn drawn_at(view: View, cols: u16, rows: u16) -> String {
        use ratatui::{Terminal, backend::TestBackend};
        let mut term = Terminal::new(TestBackend::new(cols, rows)).unwrap();
        term.draw(|f| view.draw(f, &Styles::new(false))).unwrap();
        let cells: Vec<&str> = term
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        cells
            .chunks(usize::from(cols))
            .map(|row| row.concat())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn numbered(n: usize) -> Vec<Line<'static>> {
        (0..n).map(|i| Line::raw(format!("line {i}"))).collect()
    }

    #[test]
    fn a_tall_body_scrolls_to_keep_its_focus_in_sight() {
        let view = |focus| View {
            title: "Title".into(),
            body: numbered(30),
            keys: "keys".into(),
            cursor: None,
            focus,
            pinned: 0,
        };
        // 10 rows: the box's borders, 7 lines and the keys.
        let top = drawn_at(view(None), 40, 10);
        assert!(top.contains("line 0") && top.contains("line 6"), "{top}");
        assert!(!top.contains("line 7") && top.contains("↓ 23"), "{top}");
        assert!(!top.contains('↑') && top.contains("keys"), "{top}");
        let middle = drawn_at(view(Some(15)), 40, 10);
        assert!(
            middle.contains("line 12") && middle.contains("line 18"),
            "{middle}"
        );
        assert!(
            middle.contains("↑ 12") && middle.contains("↓ 11"),
            "{middle}"
        );
        let end = drawn_at(view(Some(29)), 40, 10);
        assert!(end.contains("line 23") && end.contains("line 29"), "{end}");
        assert!(end.contains("↑ 23") && !end.contains('↓'), "{end}");
    }

    #[test]
    fn pinned_lines_stay_while_the_rest_scrolls() {
        let view = View {
            title: "Title".into(),
            body: numbered(30),
            keys: "keys".into(),
            cursor: None,
            focus: Some(29),
            pinned: 1,
        };
        let end = drawn_at(view, 40, 10);
        assert!(end.contains("line 0") && !end.contains("line 23"), "{end}");
        assert!(end.contains("line 24") && end.contains("line 29"), "{end}");
        assert!(end.contains("↑ 23") && !end.contains('↓'), "{end}");
    }

    #[test]
    fn the_typing_cursor_follows_a_scrolled_body() {
        use ratatui::{Terminal, backend::TestBackend};
        let view = View {
            title: "Title".into(),
            body: numbered(30),
            keys: "keys".into(),
            cursor: Some((20, 3)),
            focus: None,
            pinned: 0,
        };
        let mut term = Terminal::new(TestBackend::new(40, 10)).unwrap();
        term.draw(|f| view.draw(f, &Styles::new(false))).unwrap();
        // Line 20 is shown in the middle row of the seven, under the top border.
        term.backend_mut().assert_cursor_position((5, 4));
    }

    pub fn text_of(lines: &[Line]) -> String {
        lines
            .iter()
            .map(|l| {
                l.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// A fresh folder under the system's temporary folder, removed when dropped.
    pub struct TempDir(pub PathBuf);

    impl TempDir {
        pub fn new() -> TempDir {
            static N: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "xspace-ui-test-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::SeqCst)
            ));
            fs::create_dir_all(&path).unwrap();
            TempDir(path)
        }

        pub fn write(&self, rel: &str, data: &[u8]) -> PathBuf {
            let path = self.0.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, data).unwrap();
            path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_numbered_menu_says_its_digits_in_the_hint() {
        for (locale, plain, numbered) in [
            ("en_US", "↑↓ pick · Enter run", "↑↓ pick · Enter or 1–3 run"),
            (
                "id_ID",
                "↑↓ pilih · Enter jalankan",
                "↑↓ pilih · Enter atau 1–3 jalankan",
            ),
        ] {
            let ctx = crate::context::Ctx::new(None, Some(locale.into()), None);
            let m = &ctx.msgs;
            assert_eq!(numbered_keys(m, plain, 3), numbered);
            for items in [0, 1, 10] {
                assert_eq!(numbered_keys(m, plain, items), plain);
            }
            assert_eq!(numbered_keys(m, "Esc back", 3), "Esc back");
        }
    }

    #[test]
    fn altgr_types_its_character_and_ctrl_alone_is_a_shortcut() {
        let altgr = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL | KeyModifiers::ALT);
        let mut input = Input::default();
        for c in ['p', '@', 'w', '\\', '€', 'a'] {
            assert!(input.edit(if c.is_ascii_lowercase() && c != 'a' {
                key(KeyCode::Char(c))
            } else {
                altgr(c)
            }));
        }
        assert_eq!(input.text(), "p@w\\€a");
        input.edit(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL));
        assert_eq!(input.cursor, 0, "Ctrl+A goes to the start");
        input.edit(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        assert_eq!(input.text(), "");
    }

    #[test]
    fn a_form_masks_and_moves_between_fields() {
        let mut form = Form::new(vec![
            Field::new("Username", "me"),
            Field::new("Password", "").masked(),
        ]);
        form.on_key(key(KeyCode::Down));
        for c in "hunter2".chars() {
            form.on_key(key(KeyCode::Char(c)));
        }
        let (lines, cursor) = form.lines(&Styles::new(false), 60, "Save");
        let text = text_of(&lines);
        assert!(
            text.contains("•••••••") && !text.contains("hunter2"),
            "{text}"
        );
        assert_eq!(cursor.map(|(line, _)| line), Some(1));
        assert_eq!(form.value(1), "hunter2");
        assert_eq!(form.on_key(key(KeyCode::Enter)), FormKey::None);
        assert_eq!(form.on_key(key(KeyCode::Enter)), FormKey::Submit);
        assert_eq!(form.on_key(key(KeyCode::Esc)), FormKey::Cancel);
    }

    #[test]
    fn long_paths_keep_their_end() {
        assert_eq!(fit_left("~/Downloads/UP/SS", 40), "~/Downloads/UP/SS");
        assert_eq!(fit_left("~/Downloads/UP/SS", 8), "…s/UP/SS");
        assert_eq!(spread("a", "b", 5), "a   b");
        assert_eq!(spread("abc", "def", 4), "abc def");
    }

    #[test]
    fn a_numbered_menu_chooses_by_digit_and_skips_disabled_items() {
        let mut m = Menu::new(
            vec![
                Item::new("Send").disabled(),
                Item::new("Details"),
                Item::new("Back"),
            ],
            true,
        );
        assert_eq!(m.on_key(key(KeyCode::Enter)), Pick::None, "disabled");
        assert_eq!(m.on_key(key(KeyCode::Char('2'))), Pick::Chose(1));
        assert_eq!(m.on_key(key(KeyCode::Down)), Pick::None);
        assert_eq!(m.on_key(key(KeyCode::Enter)), Pick::Chose(2));
        assert_eq!(m.on_key(key(KeyCode::Down)), Pick::None);
        assert_eq!(m.selected, 0, "wraps around");
        assert_eq!(m.on_key(key(KeyCode::Char('9'))), Pick::None);
        assert_eq!(m.on_key(key(KeyCode::Esc)), Pick::Back);
        let text = text_of(&m.lines(&Styles::new(false)));
        assert!(text.contains("› 1. Send"), "{text}");
        assert!(text.contains("  3. Back"), "{text}");
    }

    #[test]
    fn a_grid_checks_cells_and_moves_on() {
        let mut g = Grid::new(
            vec!["~/A".into(), "~/B".into()],
            vec!["Shutterstock".into(), "Vecteezy".into()],
            vec![vec![false; 2]; 2],
        );
        assert!(!g.any());
        g.on_key(key(KeyCode::Right));
        g.on_key(key(KeyCode::Char(' ')));
        g.on_key(key(KeyCode::Down));
        g.on_key(key(KeyCode::Left));
        g.on_key(key(KeyCode::Enter));
        assert_eq!(g.checked, [[false, true], [true, false]]);
        g.on_key(key(KeyCode::Down));
        assert_eq!(g.on_key(key(KeyCode::Enter)), GridKey::Next);
        assert_eq!(g.on_key(key(KeyCode::Esc)), GridKey::Back);
        let text = text_of(&g.lines(&Styles::new(false), 70, "Next"));
        assert!(text.contains("Shutterstock  Vecteezy"), "{text}");
        assert!(text.contains("~/A") && text.contains("[x]"), "{text}");
        assert!(text.ends_with("› Next"), "{text}");
    }

    #[test]
    fn a_grid_with_one_row_is_a_list() {
        let mut g = Grid::new(
            vec!["~/A".into()],
            vec!["Dreamstime".into(), "Vecteezy".into()],
            vec![vec![false; 2]],
        );
        g.on_key(key(KeyCode::Down));
        g.on_key(key(KeyCode::Char(' ')));
        assert_eq!(g.checked, [[false, true]]);
        let text = text_of(&g.lines(&Styles::new(false), 70, "Next"));
        assert_eq!(text, "  [ ] Dreamstime\n› [x] Vecteezy\n  Next");
    }

    #[test]
    fn a_path_field_suggests_folders_first_and_completes() {
        let t = TempDir::new();
        t.write("Uploads/a.mp4", b"1");
        t.write("Upload notes.txt", b"1");
        t.write(".Upward", b"1");
        let typed = format!("{}{MAIN_SEPARATOR}Up", t.0.display());
        let found = suggest(&typed, 4);
        let dir = format!("{}{MAIN_SEPARATOR}", t.0.display());
        assert_eq!(
            found,
            [
                format!("{dir}Uploads{MAIN_SEPARATOR}"),
                format!("{dir}Upload notes.txt")
            ]
        );
        let mut f = PathField::new(&typed);
        f.on_key(key(KeyCode::Down));
        f.on_key(key(KeyCode::Down));
        f.on_key(key(KeyCode::Tab));
        assert_eq!(f.input.text(), format!("{dir}Upload notes.txt"));
        assert_eq!(
            f.on_key(key(KeyCode::Enter)),
            FieldKey::Submit(format!("{dir}Upload notes.txt"))
        );
        assert_eq!(f.on_key(key(KeyCode::Esc)), FieldKey::Cancel);
        assert!(suggest("", 4).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn suggestions_escape_controls_without_losing_the_actual_path() {
        let t = TempDir::new();
        let path = t.write("clip\t\u{200f}one.jpg", b"1");
        let mut field = PathField::new(t.0.join("cli").to_str().unwrap());
        let styles = Styles::new(false);
        for complete in [false, true] {
            if complete {
                field.on_key(key(KeyCode::Tab));
            }
            let (lines, _) = field.lines(&styles, 72, "File");
            let text = text_of(&lines);
            assert!(text.contains(r"clip\t\u{200f}one.jpg"), "{text}");
            assert!(!text.contains(['\t', '\u{200f}']));
        }
        assert_eq!(
            field.on_key(key(KeyCode::Enter)),
            FieldKey::Submit(path.display().to_string())
        );
    }

    #[test]
    fn a_progress_bar_fills_with_the_count_and_never_overflows() {
        assert_eq!(progress_bar(0, 4, 4), "[░░░░]");
        assert_eq!(progress_bar(2, 4, 4), "[██░░]");
        assert_eq!(progress_bar(4, 4, 4), "[████]");
        assert_eq!(progress_bar(9, 4, 4), "[████]");
        assert_eq!(progress_bar(1, 0, 4), "[░░░░]");
        assert!(progress_bar(1, 1, 0).starts_with('['));
    }

    #[test]
    fn a_view_fills_the_pane_and_survives_a_tiny_area() {
        let view = View {
            title: "Title".into(),
            body: numbered(3),
            keys: "keys".into(),
            cursor: None,
            focus: None,
            pinned: 0,
        };
        let screen = drawn_at(view, 40, 12);
        assert!(
            screen.contains("Title") && screen.contains("line 2"),
            "{screen}"
        );
        assert!(screen.contains("keys"), "{screen}");
        let tiny = View {
            title: "T".into(),
            body: numbered(2),
            keys: "k".into(),
            cursor: Some((0, 0)),
            focus: None,
            pinned: 0,
        };
        let _ = drawn_at(tiny, 8, 3);
    }

    #[test]
    fn pasted_paths_are_split_like_a_terminal_writes_them() {
        assert_eq!(
            split_paths("/srv/stock/My\\ Photos /srv/stock/b.jpg ", false),
            ["/srv/stock/My Photos", "/srv/stock/b.jpg"]
        );
        assert_eq!(
            split_paths("'/srv/stock/with space' \"/tmp/a b\"", false),
            ["/srv/stock/with space", "/tmp/a b"]
        );
        assert_eq!(
            split_paths("\"D:\\Stock\\My Photos\" D:\\b.jpg", true),
            ["D:\\Stock\\My Photos", "D:\\b.jpg"]
        );
        assert_eq!(
            split_paths("file:///srv/stock/My%20Photos/a%2Bb.jpg", false),
            ["/srv/stock/My Photos/a+b.jpg"]
        );
        assert!(split_paths("   ", false).is_empty());
    }
}
