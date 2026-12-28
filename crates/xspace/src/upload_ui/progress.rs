// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Sending, asking whether to stop and showing the final counts.

use std::time::Duration;

use super::*;
use xspace_core::i18n::Messages;
use xspace_upload::schedule::Stop;

impl UploadWizard {
    pub(super) fn send(&mut self, ctx: &Ctx) -> Step {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };
        let Some(check) = self.plan.as_ref().unwrap().csv_recheck() else {
            return self.start_upload(ctx);
        };
        let stop = Arc::new(AtomicBool::new(false));
        self.start(ctx, Some(stop.clone()), move || {
            let unchanged = !stop.load(Ordering::Relaxed) && check();
            Box::new(move |w, ctx| {
                if unchanged {
                    return w.start_upload(ctx);
                }
                w.plan.as_mut().unwrap().invalidate_csv();
                // A disabled Send doesn't say where it would go.
                w.review.items[SEND] = Item::new(ctx.msgs.get("upload.ui.send")).disabled();
                w.review.selected = 1;
                Step::stay()
            })
        })
    }

    fn start_upload(&mut self, ctx: &Ctx) -> Step {
        let plan = self.plan.as_ref().unwrap();
        let ready = match send::prepare(ctx, plan) {
            Ok(ready) => ready,
            Err((why, _)) => return Step::print(why),
        };
        let new = plan.original().is_none();
        match ready.start(ctx, self.plan.take().unwrap()) {
            Ok(task) => {
                self.task = Some(task);
                self.notice = None;
                self.screen = Screen::Sending;
            }
            Err((why, _)) => {
                if ctx.shutdown.requested() {
                    return Step::close();
                }
                let mut lines = vec![out(Tone::Fail, why)];
                // A changed reservation needs a new review, never an automatic retry.
                if self.task.is_some() {
                    self.screen = Screen::Summary;
                } else if new {
                    self.screen = Screen::Targets;
                    lines.extend(self.check_new(ctx).print);
                } else {
                    *self = Self::new(ctx, "");
                }
                return Step::print(lines);
            }
        }
        Step::stay()
    }

    pub fn busy(&self) -> bool {
        self.sending() || self.job.is_some()
    }

    fn sending(&self) -> bool {
        matches!(self.screen, Screen::Sending | Screen::Stop)
    }

    /// Sending, or reading upload records: Ctrl+C does what Esc does, and
    /// never just closes the box on them.
    pub fn keeps_open(&self) -> bool {
        self.sending() || self.job.as_ref().is_some_and(|job| job.stop.is_none())
    }

    pub fn tick(&mut self, ctx: &Ctx) -> Step {
        if self.job.is_some() {
            return self.finish(ctx, Duration::ZERO);
        }
        if !self.sending() {
            return Step::stay();
        }
        let task = self.task.as_mut().unwrap();
        let mut lines = task.poll(ctx, false);
        if task.batch.done() {
            self.screen = Screen::Summary;
            self.menu = summary_menu(&ctx.msgs, &task.batch);
            lines.extend(task.batch.summary(&ctx.msgs));
        }
        Step::print(lines)
    }

    pub(super) fn progress_key(&mut self, ctx: &Ctx, key: KeyEvent) -> Step {
        let task = self.task.as_mut().unwrap();
        match self.screen {
            Screen::Sending if key.code == KeyCode::Esc && task.batch.stop != Some(Stop::Now) => {
                self.screen = Screen::Stop;
                self.menu = stop_menu(
                    &ctx.msgs,
                    task.batch.stop.is_some() || task.batch.record_error,
                );
            }
            Screen::Stop => {
                match self.menu.on_key(key) {
                    Pick::Chose(0) => task.stop(ctx, Stop::AfterCurrent),
                    Pick::Chose(1) => task.stop(ctx, Stop::Now),
                    Pick::Chose(2) | Pick::Back => (),
                    _ => return Step::stay(),
                }
                self.screen = Screen::Sending;
            }
            Screen::Summary => match self.menu.on_key(key) {
                Pick::Chose(0) => {
                    let records = Records::new(ctx.dir.as_deref().unwrap());
                    let (run, failed) = (task.run, task.batch.retry.clone());
                    // The summary has no room for a notice, so an error is printed.
                    return self.start(ctx, None, move || {
                        let plan = records.retry(run, &failed);
                        Box::new(move |w: &mut UploadWizard, ctx: &Ctx| match plan {
                            Ok(plan) => {
                                w.show_review(ctx, plan);
                                Step::stay()
                            }
                            Err(e) => Step::print(vec![out(
                                Tone::Fail,
                                upload::record_error(&ctx.msgs, &e),
                            )]),
                        })
                    });
                }
                Pick::Chose(1) => return Step::details(task.batch.problems.clone()),
                Pick::Chose(2) | Pick::Back => return Step::close(),
                _ => (),
            },
            _ => (),
        }
        Step::stay()
    }

    pub(super) fn progress_view(&self, ctx: &Ctx, s: &Styles, inner: usize) -> View {
        let batch = &self.task.as_ref().unwrap().batch;
        match self.screen {
            Screen::Sending => progress(&ctx.msgs, batch, s, inner),
            Screen::Stop => menu_view(&ctx.msgs, None, &self.menu, s),
            Screen::Summary => menu_view(&ctx.msgs, Some(batch), &self.menu, s),
            _ => unreachable!(),
        }
    }
}

fn stop_menu(m: &Messages, stopping: bool) -> Menu {
    let after = Item::new(m.get("upload.send.after"));
    let back = if stopping {
        "upload.send.wait"
    } else {
        "upload.send.continue"
    };
    let mut menu = Menu::new(
        vec![
            if stopping { after.disabled() } else { after },
            Item::new(m.get("upload.send.now")),
            Item::new(m.get(back)),
        ],
        true,
    );
    if stopping {
        menu.selected = 2;
    }
    menu
}

fn summary_menu(m: &Messages, batch: &send::Batch) -> Menu {
    let retry = Item::new(m.fmt(
        "upload.send.retry",
        &[("count", &m.count(batch.retry.len() as u64))],
    ));
    let details = Item::new(m.get("upload.send.problems"));
    let mut menu = Menu::new(
        vec![
            if batch.retry.is_empty() {
                retry.disabled()
            } else {
                retry
            },
            if batch.problems.is_empty() {
                details.disabled()
            } else {
                details
            },
            Item::new(m.get("upload.send.close")),
        ],
        true,
    );
    menu.selected = menu.items.iter().position(|i| i.enabled).unwrap();
    menu
}

fn menu_view(m: &Messages, finished: Option<&send::Batch>, menu: &Menu, s: &Styles) -> View {
    let mut body = Vec::new();
    let (title, keys) = if let Some(batch) = finished {
        let summary = batch.summary(m);
        body.extend(summary[1..].iter().map(|line| {
            let style = match line.tone {
                Tone::Fail => s.fail,
                Tone::Warn => s.warn,
                Tone::Dim => s.dim,
                _ => Style::default(),
            };
            Line::styled(line.plain(), style)
        }));
        body.push(Line::raw(""));
        (summary[0].text.clone(), "upload.send.keys.summary")
    } else {
        (
            m.get("upload.send.stop").to_owned(),
            "upload.send.keys.stop",
        )
    };
    body.extend(menu.lines(s));
    View {
        title,
        body,
        keys: m.get(keys).to_owned(),
        cursor: None,
        focus: None,
        pinned: 0,
    }
}

pub(super) fn progress(m: &Messages, batch: &send::Batch, s: &Styles, inner: usize) -> View {
    let elapsed = batch.elapsed();
    let title = match batch.stop {
        Some(Stop::Now) => "upload.send.cleaning",
        Some(Stop::AfterCurrent) => "upload.send.finishing",
        None if batch.record_error => "upload.send.finishing",
        None => "upload.send.sending",
    };
    let mut body = Vec::new();
    for row in &batch.rows {
        if row.total == 0 {
            continue;
        }
        let bytes = row.transferred();
        let rate = send::rate(bytes, elapsed);
        let left = row.bytes.saturating_sub(bytes + row.failed_bytes);
        let eta = if rate > 0 && left > 0 && row.blocked.is_none() && batch.stop.is_none() {
            format!(
                " · ±{}",
                send::duration(m, Duration::from_secs(left.div_ceil(rate)))
            )
        } else {
            String::new()
        };
        let counts = format!("{}/{}", m.count(row.sent as u64), m.count(row.total as u64));
        let speed = m.fmt("upload.send.rate", &[("size", &m.size(rate))]);
        let name = format!("{:<13}", row.agency.name);
        let mut stats = format!(
            "{counts} · {}/{} · {speed}",
            m.size(bytes),
            m.size(row.bytes)
        );
        if ui::width(&stats) + ui::width(&eta) + ui::width(&name) + 3 <= inner {
            stats.push_str(&eta);
        }
        let room = inner
            .saturating_sub(ui::width(&name) + ui::width(&stats) + 2)
            .min(12);
        let filled = (u128::from(bytes) * room as u128 / u128::from(row.bytes.max(1))) as usize;
        let bar = format!(
            "{}{}",
            "█".repeat(filled),
            "░".repeat(room.saturating_sub(filled))
        );
        body.push(Line::raw(format!("{name}{bar}  {stats}")));
        if let Some(reason) = &row.blocked {
            body.push(Line::styled(format!("  {reason}"), s.fail));
        } else if let Some((&i, live)) = row
            .active
            .iter()
            .filter(|(_, f)| f.slow)
            .min_by_key(|(_, f)| f.bps)
        {
            let name = batch.files[i]
                .file_name()
                .unwrap_or_default()
                .to_string_lossy();
            let speed = m.fmt("upload.send.rate", &[("size", &m.size(live.bps))]);
            let text = m.fmt(
                "upload.send.slow",
                &[
                    ("speed", &speed),
                    (
                        "name",
                        &ui::fit_left(&name, inner.saturating_sub(ui::width(&speed) + 14)),
                    ),
                ],
            );
            body.push(Line::styled(format!("  {text}"), s.warn));
        }
    }
    if batch.record_error {
        body.push(Line::styled(
            m.get("upload.send.record_error").to_owned(),
            s.fail,
        ));
    }
    let keys = if batch.stop == Some(Stop::Now) {
        ""
    } else {
        m.get("upload.send.keys.sending")
    };
    View {
        title: format!("{} · {}", m.get(title), send::duration(m, elapsed)),
        body,
        keys: keys.to_owned(),
        cursor: None,
        focus: None,
        pinned: 0,
    }
}
