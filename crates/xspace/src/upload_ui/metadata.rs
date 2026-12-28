// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Optional Dreamstime metadata. A path being edited isn't a change to the
//! review until the user submits it. A failed check never selects originals.

#[cfg(test)]
mod tests;

use std::sync::{Arc, atomic::AtomicBool};

use super::*;
use crate::upload::metadata::{filename, rows, summary};

impl UploadWizard {
    pub(super) fn begin_review(&mut self, ctx: &Ctx, plan: Plan) {
        if let Some(old) = plan.original() {
            // A retry may have nothing left to send to Dreamstime.
            self.csv = old
                .dreamstime_csv()
                .filter(|_| plan.has_dreamstime_videos())
                .map(PathBuf::from);
        }
        self.check_csv(ctx, plan);
    }

    fn check_csv(&mut self, ctx: &Ctx, mut plan: Plan) {
        let Some(path) = self.csv.clone() else {
            // With no CSV due, only the in-memory history check remains.
            let _ = plan.check_metadata(None, &AtomicBool::new(false));
            self.checked(ctx, plan);
            return;
        };
        let stop = Arc::new(AtomicBool::new(false));
        self.start(ctx, Some(stop.clone()), move || {
            let _ = plan.check_metadata(Some(&path), &stop);
            Box::new(move |w, ctx| {
                w.checked(ctx, plan);
                Step::stay()
            })
        });
    }

    fn checked(&mut self, ctx: &Ctx, plan: Plan) {
        let editable = (plan.original().is_none() && plan.has_dreamstime_videos())
            || (self.csv.is_some() && !matches!(plan.dreamstime_csv(), Ok(None)));
        let agencies = plan
            .previews()
            .iter()
            .filter(|p| !p.send.is_empty())
            .count();
        self.review = review_menu(ctx, send::has_work(&plan), agencies, editable);
        self.plan = Some(plan);
        self.screen = Screen::Review;
        self.notice = None;
    }

    fn change_csv(&mut self, ctx: &Ctx, path: Option<PathBuf>) {
        self.field = None;
        self.csv = path;
        // Invalidate the old preview before launching a cancellable check. Esc
        // during the check now lands on the same screen as Back from review.
        let plan = self.leave_review(ctx);
        self.check_csv(ctx, plan);
    }

    pub(super) fn open_metadata(&mut self, ctx: &Ctx) {
        let m = &ctx.msgs;
        let locked = self.plan.as_ref().unwrap().original().is_some();
        let plain = Item::new(m.get("upload.csv.originals"));
        let choose = if locked {
            "upload.csv.locate"
        } else {
            "upload.csv.embed"
        };
        let mut items = vec![
            if locked { plain.disabled() } else { plain },
            Item::new(m.get(choose)),
        ];
        if self.csv.is_some() {
            items.push(Item::new(m.get("upload.csv.recheck")));
            let plan = self.plan.as_ref().unwrap();
            if matches!(plan.dreamstime_csv(), Ok(Some(_))) && rows(plan).next().is_some() {
                items.push(Item::new(m.get("upload.csv.pairs")));
            }
        }
        self.csv_menu = Menu::new(items, true);
        self.csv_menu.selected = usize::from(self.csv.is_some());
        self.screen = Screen::Metadata;
    }

    pub(super) fn paste_csv(&mut self, ctx: &Ctx, text: &str) {
        let text = text.trim();
        if text.chars().any(char::is_control) {
            self.notice = Some((Tone::Fail, ctx.msgs.get("upload.csv.single").into()));
        } else {
            self.field.as_mut().unwrap().paste(text);
            self.notice = None;
        }
    }

    pub(super) fn metadata_key(&mut self, ctx: &Ctx, key: KeyEvent) -> Step {
        match self.screen {
            Screen::Metadata => match self.csv_menu.on_key(key) {
                Pick::Chose(0) => self.change_csv(ctx, None),
                Pick::Chose(1) => {
                    self.field = Some(PathField::new(""));
                    self.notice = None;
                    self.screen = Screen::CsvPath;
                }
                Pick::Chose(2) => self.change_csv(ctx, self.csv.clone()),
                Pick::Chose(3) => self.screen = Screen::Pair(0),
                Pick::Back => self.screen = Screen::Review,
                _ => (),
            },
            Screen::CsvPath => match self.field.as_mut().unwrap().on_key(key) {
                FieldKey::Cancel => {
                    self.field = None;
                    self.notice = None;
                    self.screen = Screen::Metadata;
                }
                FieldKey::Submit(text) => {
                    let text = text.trim();
                    let whole = paths::expand_home(text);
                    let path = if whole.exists() && !text.is_empty() {
                        whole
                    } else if let [one] = ui::split_paths(text, cfg!(windows)).as_slice() {
                        paths::expand_home(one)
                    } else {
                        self.notice = Some((Tone::Fail, ctx.msgs.get("upload.csv.single").into()));
                        return Step::stay();
                    };
                    self.change_csv(ctx, Some(path));
                }
                FieldKey::None => (),
            },
            Screen::Pair(at) => {
                let plan = self.plan.as_ref().unwrap();
                let count = rows(plan).count();
                match key.code {
                    KeyCode::Esc => self.screen = Screen::Metadata,
                    KeyCode::Up | KeyCode::Left => {
                        self.screen = Screen::Pair((at + count - 1) % count)
                    }
                    KeyCode::Down | KeyCode::Right => self.screen = Screen::Pair((at + 1) % count),
                    KeyCode::Enter => {
                        let lines = pair(ctx, plan, at, 76)
                            .into_iter()
                            .map(|text| out(Tone::Plain, text))
                            .collect();
                        return Step::details(lines);
                    }
                    _ => (),
                }
            }
            _ => unreachable!(),
        }
        Step::stay()
    }

    pub(super) fn metadata_lines(&self, ctx: &Ctx, s: &Styles, inner: usize) -> Vec<Line<'static>> {
        let plan = self.plan.as_ref().unwrap();
        let mut lines = Vec::new();
        if let Some(summary) = summary(&ctx.msgs, plan) {
            let failed = summary.tone == Tone::Fail;
            if failed && let Some(path) = &self.csv {
                lines.push(Line::styled(ui::fit_left(&filename(path), inner), s.dim));
            }
            let style = if failed { s.fail } else { s.accent };
            lines.extend(
                wrap(&summary.text, inner)
                    .into_iter()
                    .take(4)
                    .map(|t| Line::styled(t, style)),
            );
        } else if plan.has_dreamstime_videos() {
            lines.push(Line::styled(
                ctx.msgs.get("upload.csv.plain").to_owned(),
                s.dim,
            ));
        }
        lines
    }

    pub(super) fn metadata_view(&self, ctx: &Ctx, s: &Styles, inner: usize) -> View {
        let m = &ctx.msgs;
        let plan = self.plan.as_ref().unwrap();
        let mut cursor = None;
        let mut body = Vec::new();
        let mut title = m.get("upload.csv.title").to_owned();
        let keys = match self.screen {
            Screen::Metadata => {
                body.extend(self.metadata_lines(ctx, s, inner));
                if plan.original().is_some() {
                    body.push(Line::styled(m.get("upload.csv.locked").to_owned(), s.dim));
                }
                body.push(Line::raw(""));
                body.extend(self.csv_menu.lines(s));
                "upload.csv.keys.menu"
            }
            Screen::CsvPath => {
                body.push(Line::raw(m.get("upload.csv.columns").to_owned()));
                if let Some(path) = &self.csv {
                    body.push(Line::styled(ui::fit_left(&filename(path), inner), s.dim));
                }
                let (lines, col) =
                    self.field
                        .as_ref()
                        .unwrap()
                        .lines(s, inner, m.get("upload.csv.field"));
                cursor = Some((body.len() as u16, col));
                body.extend(lines);
                if let Some((_, notice)) = &self.notice {
                    body.push(Line::styled(notice.clone(), s.fail));
                }
                "upload.csv.keys.field"
            }
            Screen::Pair(at) => {
                title = format!(
                    "{title} · {}/{}",
                    m.count((at + 1) as u64),
                    m.count(rows(plan).count() as u64)
                );
                let lines = pair(ctx, plan, at, inner);
                let more = lines.len() > 16;
                body.extend(lines.into_iter().take(16).map(Line::raw));
                if more {
                    body.push(Line::styled(m.get("upload.csv.more").to_owned(), s.dim));
                }
                "upload.csv.keys.pair"
            }
            _ => unreachable!(),
        };
        let keys = if self.screen == Screen::Metadata {
            ui::numbered_keys(m, m.get(keys), self.csv_menu.items.len())
        } else {
            m.get(keys).to_owned()
        };
        View {
            title,
            body,
            keys,
            cursor,
            focus: None,
            pinned: 0,
        }
    }
}

/// Render only the requested row. Large spreadsheets don't belong in the
/// terminal's scrollback, and a quoted field can itself span several lines.
fn pair(ctx: &Ctx, plan: &Plan, at: usize, width: usize) -> Vec<String> {
    let m = &ctx.msgs;
    let (i, row) = rows(plan).nth(at).unwrap();
    let name = filename(&plan.scan().files[i].path);
    let mut lines = wrap(
        &m.fmt(
            "upload.csv.row",
            &[("line", &m.count(row.line as u64)), ("file", &name)],
        ),
        width,
    );
    let keywords = row.keywords().collect::<Vec<_>>();
    for text in [
        m.fmt(
            "upload.csv.video_title",
            &[("text", &upload::escaped(row.title()))],
        ),
        m.fmt(
            "upload.csv.description",
            &[("text", &upload::escaped(row.description()))],
        ),
        m.fmt(
            "upload.csv.keywords",
            &[
                ("count", &m.count(keywords.len() as u64)),
                ("text", &upload::escaped(&keywords.join(", "))),
            ],
        ),
    ] {
        lines.extend(wrap(&text, width));
    }
    lines
}

fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    let mut used = 0;
    for word in text.split_inclusive(' ') {
        if !line.is_empty() && used + ui::width(word) > width {
            lines.push(std::mem::take(&mut line));
            used = 0;
        }
        for c in word.chars() {
            let n = ui::width(c.encode_utf8(&mut [0; 4]));
            if !line.is_empty() && used + n > width {
                lines.push(std::mem::take(&mut line));
                used = 0;
            }
            line.push(c);
            used += n;
        }
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}
