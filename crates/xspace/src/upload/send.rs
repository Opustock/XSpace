// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! The shell and scripts use the same confirmation boundary, event handling
//! and final counts. Only the script prints a line for each finished file.

use std::{
    collections::{BTreeMap, HashSet},
    path::PathBuf,
    sync::{Arc, mpsc::TryRecvError},
    time::{Duration, Instant},
};

use serde_json::json;
use xspace_core::{config, i18n::Messages, paths};
use xspace_upload::{
    agency::Agency,
    check::{Target, Trust},
    record::{Plan, Reserved, RunId},
    schedule::{Event, Failure, MAX_CONNECTIONS, Options, Outcome, Running, State, Stop},
};

use crate::{
    accounts,
    context::Ctx,
    output::{Output, Tone, out},
    reasons,
};

use super::{escaped, record_error};

pub fn has_work(plan: &Plan) -> bool {
    plan.dreamstime_csv().is_ok() && plan.previews().iter().any(|p| !p.send.is_empty())
}

pub struct Ready {
    trust: Arc<Trust>,
    targets: BTreeMap<&'static str, Target>,
    options: Options,
}

/// A long-lived shell must not send to an account since changed in another
/// window. Never silently substitute the new server for the one reviewed.
fn check_accounts(
    ctx: &Ctx,
    agencies: impl Iterator<Item = &'static Agency>,
) -> Result<(), String> {
    let dir = ctx
        .dir
        .as_deref()
        .ok_or_else(|| ctx.msgs.get("settings.no_folder").to_owned())?;
    let (saved, _) = config::load(dir);
    for agency in agencies {
        if saved.accounts.get(agency.id) != accounts::account(ctx, agency) {
            return Err(ctx
                .msgs
                .fmt("upload.account_changed", &[("agency", agency.name)]));
        }
    }
    Ok(())
}

/// Called only after confirmation. Check all destinations before opening the
/// first password, and all passwords before claiming any files.
pub fn prepare(ctx: &Ctx, plan: &Plan) -> Result<Ready, (Output, u8)> {
    let m = &ctx.msgs;
    if plan.dreamstime_csv().is_err() {
        return Err((vec![super::metadata::summary(m, plan).unwrap()], 2));
    }
    let Some(trust) = ctx.trust() else {
        return Err((vec![out(Tone::Fail, m.get("settings.no_folder"))], 1));
    };
    let mut options = Options::default();
    if let Some(n) = ctx.config.upload.as_ref().and_then(|u| u.connections) {
        if !(1..=MAX_CONNECTIONS).contains(&n) {
            let max = MAX_CONNECTIONS.to_string();
            let text = m.fmt("upload.connections", &[("max", &max)]);
            return Err((vec![out(Tone::Fail, text)], 2));
        }
        options.connections = n;
    }
    options.restart_slow = ctx
        .config
        .upload
        .as_ref()
        .and_then(|u| u.restart_slow)
        .unwrap_or(false);
    let agencies = plan
        .previews()
        .iter()
        .filter(|p| !p.send.is_empty())
        .map(|p| p.agency);
    for agency in agencies.clone() {
        if accounts::account(ctx, agency).is_none() {
            let text = m.fmt(
                "upload.no_account",
                &[("agency", agency.name), ("id", agency.id)],
            );
            return Err((vec![out(Tone::Fail, text)], 2));
        }
    }
    check_accounts(ctx, agencies.clone()).map_err(|why| (vec![out(Tone::Fail, why)], 2))?;
    let mut targets = BTreeMap::new();
    for agency in agencies {
        if ctx.shutdown.requested() {
            return Err((vec![out(Tone::Fail, m.get("shell.interrupted"))], 1));
        }
        let target = accounts::target(ctx, agency).map_err(|(mut why, rc)| {
            if rc == 1 {
                why.push(out(Tone::Dim, m.get("upload.store_hint")));
            }
            (why, rc)
        })?;
        targets.insert(agency.id, target);
    }
    Ok(Ready {
        trust,
        targets,
        options,
    })
}

impl Ready {
    pub fn start(self, ctx: &Ctx, plan: Plan) -> Result<Task, (String, u8)> {
        // A credential store prompt may have been open for a while.
        let batch = Batch::new(&plan);
        check_accounts(ctx, batch.destinations()).map_err(|why| (why, 1))?;
        let with_csv = matches!(plan.dreamstime_csv(), Ok(Some(_)));
        if ctx.shutdown.requested() {
            return Err((ctx.msgs.get("shell.interrupted").to_owned(), 1));
        }
        let reserved = plan.reserve().map_err(|e| {
            if with_csv && e.kind() == std::io::ErrorKind::InvalidInput {
                (ctx.msgs.get("upload.csv.changed").to_owned(), 2)
            } else {
                (record_error(&ctx.msgs, &e).to_owned(), 1)
            }
        })?;
        self.launch(ctx, batch, reserved).map_err(|why| (why, 1))
    }

    pub(crate) fn launch(
        self,
        ctx: &Ctx,
        batch: Batch,
        reserved: Reserved,
    ) -> Result<Task, String> {
        let run = reserved.run_id();
        // A reservation can take several disk writes, including a takeover.
        check_accounts(ctx, batch.destinations())?;
        if ctx.shutdown.requested() {
            return Err(ctx.msgs.get("shell.interrupted").to_owned());
        }
        let running = reserved
            .start(self.trust, self.targets, self.options)
            .map_err(|e| record_error(&ctx.msgs, &e).to_owned())?;
        for row in &batch.rows {
            if row.total > 0 {
                ctx.log.event(
                    "upload_start",
                    &[
                        ("agency", json!(row.agency.id)),
                        ("files", json!(row.total)),
                        ("bytes", json!(row.bytes)),
                    ],
                );
            }
        }
        Ok(Task {
            run,
            running,
            batch,
        })
    }
}

pub struct Task {
    pub run: RunId,
    running: Running,
    pub batch: Batch,
}

impl Task {
    pub fn stop(&mut self, ctx: &Ctx, how: Stop) {
        if self.batch.done() || self.batch.stop >= Some(how) {
            return;
        }
        self.batch.stop = Some(how);
        self.running.stop(how);
        let mode = match how {
            Stop::AfterCurrent => "after_current",
            Stop::Now => "now",
        };
        ctx.log.event("upload_stop", &[("reason", json!(mode))]);
    }

    pub fn poll(&mut self, ctx: &Ctx, per_file: bool) -> Output {
        let mut lines = Vec::new();
        while !self.batch.done() {
            match self.running.events.try_recv() {
                Ok(event) => self.batch.event(ctx, event, per_file, &mut lines),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => self.batch.finish(ctx, true),
            }
        }
        lines
    }
}

impl Drop for Task {
    fn drop(&mut self) {
        // Even a terminal I/O error must not let main exit in the middle of
        // cleaning up a partial file. Normal exits already saw Finished.
        if !self.batch.done() {
            self.running.stop(Stop::Now);
            while let Ok(event) = self.running.events.recv() {
                if matches!(event, Event::Finished) {
                    break;
                }
            }
        }
    }
}

#[derive(Default)]
pub struct Live {
    pub bytes: u64,
    pub bps: u64,
    pub slow: bool,
}

pub struct Row {
    pub agency: &'static Agency,
    pub total: usize,
    pub bytes: u64,
    pub sent: usize,
    pub sent_bytes: u64,
    pub failed: usize,
    pub failed_bytes: u64,
    pub active: BTreeMap<usize, Live>,
    pub blocked: Option<String>,
    busy: bool,
    held: usize,
    skipped: usize,
}

impl Row {
    pub fn transferred(&self) -> u64 {
        self.sent_bytes + self.active.values().map(|f| f.bytes).sum::<u64>()
    }

    fn remaining(&self) -> usize {
        self.total - self.sent - self.failed
    }

    fn complete(&self) -> bool {
        self.sent == self.total && self.blocked.is_none() && !self.busy && self.held == 0
    }
}

pub struct Batch {
    pub rows: Vec<Row>,
    pub files: Vec<PathBuf>,
    pub retry: HashSet<(&'static str, PathBuf)>,
    pub problems: Output,
    pub stop: Option<Stop>,
    pub record_error: bool,
    interrupted: bool,
    started: Instant,
    finished: Option<Duration>,
}

impl Batch {
    pub fn new(plan: &Plan) -> Self {
        let rows = plan
            .previews()
            .iter()
            .map(|p| {
                let n = plan.notes(p.agency);
                let held = n.missing + n.cleanup + n.unconfirmed + n.deferred;
                Row {
                    agency: p.agency,
                    total: p.send.len(),
                    bytes: p.bytes,
                    sent: 0,
                    sent_bytes: 0,
                    failed: 0,
                    failed_bytes: 0,
                    busy: n.busy,
                    held,
                    active: BTreeMap::new(),
                    blocked: None,
                    skipped: p.refused.len() + held,
                }
            })
            .collect();
        Self {
            rows,
            files: plan.scan().files.iter().map(|f| f.path.clone()).collect(),
            retry: HashSet::new(),
            problems: Vec::new(),
            stop: None,
            record_error: false,
            interrupted: false,
            started: Instant::now(),
            finished: None,
        }
    }

    fn destinations(&self) -> impl Iterator<Item = &'static Agency> + '_ {
        self.rows.iter().filter(|r| r.total > 0).map(|r| r.agency)
    }

    pub fn done(&self) -> bool {
        self.finished.is_some()
    }

    pub fn elapsed(&self) -> Duration {
        self.finished.unwrap_or_else(|| self.started.elapsed())
    }

    pub fn success(&self) -> bool {
        self.done()
            && !self.record_error
            && !self.interrupted
            && self.stop.is_none()
            && self.rows.iter().all(Row::complete)
    }

    pub fn event(&mut self, ctx: &Ctx, event: Event, per_file: bool, lines: &mut Output) {
        let m = &ctx.msgs;
        match event {
            Event::Connected { agency, took, tls } => {
                let mut fields = vec![
                    ("agency", json!(agency)),
                    ("dur_ms", json!(took.as_millis())),
                ];
                if let Some(version) = tls {
                    fields.push(("tls", json!(version.as_str())));
                }
                ctx.log.event("upload_connected", &fields);
            }
            Event::Learned { agency, key } => {
                let row = self.rows.iter().find(|r| r.agency.id == agency).unwrap();
                let server = accounts::server_text(row.agency, accounts::account(ctx, row.agency));
                let shown = format!("{} {}", key.algorithm, key.fingerprint);
                if let Some(trust) = ctx.trust() {
                    let path = paths::display(trust.known_hosts().path());
                    lines.push(out(
                        Tone::Dim,
                        m.fmt(
                            "accounts.test.key_learned",
                            &[("server", &server), ("key", &shown), ("path", &path)],
                        ),
                    ));
                }
            }
            Event::Blocked { agency, error } => {
                let row = self
                    .rows
                    .iter_mut()
                    .find(|r| r.agency.id == agency)
                    .unwrap();
                let reason = reasons::clause(ctx, &error, false);
                let text = format!("{}: {reason}", row.agency.name);
                row.blocked = Some(reason);
                self.problems.push(out(Tone::Fail, &text));
                lines.push(out(Tone::Fail, text));
                let mut fields = vec![("agency", json!(agency)), ("reason", json!(error.reason()))];
                if let Some(code) = error.code() {
                    fields.push(("code", json!(code)));
                }
                ctx.log.event("upload_blocked", &fields);
            }
            Event::File {
                agency,
                index,
                attempt,
                state,
            } => {
                let row = self
                    .rows
                    .iter_mut()
                    .find(|r| r.agency.id == agency)
                    .unwrap();
                let path = &self.files[index];
                match state {
                    State::Started => {
                        row.active.insert(index, Live::default());
                    }
                    State::Progress { bytes, bps, slow } => {
                        row.active.insert(index, Live { bytes, bps, slow });
                    }
                    State::Retrying { error, .. } => {
                        row.active.remove(&index);
                        ctx.log.event(
                            "upload_retry",
                            &[
                                ("agency", json!(agency)),
                                ("attempt", json!(attempt)),
                                ("reason", json!(error.reason())),
                            ],
                        );
                    }
                    State::Done {
                        size,
                        outcome,
                        took,
                        trickled,
                    } => {
                        row.active.remove(&index);
                        let mut fields = vec![
                            ("agency", json!(agency)),
                            ("attempt", json!(attempt)),
                            ("bytes", json!(size)),
                            ("dur_ms", json!(took.as_millis())),
                        ];
                        // Calibration data for the slow-transfer rule.
                        if trickled {
                            fields.push(("trickled", json!(true)));
                        }
                        let (tone, reason, text) = match outcome {
                            Outcome::Sent { resumed, by_size } => {
                                row.sent += 1;
                                row.sent_bytes += size;
                                if let Some(reuse) = resumed {
                                    fields.push(("resumed", json!(reuse)));
                                }
                                fields.push(("by_size", json!(by_size)));
                                fields.push(("bps", json!(rate(size, took))));
                                (Tone::Ok, "sent", m.get("upload.send.sent").to_owned())
                            }
                            Outcome::Failed(error) => {
                                row.failed += 1;
                                row.failed_bytes += size;
                                let code = error.reason();
                                if let Some(held) = error.held() {
                                    fields.push(("cause", json!(held.cause)));
                                    fields.push(("found", json!(held.found)));
                                } else {
                                    self.retry.insert((agency, path.clone()));
                                }
                                let reason = match &error {
                                    Failure::Connection(e) => {
                                        if let Some(code) = e.code() {
                                            fields.push(("code", json!(code)));
                                        }
                                        reasons::clause(ctx, e, false)
                                    }
                                    _ => m.get(&format!("net.reason.{code}")).to_owned(),
                                };
                                (
                                    Tone::Fail,
                                    code,
                                    m.fmt("upload.record.failed", &[("reason", &reason)]),
                                )
                            }
                            Outcome::Stopped => (
                                Tone::Warn,
                                "stopped",
                                m.get("upload.send.stopped").to_owned(),
                            ),
                        };
                        fields.push(("reason", json!(reason)));
                        ctx.log.event("upload_file", &fields);
                        if per_file || tone == Tone::Fail {
                            let name =
                                escaped(&path.file_name().unwrap_or_default().to_string_lossy());
                            let line = out(tone, format!("{} · {name} · {text}", row.agency.name));
                            if tone == Tone::Fail {
                                self.problems.push(line.clone());
                            }
                            if per_file {
                                lines.push(line);
                            }
                        }
                    }
                }
            }
            Event::RecordError(_) => {
                if !self.record_error {
                    self.record_error = true;
                    self.retry.clear();
                    ctx.log
                        .event("upload_error", &[("reason", json!("record"))]);
                    lines.push(out(Tone::Fail, m.get("upload.send.record_error")));
                }
            }
            Event::Finished => self.finish(ctx, false),
        }
    }

    pub fn finish(&mut self, ctx: &Ctx, interrupted: bool) {
        self.finished = Some(self.started.elapsed());
        self.interrupted = interrupted;
        // A stop can race with the final reply already in the event queue.
        if self.rows.iter().all(|row| row.sent == row.total) {
            self.stop = None;
        }
        if self.record_error || interrupted {
            self.retry.clear();
        }
        let took = self.elapsed();
        for row in self.rows.iter().filter(|r| r.total > 0) {
            let reason = if interrupted {
                "interrupted"
            } else if self.record_error {
                "record"
            } else if row.complete() {
                "ok"
            } else if self.stop.is_some() {
                "stopped"
            } else {
                "incomplete"
            };
            ctx.log.event(
                "upload_end",
                &[
                    ("agency", json!(row.agency.id)),
                    ("files", json!(row.sent)),
                    ("bytes", json!(row.sent_bytes)),
                    ("dur_ms", json!(took.as_millis())),
                    ("bps", json!(rate(row.sent_bytes, took))),
                    ("reason", json!(reason)),
                ],
            );
        }
    }

    pub fn summary(&self, m: &Messages) -> Output {
        let title = if self.interrupted || self.record_error {
            "upload.send.interrupted"
        } else if self.stop.is_some() {
            "upload.send.halted"
        } else if self.success() {
            "upload.send.finished"
        } else {
            "upload.send.incomplete"
        };
        let mut result = vec![out(
            Tone::Title,
            format!("{} · {}", m.get(title), duration(m, self.elapsed())),
        )];
        for row in &self.rows {
            if row.busy {
                result.push(out(
                    Tone::Warn,
                    format!(
                        "{}  {}",
                        row.agency.name,
                        m.get("upload.record.agency_busy")
                    ),
                ));
                continue;
            }
            let text = m.fmt(
                "upload.send.summary",
                &[
                    ("sent", &m.count(row.sent as u64)),
                    ("failed", &m.count(row.failed as u64)),
                    ("skipped", &m.count((row.skipped + row.remaining()) as u64)),
                ],
            );
            let tone = if row.failed > 0 || row.blocked.is_some() {
                Tone::Fail
            } else if row.remaining() > 0 {
                Tone::Warn
            } else {
                Tone::Plain
            };
            result.push(out(tone, format!("{}  {text}", row.agency.name)));
        }
        if self.record_error {
            result.push(out(Tone::Fail, m.get("upload.send.record_error")));
        }
        if self.interrupted {
            result.push(out(Tone::Fail, m.get("upload.send.thread_error")));
        }
        if self
            .rows
            .iter()
            .any(|r| r.remaining() > 0 || r.failed > 0 || r.held > 0)
        {
            result.push(out(Tone::Dim, m.get("upload.send.resume")));
        }
        result
    }
}

pub fn rate(bytes: u64, elapsed: Duration) -> u64 {
    if elapsed.is_zero() {
        0
    } else {
        (bytes as f64 / elapsed.as_secs_f64()) as u64
    }
}

pub fn duration(m: &Messages, elapsed: Duration) -> String {
    let secs = elapsed.as_secs();
    let seconds = m.fmt("upload.send.seconds", &[("n", &(secs % 60).to_string())]);
    if secs < 60 {
        seconds
    } else {
        m.fmt(
            "upload.send.elapsed",
            &[("minutes", &m.count(secs / 60)), ("seconds", &seconds)],
        )
    }
}
