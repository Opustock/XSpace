// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

use std::path::Path;

use ratatui::text::Line;
use xspace_core::i18n::Messages;
use xspace_photo::{Outcome, Status};

use super::{PhotoWizard, Screen};
use crate::{
    context::Ctx,
    output::{OutLine, Tone},
    photo::text,
    ui::{self, Menu, Styles, View},
};

fn line(s: &Styles, entry: OutLine) -> Line<'static> {
    let style = match entry.tone {
        Tone::Title | Tone::Ok => s.accent,
        Tone::Dim => s.dim,
        Tone::Fail => s.fail,
        Tone::Warn => s.warn,
        Tone::Plain => Default::default(),
    };
    Line::styled(entry.plain(), style)
}

fn path(m: &Messages, key: &str, value: &Path, width: usize) -> Line<'static> {
    let label = m.get(key);
    let shown = ui::fit_left(
        &text::path(value),
        width.saturating_sub(ui::width(label) + 2),
    );
    Line::raw(format!("{label}: {shown}"))
}

fn menu(view: &mut View, choices: &Menu, s: &Styles) {
    view.body.push(Line::raw(""));
    view.focus = Some((view.body.len() + choices.selected) as u16);
    view.body.extend(choices.lines(s));
}

impl PhotoWizard {
    pub fn view(&self, ctx: &Ctx, s: &Styles, cols: u16) -> View {
        let m = &ctx.msgs;
        let width = ui::inner_width(cols);
        let mut view = View {
            title: m.get("photo.title").into(),
            body: Vec::new(),
            keys: m.get("photo.keys.menu").into(),
            cursor: None,
            focus: None,
            pinned: 0,
        };
        match &self.screen {
            Screen::Source(field) | Screen::Output(field) => {
                let (label, hint) = if matches!(self.screen, Screen::Source(_)) {
                    ("photo.source", "photo.source_hint")
                } else {
                    ("photo.output", "photo.output_hint")
                };
                let (lines, cursor) = field.lines(s, width, m.get(label));
                view.body.push(Line::styled(m.get(hint).to_owned(), s.dim));
                view.body.extend(lines);
                view.cursor = Some((1, cursor));
                view.keys = m.get("photo.keys.path").into();
            }
            Screen::Size(choices) => {
                view.title = m.get("photo.size").into();
                view.body.push(path(m, "photo.source", &self.source, width));
                view.body
                    .push(Line::styled(m.get("photo.limit_hint").to_owned(), s.dim));
                menu(&mut view, choices, s);
            }
            Screen::Reading(_) => {
                view.body.push(path(m, "photo.source", &self.source, width));
                view.body.push(Line::raw(m.get("photo.reading").to_owned()));
                view.keys = m.get("photo.keys.cancel").into();
            }
            Screen::Review(choices) | Screen::Confirm(choices) => {
                let plan = self.plan();
                view.title = m.get("photo.review").into();
                view.body.push(path(m, "photo.source", &self.source, width));
                view.body
                    .push(path(m, "photo.output", plan.output(), width));
                view.body.extend(
                    text::review(m, plan, self.size)
                        .into_iter()
                        .map(|o| line(s, o)),
                );
                if matches!(self.screen, Screen::Confirm(_)) {
                    let rejected = plan.counts().rejected;
                    let question = if rejected == 0 {
                        m.get("photo.confirm").to_owned()
                    } else {
                        m.fmt("photo.partial", &[("n", &m.count(rejected as u64))])
                    };
                    view.body.push(Line::styled(question, s.warn));
                }
                menu(&mut view, choices, s);
            }
            Screen::Details(i) => {
                let entries = self.plan().entries();
                let entry = &entries[*i];
                view.title = m.fmt(
                    "photo.item",
                    &[
                        ("n", &m.count(*i as u64 + 1)),
                        ("total", &m.count(entries.len() as u64)),
                    ],
                );
                view.body.push(Line::styled(
                    ui::fit_left(&text::name(entry), width),
                    s.selected(),
                ));
                view.body.push(line(s, text::description(m, entry, None)));
                if let Some(report) = &self.report {
                    let result = report.outcomes[*i];
                    if matches!(entry.status, Status::Ready(_)) {
                        view.body
                            .push(line(s, text::description(m, entry, Some(result))));
                    }
                }
                view.keys = m.get("photo.keys.details").into();
            }
            Screen::Writing(run) => {
                let plan = self.plan();
                let n = (run.finished + 1).min(plan.counts().ready);
                view.title = text::progress(m, n, plan.counts().ready);
                view.body
                    .push(path(m, "photo.output", plan.output(), width));
                if let Some(i) = run.active {
                    let entry = &plan.entries()[i];
                    view.body
                        .push(Line::raw(ui::fit_left(&text::name(entry), width)));
                    view.body.push(line(s, text::description(m, entry, None)));
                }
                if let Some((i, outcome)) = run.last {
                    view.body
                        .push(line(s, text::detail(m, &plan.entries()[i], Some(outcome))));
                }
                view.body.push(Line::raw(""));
                if run.job.stopping() {
                    view.body
                        .push(Line::styled(m.get("photo.stopping").to_owned(), s.warn));
                    view.keys = m.get("photo.wait").into();
                } else {
                    view.body.push(Line::styled(
                        format!("Esc · {}", m.get("photo.stop")),
                        s.selected(),
                    ));
                    view.keys = m.get("photo.keys.stop").into();
                }
            }
            Screen::Summary(choices) => {
                let plan = self.plan();
                let report = self.report.as_ref().unwrap();
                view.title = m.get("photo.summary").into();
                view.body
                    .push(path(m, "photo.output", plan.output(), width));
                view.body.extend(
                    text::summary(m, plan, report)
                        .into_iter()
                        .map(|o| line(s, o)),
                );
                if let Some(i) = report
                    .outcomes
                    .iter()
                    .rposition(|o| matches!(o, Outcome::Failed(_)))
                {
                    view.body.push(line(
                        s,
                        text::description(m, &plan.entries()[i], Some(report.outcomes[i])),
                    ));
                }
                view.keys = m.get("photo.keys.close").into();
                menu(&mut view, choices, s);
            }
        }
        if let Some(note) = &self.notice {
            view.body.push(Line::styled(note.clone(), s.fail));
        }
        view
    }
}
