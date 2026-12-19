// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! `/upload` in the shell: choose folders and files, choose the agencies for
//! each, then check what each agency would get. Sending comes in a later
//! version, so for now the last screen only previews.

use std::{collections::HashSet, path::PathBuf};

use ratatui::{
    crossterm::event::{KeyCode, KeyEvent},
    style::Style,
    text::Line,
};
use xspace_core::paths;
use xspace_upload::{
    agency::{AGENCIES, Agency},
    preview::{self, AgencyPreview},
    scan::{self, Scan, Source},
};

use crate::{
    accounts,
    context::Ctx,
    output::{Tone, out},
    ui::{self, FieldKey, Grid, GridKey, Item, Menu, PathField, Pick, Step, Styles, View},
    upload,
};

#[derive(Debug, Clone, Copy, PartialEq)]
enum Screen {
    Sources,
    Targets,
    Review,
}

/// A line on the first screen.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Row {
    Source(usize),
    Subfolders(usize),
    Add,
    Next,
}

/// The review screen's choices, in order.
const SEND: usize = 0;
const DETAILS: usize = 1;
const BACK: usize = 2;

pub struct UploadWizard {
    screen: Screen,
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
}

impl UploadWizard {
    /// The first screen, holding the paths in `text` (what followed `/upload`),
    /// or waiting for one to be typed.
    pub fn new(ctx: &Ctx, text: &str) -> UploadWizard {
        let mut wizard = UploadWizard {
            screen: Screen::Sources,
            sources: Vec::new(),
            scan: Scan::default(),
            targets: Vec::new(),
            columns: Vec::new(),
            cursor: 0,
            field: None,
            notice: None,
            grid: None,
            review: review_menu(ctx),
        };
        if !wizard.add(ctx, text) {
            wizard.field = Some(PathField::new(""));
        }
        wizard.cursor = wizard.index_of(Row::Next);
        wizard
    }

    /// Adds the paths in `text` that exist. True when any was added.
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
        let mut added = false;
        let mut missing = Vec::new();
        for path in candidates {
            if !path.exists() {
                missing.push(paths::display(&path));
                continue;
            }
            let path = std::path::absolute(&path).unwrap_or(path);
            added = true;
            if self.sources.iter().any(|s| s.path == path) {
                continue;
            }
            self.sources.push(Source {
                path,
                subfolders: false,
            });
            self.targets.push(vec![false; AGENCIES.len()]);
        }
        self.scan = scan::scan(&self.sources);
        self.notice = (!missing.is_empty()).then(|| {
            let text = ctx
                .msgs
                .fmt("upload.ui.not_found", &[("path", &missing.join(", "))]);
            (Tone::Fail, text)
        });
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

    fn previews(&self) -> Vec<AgencyPreview> {
        preview::preview(&self.scan.files, &self.chosen())
    }

    pub fn on_key(&mut self, ctx: &Ctx, key: KeyEvent) -> Step {
        match self.screen {
            Screen::Sources => self.sources_key(ctx, key),
            Screen::Targets => self.targets_key(ctx, key),
            Screen::Review => self.review_key(ctx, key),
        }
    }

    /// A drop or a paste adds its paths; in an open field, an empty field takes
    /// them the same way and a field being typed in takes the text.
    pub fn on_paste(&mut self, ctx: &Ctx, text: &str) -> Step {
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
            (KeyCode::Esc, _) => return Step::close(),
            (KeyCode::Up, _) => self.cursor = (self.cursor + rows.len() - 1) % rows.len(),
            (KeyCode::Down, _) => self.cursor = (self.cursor + 1) % rows.len(),
            (KeyCode::Enter, Row::Add) => {
                self.field = Some(PathField::new(""));
                self.notice = None;
            }
            (KeyCode::Enter, Row::Next) => self.open_targets(ctx),
            (KeyCode::Enter | KeyCode::Char(' '), Row::Subfolders(i)) => {
                self.sources[i].subfolders = !self.sources[i].subfolders;
                self.scan = scan::scan(&self.sources);
            }
            (KeyCode::Delete | KeyCode::Backspace, Row::Source(i) | Row::Subfolders(i)) => {
                self.sources.remove(i);
                self.targets.remove(i);
                self.scan = scan::scan(&self.sources);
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
            .map(|s| paths::display(&s.path))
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
                self.review = review_menu(ctx);
                self.screen = Screen::Review;
                self.notice = None;
            }
        }
        Step::stay()
    }

    fn review_key(&mut self, ctx: &Ctx, key: KeyEvent) -> Step {
        match self.review.on_key(key) {
            Pick::Chose(DETAILS) => {
                let bases: Vec<PathBuf> = self.sources.iter().map(|s| s.path.clone()).collect();
                let mut lines = vec![out(Tone::Title, ctx.msgs.get("upload.title"))];
                lines.extend(upload::report(&ctx.msgs, &bases, &self.scan, &self.previews()).0);
                Step::print(lines)
            }
            Pick::Chose(BACK) | Pick::Back => {
                self.screen = Screen::Targets;
                Step::stay()
            }
            _ => Step::stay(),
        }
    }

    pub fn view(&self, ctx: &Ctx, s: &Styles, cols: u16) -> View {
        let m = &ctx.msgs;
        let inner = ui::inner_width(cols);
        let mut body = Vec::new();
        let mut cursor = None;
        let (title, keys) = match self.screen {
            Screen::Sources => {
                for (n, row) in self.rows().into_iter().enumerate() {
                    let here = self.field.is_none() && n == self.cursor;
                    let mark = if here { "› " } else { "  " };
                    let style = if here { s.selected() } else { Style::default() };
                    match row {
                        Row::Source(i) => {
                            let report = &self.scan.sources[i];
                            let detail = m.fmt(
                                "upload.ui.source",
                                &[
                                    ("files", &m.plural("upload.files", report.files as u64)),
                                    ("size", &m.size(report.bytes)),
                                ],
                            );
                            let room = inner.saturating_sub(ui::width(&detail) + 4);
                            let path = ui::fit_left(&paths::display(&self.sources[i].path), room);
                            let line = ui::spread(&format!("{mark}{path}"), &detail, inner);
                            body.push(Line::styled(line, style));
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
                                s.dim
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
                if let Some(grid) = &self.grid {
                    body.extend(grid.lines(s, inner, m.get("upload.ui.next")));
                }
                ("upload.ui.title.targets", "upload.ui.keys.targets")
            }
            Screen::Review => {
                body.extend(self.review_lines(ctx, s));
                body.push(Line::raw(""));
                body.extend(self.review.lines(s));
                ("upload.ui.title.review", "upload.ui.keys.review")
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
        }
    }

    /// One line per agency with what it would get, and a line under it for what
    /// it wouldn't.
    fn review_lines(&self, ctx: &Ctx, s: &Styles) -> Vec<Line<'static>> {
        let m = &ctx.msgs;
        let previews = self.previews();
        let names: Vec<String> = previews
            .iter()
            .map(|p| {
                if p.agency.tested {
                    p.agency.name.to_string()
                } else {
                    format!("{} ({})", p.agency.name, m.get("upload.ui.untested"))
                }
            })
            .collect();
        let column = names.iter().map(|n| ui::width(n)).max().unwrap_or(0) + 2;
        let mut lines = Vec::new();
        for (p, name) in previews.iter().zip(names) {
            let summary = if p.send.is_empty() {
                m.get("upload.ui.nothing").to_string()
            } else {
                m.fmt(
                    "upload.ui.source",
                    &[
                        ("files", &m.plural("upload.files", p.send.len() as u64)),
                        ("size", &m.size(p.bytes)),
                    ],
                )
            };
            let pad = " ".repeat(column - ui::width(&name));
            lines.push(Line::raw(format!("{name}{pad}{summary}")));
            let mut notes = Vec::new();
            if !p.refused.is_empty() {
                let files = m.plural("upload.files", p.refused.len() as u64);
                notes.push(m.fmt("upload.ui.refused", &[("files", &files)]));
            }
            let cautioned: HashSet<usize> = p.cautions.iter().map(|(i, _)| *i).collect();
            if !cautioned.is_empty() {
                notes.push(m.plural("upload.ui.cautions", cautioned.len() as u64));
            }
            if !notes.is_empty() {
                lines.push(Line::styled(format!("  {}", notes.join(" · ")), s.warn));
            }
        }
        lines
    }
}

fn review_menu(ctx: &Ctx) -> Menu {
    let m = &ctx.msgs;
    let items = vec![
        Item::new(m.get("upload.ui.send"))
            .detail(m.get("upload.ui.send_later"))
            .disabled(),
        Item::new(m.get("upload.ui.details")),
        Item::new(m.get("upload.ui.back")),
    ];
    let mut menu = Menu::new(items, true);
    debug_assert_eq!(menu.items.len(), 3, "SEND, DETAILS and BACK");
    menu.selected = if menu.items[SEND].enabled {
        SEND
    } else {
        DETAILS
    };
    menu
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::tests::{TempDir, key, text_of};
    use std::path::MAIN_SEPARATOR;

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
        assert!(text.contains("Shutterstock  1 file · 1.2 MB"), "{text}");
        assert!(text.contains("  1 file not sent"), "{text}");
        assert!(text.contains("Dreamstime    1 file · 2.0 MB"), "{text}");
        assert!(
            text.contains("1. Send") && text.contains("not in this version yet"),
            "{text}"
        );
        assert!(text.contains("› 2. See the details"), "{text}");
        // Send can't be chosen yet; the details go to the scrollback.
        assert!(w.on_key(&ctx, key(KeyCode::Char('1'))).print.is_empty());
        let step = w.on_key(&ctx, key(KeyCode::Char('2')));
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
    fn next_needs_files() {
        let ctx = ctx();
        let t = TempDir::new();
        let mut w = UploadWizard::new(&ctx, &t.0.display().to_string());
        w.on_key(&ctx, key(KeyCode::Enter));
        assert_eq!(w.screen, Screen::Sources);
        assert!(screen(&w, &ctx).contains("with files to send first"));
    }

    fn drawn(view: View) -> (String, u16) {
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
        assert!(shown.contains("Del remove · Esc cancel"), "{shown}");
        assert!(height <= 24);
        w.on_key(&ctx, key(KeyCode::Enter));
        let (shown, _) = drawn(w.view(&ctx, &s, 80));
        assert!(
            shown.contains("Shutterstock") && shown.contains("[ ]"),
            "{shown}"
        );
        w.targets = vec![vec![true; AGENCIES.len()]; 2];
        w.grid = None;
        w.screen = Screen::Review;
        let (shown, height) = drawn(w.view(&ctx, &s, 80));
        assert!(shown.contains("Adobe Stock (not tried yet)"), "{shown}");
        assert!(shown.contains("↑↓ or 1–3 pick"), "{shown}");
        assert!(height <= 24, "{height}");
    }
}
