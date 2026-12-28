// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

use std::path::Path;

use ratatui::{style::Style, text::Line};
use xspace_core::i18n::Messages;
use xspace_photo::{Outcome, Status};

use super::{PhotoWizard, Screen, Settings};
use crate::{
    anim,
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

fn step_banner(m: &Messages, step: &str, s: &Styles) -> Line<'static> {
    Line::styled(m.get(step).to_string(), s.dim)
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
            Screen::Source(field) => {
                view.title = m.get("photo.step.source").into();
                view.body.push(step_banner(m, "photo.steps.source", s));
                view.body.push(Line::raw(""));
                view.body
                    .push(Line::styled(m.get("photo.source_hint").to_owned(), s.dim));
                view.body
                    .push(Line::styled(m.get("photo.source_detail").to_owned(), s.dim));
                view.body.push(Line::raw(""));
                let (lines, cursor) = field.lines(s, width, m.get("photo.source"));
                view.body.extend(lines);
                view.cursor = Some((5, cursor));
                view.keys = m.get("photo.keys.path").into();
            }
            Screen::Settings(settings) => {
                view.title = m.get("photo.step.settings").into();
                view.body.push(step_banner(m, "photo.steps.settings", s));
                view.body.push(path(m, "photo.source", &self.source, width));
                view.body.push(Line::raw(""));
                view.body
                    .push(Line::styled(m.get("photo.size").to_owned(), s.selected()));
                let sizes = view.body.len();
                view.body.extend(size_lines(m, s, settings));
                view.body
                    .push(Line::styled(m.get("photo.limit_hint").to_owned(), s.dim));
                view.body.push(Line::raw(""));
                view.body
                    .push(Line::styled(m.get("photo.output").to_owned(), s.selected()));
                let output_row = view.body.len();
                let mark = if settings.focus == Settings::OUTPUT {
                    "› "
                } else {
                    "  "
                };
                if let Some(field) = &settings.draft {
                    let (lines, cursor) = field.lines(s, width, m.get("photo.output"));
                    let start = view.body.len() as u16;
                    view.body.extend(lines);
                    view.cursor = Some((start, cursor));
                    view.keys = m.get("photo.keys.path").into();
                } else {
                    let shown = self
                        .output
                        .as_deref()
                        .map_or_else(|| text::path(&self.default_output()), text::path);
                    view.body.push(Line::styled(
                        format!("{mark}{}", ui::fit_left(&shown, width.saturating_sub(2))),
                        if settings.focus == Settings::OUTPUT {
                            s.selected()
                        } else {
                            Style::default()
                        },
                    ));
                    view.body
                        .push(Line::styled(m.get("photo.output_hint").to_owned(), s.dim));
                    view.body.push(Line::raw(""));
                    view.body.push(Line::styled(
                        m.fmt(
                            "photo.settings",
                            &[("size", text::size_label(m, self.size))],
                        ),
                        s.dim,
                    ));
                    view.body.push(Line::raw(""));
                    let continue_row = view.body.len();
                    let cont = settings.focus == Settings::CONTINUE;
                    let back = settings.focus == Settings::BACK;
                    view.body.push(Line::styled(
                        format!(
                            "{}{}",
                            if cont { "› " } else { "  " },
                            m.get("photo.continue")
                        ),
                        if cont {
                            s.selected()
                        } else {
                            Default::default()
                        },
                    ));
                    view.body.push(Line::styled(
                        format!("{}{}", if back { "› " } else { "  " }, m.get("photo.back")),
                        if back {
                            s.selected()
                        } else {
                            Default::default()
                        },
                    ));
                    view.focus = Some(match settings.focus {
                        Settings::OUTPUT => output_row,
                        Settings::CONTINUE => continue_row,
                        Settings::BACK => continue_row + 1,
                        index => sizes + index,
                    } as u16);
                    view.keys = m.get("photo.keys.settings").into();
                }
            }
            Screen::Reading(_) => {
                view.title = m.get("photo.step.preview").into();
                view.body.push(step_banner(m, "photo.steps.preview", s));
                view.body.push(path(m, "photo.source", &self.source, width));
                view.body.push(Line::raw(""));
                view.body.push(Line::styled(
                    format!("{}  {}", anim::spinner(), m.get("photo.reading")),
                    s.accent,
                ));
                view.body.push(Line::styled(
                    m.get("photo.reading_detail").to_owned(),
                    s.dim,
                ));
                view.keys = m.get("photo.keys.cancel").into();
            }
            Screen::Preview(choices) | Screen::Confirm(choices) => {
                let plan = self.plan();
                let confirming = matches!(self.screen, Screen::Confirm(_));
                view.title = if confirming {
                    m.get("photo.step.confirm").into()
                } else {
                    m.get("photo.step.preview").into()
                };
                view.body.push(step_banner(
                    m,
                    if confirming {
                        "photo.steps.confirm"
                    } else {
                        "photo.steps.preview"
                    },
                    s,
                ));
                view.body.push(path(m, "photo.source", &self.source, width));
                view.body
                    .push(path(m, "photo.output", plan.output(), width));
                view.body.extend(
                    text::review(m, plan, self.size)
                        .into_iter()
                        .map(|o| line(s, o)),
                );
                // At 80×24 the workspace leaves 17 body rows. Keep the paths and
                // warnings above the menu; Details already lists every file.
                if !confirming && let Some(first) = plan.entries().first() {
                    let label = m.get("photo.files");
                    let name = ui::fit_left(
                        &text::name(first),
                        width.saturating_sub(ui::width(label) + 2),
                    );
                    view.body.push(Line::raw(format!("{label}: {name}")));
                    if plan.entries().len() > 1 {
                        view.body.push(Line::styled(
                            m.fmt(
                                "photo.more_files",
                                &[("n", &m.count((plan.entries().len() - 1) as u64))],
                            ),
                            s.dim,
                        ));
                    }
                }
                if confirming {
                    let rejected = plan.counts().rejected;
                    let question = if rejected == 0 {
                        m.get("photo.confirm").to_owned()
                    } else {
                        m.fmt("photo.partial", &[("n", &m.count(rejected as u64))])
                    };
                    view.body.push(Line::raw(""));
                    view.body.push(Line::styled(question, s.warn));
                }
                menu(&mut view, choices, s);
                if confirming {
                    view.keys = m.get("photo.keys.confirm").into();
                }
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
                let ready = plan.counts().ready.max(1);
                let n = (run.finished + 1).min(plan.counts().ready);
                view.title = text::progress(m, n, plan.counts().ready);
                view.body.push(step_banner(m, "photo.steps.write", s));
                view.body
                    .push(path(m, "photo.output", plan.output(), width));
                view.body.push(Line::raw(""));
                let bar = ui::progress_bar(run.finished, ready, width.clamp(8, 32));
                view.body.push(Line::styled(
                    format!("{}  {bar}  {n}/{}", anim::spinner(), plan.counts().ready),
                    s.accent,
                ));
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
                let counts = text::Totals::new(plan, report);
                let complete = report.stop.is_none()
                    && counts.saved > 0
                    && counts.failed == 0
                    && counts.left == 0;
                if complete {
                    view.body.push(step_banner(m, "photo.steps.done", s));
                }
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
                if complete {
                    view.body
                        .push(Line::styled(m.get("photo.done_hint").to_owned(), s.ok));
                }
                view.keys = m.get("photo.keys.close").into();
                menu(&mut view, choices, s);
            }
        }
        if let Some(note) = &self.notice {
            view.body.push(Line::styled(note.clone(), s.fail));
        }
        if let Screen::Preview(choices) | Screen::Confirm(choices) | Screen::Summary(choices) =
            &self.screen
        {
            view.keys = ui::numbered_keys(m, &view.keys, choices.items.len());
        }
        view
    }
}

fn size_lines(m: &Messages, s: &Styles, settings: &Settings) -> Vec<Line<'static>> {
    let options = [
        (Settings::ORIGINAL, "photo.original"),
        (Settings::LIMIT, "photo.limit"),
    ];
    options
        .into_iter()
        .map(|(i, key)| {
            let here = settings.focus == i;
            let chosen = settings.size_sel == i;
            let mark = if here { "› " } else { "  " };
            let radio = if chosen { "(•)" } else { "( )" };
            Line::styled(
                format!("{mark}{radio} {}", m.get(key)),
                if here {
                    s.selected()
                } else {
                    Default::default()
                },
            )
        })
        .collect()
}
