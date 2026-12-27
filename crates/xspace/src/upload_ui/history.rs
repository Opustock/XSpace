// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! The unfinished uploads at the entrance to `/upload`.

use std::io;

use super::*;
use crate::output::Output;
use xspace_upload::{
    agency,
    record::{Entry, Status},
};

fn sources(ctx: &Ctx, upload: &Upload, width: usize) -> String {
    let sources = upload.sources();
    let shown = sources.len().min(2);
    let more = if sources.len() > shown {
        format!(
            " · {}",
            ctx.msgs.fmt(
                "upload.more",
                &[("count", &ctx.msgs.count((sources.len() - shown) as u64))]
            )
        )
    } else {
        String::new()
    };
    let room = width.saturating_sub(ui::width(&more) + 3 * (shown - 1)) / shown;
    let names = sources
        .iter()
        .take(shown)
        .map(|s| ui::fit_left(&upload::escaped(&paths::display(&s.path)), room))
        .collect::<Vec<_>>();
    format!("{}{more}", names.join(" · "))
}

fn summary(upload: &Upload) -> Vec<String> {
    upload
        .files()
        .iter()
        .map(|(id, entries)| {
            let sent = entries.iter().filter(|e| e.status == Status::Sent).count();
            format!(
                "{} {sent}/{}",
                agency::find(id).unwrap().name,
                entries.len()
            )
        })
        .collect()
}

/// The files the user has to look for at the agency.
fn unsettled(upload: &Upload) -> Vec<(&'static Agency, &Entry)> {
    upload
        .files()
        .iter()
        .flat_map(|(id, entries)| {
            let agency = agency::find(id).unwrap();
            entries.iter().map(move |e| (agency, e))
        })
        .filter(|(_, e)| e.status.unsettled())
        .collect()
}

/// The file's name, and under it its agency, size and what is known.
fn held_lines(ctx: &Ctx, agency: &Agency, file: &Entry, width: usize) -> [String; 2] {
    let m = &ctx.msgs;
    let name = file.path.file_name().unwrap_or_default().to_string_lossy();
    let why = match file.status {
        Status::Cleanup => "upload.record.cleanup",
        Status::Unconfirmed => "upload.record.unconfirmed",
        _ => "net.reason.exists",
    };
    [
        ui::fit_left(&upload::escaped(&name), width),
        format!("{} · {} · {}", agency.name, m.size(file.size), m.get(why)),
    ]
}

fn details(ctx: &Ctx, upload: &Upload) -> Output {
    let m = &ctx.msgs;
    let mut lines = vec![out(Tone::Title, upload::date(upload.created_ms()))];
    for (id, entries) in upload.files() {
        lines.push(out(Tone::Title, agency::find(id).unwrap().name));
        for file in entries {
            let (tone, status) = match &file.status {
                Status::Sent => (Tone::Ok, m.get("upload.record.sent").to_string()),
                Status::Pending => (Tone::Dim, m.get("upload.record.pending").into()),
                Status::Missing => (Tone::Warn, m.get("upload.record.missing").into()),
                Status::Unconfirmed => (Tone::Warn, m.get("upload.record.unconfirmed").into()),
                Status::Cleanup => (Tone::Warn, m.get("upload.record.cleanup").into()),
                Status::Failed(code) => {
                    let key = format!("net.reason.{code}");
                    let reason = if m.get(&key) == key {
                        m.get("net.reason.internal")
                    } else {
                        m.get(&key)
                    };
                    (
                        Tone::Fail,
                        m.fmt("upload.record.failed", &[("reason", reason)]),
                    )
                }
            };
            let path = upload::escaped(&paths::display(&file.path));
            lines.push(out(
                tone,
                format!("{path} · {} · {status}", m.size(file.size)),
            ));
        }
    }
    lines
}

impl UploadWizard {
    pub(super) fn record_error(&mut self, ctx: &Ctx, error: &io::Error) {
        self.notice = Some((Tone::Fail, upload::record_error(&ctx.msgs, error).into()));
    }

    /// Previews the sources as chosen, first asking whether to send again
    /// what an unfinished upload has sent.
    pub(super) fn check_new(&mut self, ctx: &Ctx) -> Step {
        let dir = ctx.dir.clone();
        let sources = self.sources.clone();
        let targets = self.chosen();
        if !targets.iter().flatten().any(|a| a.id == "dreamstime") {
            self.csv = None;
        }
        self.after(
            ctx,
            move || {
                Plan::new(dir.as_deref(), &sources, &targets, Mode::Remaining)
                    .map(|plan| (plan, sources, targets))
            },
            |w, ctx, (plan, sources, targets)| w.offer(ctx, plan, &sources, &targets),
        )
    }

    fn offer(
        &mut self,
        ctx: &Ctx,
        plan: Plan,
        sources: &[Source],
        targets: &[Vec<&'static Agency>],
    ) -> io::Result<()> {
        if let Some(dir) = &ctx.dir {
            Records::new(dir).remember(sources, targets)?;
        }
        if plan
            .previews()
            .iter()
            .any(|p| plan.notes(p.agency).sent > 0)
        {
            self.menu = Menu::new(
                [
                    "upload.record.remaining",
                    "upload.record.all",
                    "upload.ui.back",
                ]
                .iter()
                .map(|key| Item::new(ctx.msgs.get(key)))
                .collect(),
                true,
            );
            self.screen = Screen::Repeat;
            self.plan = Some(plan);
        } else {
            self.show_review(ctx, plan);
        }
        Ok(())
    }

    pub(super) fn show_review(&mut self, ctx: &Ctx, plan: Plan) {
        if self.task.is_none()
            && let Some(updated) = plan.original()
        {
            self.history[self.selected] = updated.clone();
        }
        if self.screen == Screen::Repeat {
            self.screen = Screen::Targets;
            self.plan = None;
        }
        self.begin_review(ctx, plan);
    }

    pub(super) fn actions(&mut self, ctx: &Ctx) {
        let m = &ctx.msgs;
        let forget = Item::new(m.get("upload.record.forget"));
        let count = unsettled(&self.history[self.selected]).len();
        let check = Item::new(m.fmt("upload.record.check", &[("count", &m.count(count as u64))]));
        self.menu = Menu::new(
            vec![
                Item::new(m.get("upload.record.remaining")),
                Item::new(m.get("upload.record.all")),
                Item::new(m.get("upload.ui.details")),
                if count == 0 { check.disabled() } else { check },
                if self.history[self.selected].missing() == 0 {
                    forget.disabled()
                } else {
                    forget
                },
                Item::new(m.get("upload.record.discard")),
                Item::new(m.get("upload.ui.back")),
            ],
            true,
        );
        self.screen = Screen::Actions;
    }

    fn check_held(&mut self, at: usize) {
        let files = unsettled(&self.history[self.selected]);
        self.menu = Menu::new(files.iter().map(|_| Item::new("")).collect(), false);
        self.menu.selected = at.min(files.len() - 1);
        self.screen = Screen::Held;
    }

    /// Back to the files still to check, or to the upload when none are left.
    fn settled(&mut self, ctx: &Ctx, at: usize, updated: Upload) -> Step {
        if updated.finished() {
            *self = Self::new(ctx, "");
            let text = ctx.msgs.get("upload.record.finished");
            return Step::print(vec![out(Tone::Ok, text)]);
        }
        let left = unsettled(&updated).len();
        self.history[self.selected] = updated;
        if left == 0 {
            self.actions(ctx);
        } else {
            self.check_held(at);
        }
        Step::stay()
    }

    fn confirm(&mut self, ctx: &Ctx, missing: bool) {
        let action = if missing {
            "upload.record.forget"
        } else {
            "upload.record.discard"
        };
        self.menu = Menu::new(
            vec![
                Item::new(ctx.msgs.get("upload.record.cancel")),
                Item::new(ctx.msgs.get(action)),
            ],
            true,
        );
        self.screen = Screen::Confirm { missing };
    }

    pub(super) fn history_key(&mut self, ctx: &Ctx, key: KeyEvent) -> io::Result<Step> {
        self.notice = None;
        let records = || ctx.dir.as_deref().map(Records::new).unwrap();
        match self.screen {
            Screen::History => {
                let n = self.history.len() + 1;
                match key.code {
                    KeyCode::Esc => return Ok(Step::close()),
                    KeyCode::Up => self.selected = (self.selected + n - 1) % n,
                    KeyCode::Down => self.selected = (self.selected + 1) % n,
                    KeyCode::Enter if self.selected == n - 1 => {
                        self.csv = None;
                        self.screen = Screen::Sources;
                        self.field = Some(PathField::new(""));
                    }
                    KeyCode::Enter => {
                        let (records, upload) = (records(), self.history[self.selected].clone());
                        let selected = self.selected;
                        return Ok(self.after(
                            ctx,
                            move || records.inspect(&upload),
                            move |w, ctx, updated| {
                                w.history[selected] = updated;
                                w.actions(ctx);
                                Ok(())
                            },
                        ));
                    }
                    KeyCode::Delete | KeyCode::Backspace if self.selected < n - 1 => {
                        self.confirm(ctx, false)
                    }
                    _ => (),
                }
            }
            Screen::Actions => match self.menu.on_key(key) {
                Pick::Chose(i @ 0..=1) => {
                    let mode = if i == 0 { Mode::Remaining } else { Mode::All };
                    let (records, upload) = (records(), self.history[self.selected].clone());
                    return Ok(self.after(
                        ctx,
                        move || records.resume(&upload, mode),
                        |w, ctx, plan| {
                            w.show_review(ctx, plan);
                            Ok(())
                        },
                    ));
                }
                Pick::Chose(2) => {
                    return Ok(Step::details(details(ctx, &self.history[self.selected])));
                }
                Pick::Chose(3) => self.check_held(0),
                Pick::Chose(4) => self.confirm(ctx, true),
                Pick::Chose(5) => self.confirm(ctx, false),
                Pick::Chose(6) | Pick::Back => self.screen = Screen::History,
                _ => (),
            },
            Screen::Held => match self.menu.on_key(key) {
                Pick::Chose(at) => {
                    self.menu = Menu::new(
                        [
                            "upload.record.arrived",
                            "upload.record.again",
                            "upload.record.later",
                        ]
                        .iter()
                        .map(|key| Item::new(ctx.msgs.get(key)))
                        .collect(),
                        true,
                    );
                    // Enter pressed twice must not decide anything.
                    self.menu.selected = 2;
                    self.screen = Screen::Settle(at);
                }
                Pick::Back => self.actions(ctx),
                Pick::None => (),
            },
            Screen::Settle(at) => match self.menu.on_key(key) {
                Pick::Chose(i @ 0..=1) => {
                    let upload = &self.history[self.selected];
                    let (agency, file) = unsettled(upload)[at];
                    let updated = records().settle(upload, agency.id, &file.path, i == 0)?;
                    return Ok(self.settled(ctx, at, updated));
                }
                Pick::Back | Pick::Chose(_) => self.check_held(at),
                Pick::None => (),
            },
            Screen::Confirm { missing } => match self.menu.on_key(key) {
                Pick::Chose(1) => {
                    let current = &self.history[self.selected];
                    if missing {
                        records().discard_missing(current)?;
                    } else {
                        records().discard(current)?;
                    }
                    *self = Self::new(ctx, "");
                }
                Pick::Back | Pick::Chose(0) if missing => self.actions(ctx),
                Pick::Back | Pick::Chose(0) => self.screen = Screen::History,
                _ => (),
            },
            Screen::Repeat => match self.menu.on_key(key) {
                Pick::Chose(0) => {
                    let plan = self.plan.take().unwrap();
                    self.show_review(ctx, plan);
                }
                Pick::Chose(1) => {
                    let dir = ctx.dir.clone();
                    let (sources, targets) = (self.sources.clone(), self.chosen());
                    return Ok(self.after(
                        ctx,
                        move || Plan::new(dir.as_deref(), &sources, &targets, Mode::All),
                        |w, ctx, plan| {
                            w.show_review(ctx, plan);
                            Ok(())
                        },
                    ));
                }
                Pick::Back | Pick::Chose(2) => {
                    self.plan = None;
                    self.screen = Screen::Targets;
                }
                _ => (),
            },
            _ => unreachable!(),
        }
        Ok(Step::stay())
    }

    /// The title, the keys, and for a list that can scroll the line to keep in
    /// sight.
    pub(super) fn history_view(
        &self,
        ctx: &Ctx,
        s: &Styles,
        body: &mut Vec<Line<'static>>,
        inner: usize,
    ) -> (&'static str, &'static str, Option<u16>) {
        let m = &ctx.msgs;
        match self.screen {
            Screen::History => {
                body.push(Line::styled(
                    m.get("upload.record.unfinished").to_owned(),
                    s.dim,
                ));
                // Two agencies per line leave room for a four-agency upload.
                let start = self.selected.saturating_sub(5);
                for (i, record) in self.history.iter().enumerate().skip(start).take(6) {
                    let (mark, style) = if i == self.selected {
                        ("› ", s.selected())
                    } else {
                        ("  ", Style::default())
                    };
                    let date = upload::date(record.created_ms());
                    for (row, pair) in summary(record).chunks(2).enumerate() {
                        let prefix = if row == 0 {
                            format!("{mark}{date}  ")
                        } else {
                            " ".repeat(date.len() + 4)
                        };
                        body.push(Line::styled(format!("{prefix}{}", pair.join(" · ")), style));
                    }
                    body.push(Line::styled(
                        format!("  {}", sources(ctx, record, inner.saturating_sub(2))),
                        s.dim,
                    ));
                }
                let (mark, style) = if self.selected == self.history.len() {
                    ("› ", s.selected())
                } else {
                    ("  ", Style::default())
                };
                body.push(Line::styled(
                    format!("{mark}{}", m.get("upload.record.new")),
                    style,
                ));
                ("upload.record.title", "upload.record.keys.list", None)
            }
            Screen::Held => {
                body.push(Line::styled(m.get("upload.record.look").to_owned(), s.warn));
                body.push(Line::raw(""));
                let mut focus = None;
                for (i, (agency, file)) in unsettled(&self.history[self.selected])
                    .into_iter()
                    .enumerate()
                {
                    let (mark, style) = if i == self.menu.selected {
                        focus = Some(body.len() as u16);
                        ("› ", s.selected())
                    } else {
                        ("  ", Style::default())
                    };
                    let [name, about] = held_lines(ctx, agency, file, inner.saturating_sub(2));
                    body.push(Line::styled(format!("{mark}{name}"), style));
                    body.push(Line::styled(format!("  {about}"), s.dim));
                }
                (
                    "upload.record.check_title",
                    "upload.record.keys.held",
                    focus,
                )
            }
            Screen::Settle(at) => {
                let (agency, file) = unsettled(&self.history[self.selected])[at];
                let [name, about] = held_lines(ctx, agency, file, inner);
                body.push(Line::raw(name));
                body.push(Line::styled(about, s.dim));
                body.push(Line::raw(""));
                let mut hints = Vec::new();
                if file.status.held() {
                    hints.extend(["upload.record.late", "upload.record.twice"]);
                }
                if file.status != Status::Unconfirmed {
                    hints.push("upload.record.partial");
                }
                for hint in hints {
                    body.push(Line::styled(m.get(hint).to_owned(), s.warn));
                }
                body.push(Line::raw(""));
                body.extend(self.menu.lines(s));
                (
                    "upload.record.check_title",
                    "upload.record.keys.settle",
                    None,
                )
            }
            Screen::Actions | Screen::Confirm { .. } => {
                let upload = &self.history[self.selected];
                body.push(Line::styled(upload::date(upload.created_ms()), s.dim));
                body.push(Line::raw(sources(ctx, upload, inner)));
                for pair in summary(upload).chunks(2) {
                    body.push(Line::raw(pair.join(" · ")));
                }
                if upload.missing() != 0 {
                    body.push(Line::styled(
                        format!(
                            "{}: {}",
                            m.get("upload.record.missing"),
                            m.count(upload.missing() as u64)
                        ),
                        s.warn,
                    ));
                }
                for (status, key) in [
                    (Status::Unconfirmed, "upload.record.unconfirmed"),
                    (Status::Cleanup, "upload.record.cleanup"),
                ] {
                    let count = upload
                        .files()
                        .values()
                        .flatten()
                        .filter(|e| e.status == status)
                        .count();
                    if count > 0 {
                        body.push(Line::styled(
                            format!("{}: {}", m.get(key), m.count(count as u64)),
                            s.warn,
                        ));
                    }
                }
                if upload.files().values().flatten().any(|e| e.status.held()) {
                    body.push(Line::styled(m.get("upload.record.hold").to_owned(), s.warn));
                }
                if let Screen::Confirm { missing } = self.screen {
                    body.push(Line::styled(
                        m.get("upload.record.only_record").to_owned(),
                        s.dim,
                    ));
                    body.extend(self.menu.lines(s));
                    let title = if missing {
                        "upload.record.confirm_missing"
                    } else {
                        "upload.record.confirm"
                    };
                    (title, "upload.record.keys.confirm", None)
                } else {
                    body.push(Line::raw(""));
                    body.extend(self.menu.lines(s));
                    (
                        "upload.record.unfinished",
                        "upload.record.keys.actions",
                        None,
                    )
                }
            }
            Screen::Repeat => {
                body.push(Line::raw(m.get("upload.record.repeat").to_owned()));
                body.extend(self.menu.lines(s));
                ("upload.record.title", "upload.ui.keys.review", None)
            }
            _ => unreachable!(),
        }
    }
}
