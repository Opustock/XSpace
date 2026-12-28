// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! `xspace upload` and the review shared with the shell.

pub mod metadata;
pub mod send;

pub use crate::output::escaped;

use std::{
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};

use xspace_core::{i18n::Messages, paths};
use xspace_upload::{
    agency::{self, AGENCIES, Agency, Size},
    preview::{AgencyPreview, Caution, Refusal},
    record::{Mode, Notes, Plan},
    scan::{File, Scan, Source, SourceProblem},
    schedule::Stop,
};

use crate::{
    context::Ctx,
    output::{Output, Tone, out},
};

/// How many names a group lists before "and N more".
const NAMES_SHOWN: usize = 10;

pub struct Request {
    pub sources: Vec<PathBuf>,
    pub to: Vec<String>,
    pub dreamstime_csv: Option<PathBuf>,
    pub subfolders: bool,
    pub all: bool,
    pub dry_run: bool,
    pub yes: bool,
}

/// No password lookup, reservation or network access on the preview path.
pub fn run(
    ctx: &Ctx,
    req: &Request,
    terminal: bool,
    mut say: impl FnMut(&Output),
    read: impl FnOnce() -> std::io::Result<String>,
) -> u8 {
    let m = &ctx.msgs;
    let list = AGENCIES.iter().map(|a| a.id).collect::<Vec<_>>().join(", ");
    let mut agencies: Vec<&'static Agency> = Vec::new();
    // "--to shutterstock," leaves an empty name behind, which means nothing.
    for name in req.to.iter().map(|n| n.trim()).filter(|n| !n.is_empty()) {
        let Some(agency) = agency::find(name) else {
            let text = m.fmt("upload.unknown_agency", &[("name", name), ("list", &list)]);
            say(&vec![out(Tone::Fail, text)]);
            return 2;
        };
        if !agencies.contains(&agency) {
            agencies.push(agency);
        }
    }
    if agencies.is_empty() {
        let text = m.fmt("upload.no_agency", &[("list", &list)]);
        say(&vec![out(Tone::Fail, text)]);
        return 2;
    }
    let sources: Vec<Source> = req
        .sources
        .iter()
        .map(|path| Source {
            path: path.clone(),
            subfolders: req.subfolders,
        })
        .collect();
    let mode = if req.all { Mode::All } else { Mode::Remaining };
    let targets = vec![agencies; sources.len()];
    let mut plan = match Plan::new(ctx.dir.as_deref(), &sources, &targets, mode) {
        Ok(plan) => plan,
        Err(e) => {
            say(&vec![out(Tone::Fail, record_error(m, &e))]);
            return 1;
        }
    };

    // The plan keeps the error for both the report and the reservation guard.
    let _ = plan.check_metadata(req.dreamstime_csv.as_deref(), &AtomicBool::new(false));
    let mut o = vec![out(Tone::Title, m.get("upload.title"))];
    let (lines, problems) = report(m, &plan);
    o.extend(lines);
    o.push(out(Tone::Plain, ""));
    if problems || req.dry_run || (!terminal && !req.yes) {
        let note = if !problems && !terminal && !req.yes && !req.dry_run {
            "upload.send.preview_only"
        } else {
            "upload.dry_run"
        };
        o.push(out(Tone::Dim, m.get(note)));
        say(&o);
        return if problems { 2 } else { 0 };
    }
    if !send::has_work(&plan) {
        say(&o);
        let complete = plan.previews().iter().all(|p| {
            let n = plan.notes(p.agency);
            n.sent > 0 && !n.busy && n.unconfirmed + n.cleanup == 0
        });
        return u8::from(!complete);
    }
    if !req.yes {
        o.push(out(Tone::Title, m.get("upload.send.prompt")));
        say(&o);
        if !read().is_ok_and(|s| s.trim().eq_ignore_ascii_case(m.get("upload.send.yes"))) {
            say(&vec![out(Tone::Dim, m.get("accounts.cli.cancelled"))]);
            return 1;
        }
    } else {
        say(&o);
    }
    if plan.csv_recheck().is_some_and(|check| !check()) {
        say(&vec![out(Tone::Fail, m.get("upload.csv.changed"))]);
        return 2;
    }
    let ready = match send::prepare(ctx, &plan) {
        Ok(ready) => ready,
        Err((why, rc)) => {
            say(&why);
            return rc;
        }
    };
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        say(&vec![out(Tone::Fail, m.get("upload.send.thread_error"))]);
        return 1;
    };
    runtime.block_on(async {
        let interrupts = crate::interrupts().map(|mut on| {
            async move || {
                on.recv().await;
            }
        });
        transmit(ctx, ready, plan, say, interrupts).await
    })
}

/// The first interrupt lets the files in progress finish, the second cuts them.
/// `interrupts` waits for the next one, and must be listening already: before
/// the worker can issue any remote writes.
pub(crate) async fn transmit(
    ctx: &Ctx,
    ready: send::Ready,
    plan: Plan,
    mut say: impl FnMut(&Output),
    interrupts: std::io::Result<impl AsyncFnMut()>,
) -> u8 {
    let m = &ctx.msgs;
    let Ok(mut interrupted) = interrupts else {
        say(&vec![out(Tone::Warn, m.get("upload.send.signal_error"))]);
        return 1;
    };
    tokio::select! {
        biased;
        () = interrupted() => {
            say(&vec![out(Tone::Warn, m.get("accounts.cli.cancelled"))]);
            return 1;
        }
        () = std::future::ready(()) => ()
    }
    let mut task = match ready.start(ctx, plan) {
        Ok(task) => task,
        Err((why, rc)) => {
            say(&vec![out(Tone::Fail, why)]);
            return rc;
        }
    };
    while !task.batch.done() {
        tokio::select! {
            () = interrupted() => {
                let next = match task.batch.stop {
                    None => Some((Stop::AfterCurrent, "upload.send.press_again")),
                    Some(Stop::AfterCurrent) => Some((Stop::Now, "upload.send.cleaning")),
                    Some(Stop::Now) => None,
                };
                if let Some((how, key)) = next {
                    task.stop(ctx, how);
                    say(&vec![out(Tone::Warn, m.get(key))]);
                }
            }
            _ = tokio::time::sleep(std::time::Duration::from_millis(50)) => ()
        }
        let lines = task.poll(ctx, true);
        if !lines.is_empty() {
            say(&lines);
        }
    }
    say(&task.batch.summary(m));
    u8::from(!task.batch.success())
}

pub fn record_error<'a>(m: &'a Messages, error: &std::io::Error) -> &'a str {
    m.get(match error.kind() {
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::NotFound => "upload.record.busy",
        _ => "upload.record.error",
    })
}

pub fn date(ms: i64) -> String {
    let c = xspace_core::time::civil(ms.div_euclid(1000));
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02} UTC",
        c.year, c.month, c.day, c.hour, c.minute
    )
}

pub fn notices(m: &Messages, notes: &Notes) -> Vec<String> {
    let mut lines = Vec::new();
    if notes.busy {
        lines.push(m.get("upload.record.agency_busy").into());
    }
    for (key, n) in [
        ("sent", notes.sent),
        ("missing", notes.missing),
        ("pending", notes.deferred),
        ("unconfirmed", notes.unconfirmed),
        ("cleanup", notes.cleanup),
    ] {
        if n > 0 {
            lines.push(format!(
                "{}: {}",
                m.get(&format!("upload.record.{key}")),
                m.count(n as u64)
            ));
        }
    }
    if let Some(at) = notes.recent_ms {
        lines.push(m.fmt("upload.record.recent", &[("date", &date(at))]));
    }
    lines
}

pub fn needs_exclusive_folder(plan: &Plan) -> bool {
    plan.previews()
        .iter()
        .any(|p| !p.send.is_empty() && p.agency.protocol == agency::Protocol::Ftps)
}

/// What each source holds and what each agency would get, for `xspace upload`.
pub fn report(m: &Messages, plan: &Plan) -> (Output, bool) {
    let bases: Vec<_> = plan.sources().iter().map(|s| s.path.clone()).collect();
    let scan = plan.scan();
    let mut o = Vec::new();
    let problems = source_lines(m, &bases, scan, &mut o) || plan.dreamstime_csv().is_err();
    if scan.files.is_empty() {
        o.push(out(Tone::Warn, m.get("upload.no_files")));
    }
    for p in plan.previews() {
        o.push(out(Tone::Plain, ""));
        agency_lines(m, &bases, scan, p, &mut o);
        o.extend(
            notices(m, plan.notes(p.agency))
                .into_iter()
                .map(|text| out(Tone::Warn, text)),
        );
    }
    if let Some(line) = metadata::summary(m, plan) {
        o.push(line);
    }
    if plan.has_held_files() {
        o.push(out(Tone::Warn, m.get("upload.record.hold")));
    }
    if needs_exclusive_folder(plan) {
        o.push(out(Tone::Warn, m.get("upload.send.exclusive")));
    }
    (o, problems)
}

/// The shell's details: what each agency gets, then each reason once, with
/// the agencies it holds for and every file it leaves behind.
pub fn details(m: &Messages, plan: &Plan) -> Output {
    let bases: Vec<_> = plan.sources().iter().map(|s| s.path.clone()).collect();
    let scan = plan.scan();
    let mut o = vec![out(Tone::Title, m.get("upload.title"))];
    source_lines(m, &bases, scan, &mut o);
    if scan.files.is_empty() {
        o.push(out(Tone::Warn, m.get("upload.no_files")));
    }
    let mut groups: Vec<(String, Vec<usize>, Vec<&str>)> = Vec::new();
    for p in plan.previews() {
        o.push(out(Tone::Plain, ""));
        agency_head(m, p, &mut o);
        caution_lines(m, &bases, scan, p, &mut o, usize::MAX);
        o.extend(
            notices(m, plan.notes(p.agency))
                .into_iter()
                .map(|text| out(Tone::Warn, text)),
        );
        for (reason, files) in refusal_groups(m, scan, p) {
            match groups
                .iter_mut()
                .find(|(r, f, _)| *r == reason && *f == files)
            {
                Some((_, _, agencies)) => agencies.push(p.agency.name),
                None => groups.push((reason, files, vec![p.agency.name])),
            }
        }
    }
    for (reason, files, agencies) in groups {
        let count = m.plural("upload.files", files.len() as u64);
        let refused = m.fmt("upload.refused", &[("files", &count), ("reason", &reason)]);
        o.push(out(Tone::Plain, ""));
        // A reason that already names its one agency doesn't need it again.
        let line = match agencies.as_slice() {
            [one] if reason.contains(one) => refused,
            _ => format!("{refused} · {}", agencies.join(", ")),
        };
        o.push(out(Tone::Fail, line));
        o.push(out(
            Tone::Dim,
            names_line(m, &bases, scan, &files, usize::MAX),
        ));
    }
    if let Some(line) = metadata::summary(m, plan) {
        o.push(out(Tone::Plain, ""));
        o.push(line);
    }
    if plan.has_held_files() {
        o.push(out(Tone::Warn, m.get("upload.record.hold")));
    }
    if needs_exclusive_folder(plan) {
        o.push(out(Tone::Warn, m.get("upload.send.exclusive")));
    }
    o
}

/// One line per source, and whether any source was wrong.
fn source_lines(m: &Messages, bases: &[PathBuf], scan: &Scan, o: &mut Output) -> bool {
    let mut problems = false;
    for (base, report) in bases.iter().zip(&scan.sources) {
        let path = escaped(&paths::display(base));
        let path = path.as_str();
        match &report.problem {
            Some(problem) => {
                problems = true;
                let text = match problem {
                    SourceProblem::NotFound => m.fmt("upload.not_found", &[("path", path)]),
                    SourceProblem::NotFileOrFolder => {
                        m.fmt("upload.not_file_or_folder", &[("path", path)])
                    }
                    SourceProblem::Unreadable(error) => m.fmt(
                        "upload.source_unreadable",
                        &[("path", path), ("error", error)],
                    ),
                };
                o.push(out(Tone::Fail, text));
            }
            None => {
                let files = m.plural("upload.files", report.files as u64);
                let size = m.size(report.bytes);
                o.push(out(
                    Tone::Plain,
                    m.fmt(
                        "upload.source",
                        &[("path", path), ("files", &files), ("size", &size)],
                    ),
                ));
                if report.left_out_folders > 0 {
                    let folders = m.plural("upload.subfolders", report.left_out_folders as u64);
                    let files = m.plural("upload.files", report.left_out_files as u64);
                    o.push(out(
                        Tone::Dim,
                        format!(
                            "  {}",
                            m.fmt(
                                "upload.left_out",
                                &[("folders", &folders), ("files", &files)]
                            )
                        ),
                    ));
                }
                if report.unreadable > 0 {
                    let items = m.plural("upload.items", report.unreadable as u64);
                    o.push(out(
                        Tone::Warn,
                        m.fmt("upload.unreadable", &[("items", &items)]),
                    ));
                }
            }
        }
    }
    problems
}

fn agency_lines(m: &Messages, bases: &[PathBuf], scan: &Scan, p: &AgencyPreview, o: &mut Output) {
    agency_head(m, p, o);
    for (reason, files) in refusal_groups(m, scan, p) {
        let count = m.plural("upload.files", files.len() as u64);
        o.push(out(
            Tone::Fail,
            m.fmt("upload.refused", &[("files", &count), ("reason", &reason)]),
        ));
        o.push(out(
            Tone::Dim,
            names_line(m, bases, scan, &files, NAMES_SHOWN),
        ));
    }
    caution_lines(m, bases, scan, p, o, NAMES_SHOWN);
}

/// What an agency gets, and whether XSpace has tried it yet.
fn agency_head(m: &Messages, p: &AgencyPreview, o: &mut Output) {
    let agency = p.agency.name;
    let title = if p.send.is_empty() {
        m.fmt("upload.agency_nothing", &[("agency", agency)])
    } else {
        let files = m.plural("upload.files", p.send.len() as u64);
        let size = m.size(p.bytes);
        m.fmt(
            "upload.agency",
            &[("agency", agency), ("files", &files), ("size", &size)],
        )
    };
    o.push(out(Tone::Title, title));
    if !p.agency.tested {
        o.push(out(
            Tone::Dim,
            m.fmt("upload.untested", &[("agency", agency)]),
        ));
    }
}

/// An agency's refusals by reason, in the order each reason first appears.
pub fn refusal_groups(m: &Messages, scan: &Scan, p: &AgencyPreview) -> Vec<(String, Vec<usize>)> {
    let mut groups: Vec<(String, Vec<usize>)> = Vec::new();
    for (i, refusal) in &p.refused {
        let reason = reason_text(m, p.agency, &scan.files[*i], refusal);
        match groups.iter_mut().find(|(r, _)| *r == reason) {
            Some((_, files)) => files.push(*i),
            None => groups.push((reason, vec![*i])),
        }
    }
    groups
}

fn caution_lines(
    m: &Messages,
    bases: &[PathBuf],
    scan: &Scan,
    p: &AgencyPreview,
    o: &mut Output,
    limit: usize,
) {
    let agency = p.agency.name;
    // Each kind once.
    let mut cautions: Vec<(Caution, Vec<usize>)> = Vec::new();
    for (i, caution) in &p.cautions {
        match cautions.iter_mut().find(|(c, _)| c == caution) {
            Some((_, files)) => files.push(*i),
            None => cautions.push((*caution, vec![*i])),
        }
    }
    for (caution, files) in cautions {
        let count = m.plural("upload.files", files.len() as u64);
        let text = match caution {
            Caution::UnreadImage => m.fmt("upload.caution.unread_image", &[("files", &count)]),
            Caution::Spaces => m.fmt(
                "upload.caution.spaces",
                &[("files", &count), ("agency", agency)],
            ),
            Caution::NonAscii => m.fmt("upload.caution.non_ascii", &[("files", &count)]),
            Caution::NotPlain => m.fmt(
                "upload.caution.not_plain",
                &[("files", &count), ("agency", agency)],
            ),
            Caution::LongName(max) => m.fmt(
                "upload.caution.long_name",
                &[
                    ("files", &count),
                    ("max", &m.count(max as u64)),
                    ("agency", agency),
                ],
            ),
        };
        o.push(out(Tone::Warn, text));
        o.push(out(Tone::Dim, names_line(m, bases, scan, &files, limit)));
    }
}

fn reason_text(m: &Messages, agency: &Agency, file: &File, refusal: &Refusal) -> String {
    let name = agency.name;
    match refusal {
        Refusal::UnsafeName => m.get("upload.reason.unsafe_name").to_string(),
        Refusal::NameNotText => m.get("upload.reason.name_not_text").to_string(),
        Refusal::Empty => m.get("upload.reason.empty").to_string(),
        Refusal::Type if file.ext.is_empty() => m.fmt("upload.reason.no_ext", &[("agency", name)]),
        Refusal::Type => m.fmt(
            "upload.reason.type",
            &[("agency", name), ("ext", &file.ext)],
        ),
        Refusal::TooSmall(size) => {
            m.fmt("upload.reason.too_small", &[("size", &size_text(m, *size))])
        }
        Refusal::TooBig(size) => m.fmt("upload.reason.too_big", &[("size", &size_text(m, *size))]),
        Refusal::FewMegapixels(min) => {
            m.fmt("upload.reason.few_megapixels", &[("mp", &number(m, *min))])
        }
        Refusal::ManyMegapixels(max) => {
            m.fmt("upload.reason.many_megapixels", &[("mp", &number(m, *max))])
        }
        Refusal::NotRgb(_) => m.fmt("upload.reason.not_rgb", &[("agency", name)]),
        Refusal::SameName { .. } => m.fmt("upload.reason.same_name", &[("agency", name)]),
    }
}

/// A limit as the agency writes it: "45 MB", "1 GB".
fn size_text(m: &Messages, size: Size) -> String {
    format!("{} {}", m.count(size.amount), size.unit_symbol())
}

/// 4 for 4.0, 3.5 or 3,5 otherwise.
fn number(m: &Messages, value: f64) -> String {
    if value.fract() == 0.0 {
        m.count(value as u64)
    } else {
        m.decimal(value, 1)
    }
}

/// The files' names, indented, up to `limit` and then how many more.
fn names_line(
    m: &Messages,
    bases: &[PathBuf],
    scan: &Scan,
    files: &[usize],
    limit: usize,
) -> String {
    let shown: Vec<String> = files
        .iter()
        .take(limit)
        .map(|&i| shown_name(&scan.files[i], &bases[scan.files[i].source]))
        .collect();
    let mut line = format!("  {}", shown.join(", "));
    if files.len() > limit {
        let more = m.count((files.len() - limit) as u64);
        line.push(' ');
        line.push_str(&m.fmt("upload.more", &[("count", &more)]));
    }
    line
}

/// A file's path inside its source folder, so files from subfolders can be
/// told apart, with control characters escaped so they can't upset the terminal.
fn shown_name(file: &File, base: &Path) -> String {
    let rel = file.path.strip_prefix(base).unwrap_or(&file.path);
    let text = if rel.as_os_str().is_empty() {
        file.path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    } else {
        rel.to_string_lossy().into_owned()
    };
    escaped(&text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_characters_in_names_are_escaped() {
        let file = File {
            path: PathBuf::from("/batch/a\nb.jpg"),
            name: Some("a\nb.jpg".into()),
            ext: ".jpg".into(),
            size: 1,
            identity: None,
            kind: None,
            image: None,
            source: 0,
        };
        assert_eq!(shown_name(&file, Path::new("/batch")), "a\\nb.jpg");
        assert_eq!(shown_name(&file, Path::new("/batch/a\nb.jpg")), "a\\nb.jpg");
    }

    #[test]
    fn limits_read_as_the_agency_writes_them() {
        let en = Messages::new(xspace_core::i18n::Lang::En);
        let id = Messages::new(xspace_core::i18n::Lang::Id);
        assert_eq!(size_text(&en, Size::mb(45)), "45 MB");
        assert_eq!(size_text(&id, Size::gb(1)), "1 GB");
        assert_eq!(number(&en, 4.0), "4");
        assert_eq!(number(&id, 3.5), "3,5");
    }
}
