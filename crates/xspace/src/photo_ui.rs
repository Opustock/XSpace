// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! `/photo` keeps the reviewed plan until the user changes an option.
//! Only a read can be abandoned when the user leaves the dialog.

mod view;

#[cfg(test)]
mod tests;

use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
};

use ratatui::crossterm::event::{KeyCode, KeyEvent};
use std::sync::mpsc::TryRecvError;
use xspace_core::{i18n::Messages, paths};
use xspace_photo::{Event, Outcome, Plan, PlanError, Report, Size};

use crate::{
    context::Ctx,
    output::{Tone, out},
    photo::{job::Writer, text},
    ui::{self, FieldKey, Item, Menu, PathField, Pick, Step},
};

struct Reading {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<Result<Plan, PlanError>>>,
}

impl Drop for Reading {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

struct Writing {
    job: Writer,
    active: Option<usize>,
    finished: usize,
    last: Option<(usize, Outcome)>,
}

impl Writing {
    fn new(job: Writer) -> Self {
        Self {
            job,
            active: None,
            finished: 0,
            last: None,
        }
    }

    fn done(&mut self) -> bool {
        loop {
            match self.job.events.try_recv() {
                Ok(Event::Started(index)) => self.active = Some(index),
                Ok(Event::Finished(i, result)) => {
                    self.finished += 1;
                    self.active = None;
                    self.last = Some((i, result));
                }
                Err(TryRecvError::Empty) => return false,
                Err(TryRecvError::Disconnected) => return true,
            }
        }
    }
}

enum Screen {
    Source(PathField),
    Size(Menu),
    Output(PathField),
    Reading(Reading),
    Review(Menu),
    Confirm(Menu),
    Details(usize),
    Writing(Writing),
    Summary(Menu),
}

pub struct PhotoWizard {
    source: PathBuf,
    size: Size,
    output: Option<PathBuf>,
    screen: Screen,
    plan: Option<Arc<Plan>>,
    report: Option<Report>,
    notice: Option<String>,
}

impl PhotoWizard {
    pub fn new(ctx: &Ctx, text: &str) -> Self {
        let invalid = text.chars().any(char::is_control);
        Self {
            source: PathBuf::new(),
            size: Size::Original,
            output: None,
            screen: Screen::Source(PathField::new(if invalid { "" } else { text })),
            plan: None,
            report: None,
            notice: invalid.then(|| ctx.msgs.get("photo.single").to_owned()),
        }
    }

    pub fn busy(&self) -> bool {
        self.writing() || matches!(self.screen, Screen::Reading(_))
    }

    pub fn writing(&self) -> bool {
        matches!(self.screen, Screen::Writing(_))
    }

    pub fn dismiss(&self, ctx: &Ctx) -> Step {
        match &self.screen {
            Screen::Writing(run) => {
                run.job.request_stop();
                return Step::stay();
            }
            Screen::Reading(job) => job.stop.store(true, Ordering::Relaxed),
            _ => {}
        }
        let Some(report) = &self.report else {
            return Step::close();
        };
        let m = &ctx.msgs;
        let mut print = text::summary(m, self.plan(), report);
        print.push(out(
            Tone::Plain,
            format!(
                "{}: {}",
                m.get("photo.output"),
                text::path(self.plan().output())
            ),
        ));
        Step { print, close: true }
    }

    fn plan(&self) -> &Plan {
        self.plan.as_deref().expect("a reviewed batch")
    }

    fn source_field(&mut self) {
        self.plan = None;
        self.screen = Screen::Source(PathField::from_path(&self.source));
    }

    fn output_field(&mut self) {
        let field = self
            .output
            .as_deref()
            .map_or_else(|| PathField::new(""), PathField::from_path);
        self.screen = Screen::Output(field);
    }

    fn sizes(&mut self, m: &Messages) {
        self.plan = None;
        let mut menu = Menu::new(
            vec![
                Item::new(m.get("photo.original")),
                Item::new(m.get("photo.limit")),
                Item::new(m.get("photo.back")),
            ],
            true,
        );
        menu.selected = usize::from(self.size == Size::Max50Mp);
        self.screen = Screen::Size(menu);
    }

    fn check(&mut self, m: &Messages) {
        self.plan = None;
        self.report = None;
        let source = self.source.clone();
        let output = self.output.clone();
        let size = self.size;
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        match thread::Builder::new()
            .name("xspace-photo-review".into())
            .spawn(move || Plan::review_until(&source, output.as_deref(), size, &flag))
        {
            Ok(handle) => {
                self.screen = Screen::Reading(Reading {
                    stop,
                    handle: Some(handle),
                })
            }
            Err(_) => {
                self.sizes(m);
                self.notice = Some(m.get("upload.ui.read_failed").to_owned());
            }
        }
    }

    fn review(&mut self, m: &Messages) {
        let plan = self.plan();
        let mut items = Vec::new();
        if plan.counts().ready > 0 {
            items.push(Item::new(process_label(m, plan)));
        }
        let details = Item::new(m.get("photo.details"));
        items.push(if plan.entries().is_empty() {
            details.disabled()
        } else {
            details
        });
        for key in [
            "photo.change_size",
            "photo.change_output",
            "photo.change_source",
            "photo.check_again",
            "photo.close",
        ] {
            items.push(Item::new(m.get(key)));
        }
        let mut menu = Menu::new(items, true);
        if plan.entries().is_empty() {
            menu.selected = 3;
        }
        self.screen = Screen::Review(menu);
    }

    fn summary_menu(m: &Messages) -> Screen {
        Screen::Summary(Menu::new(
            vec![
                Item::new(m.get("photo.details")),
                Item::new(m.get("photo.close")),
            ],
            true,
        ))
    }

    fn write(&mut self, ctx: &Ctx) {
        let plan = self.plan.as_ref().unwrap();
        if plan.counts().ready == 0 {
            return;
        }
        match Writer::start(ctx, plan.clone(), Arc::default()) {
            Ok(job) => self.screen = Screen::Writing(Writing::new(job)),
            Err(_) => {
                self.review(&ctx.msgs);
                self.notice = Some(ctx.msgs.get("photo.worker").to_owned());
            }
        }
    }

    pub fn tick(&mut self, ctx: &Ctx) -> Step {
        let m = &ctx.msgs;
        match &mut self.screen {
            Screen::Reading(job) if job.handle.as_ref().is_some_and(JoinHandle::is_finished) => {
                match job.handle.take().unwrap().join() {
                    Ok(Ok(plan)) => {
                        self.plan = Some(Arc::new(plan));
                        self.review(m);
                    }
                    Ok(Err(error)) => {
                        match error {
                            PlanError::InvalidOutput | PlanError::SameDirectory => {
                                self.output_field()
                            }
                            _ => self.source_field(),
                        }
                        self.notice = Some(text::plan_error(m, error).to_owned());
                    }
                    Err(_) => {
                        self.source_field();
                        self.notice = Some(m.get("upload.ui.read_failed").to_owned());
                    }
                }
            }
            Screen::Writing(run) => {
                if !run.done() {
                    return Step::stay();
                }
                let Screen::Writing(run) =
                    std::mem::replace(&mut self.screen, Self::summary_menu(m))
                else {
                    unreachable!()
                };
                match run.job.finish(ctx, self.plan()) {
                    Ok(report) => self.report = Some(report),
                    Err(()) => {
                        return Step {
                            print: vec![out(Tone::Fail, m.get("photo.worker"))],
                            close: true,
                        };
                    }
                }
            }
            _ => {}
        }
        Step::stay()
    }

    pub fn on_paste(&mut self, ctx: &Ctx, text: &str) -> Step {
        if let Screen::Source(field) | Screen::Output(field) = &mut self.screen {
            let text = text.trim_end_matches(['\n', '\r']);
            if text.chars().any(char::is_control) {
                self.notice = Some(ctx.msgs.get("photo.single").to_owned());
            } else {
                field.paste(text);
                self.notice = None;
            }
        }
        Step::stay()
    }

    pub fn on_key(&mut self, ctx: &Ctx, key: KeyEvent) -> Step {
        let m = &ctx.msgs;
        self.notice = None;
        match &mut self.screen {
            Screen::Source(field) => match field.on_key(key) {
                FieldKey::Cancel => return Step::close(),
                FieldKey::Submit(value) => {
                    if let Some(source) = field.literal().or_else(|| single_path(&value, false)) {
                        if self.source != source {
                            self.output = None;
                        }
                        self.source = source;
                        self.sizes(m);
                    } else {
                        self.notice = Some(m.get("photo.single").to_owned());
                    }
                }
                FieldKey::None => {}
            },
            Screen::Output(field) => match field.on_key(key) {
                FieldKey::Cancel if self.plan.is_some() => self.review(m),
                FieldKey::Cancel => self.sizes(m),
                FieldKey::Submit(value) => {
                    if value.trim().is_empty() {
                        self.output = None;
                    } else if let Some(path) = field.literal().or_else(|| single_path(&value, true))
                    {
                        self.output = Some(path);
                    } else {
                        self.notice = Some(m.get("photo.single").to_owned());
                        return Step::stay();
                    }
                    self.check(m);
                }
                FieldKey::None => {}
            },
            Screen::Size(menu) => match menu.on_key(key) {
                Pick::Chose(i @ 0..=1) => {
                    self.size = if i == 0 {
                        Size::Original
                    } else {
                        Size::Max50Mp
                    };
                    self.check(m);
                }
                Pick::Back | Pick::Chose(2) => self.source_field(),
                _ => {}
            },
            Screen::Reading(_) => {
                if key.code == KeyCode::Esc {
                    self.sizes(m);
                }
            }
            Screen::Review(menu) => {
                let pick = menu.on_key(key);
                let counts = self.plan().counts();
                match pick {
                    Pick::Back => self.sizes(m),
                    Pick::Chose(i) => match i + usize::from(counts.ready == 0) {
                        0 => {
                            // Key repeats from the preceding screen must not authorize a write.
                            self.screen = Screen::Confirm(Menu::new(
                                vec![
                                    Item::new(m.get("photo.back")),
                                    Item::new(process_label(m, self.plan())),
                                    Item::new(m.get("photo.show_paths")),
                                ],
                                true,
                            ));
                        }
                        1 => self.screen = Screen::Details(0),
                        2 => self.sizes(m),
                        3 => self.output_field(),
                        4 => self.source_field(),
                        5 => self.check(m),
                        _ => return Step::close(),
                    },
                    Pick::None => {}
                }
            }
            Screen::Confirm(menu) => match menu.on_key(key) {
                Pick::Back | Pick::Chose(0) => self.review(m),
                Pick::Chose(1) => self.write(ctx),
                Pick::Chose(2) => {
                    return Step::print(text::locations(m, &self.source, self.plan().output()));
                }
                _ => {}
            },
            Screen::Details(at) => {
                let plan = self.plan.as_ref().unwrap();
                let len = plan.entries().len();
                match key.code {
                    KeyCode::Esc if self.report.is_some() => self.screen = Self::summary_menu(m),
                    KeyCode::Esc => self.review(m),
                    KeyCode::Up | KeyCode::Left => *at = (*at + len - 1) % len,
                    KeyCode::Down | KeyCode::Right => *at = (*at + 1) % len,
                    KeyCode::Home => *at = 0,
                    KeyCode::End => *at = len - 1,
                    KeyCode::Enter => {
                        let result = self.report.as_ref().map(|r| r.outcomes[*at]);
                        return Step::print(vec![text::detail(m, &plan.entries()[*at], result)]);
                    }
                    _ => {}
                }
            }
            Screen::Writing(run) => {
                if key.code == KeyCode::Esc {
                    run.job.request_stop();
                }
            }
            Screen::Summary(menu) => match menu.on_key(key) {
                Pick::Chose(0) => self.screen = Screen::Details(0),
                Pick::Back | Pick::Chose(1) => return self.dismiss(ctx),
                _ => {}
            },
        }
        Step::stay()
    }
}

fn process_label(m: &Messages, plan: &Plan) -> String {
    m.plural("photo.process", plan.counts().ready as u64)
}

fn single_path(value: &str, new_folder: bool) -> Option<PathBuf> {
    if value.trim().is_empty() || value.chars().any(char::is_control) {
        return None;
    }
    // Interpret terminal quoting before looking for a file whose name
    // literally includes the quotes.
    let explicit = value.contains('"')
        || value.matches('\'').count() >= 2
        || value.starts_with("file://")
        || (!cfg!(windows) && value.contains('\\'));
    let parts = ui::split_paths(value, cfg!(windows));
    if explicit {
        let [one] = parts.as_slice() else { return None };
        return (!one.chars().any(char::is_control)).then(|| paths::expand_home(one));
    }
    let literal = paths::expand_home(value);
    let entry = literal.symlink_metadata();
    if entry.is_ok()
        || (new_folder
            && !parts
                .iter()
                .skip(1)
                .any(|s| paths::expand_home(s).is_absolute()))
    {
        return Some(literal);
    }
    // A terminal may append a space to a dropped path. Never redirect an
    // existing name (even a dangling link) or a folder we might create.
    if !new_folder
        && literal.is_absolute()
        && let Some(source) = value.strip_suffix(' ')
        && entry.is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
    {
        let source = paths::expand_home(source);
        if source.symlink_metadata().is_ok() {
            return Some(source);
        }
    }
    (parts.len() == 1).then_some(literal)
}
