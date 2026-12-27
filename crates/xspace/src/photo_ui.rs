// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! `/photo` as a guided full-screen flow: source, size and folder, preview,
//! confirm, progress, then results. The reviewed plan stays until an option
//! changes. Only a read can be abandoned when the user leaves.

mod view;

#[cfg(test)]
mod tests;

use std::{
    path::{Path, PathBuf},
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

/// Settings: size, output folder, then Continue or Back.
struct Settings {
    size_sel: usize,
    output: PathField,
    focus: usize,
    editing: bool,
    custom_output: bool,
}

impl Settings {
    const ORIGINAL: usize = 0;
    const LIMIT: usize = 1;
    const OUTPUT: usize = 2;
    const CONTINUE: usize = 3;
    const BACK: usize = 4;
    const ROWS: usize = 5;
}

enum Screen {
    Source(PathField),
    Settings(Settings),
    Reading(Reading),
    Preview(Menu),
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

    fn default_output(&self) -> PathBuf {
        default_output(&self.source, self.size)
    }

    fn settings_screen(&mut self) {
        self.plan = None;
        let shown = self.output.clone().unwrap_or_else(|| self.default_output());
        let mut settings = Settings {
            size_sel: usize::from(self.size == Size::Max50Mp),
            output: PathField::from_path(&shown),
            focus: Settings::CONTINUE,
            editing: false,
            custom_output: self.output.is_some(),
        };
        if !settings.custom_output {
            settings.output = PathField::new("");
        }
        self.screen = Screen::Settings(settings);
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
                self.settings_screen();
                self.notice = Some(m.get("upload.ui.read_failed").to_owned());
            }
        }
    }

    fn preview(&mut self, m: &Messages) {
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
        for key in ["photo.change_settings", "photo.check_again", "photo.close"] {
            items.push(Item::new(m.get(key)));
        }
        let mut menu = Menu::new(items, true);
        if plan.entries().is_empty() || plan.counts().ready == 0 {
            menu.selected = usize::from(plan.counts().ready == 0);
        }
        self.screen = Screen::Preview(menu);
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
                self.preview(&ctx.msgs);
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
                        self.preview(m);
                    }
                    Ok(Err(error)) => {
                        match error {
                            PlanError::InvalidOutput | PlanError::SameDirectory => {
                                self.settings_screen();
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
        let text = text.trim_end_matches(['\n', '\r']);
        match &mut self.screen {
            Screen::Source(field) => {
                if text.chars().any(char::is_control) {
                    self.notice = Some(ctx.msgs.get("photo.single").to_owned());
                } else {
                    field.paste(text);
                    self.notice = None;
                }
            }
            Screen::Settings(settings) => {
                if text.chars().any(char::is_control) {
                    self.notice = Some(ctx.msgs.get("photo.single").to_owned());
                } else {
                    settings.editing = true;
                    settings.focus = Settings::OUTPUT;
                    settings.custom_output = true;
                    settings.output.paste(text);
                    self.notice = None;
                }
            }
            _ => {}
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
                        self.settings_screen();
                    } else {
                        self.notice = Some(m.get("photo.single").to_owned());
                    }
                }
                FieldKey::None => {}
            },
            Screen::Settings(_) => self.settings_key(m, key),
            Screen::Reading(_) => {
                if key.code == KeyCode::Esc {
                    self.settings_screen();
                }
            }
            Screen::Preview(menu) => {
                let pick = menu.on_key(key);
                let counts = self.plan().counts();
                match pick {
                    Pick::Back => self.settings_screen(),
                    Pick::Chose(i) => match i + usize::from(counts.ready == 0) {
                        0 => {
                            self.screen = Screen::Confirm(Menu::new(
                                vec![
                                    Item::new(m.get("photo.back")),
                                    Item::new(process_label(m, self.plan())),
                                ],
                                true,
                            ));
                        }
                        1 => self.screen = Screen::Details(0),
                        2 => self.settings_screen(),
                        3 => self.check(m),
                        _ => return Step::close(),
                    },
                    Pick::None => {}
                }
            }
            Screen::Confirm(menu) => match menu.on_key(key) {
                Pick::Back | Pick::Chose(0) => self.preview(m),
                Pick::Chose(1) => self.write(ctx),
                _ => {}
            },
            Screen::Details(at) => {
                let plan = self.plan.as_ref().unwrap();
                let len = plan.entries().len();
                match key.code {
                    KeyCode::Esc if self.report.is_some() => self.screen = Self::summary_menu(m),
                    KeyCode::Esc => self.preview(m),
                    KeyCode::Up | KeyCode::Left => *at = (*at + len - 1) % len,
                    KeyCode::Down | KeyCode::Right => *at = (*at + 1) % len,
                    KeyCode::Home => *at = 0,
                    KeyCode::End => *at = len - 1,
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

    fn settings_key(&mut self, m: &Messages, key: KeyEvent) {
        let Screen::Settings(settings) = &mut self.screen else {
            return;
        };
        if settings.editing {
            match settings.output.on_key(key) {
                FieldKey::Cancel => {
                    settings.editing = false;
                    if settings.output.input.text().trim().is_empty() {
                        settings.custom_output = false;
                    }
                }
                FieldKey::Submit(value) => {
                    if value.trim().is_empty() {
                        settings.custom_output = false;
                        settings.editing = false;
                        self.output = None;
                    } else if settings
                        .output
                        .literal()
                        .or_else(|| single_path(&value, true))
                        .is_some()
                    {
                        settings.custom_output = true;
                        settings.editing = false;
                    } else {
                        self.notice = Some(m.get("photo.single").to_owned());
                    }
                }
                FieldKey::None => {}
            }
            return;
        }
        match key.code {
            KeyCode::Esc => self.source_field(),
            KeyCode::Up => {
                settings.focus = (settings.focus + Settings::ROWS - 1) % Settings::ROWS;
            }
            KeyCode::Down | KeyCode::Tab => {
                settings.focus = (settings.focus + 1) % Settings::ROWS;
            }
            KeyCode::Char('1') => {
                settings.size_sel = Settings::ORIGINAL;
                self.size = Size::Original;
            }
            KeyCode::Char('2') => {
                settings.size_sel = Settings::LIMIT;
                self.size = Size::Max50Mp;
            }
            KeyCode::Enter => match settings.focus {
                Settings::ORIGINAL => {
                    settings.size_sel = Settings::ORIGINAL;
                    self.size = Size::Original;
                    settings.focus = Settings::CONTINUE;
                }
                Settings::LIMIT => {
                    settings.size_sel = Settings::LIMIT;
                    self.size = Size::Max50Mp;
                    settings.focus = Settings::CONTINUE;
                }
                Settings::OUTPUT => {
                    settings.editing = true;
                    if !settings.custom_output {
                        settings.output = PathField::new("");
                    }
                }
                Settings::CONTINUE => {
                    let size_sel = settings.size_sel;
                    let custom = settings.custom_output;
                    let literal = settings.output.literal();
                    let text = settings.output.input.text().to_string();
                    self.size = if size_sel == Settings::LIMIT {
                        Size::Max50Mp
                    } else {
                        Size::Original
                    };
                    if custom {
                        if text.trim().is_empty() {
                            self.output = None;
                        } else if let Some(path) = literal.or_else(|| single_path(&text, true)) {
                            self.output = Some(path);
                        }
                    } else {
                        self.output = None;
                    }
                    self.check(m);
                }
                _ => self.source_field(),
            },
            _ => {}
        }
    }
}

fn default_output(source: &Path, size: Size) -> PathBuf {
    let root = if source.is_file() {
        source.parent().unwrap_or(source)
    } else {
        source
    };
    root.join(match size {
        Size::Original => "Edited",
        Size::Max50Mp => "Edited-50MP",
    })
}

fn process_label(m: &Messages, plan: &Plan) -> String {
    m.plural("photo.process", plan.counts().ready as u64)
}

fn single_path(value: &str, new_folder: bool) -> Option<PathBuf> {
    if value.trim().is_empty() || value.chars().any(char::is_control) {
        return None;
    }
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
