// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Reading folders and upload records on a thread of their own, so a large
//! folder never freezes the box.

use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, RecvTimeoutError},
    },
    time::{Duration, Instant},
};

use super::*;

/// What a job found, as a change to make to the wizard.
pub(super) type Apply = Box<dyn FnOnce(&mut UploadWizard, &Ctx) -> Step + Send>;

/// How long a job may take before the box says it's reading: long enough
/// for a small folder to show up at once.
const WAIT: Duration = Duration::from_millis(150);

pub(super) struct Job {
    done: mpsc::Receiver<Apply>,
    started: Instant,
    /// Only a job that changes nothing on disk can be dropped, with Esc. It
    /// is told to stop through this flag, and what it found is never applied.
    pub(super) stop: Option<Arc<AtomicBool>>,
}

impl UploadWizard {
    /// Runs `work` on a thread of its own, then applies what it returns.
    pub(super) fn start(
        &mut self,
        ctx: &Ctx,
        stop: Option<Arc<AtomicBool>>,
        work: impl FnOnce() -> Apply + Send + 'static,
    ) -> Step {
        let (tx, rx) = mpsc::channel();
        // Tests wait for every job, unless one holds it back to see the wait.
        #[cfg(test)]
        let (gate, wait) = match self.gate.take() {
            Some(gate) => (Some(gate), WAIT),
            None => (None, Duration::from_secs(60)),
        };
        #[cfg(not(test))]
        let wait = WAIT;
        std::thread::spawn(move || {
            #[cfg(test)]
            if let Some(gate) = gate {
                let _ = gate.recv();
            }
            let _ = tx.send(work());
        });
        self.job = Some(Job {
            done: rx,
            started: Instant::now(),
            stop,
        });
        self.finish(ctx, wait)
    }

    /// Applies what the job found, if it comes within `wait`.
    pub(super) fn finish(&mut self, ctx: &Ctx, wait: Duration) -> Step {
        let Some(job) = &self.job else {
            return Step::stay();
        };
        match job.done.recv_timeout(wait) {
            Ok(apply) => {
                self.job = None;
                apply(self, ctx)
            }
            Err(RecvTimeoutError::Timeout) => Step::stay(),
            // Its thread panicked, and the crash report has the rest.
            Err(RecvTimeoutError::Disconnected) => {
                self.job = None;
                let text = ctx.msgs.get("upload.ui.read_failed");
                // The summary has no room for a notice.
                if self.screen == Screen::Summary {
                    return Step::print(vec![out(Tone::Fail, text)]);
                }
                self.notice = Some((Tone::Fail, text.into()));
                Step::stay()
            }
        }
    }

    /// While a job runs, the only key is Esc, for a job that can be dropped.
    pub(super) fn job_key(&mut self, key: KeyEvent) -> Step {
        if key.code == KeyCode::Esc
            && let Some(stop) = self.job.as_ref().and_then(|job| job.stop.as_ref())
        {
            stop.store(true, Ordering::Relaxed);
            self.job = None;
        }
        Step::stay()
    }

    /// The line of keys while a job runs, with how long it has taken so far.
    pub(super) fn reading(&self, ctx: &Ctx) -> Option<String> {
        let job = self.job.as_ref()?;
        let key = if job.stop.is_some() {
            "upload.ui.reading_stop"
        } else {
            "upload.ui.reading"
        };
        let seconds = job.started.elapsed().as_secs().to_string();
        Some(ctx.msgs.fmt(key, &[("seconds", &seconds)]))
    }

    /// Lists the files in `sources`, then shows them with their agencies.
    /// Until then the list stays as it was, and Esc keeps it so.
    pub(super) fn read_sources(
        &mut self,
        ctx: &Ctx,
        sources: Vec<Source>,
        targets: Vec<Vec<bool>>,
        to_next: bool,
    ) -> Step {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        self.start(ctx, Some(stop), move || {
            let scan = scan::scan_until(&sources, &stopped);
            Box::new(move |w: &mut UploadWizard, _: &Ctx| {
                if let Some(scan) = scan {
                    w.sources = sources;
                    w.targets = targets;
                    w.scan = scan;
                    if to_next {
                        w.cursor = w.index_of(Row::Next);
                    }
                }
                Step::stay()
            })
        })
    }

    /// Runs `work`, which reads upload records, then `then` with what it
    /// found. Such a job can't be dropped: a record it changes must not be
    /// left behind the one the wizard holds.
    pub(super) fn after<T: Send + 'static>(
        &mut self,
        ctx: &Ctx,
        work: impl FnOnce() -> io::Result<T> + Send + 'static,
        then: impl FnOnce(&mut UploadWizard, &Ctx, T) -> io::Result<()> + Send + 'static,
    ) -> Step {
        self.start(ctx, None, move || {
            let found = work();
            Box::new(move |w: &mut UploadWizard, ctx: &Ctx| {
                if let Err(e) = found.and_then(|found| then(w, ctx, found)) {
                    w.record_error(ctx, &e);
                }
                Step::stay()
            })
        })
    }
}
