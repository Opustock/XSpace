// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread::{self, JoinHandle},
    time::Instant,
};

use serde_json::json;
use xspace_photo::{Event, Plan, Report, Stop};

use super::text::Totals;
use crate::context::Ctx;

/// Both interfaces wait for the event stream to close, then join the worker.
/// Even a terminal error must not leave a writer running behind the shell.
pub struct Writer {
    pub events: Receiver<Event>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<Report>>,
    started: Instant,
}

impl Writer {
    pub fn start(ctx: &Ctx, plan: Arc<Plan>, stop: Arc<AtomicBool>) -> io::Result<Self> {
        let files = plan.counts().ready;
        let writer = Self::spawn(stop, move |stop, tx| {
            plan.write(&stop, |event| {
                let _ = tx.send(event);
            })
        })?;
        ctx.log.event("photo_start", &[("files", json!(files))]);
        Ok(writer)
    }

    pub(super) fn spawn(
        stop: Arc<AtomicBool>,
        run: impl FnOnce(Arc<AtomicBool>, Sender<Event>) -> Report + Send + 'static,
    ) -> io::Result<Self> {
        let (tx, events) = mpsc::channel();
        let flag = stop.clone();
        let started = Instant::now();
        let handle = thread::Builder::new()
            .name("xspace-photo".into())
            .spawn(move || run(flag, tx))?;
        Ok(Self {
            events,
            stop,
            handle: Some(handle),
            started,
        })
    }

    pub fn request_stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    pub fn stopping(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    pub fn finish(mut self, ctx: &Ctx, plan: &Plan) -> Result<Report, ()> {
        let report = self.handle.take().unwrap().join().map_err(|_| ());
        let (reason, totals) = match &report {
            Ok(report) => {
                let totals = Totals::new(plan, report);
                let reason = match report.stop {
                    Some(Stop::Requested) => "stopped",
                    Some(_) => "failed",
                    None if totals.failed != 0 || totals.left != 0 => "failed",
                    None => "ok",
                };
                (reason, totals)
            }
            Err(()) => ("interrupted", Totals::default()),
        };
        ctx.log.event(
            "photo_end",
            &[
                ("reason", json!(reason)),
                ("files", json!(totals.saved)),
                ("bytes", json!(totals.bytes)),
                ("dur_ms", json!(self.started.elapsed().as_millis() as u64)),
            ],
        );
        report
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            self.request_stop();
            let _ = handle.join();
        }
    }
}
