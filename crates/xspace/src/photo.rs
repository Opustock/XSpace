// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! `xspace photo`. The shell uses the same review, writer and result messages.

pub mod job;
mod terminal;
pub mod text;

#[cfg(test)]
pub(crate) mod tests;

use std::{
    io,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::RecvTimeoutError,
    },
    time::Duration,
};

use xspace_core::paths;
use xspace_photo::{Event, Plan, PlanError, Size};

use crate::{
    cli_help,
    context::Ctx,
    output::{self, Output, Tone, out},
};
use job::Writer;

#[derive(clap::Args)]
pub struct Request {
    #[arg(value_name = "FOLDER|FILE", help = cli_help("photo.help.source"))]
    source: PathBuf,
    #[arg(long, value_name = "MP", value_parser = ["50"], help = cli_help("photo.help.limit"))]
    max_mp: Option<String>,
    #[arg(long, value_name = "FOLDER", help = cli_help("photo.help.output"))]
    output: Option<PathBuf>,
    #[arg(long, help = cli_help("photo.help.preview"))]
    dry_run: bool,
    #[arg(long, help = cli_help("photo.help.yes"))]
    yes: bool,
}

pub fn run(ctx: &Ctx, request: &Request, terminal: bool, color: bool) -> u8 {
    let stop = Arc::new(AtomicBool::new(false));
    let Ok(say) = terminal::printer(color, stop.clone()) else {
        output::print(&vec![out(Tone::Fail, ctx.msgs.get("photo.worker"))], color);
        return 1;
    };
    run_with(
        ctx,
        request,
        terminal,
        stop,
        terminal::listen,
        say,
        terminal::prompt,
    )
}

fn run_with<L, Receipt>(
    ctx: &Ctx,
    request: &Request,
    terminal: bool,
    stop: Arc<AtomicBool>,
    listen: impl FnOnce(Arc<AtomicBool>) -> io::Result<L>,
    mut say: impl FnMut(&Output) -> Receipt,
    ask: impl FnOnce(&mut dyn FnMut() -> Receipt, &AtomicBool) -> io::Result<String>,
) -> u8 {
    let m = &ctx.msgs;
    let Ok(_listener) = listen(stop.clone()) else {
        stop.store(true, Ordering::Relaxed);
        say(&vec![out(Tone::Fail, m.get("photo.signal"))]);
        return 1;
    };
    let size = if request.max_mp.is_some() {
        Size::Max50Mp
    } else {
        Size::Original
    };
    let expand = |p: &PathBuf| {
        p.to_str()
            .map(paths::expand_home)
            .unwrap_or_else(|| p.clone())
    };
    let source = expand(&request.source);
    let output = request.output.as_ref().map(expand);
    let plan = match Plan::review_until(&source, output.as_deref(), size, &stop) {
        Ok(plan) => Arc::new(plan),
        Err(e) => {
            say(&vec![out(Tone::Fail, text::plan_error(m, e))]);
            return if e == PlanError::Cancelled { 1 } else { 2 };
        }
    };
    let counts = plan.counts();
    let mut preview = vec![out(Tone::Title, m.get("photo.review"))];
    preview.extend(text::locations(m, &source, plan.output()));
    preview.extend(text::review(m, &plan, size));
    say(&preview);
    for entry in plan.entries() {
        if stop.load(Ordering::Relaxed) {
            say(&vec![out(Tone::Warn, m.get("accounts.cli.cancelled"))]);
            return 1;
        }
        say(&vec![text::detail(m, entry, None)]);
    }
    if stop.load(Ordering::Relaxed) {
        say(&vec![out(Tone::Warn, m.get("accounts.cli.cancelled"))]);
        return 1;
    }
    if request.dry_run {
        say(&vec![out(Tone::Dim, m.get("photo.preview"))]);
    }
    if counts.ready + counts.existing + counts.rejected == 0 {
        return 2;
    }
    if request.dry_run || counts.ready == 0 {
        return u8::from(counts.rejected > 0 || stop.load(Ordering::Relaxed));
    }
    if !request.yes {
        if !terminal {
            say(&vec![out(Tone::Fail, m.get("photo.need_yes"))]);
            return 2;
        }
        if counts.rejected > 0 {
            say(&vec![out(
                Tone::Warn,
                m.fmt("photo.partial", &[("n", &m.count(counts.rejected as u64))]),
            )]);
        }
        let mut question = || say(&vec![out(Tone::Title, m.get("photo.prompt"))]);
        if !ask(&mut question, &stop)
            .is_ok_and(|s| s.trim().eq_ignore_ascii_case(m.get("photo.yes")))
        {
            say(&vec![out(Tone::Dim, m.get("accounts.cli.cancelled"))]);
            return 1;
        }
    }
    if stop.load(Ordering::Relaxed) {
        say(&vec![out(Tone::Warn, m.get("accounts.cli.cancelled"))]);
        return 1;
    }
    let Ok(writer) = Writer::start(ctx, plan.clone(), stop.clone()) else {
        say(&vec![out(Tone::Fail, m.get("photo.worker"))]);
        return 1;
    };
    let rc = drive(ctx, &plan, writer, |lines| {
        say(lines);
    });
    // The writer can finish before stdout reports a broken pipe.
    rc.max(u8::from(stop.load(Ordering::Relaxed)))
}

fn drive(ctx: &Ctx, plan: &Plan, writer: Writer, mut say: impl FnMut(&Output)) -> u8 {
    let m = &ctx.msgs;
    let mut started = 0;
    let mut stopping = false;
    loop {
        if writer.stopping() && !stopping {
            stopping = true;
            say(&vec![out(Tone::Warn, m.get("photo.stopping"))]);
        }
        match writer.events.recv_timeout(Duration::from_millis(50)) {
            Ok(Event::Started(i)) => {
                started += 1;
                let at = text::progress(m, started, plan.counts().ready);
                say(&vec![out(
                    Tone::Plain,
                    format!("{at} · {}", text::name(&plan.entries()[i])),
                )]);
            }
            Ok(Event::Finished(i, outcome)) => {
                say(&vec![text::detail(m, &plan.entries()[i], Some(outcome))])
            }
            Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => (),
        }
    }
    let Ok(report) = writer.finish(ctx, plan) else {
        say(&vec![out(Tone::Fail, m.get("photo.worker"))]);
        return 1;
    };
    let mut lines = text::summary(m, plan, &report);
    lines.push(out(
        Tone::Plain,
        format!("{}: {}", m.get("photo.output"), text::path(plan.output())),
    ));
    say(&lines);
    let t = text::Totals::new(plan, &report);
    u8::from(report.stop.is_some() || t.failed > 0 || t.left > 0)
}
