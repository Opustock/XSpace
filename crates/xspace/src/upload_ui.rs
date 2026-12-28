// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! `/upload` in the shell, from choosing sources to the last agency's result.

mod history;
mod job;
mod metadata;
mod progress;
#[cfg(test)]
mod send_tests;

use std::{collections::HashSet, path::PathBuf};

use ratatui::{
    crossterm::event::{KeyCode, KeyEvent},
    layout::Rect,
    style::Style,
    text::Line,
};
use xspace_core::paths;
use xspace_upload::{
    agency::{AGENCIES, Agency},
    record::{Mode, Plan, Records, Upload},
    scan::{self, Scan, Source},
};

use crate::{
    accounts,
    context::Ctx,
    output::{Tone, out},
    ui::{self, FieldKey, Grid, GridKey, Item, Menu, PathField, Pick, Step, Styles, View},
    upload::{self, send},
};

#[derive(Debug, Clone, Copy, PartialEq)]
enum Screen {
    History,
    Actions,
    Confirm {
        missing: bool,
    },
    /// The files held for the user to look for at the agency.
    Held,
    /// What became of one of them, by its place in that list.
    Settle(usize),
    Repeat,
    Sources,
    Targets,
    Review,
    ConfirmSend,
    Metadata,
    CsvPath,
    Pair(usize),
    Sending,
    Stop,
    Summary,
}

/// A line on the first screen.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Row {
    Source(usize),
    Subfolders(usize),
    Add,
    Next,
}

const SEND: usize = 0;

pub struct UploadWizard {
    screen: Screen,
    history: Vec<Upload>,
    selected: usize,
    menu: Menu,
    plan: Option<Plan>,
    task: Option<send::Task>,
    sources: Vec<Source>,
    scan: Scan,
    /// For each source, whether it goes to each agency in `AGENCIES`.
    targets: Vec<Vec<bool>>,
    /// The agencies the grid shows, as indexes into `AGENCIES`: those with an account.
    columns: Vec<usize>,
    cursor: usize,
    field: Option<PathField>,
    notice: Option<(Tone, String)>,
    grid: Option<Grid>,
    review: Menu,
    // A retry still needs the summary menu if the user backs out.
    confirmation: Menu,
    /// The user's selection survives a failed check, never a new upload.
    csv: Option<PathBuf>,
    csv_menu: Menu,
    /// Reading folders or records: the box waits on it, and keys wait too.
    job: Option<job::Job>,
    /// Holds the next job back until something is sent or the sender is dropped.
    #[cfg(test)]
    gate: Option<std::sync::mpsc::Receiver<()>>,
}

impl UploadWizard {
    /// The first screen, holding the paths in `text` (what followed `/upload`),
    /// or waiting for one to be typed.
    pub fn new(ctx: &Ctx, text: &str) -> UploadWizard {
        let mut wizard = UploadWizard {
            screen: Screen::Sources,
            history: Vec::new(),
            selected: 0,
            menu: Menu::new(Vec::new(), false),
            plan: None,
            task: None,
            sources: Vec::new(),
            scan: Scan::default(),
            targets: Vec::new(),
            columns: Vec::new(),
            cursor: 0,
            field: None,
            notice: None,
            grid: None,
            review: Menu::new(Vec::new(), true),
            confirmation: Menu::new(
                vec![
                    Item::new(ctx.msgs.get("upload.ui.back")),
                    Item::new(ctx.msgs.get("upload.ui.send_now")).disabled(),
                ],
                true,
            ),
            csv: None,
            csv_menu: Menu::new(Vec::new(), true),
            job: None,
            #[cfg(test)]
            gate: None,
        };
        if text.trim().is_empty()
            && let Some(dir) = &ctx.dir
        {
            match Records::new(dir).unfinished() {
                Ok(uploads) if !uploads.is_empty() => {
                    wizard.history = uploads;
                    wizard.screen = Screen::History;
                    return wizard;
                }
                Err(e) => wizard.record_error(ctx, &e),
                _ => (),
            }
        }
        if !wizard.add(ctx, text) {
            wizard.field = Some(PathField::new(""));
        }
        wizard.cursor = wizard.index_of(Row::Next);
        wizard
    }

    /// Adds the paths in `text` that exist, once their files are listed. True
    /// when any exists.
    fn add(&mut self, ctx: &Ctx, text: &str) -> bool {
        let text = text.trim();
        if text.is_empty() {
            return false;
        }
        let whole = paths::expand_home(text);
        let candidates: Vec<PathBuf> = if whole.exists() {
            vec![whole]
        } else {
            ui::split_paths(text, cfg!(windows))
                .iter()
                .map(|p| paths::expand_home(p))
                .collect()
        };
        let choices = ctx
            .dir
            .as_deref()
            .map(|dir| Records::new(dir).choices())
            .transpose();
        let mut sources = self.sources.clone();
        let mut targets = self.targets.clone();
        let mut added = false;
        let mut missing = Vec::new();
        for path in candidates {
            if !path.exists() {
                missing.push(upload::escaped(&paths::display(&path)));
                continue;
            }
            let path = std::path::absolute(&path).unwrap_or(path);
            added = true;
            if sources.iter().any(|s| s.path == path) {
                continue;
            }
            let saved = choices
                .as_ref()
                .ok()
                .and_then(|v| v.as_ref())
                .and_then(|folders| folders.get(&path));
            targets.push(
                AGENCIES
                    .iter()
                    .map(|a| {
                        saved.is_some_and(|ids| ids.iter().any(|id| id == a.id))
                            && accounts::account(ctx, a).is_some()
                    })
                    .collect(),
            );
            sources.push(Source {
                path,
                subfolders: false,
            });
        }
        self.notice = (!missing.is_empty()).then(|| {
            let text = ctx
                .msgs
                .fmt("upload.ui.not_found", &[("path", &missing.join(", "))]);
            (Tone::Fail, text)
        });
        if let Err(e) = choices {
            self.record_error(ctx, &e);
        }
        if added {
            self.read_sources(ctx, sources, targets, true);
        }
        added
    }

    fn rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        for (i, report) in self.scan.sources.iter().enumerate() {
            rows.push(Row::Source(i));
            if report.left_out_folders > 0 || self.sources[i].subfolders {
                rows.push(Row::Subfolders(i));
            }
        }
        rows.push(Row::Add);
        rows.push(Row::Next);
        rows
    }

    /// A source's path with its files and size on the right.
    fn source_line(&self, ctx: &Ctx, i: usize, mark: &str, inner: usize) -> String {
        source_text(
            ctx,
            &self.sources[i].path,
            &self.scan.sources[i],
            mark,
            inner,
        )
    }

    fn index_of(&self, row: Row) -> usize {
        self.rows().iter().position(|r| *r == row).unwrap_or(0)
    }

    /// The agencies each source goes to.
    fn chosen(&self) -> Vec<Vec<&'static Agency>> {
        self.targets
            .iter()
            .map(|row| {
                AGENCIES
                    .iter()
                    .zip(row)
                    .filter(|(_, on)| **on)
                    .map(|(agency, _)| agency)
                    .collect()
            })
            .collect()
    }

    pub fn on_key(&mut self, ctx: &Ctx, key: KeyEvent) -> Step {
        if self.job.is_some() {
            return self.job_key(key);
        }
        match self.screen {
            Screen::Sources => self.sources_key(ctx, key),
            Screen::Targets => self.targets_key(ctx, key),
            Screen::Review => self.review_key(ctx, key),
            Screen::ConfirmSend => self.confirm_send_key(ctx, key),
            Screen::Metadata | Screen::CsvPath | Screen::Pair(_) => self.metadata_key(ctx, key),
            Screen::Sending | Screen::Stop | Screen::Summary => self.progress_key(ctx, key),
            _ => match self.history_key(ctx, key) {
                Ok(step) => step,
                Err(e) => {
                    self.record_error(ctx, &e);
                    Step::stay()
                }
            },
        }
    }

    /// A drop or a paste adds its paths; in an open field, an empty field takes
    /// them the same way and a field being typed in takes the text.
    pub fn on_paste(&mut self, ctx: &Ctx, text: &str) -> Step {
        if self.job.is_some() {
            return Step::stay();
        }
        if self.screen == Screen::CsvPath {
            self.paste_csv(ctx, text);
            return Step::stay();
        }
        if self.screen != Screen::Sources {
            return Step::stay();
        }
        if let Some(field) = &mut self.field
            && !field.input.text().is_empty()
        {
            field.paste(text);
            return Step::stay();
        }
        if self.add(ctx, text) {
            self.field = None;
            self.cursor = self.index_of(Row::Next);
        }
        Step::stay()
    }

    fn sources_key(&mut self, ctx: &Ctx, key: KeyEvent) -> Step {
        if let Some(field) = &mut self.field {
            match field.on_key(key) {
                FieldKey::None => {}
                FieldKey::Cancel => {
                    self.field = None;
                    self.notice = None;
                }
                FieldKey::Submit(text) if text.trim().is_empty() => self.field = None,
                FieldKey::Submit(text) => {
                    if self.add(ctx, &text) {
                        self.field = None;
                        self.cursor = self.index_of(Row::Next);
                    }
                }
            }
            return Step::stay();
        }
        let rows = self.rows();
        self.cursor = self.cursor.min(rows.len() - 1);
        match (key.code, rows[self.cursor]) {
            (KeyCode::Esc, _) if !self.history.is_empty() => {
                *self = Self::new(ctx, "");
            }
            (KeyCode::Esc, _) => return Step::close(),
            (KeyCode::Up, _) => self.cursor = (self.cursor + rows.len() - 1) % rows.len(),
            (KeyCode::Down, _) => self.cursor = (self.cursor + 1) % rows.len(),
            (KeyCode::Enter, Row::Add) => {
                self.field = Some(PathField::new(""));
                self.notice = None;
            }
            (KeyCode::Enter, Row::Next) => self.open_targets(ctx),
            (KeyCode::Enter | KeyCode::Char(' '), Row::Subfolders(i)) => {
                let mut sources = self.sources.clone();
                sources[i].subfolders = !sources[i].subfolders;
                return self.read_sources(ctx, sources, self.targets.clone(), false);
            }
            (KeyCode::Delete | KeyCode::Backspace, Row::Source(i) | Row::Subfolders(i)) => {
                let mut sources = self.sources.clone();
                let mut targets = self.targets.clone();
                sources.remove(i);
                targets.remove(i);
                return self.read_sources(ctx, sources, targets, false);
            }
            // Typing anywhere starts a path.
            (KeyCode::Char(c), _) if ui::typed_char(&key).is_some() && c != ' ' => {
                self.field = Some(PathField::new(&c.to_string()));
                self.notice = None;
            }
            _ => {}
        }
        Step::stay()
    }

    fn open_targets(&mut self, ctx: &Ctx) {
        if self.scan.files.is_empty() {
            self.notice = Some((Tone::Warn, ctx.msgs.get("upload.ui.no_files").into()));
            return;
        }
        self.columns = (0..AGENCIES.len())
            .filter(|&j| accounts::account(ctx, &AGENCIES[j]).is_some())
            .collect();
        if self.columns.is_empty() {
            self.notice = Some((Tone::Warn, ctx.msgs.get("upload.ui.no_accounts").into()));
            return;
        }
        let rows = self
            .sources
            .iter()
            .map(|s| upload::escaped(&paths::display(&s.path)))
            .collect();
        let cols = self
            .columns
            .iter()
            .map(|&j| AGENCIES[j].name.to_string())
            .collect();
        let checked = self
            .targets
            .iter()
            .map(|row| self.columns.iter().map(|&j| row[j]).collect())
            .collect();
        self.grid = Some(Grid::new(rows, cols, checked));
        self.screen = Screen::Targets;
        self.notice = None;
    }

    /// Takes the grid's checkboxes back into `targets`.
    fn keep_checks(&mut self) {
        if let Some(grid) = &self.grid {
            for (row, checks) in self.targets.iter_mut().zip(&grid.checked) {
                for (&j, &on) in self.columns.iter().zip(checks) {
                    row[j] = on;
                }
            }
        }
    }

    fn targets_key(&mut self, ctx: &Ctx, key: KeyEvent) -> Step {
        let Some(grid) = &mut self.grid else {
            return Step::stay();
        };
        match grid.on_key(key) {
            GridKey::None => {}
            GridKey::Back => {
                self.keep_checks();
                self.screen = Screen::Sources;
                self.notice = None;
            }
            GridKey::Next if !grid.any() => {
                self.notice = Some((Tone::Warn, ctx.msgs.get("upload.ui.no_agency").into()));
            }
            GridKey::Next => {
                self.keep_checks();
                self.notice = None;
                return self.check_new(ctx);
            }
        }
        Step::stay()
    }

    fn review_key(&mut self, ctx: &Ctx, key: KeyEvent) -> Step {
        let with_metadata = self.review.items.len() == 4;
        match self.review.on_key(key) {
            Pick::Chose(SEND) => {
                self.reset_confirmation();
                self.screen = Screen::ConfirmSend;
            }
            Pick::Chose(1) if with_metadata => self.open_metadata(ctx),
            Pick::Chose(i) if i == 1 + usize::from(with_metadata) => {
                let plan = self.plan.as_ref().unwrap();
                return Step::details(upload::details(&ctx.msgs, plan));
            }
            Pick::Chose(_) | Pick::Back => {
                self.leave_review(ctx);
            }
            Pick::None => (),
        }
        Step::stay()
    }

    pub fn reset_confirmation(&mut self) {
        self.confirmation.selected = 0;
        self.confirmation.items[1].enabled = false;
    }

    /// Only a frame that shows all destinations can enable Send now. A text
    /// reader or a queued key before the next frame cannot do so.
    pub fn frame_view(&mut self, ctx: &Ctx, s: &Styles, area: Rect) -> View {
        if self.screen != Screen::ConfirmSend {
            return self.view(ctx, s, area.width);
        }
        self.confirmation.items[1].enabled = true;
        let view = self.view(ctx, s, area.width);
        if !view.body_clipped(area) {
            return view;
        }
        self.reset_confirmation();
        self.view(ctx, s, area.width)
    }

    fn confirm_send_key(&mut self, ctx: &Ctx, key: KeyEvent) -> Step {
        if !self.confirmation.items[1].enabled
            && !matches!(key.code, KeyCode::Esc | KeyCode::Enter | KeyCode::Char('1'))
        {
            return Step::stay();
        }
        let choice = self.confirmation.on_key(key);
        if choice == Pick::None {
            return Step::stay();
        }
        // A failed check or a cancelled CSV recheck must not leave Send armed.
        self.screen = Screen::Review;
        if choice == Pick::Chose(1) {
            return self.send(ctx);
        }
        Step::stay()
    }

    fn leave_review(&mut self, ctx: &Ctx) -> Plan {
        let plan = self.plan.take().unwrap();
        self.notice = None;
        if self.task.is_some() {
            self.screen = Screen::Summary;
        } else if plan.original().is_some() {
            self.actions(ctx);
        } else {
            self.screen = Screen::Targets;
        }
        plan
    }

    pub fn view(&self, ctx: &Ctx, s: &Styles, cols: u16) -> View {
        let mut view = self.screen_view(ctx, s, cols);
        if let Some(keys) = self.reading(ctx) {
            view.keys = keys;
        }
        view
    }

    fn screen_view(&self, ctx: &Ctx, s: &Styles, cols: u16) -> View {
        let m = &ctx.msgs;
        let inner = ui::inner_width(cols);
        if matches!(
            self.screen,
            Screen::Sending | Screen::Stop | Screen::Summary
        ) {
            return self.progress_view(ctx, s, inner);
        }
        let mut body = Vec::new();
        let mut cursor = None;
        let mut focus = None;
        let mut pinned = 0;
        let (title, keys) = match self.screen {
            Screen::Sources => {
                for (n, row) in self.rows().into_iter().enumerate() {
                    let here = self.field.is_none() && n == self.cursor;
                    if here {
                        focus = Some(body.len() as u16);
                    }
                    let mark = if here { "› " } else { "  " };
                    let style = if here { s.selected() } else { Style::default() };
                    match row {
                        Row::Source(i) => {
                            body.push(Line::styled(self.source_line(ctx, i, mark, inner), style));
                        }
                        Row::Subfolders(i) => {
                            let report = &self.scan.sources[i];
                            let text = if self.sources[i].subfolders {
                                m.get("upload.ui.subfolders_on").to_string()
                            } else {
                                m.fmt(
                                    "upload.ui.subfolders_off",
                                    &[
                                        (
                                            "folders",
                                            &m.plural(
                                                "upload.subfolders",
                                                report.left_out_folders as u64,
                                            ),
                                        ),
                                        (
                                            "files",
                                            &m.plural("upload.files", report.left_out_files as u64),
                                        ),
                                    ],
                                )
                            };
                            let style = if here { s.selected() } else { s.dim };
                            body.push(Line::styled(format!("{mark}  {text}"), style));
                        }
                        Row::Add => match &self.field {
                            Some(field) => {
                                let (lines, col) = field.lines(s, inner, m.get("upload.ui.field"));
                                cursor = Some((body.len() as u16, col));
                                body.extend(lines);
                            }
                            None => body.push(Line::styled(
                                format!("{mark}{}", m.get("upload.ui.add")),
                                style,
                            )),
                        },
                        Row::Next => {
                            let style = if here {
                                s.selected()
                            } else if self.scan.files.is_empty() {
                                s.disabled
                            } else {
                                Style::default()
                            };
                            body.push(Line::styled(
                                format!("{mark}{}", m.get("upload.ui.next")),
                                style,
                            ));
                        }
                    }
                }
                let keys = if self.field.is_some() {
                    "upload.ui.keys.field"
                } else {
                    "upload.ui.keys.sources"
                };
                ("upload.ui.title.sources", keys)
            }
            Screen::Targets => {
                let mut keys = "upload.ui.keys.targets";
                if let Some(grid) = &self.grid {
                    if grid.is_list() && !self.sources.is_empty() {
                        body.push(Line::styled(self.source_line(ctx, 0, "", inner), s.dim));
                        body.push(Line::raw(""));
                    }
                    focus = Some((body.len() + grid.focus()) as u16);
                    pinned = body.len() as u16 + grid.header();
                    body.extend(grid.lines(s, inner, m.get("upload.ui.next")));
                    if grid.is_list() {
                        keys = "upload.ui.keys.targets_list";
                    }
                }
                ("upload.ui.title.targets", keys)
            }
            Screen::Review => {
                body.extend(self.review_lines(ctx, s, inner));
                body.push(Line::raw(""));
                focus = Some((body.len() + self.review.selected) as u16);
                body.extend(self.review.lines(s));
                let keys = if self.review.items.len() == 4 {
                    "upload.csv.keys.review"
                } else {
                    "upload.ui.keys.review"
                };
                ("upload.ui.title.review", keys)
            }
            Screen::ConfirmSend => {
                for p in self.plan.as_ref().unwrap().previews() {
                    if !p.send.is_empty() {
                        let count = m.plural("upload.files", p.send.len() as u64);
                        body.push(Line::raw(ui::spread(p.agency.name, &count, inner.min(32))));
                    }
                }
                body.push(Line::raw(""));
                focus = Some((body.len() + self.confirmation.selected) as u16);
                let keys = if self.confirmation.items[1].enabled {
                    body.extend(self.confirmation.lines(s));
                    "upload.ui.keys.confirm"
                } else {
                    body.extend(self.confirmation.lines(s).into_iter().take(1));
                    body.push(Line::styled(m.get("upload.ui.enlarge").to_owned(), s.warn));
                    "upload.ui.keys.enlarge"
                };
                ("upload.ui.title.confirm", keys)
            }
            Screen::Metadata | Screen::CsvPath | Screen::Pair(_) => {
                return self.metadata_view(ctx, s, inner);
            }
            _ => {
                let (title, keys, line) = self.history_view(ctx, s, &mut body, inner);
                focus = line;
                pinned = if line.is_some() { 2 } else { 0 };
                (title, keys)
            }
        };
        if let Some((tone, text)) = &self.notice {
            let style = if *tone == Tone::Fail { s.fail } else { s.warn };
            body.push(Line::styled(text.clone(), style));
        }
        View {
            title: m.get(title).to_string(),
            body,
            keys: m.get(keys).to_string(),
            cursor,
            focus,
            pinned,
        }
    }

    /// The check: the sources, then one row per agency with what goes and
    /// the main reason for what stays; Details lists every file.
    fn review_lines(&self, ctx: &Ctx, s: &Styles, inner: usize) -> Vec<Line<'static>> {
        let m = &ctx.msgs;
        let plan = self.plan.as_ref().unwrap();
        // The plan's own sources: a resumed upload never filled the wizard's.
        let mut lines: Vec<Line<'static>> = plan
            .sources()
            .iter()
            .zip(&plan.scan().sources)
            .map(|(source, report)| {
                Line::styled(source_text(ctx, &source.path, report, "", inner), s.dim)
            })
            .collect();
        if !lines.is_empty() {
            lines.push(Line::raw(""));
        }
        let previews = plan.previews();
        let rows: Vec<[String; 3]> = previews
            .iter()
            .map(|p| {
                let name = if p.agency.tested {
                    p.agency.name.to_string()
                } else {
                    format!("{} ({})", p.agency.name, m.get("upload.ui.untested"))
                };
                let send = if p.send.is_empty() {
                    m.count(0)
                } else {
                    m.fmt(
                        "upload.ui.source",
                        &[
                            ("files", &m.plural("upload.files", p.send.len() as u64)),
                            ("size", &m.size(p.bytes)),
                        ],
                    )
                };
                let groups = upload::refusal_groups(m, plan.scan(), p);
                // The reason that leaves the most files behind; ties go to the first.
                let main = groups.iter().rev().max_by_key(|(_, files)| files.len());
                let left = match main {
                    None => String::new(),
                    Some((reason, _)) => {
                        let mut text = format!("{} · {reason}", m.count(p.refused.len() as u64));
                        if groups.len() > 1 {
                            let more = m.count(groups.len() as u64 - 1);
                            text.push(' ');
                            text.push_str(&m.fmt("upload.more", &[("count", &more)]));
                        }
                        text
                    }
                };
                [name, send, left]
            })
            .collect();
        let header = [
            m.get("upload.ui.col.agency").to_string(),
            m.get("upload.ui.col.send").to_string(),
            m.get("upload.ui.col.left").to_string(),
        ];
        let width_of = |col: usize| {
            rows.iter()
                .map(|r| ui::width(&r[col]))
                .chain([ui::width(&header[col])])
                .max()
                .unwrap_or(0)
                + 2
        };
        let (first, second) = (width_of(0), width_of(1));
        let row = |cells: &[String; 3]| {
            let pad = |text: &str, to: usize| {
                format!("{text}{}", " ".repeat(to.saturating_sub(ui::width(text))))
            };
            let last = fit_right(&cells[2], inner.saturating_sub(first + second));
            format!("{}{}{last}", pad(&cells[0], first), pad(&cells[1], second))
        };
        lines.push(Line::styled(row(&header), s.dim));
        for (p, cells) in previews.iter().zip(&rows) {
            let style = if p.refused.is_empty() {
                Style::default()
            } else {
                s.warn
            };
            lines.push(Line::styled(row(cells), style));
            let mut notes = Vec::new();
            let cautioned: HashSet<usize> = p.cautions.iter().map(|(i, _)| *i).collect();
            if !cautioned.is_empty() {
                notes.push(m.plural("upload.ui.cautions", cautioned.len() as u64));
            }
            notes.extend(upload::notices(m, plan.notes(p.agency)));
            let mut line = String::new();
            for note in notes {
                if !line.is_empty() && ui::width(&line) + ui::width(&note) + 5 > inner {
                    lines.push(Line::styled(format!("  {line}"), s.warn));
                    line.clear();
                }
                if !line.is_empty() {
                    line.push_str(" · ");
                }
                line.push_str(&note);
            }
            if !line.is_empty() {
                lines.push(Line::styled(format!("  {line}"), s.warn));
            }
        }
        lines.push(Line::raw(""));
        lines.extend(self.metadata_lines(ctx, s, inner));
        if plan.has_held_files() {
            lines.push(Line::styled(m.get("upload.record.hold").to_owned(), s.warn));
        }
        if upload::needs_exclusive_folder(plan) {
            lines.push(Line::styled(
                m.get("upload.send.exclusive").to_owned(),
                s.warn,
            ));
        }
        lines
    }
}

/// A source's path with its files and size on the right.
fn source_text(
    ctx: &Ctx,
    path: &std::path::Path,
    report: &scan::SourceReport,
    mark: &str,
    inner: usize,
) -> String {
    let m = &ctx.msgs;
    let detail = m.fmt(
        "upload.ui.source",
        &[
            ("files", &m.plural("upload.files", report.files as u64)),
            ("size", &m.size(report.bytes)),
        ],
    );
    let room = inner.saturating_sub(ui::width(&detail) + 4);
    let path = ui::fit_left(&upload::escaped(&paths::display(path)), room);
    if inner == ui::inner_width(u16::MAX) {
        // The text reader wraps the whole path; don't pad it to a virtual screen.
        format!("{mark}{path}  {detail}")
    } else {
        ui::spread(&format!("{mark}{path}"), &detail, inner)
    }
}

/// `text` cut to `room` columns, with "…" when cut.
fn fit_right(text: &str, room: usize) -> String {
    if ui::width(text) <= room {
        return text.to_owned();
    }
    let mut cut = String::new();
    for c in text.chars() {
        if ui::width(&cut) + ui::width(&c.to_string()) + 1 > room {
            break;
        }
        cut.push(c);
    }
    if room > 0 {
        cut.push('…');
    }
    cut
}

/// The check's menu. Send says how many agencies it reaches.
fn review_menu(ctx: &Ctx, can_send: bool, agencies: usize, with_metadata: bool) -> Menu {
    let m = &ctx.msgs;
    let send = if can_send && agencies > 0 {
        Item::new(m.plural("upload.ui.send_to", agencies as u64))
    } else {
        Item::new(m.get("upload.ui.send"))
    };
    let mut items = vec![if can_send { send } else { send.disabled() }];
    if with_metadata {
        items.push(Item::new(m.get("upload.csv.action")));
    }
    items.push(Item::new(m.get("upload.ui.details")));
    items.push(Item::new(m.get("upload.ui.back")));
    let mut menu = Menu::new(items, true);
    menu.selected = usize::from(!can_send);
    menu
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        dialog::Dialog,
        ui::tests::{TempDir, drawn_at, key, text_of},
    };
    use ratatui::crossterm::event::KeyModifiers;
    use std::{
        path::MAIN_SEPARATOR,
        sync::{atomic::Ordering, mpsc},
        time::{Duration, Instant},
    };

    /// The start of a JPEG of this size, padded to `size` bytes.
    fn jpeg(width: u16, height: u16, size: usize) -> Vec<u8> {
        let mut out = vec![0xFF, 0xD8, 0xFF, 0xC0, 0, 17, 8];
        out.extend_from_slice(&height.to_be_bytes());
        out.extend_from_slice(&width.to_be_bytes());
        out.extend_from_slice(&[3, 1, 0x11, 0, 2, 0x11, 0, 3, 0x11, 0, 0xFF, 0xD9]);
        out.resize(size, 0);
        out
    }

    /// A context with an account for every agency, so the grid shows them all.
    fn ctx() -> Ctx {
        let mut ctx = Ctx::new(None, Some("en_US".into()), None);
        for agency in AGENCIES {
            ctx.config.accounts.insert(
                agency.id.into(),
                xspace_core::config::Account {
                    username: "someone".into(),
                    ..Default::default()
                },
            );
        }
        ctx
    }

    #[test]
    fn the_grid_shows_only_agencies_with_an_account() {
        let t = batch();
        let mut ctx = ctx();
        let text = t.0.join("SS").display().to_string();
        ctx.config.accounts.clear();
        let mut w = UploadWizard::new(&ctx, &text);
        w.on_key(&ctx, key(KeyCode::Enter));
        assert_eq!(w.screen, Screen::Sources);
        assert!(
            screen(&w, &ctx).contains("No agency accounts yet. Add them with /accounts first.")
        );
        ctx.config.accounts.insert(
            "vecteezy".into(),
            xspace_core::config::Account {
                username: "someone".into(),
                ..Default::default()
            },
        );
        w.on_key(&ctx, key(KeyCode::Enter));
        assert_eq!(w.screen, Screen::Targets);
        let shown = screen(&w, &ctx);
        assert!(
            shown.contains("[ ] Vecteezy") && !shown.contains("Shutterstock"),
            "{shown}"
        );
        w.on_key(&ctx, key(KeyCode::Char(' ')));
        w.on_key(&ctx, key(KeyCode::Down));
        w.on_key(&ctx, key(KeyCode::Enter));
        assert_eq!(w.screen, Screen::Review);
        assert_eq!(
            w.chosen()[0].iter().map(|a| a.id).collect::<Vec<_>>(),
            ["vecteezy"]
        );
    }

    fn screen(w: &UploadWizard, ctx: &Ctx) -> String {
        let view = w.view(ctx, &Styles::new(false), 80);
        format!("{}\n{}\n{}", view.title, text_of(&view.body), view.keys)
    }

    fn type_text(w: &mut UploadWizard, ctx: &Ctx, text: &str) {
        for c in text.chars() {
            w.on_key(ctx, key(KeyCode::Char(c)));
        }
    }

    fn batch() -> TempDir {
        let t = TempDir::new();
        t.write("SS/big.jpg", &jpeg(4000, 3000, 1_200_000));
        t.write("SS/small.jpg", &jpeg(1000, 1000, 1_200_000));
        t.write("SS/day2/extra.mp4", &[0; 2_000_000]);
        t.write("DS/clip.mp4", &[0; 2_000_000]);
        t
    }

    #[test]
    fn it_opens_on_a_path_field_and_adds_what_is_typed() {
        let ctx = ctx();
        let t = batch();
        let mut w = UploadWizard::new(&ctx, "");
        let first = screen(&w, &ctx);
        assert!(first.starts_with("Upload · 1/3 Choose files"), "{first}");
        assert!(first.contains("Folder or file ›"), "{first}");
        type_text(&mut w, &ctx, &format!("{}{MAIN_SEPARATOR}S", t.0.display()));
        assert!(
            screen(&w, &ctx).contains(&format!("SS{MAIN_SEPARATOR}")),
            "suggested"
        );
        w.on_key(&ctx, key(KeyCode::Tab));
        w.on_key(&ctx, key(KeyCode::Enter));
        let text = screen(&w, &ctx);
        assert!(text.contains("2 files · 2.4 MB"), "{text}");
        assert!(
            text.contains("[ ] include 1 subfolder with 1 file"),
            "{text}"
        );
        assert!(text.contains("› Next"), "{text}");
    }

    #[test]
    fn typed_paths_that_dont_exist_are_named() {
        let ctx = ctx();
        let t = batch();
        let mut w = UploadWizard::new(&ctx, "");
        type_text(&mut w, &ctx, &t.0.join("nope").display().to_string());
        w.on_key(&ctx, key(KeyCode::Enter));
        let text = screen(&w, &ctx);
        assert!(
            text.contains("Not found:") && text.contains("nope"),
            "{text}"
        );
        assert!(
            text.contains("Folder or file ›"),
            "the field stays open: {text}"
        );
    }

    #[test]
    fn dropped_paths_are_added_and_subfolders_can_be_included() {
        let ctx = ctx();
        let t = batch();
        let mut w = UploadWizard::new(&ctx, "");
        let dropped = format!(
            "'{}' '{}'",
            t.0.join("SS").display(),
            t.0.join("DS").display()
        );
        w.on_paste(&ctx, &dropped);
        assert_eq!(w.sources.len(), 2);
        assert!(w.field.is_none());
        // The subfolder line sits under the first source.
        w.cursor = w.index_of(Row::Subfolders(0));
        w.on_key(&ctx, key(KeyCode::Char(' ')));
        let text = screen(&w, &ctx);
        assert!(text.contains("3 files · 4.4 MB"), "{text}");
        assert!(text.contains("[x] subfolders included"), "{text}");
        w.cursor = w.index_of(Row::Source(1));
        w.on_key(&ctx, key(KeyCode::Delete));
        assert_eq!(w.sources.len(), 1);
    }

    #[test]
    fn each_source_gets_its_agencies_then_the_review_previews_them() {
        let ctx = ctx();
        let t = batch();
        let text = format!(
            "'{}' '{}'",
            t.0.join("SS").display(),
            t.0.join("DS").display()
        );
        let mut w = UploadWizard::new(&ctx, &text);
        assert_eq!(w.rows()[w.cursor], Row::Next);
        w.on_key(&ctx, key(KeyCode::Enter));
        assert_eq!(w.screen, Screen::Targets);
        // Nothing checked yet: the wizard stays and says why.
        w.on_key(&ctx, key(KeyCode::Up));
        w.on_key(&ctx, key(KeyCode::Enter));
        assert!(screen(&w, &ctx).contains("Check at least one agency."));
        // SS to Shutterstock (third column), DS to Dreamstime (second).
        w.on_key(&ctx, key(KeyCode::Down));
        w.on_key(&ctx, key(KeyCode::Right));
        w.on_key(&ctx, key(KeyCode::Right));
        w.on_key(&ctx, key(KeyCode::Char(' ')));
        w.on_key(&ctx, key(KeyCode::Down));
        w.on_key(&ctx, key(KeyCode::Left));
        w.on_key(&ctx, key(KeyCode::Char(' ')));
        w.on_key(&ctx, key(KeyCode::Down));
        w.on_key(&ctx, key(KeyCode::Enter));
        assert_eq!(w.screen, Screen::Review);
        let text = screen(&w, &ctx);
        assert!(
            text.contains("Agency        To send          Left out"),
            "{text}"
        );
        assert!(
            text.contains("Shutterstock  1 file · 1.2 MB  1 · "),
            "{text}"
        );
        assert!(text.contains("Dreamstime    1 file · 2.0 MB  \n"), "{text}");
        assert!(text.contains("› 1. Send to 2 agencies"), "{text}");
        assert!(text.contains("FTPS"), "{text}");
        assert!(text.contains("2. Dreamstime metadata"), "{text}");
        assert!(text.contains("3. See the details"), "{text}");
        let step = w.on_key(&ctx, key(KeyCode::Char('3')));
        assert!(step.expand);
        let printed: Vec<_> = step.print.iter().map(|l| l.text.clone()).collect();
        assert!(
            printed.contains(&"under 4 MP".to_string())
                || printed.iter().any(|l| l.contains("under 4 MP")),
            "{printed:?}"
        );
        assert!(!step.close);
        // Esc walks back, then closes.
        w.on_key(&ctx, key(KeyCode::Esc));
        assert_eq!(w.screen, Screen::Targets);
        w.on_key(&ctx, key(KeyCode::Esc));
        assert_eq!(w.screen, Screen::Sources);
        assert!(w.on_key(&ctx, key(KeyCode::Esc)).close);
    }

    #[test]
    fn many_sources_scroll_on_a_small_screen() {
        let ctx = ctx();
        let t = TempDir::new();
        let dropped: Vec<String> = (0..25)
            .map(|i| {
                t.write(&format!("f{i:02}/clip{i:02}.mp4"), b"x");
                format!("'{}'", t.0.join(format!("f{i:02}")).display())
            })
            .collect();
        let mut w = UploadWizard::new(&ctx, "");
        w.on_paste(&ctx, &dropped.join(" "));
        assert_eq!(w.sources.len(), 25);
        let shown = |w: &UploadWizard| drawn_at(w.view(&ctx, &Styles::new(false), 80), 80, 24);
        w.cursor = w.index_of(Row::Next);
        let bottom = shown(&w);
        assert!(
            bottom.contains("› Next") && bottom.contains("f24"),
            "{bottom}"
        );
        assert!(bottom.contains('↑') && !bottom.contains("f00"), "{bottom}");
        w.cursor = 0;
        let top = shown(&w);
        assert!(top.contains("› ") && top.contains("f00"), "{top}");
        assert!(top.contains('↓') && !top.contains("Next"), "{top}");
        w.cursor = w.index_of(Row::Next);
        w.on_key(&ctx, key(KeyCode::Enter));
        assert_eq!(w.screen, Screen::Targets);
        let grid = shown(&w);
        assert!(
            grid.contains("Shutterstock") && grid.contains("f00"),
            "{grid}"
        );
        assert!(grid.contains('↓') && !grid.contains("f24"), "{grid}");
        for _ in 0..25 {
            w.on_key(&ctx, key(KeyCode::Down));
        }
        let end = shown(&w);
        assert!(end.contains("› Next") && end.contains("f24"), "{end}");
        assert!(end.contains('↑') && !end.contains("f00"), "{end}");
        assert!(end.contains("Shutterstock"), "the header stays: {end}");
    }

    /// Holds the wizard's next job back until the sender sends or is dropped.
    pub(super) fn hold(w: &mut UploadWizard) -> mpsc::Sender<()> {
        let (release, gate) = mpsc::channel();
        w.gate = Some(gate);
        release
    }

    /// Ticks until the job is done, as the shell does.
    pub(super) fn settle(w: &mut UploadWizard, ctx: &Ctx) -> Step {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let step = w.tick(ctx);
            if !w.busy() {
                return step;
            }
            assert!(Instant::now() < deadline, "still reading");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn one_folder_lists_agencies_without_sideways_keys() {
        let ctx = ctx();
        let t = batch();
        let mut w = UploadWizard::new(&ctx, &t.0.join("SS").display().to_string());
        w.on_key(&ctx, key(KeyCode::Enter));
        assert_eq!(w.screen, Screen::Targets);
        let view = w.view(&ctx, &Styles::new(false), 80);
        let keys = &view.keys;
        assert!(
            keys.starts_with("↑↓ move ·") && !keys.contains('←'),
            "{keys}"
        );
        let first = text_of(&view.body[..1]);
        assert!(
            first.contains("SS") && first.contains("2 files · 2.4 MB"),
            "{first}"
        );
    }

    #[test]
    fn the_check_shows_the_reason_that_leaves_most_files_behind() {
        let mut ctx = ctx();
        ctx.config.accounts.retain(|id, _| id == "shutterstock");
        let t = TempDir::new();
        t.write("batch/a-notes.txt", b"x");
        for i in 1..=5 {
            t.write(
                &format!("batch/small-{i}.jpg"),
                &jpeg(1000, 1000, 1_200_000),
            );
        }
        t.write("batch/big.jpg", &jpeg(4000, 3000, 1_200_000));
        let mut w = UploadWizard::new(&ctx, &t.0.join("batch").display().to_string());
        w.on_key(&ctx, key(KeyCode::Enter));
        w.on_key(&ctx, key(KeyCode::Char(' ')));
        w.on_key(&ctx, key(KeyCode::Down));
        w.on_key(&ctx, key(KeyCode::Enter));
        assert_eq!(w.screen, Screen::Review);
        let check = screen(&w, &ctx);
        assert!(check.contains("6 · under 4 MP and 1 more"), "{check}");
        assert!(
            check.contains("batch") && check.contains("7 files"),
            "{check}"
        );
    }

    #[test]
    fn confirmation_counts_only_files_going_to_each_destination() {
        use KeyCode::{Char, Down, Enter};
        let c = ctx();
        let t = TempDir::new();
        t.write("batch/one.mp4", b"video");
        t.write("batch/two.mp4", b"video");
        t.write("batch/notes.txt", b"notes");
        let mut w = UploadWizard::new(&c, t.0.join("batch").to_str().unwrap());
        w.on_key(&c, key(Enter));
        for _ in AGENCIES {
            w.on_key(&c, key(Char(' ')));
            w.on_key(&c, key(Down));
        }
        w.on_key(&c, key(Enter));
        w.on_key(&c, key(Enter));
        let view = w.frame_view(&c, &Styles::new(false), Rect::new(0, 0, 40, 8));
        let shown = drawn_at(view, 40, 9);
        for name in ["Adobe Stock", "Dreamstime", "Shutterstock"] {
            assert!(
                shown
                    .lines()
                    .any(|l| l.contains(name) && l.contains("2 files")),
                "{shown}"
            );
        }
        assert!(!shown.contains("Vecteezy"), "{shown}");
        assert!(
            shown.contains("› 1. Back") && shown.contains("2. Send now"),
            "{shown}"
        );
    }

    #[test]
    fn a_long_cell_is_cut_by_columns() {
        assert_eq!(fit_right("abcdef", 6), "abcdef");
        assert_eq!(fit_right("abcdef", 4), "abc…");
        assert_eq!(fit_right("写真写真", 5), "写真…");
        assert_eq!(ui::width(&fit_right("写真写真", 4)), 3);
        assert_eq!(fit_right("abc", 0), "");
    }

    #[test]
    fn details_name_each_reason_once_with_every_file_and_esc_returns_to_the_check() {
        let ctx = ctx();
        let t = TempDir::new();
        for i in 1..=12 {
            t.write(
                &format!("batch/small-{i:02}.jpg"),
                &jpeg(1000, 1000, 1_200_000),
            );
        }
        t.write("batch/big.jpg", &jpeg(4000, 3000, 1_200_000));
        t.write("batch/notes.txt", b"x");
        let mut w = UploadWizard::new(&ctx, &t.0.join("batch").display().to_string());
        w.on_key(&ctx, key(KeyCode::Enter));
        for _ in 0..AGENCIES.len() {
            w.on_key(&ctx, key(KeyCode::Char(' ')));
            w.on_key(&ctx, key(KeyCode::Down));
        }
        w.on_key(&ctx, key(KeyCode::Enter));
        assert_eq!(w.screen, Screen::Review);
        let check = screen(&w, &ctx);
        assert!(check.contains("13 · under 4 MP and 1 more"), "{check}");
        assert!(check.contains("› 1. Send to 4 agencies"), "{check}");
        let step = w.on_key(&ctx, key(KeyCode::Char('2')));
        assert!(step.expand);
        let printed: Vec<String> = step.print.iter().map(|l| l.text.clone()).collect();
        let four: Vec<_> = printed
            .iter()
            .filter(|l| l.contains("under 4 MP"))
            .collect();
        assert_eq!(four.len(), 1, "{printed:#?}");
        assert!(
            four[0].contains("Adobe Stock, Shutterstock, Vecteezy"),
            "{}",
            four[0]
        );
        let names = printed
            .iter()
            .filter(|l| l.contains("small-12.jpg"))
            .count();
        assert_eq!(names, 2, "one list per reason: {printed:#?}");
        assert!(printed.iter().all(|l| !l.contains("more")), "{printed:#?}");
        let txt: Vec<_> = printed
            .iter()
            .filter(|l| l.contains(".txt files"))
            .collect();
        assert_eq!(txt.len(), AGENCIES.len(), "{printed:#?}");
        assert!(txt.iter().all(|l| !l.contains(" · ")), "{txt:#?}");
        assert_eq!(w.screen, Screen::Review);
    }

    #[test]
    fn a_slow_folder_shows_the_wait_and_esc_keeps_the_list_as_it_was() {
        let mut ctx = ctx();
        let t = batch();
        let mut w = UploadWizard::new(&ctx, &t.0.join("SS").display().to_string());
        let release = hold(&mut w);
        w.on_paste(&ctx, &t.0.join("DS").display().to_string());
        assert!(w.busy());
        let shown = screen(&w, &ctx);
        assert!(
            shown.contains("Reading the files…") && shown.contains("· Esc back"),
            "{shown}"
        );
        assert_eq!(w.sources.len(), 1, "{shown}");
        // Meanwhile Next doesn't open, and a drop isn't taken.
        w.on_key(&ctx, key(KeyCode::Enter));
        w.on_paste(&ctx, &t.0.join("DS").display().to_string());
        assert_eq!(w.screen, Screen::Sources);
        let stop = w.job.as_ref().unwrap().stop.clone().unwrap();
        w.on_key(&ctx, key(KeyCode::Esc));
        assert!(!w.busy() && stop.load(Ordering::Relaxed));
        drop(release);
        assert!(!screen(&w, &ctx).contains("Reading"));
        assert_eq!(w.sources.len(), 1);
        assert!(
            !w.on_key(&ctx, key(KeyCode::Up)).close,
            "the box stays open"
        );

        // Ctrl+C stops the read too, and leaves.
        let release = hold(&mut w);
        w.on_paste(&ctx, &t.0.join("DS").display().to_string());
        let stop = w.job.as_ref().unwrap().stop.clone().unwrap();
        let mut dialog = Dialog::Upload(Box::new(w));
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert!(dialog.on_key(&mut ctx, ctrl_c).close);
        assert!(stop.load(Ordering::Relaxed));
        drop(release);
        let Dialog::Upload(mut w) = dialog else {
            unreachable!()
        };
        assert!(!w.busy());

        let release = hold(&mut w);
        w.on_paste(&ctx, &t.0.join("DS").display().to_string());
        assert!(w.busy());
        drop(release);
        settle(&mut w, &ctx);
        assert_eq!(w.sources.len(), 2);
        assert_eq!(w.rows()[w.cursor], Row::Next);
    }

    #[test]
    fn records_being_read_are_waited_for_even_by_ctrl_c() {
        let (_t, mut ctx, _) = unfinished();
        let mut w = UploadWizard::new(&ctx, "");
        assert_eq!(w.screen, Screen::History);
        let release = hold(&mut w);
        w.on_key(&ctx, key(KeyCode::Enter));
        let shown = screen(&w, &ctx);
        assert!(
            shown.contains("Reading the files…") && !shown.contains("Esc"),
            "{shown}"
        );
        let mut dialog = Dialog::Upload(Box::new(w));
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        // A record left being read could change under the next /upload.
        for stroke in [key(KeyCode::Esc), ctrl_c] {
            assert!(!dialog.on_key(&mut ctx, stroke).close);
            assert!(dialog.busy());
        }
        drop(release);
        let Dialog::Upload(mut w) = dialog else {
            unreachable!()
        };
        settle(&mut w, &ctx);
        assert_eq!(w.screen, Screen::Actions);
    }

    #[test]
    fn the_preview_waits_on_the_second_screen() {
        let ctx = ctx();
        let t = batch();
        let mut w = UploadWizard::new(&ctx, &t.0.join("SS").display().to_string());
        w.on_key(&ctx, key(KeyCode::Enter));
        let release = hold(&mut w);
        for code in [KeyCode::Char(' '), KeyCode::Up, KeyCode::Enter] {
            w.on_key(&ctx, key(code));
        }
        assert!(w.busy(), "{}", screen(&w, &ctx));
        assert_eq!(w.screen, Screen::Targets);
        assert!(screen(&w, &ctx).contains("Reading the files…"));
        drop(release);
        settle(&mut w, &ctx);
        assert_eq!(w.screen, Screen::Review);
        assert!(screen(&w, &ctx).contains("Adobe Stock"));
    }

    #[test]
    fn a_job_that_dies_says_so() {
        let ctx = ctx();
        let mut w = UploadWizard::new(&ctx, "");
        w.start(&ctx, None, || panic!("lost"));
        assert!(!w.busy());
        let shown = screen(&w, &ctx);
        assert!(
            shown.contains("Reading the files stopped: something went wrong inside XSpace."),
            "{shown}"
        );
        w.screen = Screen::Summary;
        let step = w.start(&ctx, None, || panic!("lost"));
        assert!(
            step.print
                .iter()
                .any(|l| l.text.contains("Reading the files stopped")),
            "printed, since the summary has no notice"
        );
    }

    #[test]
    fn next_needs_files() {
        let ctx = ctx();
        let t = TempDir::new();
        let mut w = UploadWizard::new(&ctx, &t.0.display().to_string());
        w.on_key(&ctx, key(KeyCode::Enter));
        assert_eq!(w.screen, Screen::Sources);
        assert!(screen(&w, &ctx).contains("with files to send first"));
    }

    pub(super) fn drawn(view: View) -> (String, u16) {
        use ratatui::{Terminal, backend::TestBackend};
        let height = view.height();
        let mut term = Terminal::new(TestBackend::new(80, height)).unwrap();
        term.draw(|f| view.draw(f, &Styles::new(false))).unwrap();
        let text = term
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect();
        (text, height)
    }

    fn unfinished() -> (TempDir, Ctx, PathBuf) {
        let t = TempDir::new();
        let mut ctx = ctx();
        ctx.dir = Some(t.0.clone());
        t.write("batch/a.mp4", b"a");
        t.write("batch/b.mp4", b"bb");
        let folder = t.0.join("batch");
        let sources = [Source {
            path: folder.clone(),
            subfolders: false,
        }];
        let targets = [vec![xspace_upload::agency::find("shutterstock").unwrap()]];
        let plan = Plan::new(ctx.dir.as_deref(), &sources, &targets, Mode::Remaining).unwrap();
        drop(plan.reserve().unwrap());
        (t, ctx, folder)
    }

    fn set_states(t: &TempDir, first: &str, second: &str) {
        change_states(t, |i| [first, second][i].into());
    }

    fn held_states(t: &TempDir) -> Vec<String> {
        let (_, record) = record(t);
        let files = record["files"]["shutterstock"].as_array().unwrap();
        let status = |f: &serde_json::Value| f["status"].as_str().unwrap().to_owned();
        files.iter().map(status).collect()
    }

    pub(super) fn record(t: &TempDir) -> (PathBuf, serde_json::Value) {
        let path = std::fs::read_dir(paths::uploads_dir(&t.0))
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .find(|p| {
                let name = p.file_name().unwrap().to_string_lossy();
                name.starts_with("upload-") && name.ends_with(".json")
            })
            .unwrap();
        let record = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        (path, record)
    }

    fn change_states(t: &TempDir, status: impl Fn(usize) -> serde_json::Value) {
        let (path, mut record) = record(t);
        let files = record["files"]["shutterstock"].as_array_mut().unwrap();
        for (i, file) in files.iter_mut().enumerate() {
            file["status"] = status(i);
        }
        paths::write_private(&path, &serde_json::to_vec(&record).unwrap()).unwrap();
    }

    fn drawn_history(w: &UploadWizard, ctx: &Ctx) -> String {
        let view = w.view(ctx, &Styles::new(false), 80);
        assert!(view.body.iter().all(|l| l.width() <= 76), "{:?}", view.body);
        let (shown, height) = drawn(view);
        assert!(height <= 24, "{shown}");
        shown
    }

    #[test]
    fn unfinished_uploads_offer_the_rest_or_everything_in_both_languages() {
        for (lang, title, remaining) in [
            ("en_US", "Unfinished uploads", "Send the rest"),
            ("id_ID", "Belum selesai", "Kirim sisanya"),
        ] {
            let (t, _, folder) = unfinished();
            let ctx = Ctx::new(Some(t.0.clone()), Some(lang.into()), None);
            set_states(&t, "sent", "pending");
            let mut w = UploadWizard::new(&ctx, "");
            let list = drawn_history(&w, &ctx);
            assert!(
                list.contains(title) && list.contains("Shutterstock 1/2"),
                "{list}"
            );
            w.on_key(&ctx, key(KeyCode::Enter));
            assert!(drawn_history(&w, &ctx).contains(remaining));
            let detail = w.on_key(&ctx, key(KeyCode::Char('3')));
            assert!(detail.expand);
            assert!(detail.print.iter().any(|l| l.text.contains("a.mp4")));
            for (choice, count) in [('1', 1), ('2', 2)] {
                w.on_key(&ctx, key(KeyCode::Char(choice)));
                assert_eq!(
                    w.screen,
                    Screen::Review,
                    "{lang} choice {choice}: {:?}",
                    w.notice
                );
                assert_eq!(w.plan.as_ref().unwrap().previews()[0].send.len(), count);
                let check = drawn_history(&w, &ctx);
                assert!(check.contains("Shutterstock"), "{check}");
                let name = folder.file_name().unwrap().to_string_lossy();
                assert!(check.contains(&*name), "the plan names the folder: {check}");
                w.on_key(&ctx, key(KeyCode::Esc));
                assert_eq!(w.screen, Screen::Actions);
            }
            w.on_key(&ctx, key(KeyCode::Esc));
            w.on_key(&ctx, key(KeyCode::Down));
            w.on_key(&ctx, key(KeyCode::Enter));
            assert_eq!(w.screen, Screen::Sources);
            assert!(w.field.is_some());
            assert_eq!(
                UploadWizard::new(&ctx, folder.to_str().unwrap()).screen,
                Screen::Sources
            );
        }
    }

    #[test]
    fn the_list_and_discard_prompt_identify_the_source_not_just_counts() {
        let (t, ctx, _) = unfinished();
        t.write("second/a.mp4", b"a");
        t.write("second/b.mp4", b"bb");
        let folder = Source {
            path: t.0.join("second"),
            subfolders: false,
        };
        let targets = [vec![xspace_upload::agency::find("shutterstock").unwrap()]];
        drop(
            Plan::new(ctx.dir.as_deref(), &[folder], &targets, Mode::Remaining)
                .unwrap()
                .reserve()
                .unwrap(),
        );
        let mut w = UploadWizard::new(&ctx, "");
        let list = drawn_history(&w, &ctx);
        assert!(list.contains("batch") && list.contains("second"), "{list}");
        w.on_key(&ctx, key(KeyCode::Delete));
        let prompt = drawn_history(&w, &ctx);
        assert!(
            prompt.contains("second") && !prompt.contains("batch"),
            "{prompt}"
        );
    }

    #[test]
    fn discarding_needs_confirmation_and_never_removes_a_source() {
        let (t, ctx, folder) = unfinished();
        let mut w = UploadWizard::new(&ctx, "");
        w.on_key(&ctx, key(KeyCode::Delete));
        assert!(drawn_history(&w, &ctx).contains("Discard this upload record?"));
        w.on_key(&ctx, key(KeyCode::Enter));
        assert_eq!(w.screen, Screen::History);
        std::fs::remove_file(folder.join("a.mp4")).unwrap();
        w.on_key(&ctx, key(KeyCode::Enter));
        assert!(drawn_history(&w, &ctx).contains("Not found: 1"));
        w.on_key(&ctx, key(KeyCode::Char('4')));
        assert_eq!(w.screen, Screen::Actions, "nothing is held");
        w.on_key(&ctx, key(KeyCode::Char('5')));
        assert!(drawn_history(&w, &ctx).contains("Forget the missing files"));
        w.on_key(&ctx, key(KeyCode::Char('2')));
        assert!(drawn_history(&w, &ctx).contains("Shutterstock 0/1"));
        w.on_key(&ctx, key(KeyCode::Enter));
        w.on_key(&ctx, key(KeyCode::Char('6')));
        w.on_key(&ctx, key(KeyCode::Char('2')));
        assert_eq!(w.screen, Screen::Sources);
        assert!(Records::new(&t.0).unfinished().unwrap().is_empty());
        assert_eq!(std::fs::read(folder.join("b.mp4")).unwrap(), b"bb");
    }

    #[test]
    fn uncertain_files_are_explained_in_both_the_actions_and_review() {
        let (t, ctx, _) = unfinished();
        set_states(&t, "unconfirmed", "cleanup");
        let mut w = UploadWizard::new(&ctx, "");
        for code in [KeyCode::Enter, KeyCode::Char('2')] {
            w.on_key(&ctx, key(code));
            let shown = drawn_history(&w, &ctx);
            assert!(
                shown.contains("Delivery uncertain: 1")
                    && shown.contains("A partial file may remain: 1"),
                "{shown}"
            );
            assert!(shown.contains("Check with the agency first"));
        }
        assert!(w.plan.unwrap().previews()[0].send.is_empty());
    }

    #[test]
    fn held_files_are_settled_one_at_a_time() {
        for (lang, check) in [
            ("en_US", "Check held files (2)"),
            ("id_ID", "Periksa berkas yang ditahan (2)"),
        ] {
            let (t, _, _) = unfinished();
            let ctx = Ctx::new(Some(t.0.clone()), Some(lang.into()), None);
            set_states(&t, "unconfirmed", "cleanup");
            let mut w = UploadWizard::new(&ctx, "");
            w.on_key(&ctx, key(KeyCode::Enter));
            assert!(drawn_history(&w, &ctx).contains(check));
            w.on_key(&ctx, key(KeyCode::Char('4')));
            let list = drawn_history(&w, &ctx);
            assert!(list.contains("› a.mp4") && list.contains("b.mp4"), "{list}");
            assert!(list.contains(ctx.msgs.get("upload.record.cleanup")));

            // Two presses of Enter leave everything as it was.
            w.on_key(&ctx, key(KeyCode::Enter));
            assert!(drawn_history(&w, &ctx).contains(ctx.msgs.get("upload.record.twice")));
            w.on_key(&ctx, key(KeyCode::Enter));
            assert_eq!(w.screen, Screen::Held);
            assert_eq!(held_states(&t), ["unconfirmed", "cleanup"]);

            w.on_key(&ctx, key(KeyCode::Down));
            w.on_key(&ctx, key(KeyCode::Enter));
            let about = drawn_history(&w, &ctx);
            assert!(about.contains("b.mp4"));
            for hint in [
                "upload.record.late",
                "upload.record.twice",
                "upload.record.partial",
            ] {
                assert!(about.contains(ctx.msgs.get(hint)), "{about}");
            }
            w.on_key(&ctx, key(KeyCode::Char('2')));
            assert_eq!(w.screen, Screen::Held);
            assert_eq!(held_states(&t), ["unconfirmed", "pending"]);
            let list = drawn_history(&w, &ctx);
            assert!(!list.contains("b.mp4"), "{list}");

            w.on_key(&ctx, key(KeyCode::Enter));
            let step = w.on_key(&ctx, key(KeyCode::Char('1')));
            assert!(step.print.is_empty());
            assert_eq!(w.screen, Screen::Actions, "one file is still to send");
            assert_eq!(held_states(&t), ["sent", "pending"]);
            w.on_key(&ctx, key(KeyCode::Char('1')));
            assert_eq!(w.plan.as_ref().unwrap().previews()[0].send, [1]);
        }
    }

    #[test]
    fn settling_the_last_file_as_arrived_ends_the_upload() {
        let (t, ctx, _) = unfinished();
        set_states(&t, "sent", "unconfirmed");
        let mut w = UploadWizard::new(&ctx, "");
        for code in [KeyCode::Enter, KeyCode::Char('4'), KeyCode::Enter] {
            w.on_key(&ctx, key(code));
        }
        let step = w.on_key(&ctx, key(KeyCode::Char('1')));
        assert!(step.print[0].text.contains("The upload is finished"));
        assert!(!step.close);
        assert_eq!(w.screen, Screen::Sources);
        assert!(Records::new(&t.0).unfinished().unwrap().is_empty());
    }

    #[test]
    fn a_name_taken_at_the_agency_can_be_settled_too() {
        for lang in ["en_US", "id_ID"] {
            let (t, _, _) = unfinished();
            let ctx = Ctx::new(Some(t.0.clone()), Some(lang.into()), None);
            change_states(&t, |i| {
                [serde_json::json!({"failed": "exists"}), "sent".into()][i].clone()
            });
            let mut w = UploadWizard::new(&ctx, "");
            w.on_key(&ctx, key(KeyCode::Enter));
            w.on_key(&ctx, key(KeyCode::Char('4')));
            let list = drawn_history(&w, &ctx);
            assert!(list.contains("a.mp4"), "{list}");
            assert!(list.contains(ctx.msgs.get("net.reason.exists")), "{list}");
            w.on_key(&ctx, key(KeyCode::Enter));
            let about = drawn_history(&w, &ctx);
            assert!(about.contains(ctx.msgs.get("upload.record.partial")));
            assert!(!about.contains(ctx.msgs.get("upload.record.late")));
            w.on_key(&ctx, key(KeyCode::Char('1')));
            assert!(Records::new(&t.0).unfinished().unwrap().is_empty());
        }
    }

    #[test]
    fn a_long_list_of_held_files_scrolls_under_its_first_line() {
        let (t, ctx, folder) = unfinished();
        for i in 0..20 {
            t.write(&format!("batch/c{i:02}.mp4"), b"c");
        }
        let records = Records::new(&t.0);
        records.discard(&records.unfinished().unwrap()[0]).unwrap();
        let source = Source {
            path: folder,
            subfolders: false,
        };
        let targets = [vec![xspace_upload::agency::find("shutterstock").unwrap()]];
        let plan = Plan::new(ctx.dir.as_deref(), &[source], &targets, Mode::Remaining);
        drop(plan.unwrap().reserve().unwrap());
        change_states(&t, |_| "unconfirmed".into());
        let mut w = UploadWizard::new(&ctx, "");
        for code in [KeyCode::Enter, KeyCode::Char('4'), KeyCode::Up] {
            w.on_key(&ctx, key(code));
        }
        let view = w.view(&ctx, &Styles::new(false), 80);
        let shown = ui::tests::drawn_at(view, 80, 24);
        assert!(shown.contains("› c19.mp4"), "{shown}");
        assert!(shown.contains("in the agency's portal"), "{shown}");
        assert!(!shown.contains("a.mp4"), "{shown}");
    }

    #[test]
    fn picking_the_same_folder_restores_available_agencies_and_offers_a_choice() {
        let (t, mut ctx, folder) = unfinished();
        set_states(&t, "sent", "pending");
        let path = folder.to_str().unwrap();
        let mut w = UploadWizard::new(&ctx, path);
        w.on_key(&ctx, key(KeyCode::Enter));
        for code in [
            KeyCode::Char(' '),
            KeyCode::Down,
            KeyCode::Down,
            KeyCode::Char(' '),
            KeyCode::Up,
            KeyCode::Up,
            KeyCode::Up,
            KeyCode::Enter,
        ] {
            w.on_key(&ctx, key(code));
        }
        assert_eq!(w.screen, Screen::Repeat);
        ctx.config.accounts.remove("adobe");
        for (choice, count) in [('1', 1), ('2', 2)] {
            let mut w = UploadWizard::new(&ctx, path);
            assert_eq!(
                w.chosen()[0].iter().map(|a| a.id).collect::<Vec<_>>(),
                ["shutterstock"]
            );
            w.on_key(&ctx, key(KeyCode::Enter));
            w.on_key(&ctx, key(KeyCode::Up));
            w.on_key(&ctx, key(KeyCode::Enter));
            assert!(drawn_history(&w, &ctx).contains("already sent in an unfinished upload"));
            w.on_key(&ctx, key(KeyCode::Char(choice)));
            assert_eq!(w.plan.as_ref().unwrap().previews()[0].send.len(), count);
        }
    }

    #[test]
    fn each_screen_draws_its_box_and_keys_within_80_by_24() {
        let ctx = ctx();
        let t = batch();
        let text = format!(
            "'{}' '{}'",
            t.0.join("SS").display(),
            t.0.join("DS").display()
        );
        let mut w = UploadWizard::new(&ctx, &text);
        let s = Styles::new(false);
        let (shown, height) = drawn(w.view(&ctx, &s, 80));
        assert!(shown.contains("╭─ Upload · 1/3 Choose files"), "{shown}");
        assert!(shown.contains("Del remove · Esc back"), "{shown}");
        assert!(height <= 24);
        w.on_key(&ctx, key(KeyCode::Enter));
        let (shown, _) = drawn(w.view(&ctx, &s, 80));
        assert!(
            shown.contains("Shutterstock") && shown.contains("[ ]"),
            "{shown}"
        );
        w.targets = vec![vec![true; AGENCIES.len()]; 2];
        w.grid = None;
        w.check_new(&ctx);
        let (shown, height) = drawn(w.view(&ctx, &s, 80));
        assert!(shown.contains("Adobe Stock (not tried yet)"), "{shown}");
        assert!(shown.contains("Enter or 1–4 run"), "{shown}");
        assert!(height <= 24, "{height}");
    }
}
