// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Photo review and results, shared by both interfaces.

use std::{io::ErrorKind, path::Path};

use xspace_core::{i18n::Messages, paths};
use xspace_photo::{
    Dimensions, Entry, Error, Outcome, Plan, PlanError, Problem, Report, Size, Status, Stop,
};

use crate::output::{OutLine, Output, Tone, out};

pub fn plan_error(m: &Messages, error: PlanError) -> &str {
    m.get(match error {
        PlanError::InvalidSource => "photo.invalid_source",
        PlanError::NotJpeg => "photo.not_jpeg",
        PlanError::InvalidOutput => "photo.invalid_output",
        PlanError::SameDirectory => "photo.same",
        PlanError::Cancelled => "accounts.cli.cancelled",
    })
}

fn problem(m: &Messages, reason: Problem) -> &str {
    m.get(match reason {
        Problem::NotRegular => "photo.not_regular",
        Problem::Unreadable => "photo.unreadable",
        Problem::InvalidName => "photo.name",
        Problem::NameConflict => "photo.conflict",
        Problem::NotReady => "photo.not_ready",
        Problem::SourceChanged => "photo.source_changed",
        Problem::OutputChanged => "photo.output_changed",
        Problem::Storage(ErrorKind::StorageFull) => "photo.full",
        Problem::Storage(ErrorKind::PermissionDenied) => "photo.denied",
        Problem::Storage(_) => "photo.storage",
        Problem::Cleanup(_) => "photo.cleanup",
        Problem::Verification => "photo.verify",
        Problem::Image(error) => match error {
            Error::InvalidJpeg => "photo.invalid_jpeg",
            Error::UnsupportedJpeg => "photo.unsupported",
            Error::TooLarge => "photo.too_large",
            Error::InvalidExif => "photo.exif",
            Error::ColorProfile => "photo.profile",
            Error::Resize => "photo.resize",
            Error::Encode => "photo.encode",
        },
    })
}

// Invalid names also appear in the review. Never let them move the cursor
// or reverse the displayed order of a path and its extension.
fn escaped(text: &str) -> String {
    let mut result = String::new();
    for ch in text.chars() {
        if ch.is_control() || matches!(ch, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}') {
            result.extend(ch.escape_default());
        } else {
            result.push(ch);
        }
    }
    result
}

pub fn path(path: &Path) -> String {
    escaped(&paths::display(path))
}

pub fn locations(m: &Messages, source: &Path, output: &Path) -> Output {
    vec![
        out(
            Tone::Plain,
            format!("{}: {}", m.get("photo.source"), path(source)),
        ),
        out(
            Tone::Plain,
            format!("{}: {}", m.get("photo.output"), path(output)),
        ),
    ]
}

pub fn name(entry: &Entry) -> String {
    escaped(&entry.name.to_string_lossy())
}

pub fn size_label(m: &Messages, size: Size) -> &str {
    m.get(match size {
        Size::Original => "photo.original",
        Size::Max50Mp => "photo.limit",
    })
}

pub fn review(m: &Messages, plan: &Plan, size: Size) -> Output {
    let c = plan.counts();
    let mut lines = vec![
        out(
            Tone::Plain,
            m.fmt("photo.settings", &[("size", size_label(m, size))]),
        ),
        out(
            Tone::Plain,
            m.fmt(
                "photo.ready",
                &[
                    ("ready", &m.count(c.ready as u64)),
                    ("resize", &m.count(c.resize as u64)),
                    ("assumed", &m.count(c.assumed_srgb as u64)),
                ],
            ),
        ),
        out(
            if c.rejected == 0 {
                Tone::Plain
            } else {
                Tone::Warn
            },
            m.fmt(
                "photo.skips",
                &[
                    ("existing", &m.count(c.existing as u64)),
                    ("other", &m.count(c.other as u64)),
                    ("rejected", &m.count(c.rejected as u64)),
                ],
            ),
        ),
    ];
    if c.ready == 0 {
        let key = if c.existing + c.rejected == 0 {
            "photo.empty"
        } else {
            "photo.none"
        };
        lines.push(out(Tone::Warn, m.get(key)));
    } else {
        lines.push(out(Tone::Warn, m.get("photo.notice")));
        lines.push(out(Tone::Dim, m.get("photo.omitted")));
        lines.push(out(Tone::Dim, m.get("photo.safe")));
    }
    lines
}

fn dimensions(d: Dimensions) -> String {
    format!("{}×{}", d.width, d.height)
}

pub fn description(m: &Messages, entry: &Entry, outcome: Option<Outcome>) -> OutLine {
    match outcome {
        Some(saved @ Outcome::Saved { bytes }) => {
            let mut line = m.fmt("photo.saved", &[("size", &m.size(bytes))]);
            if saved.over_45_mb() {
                line.push_str(" · ");
                line.push_str(m.get("photo.large"));
                out(Tone::Warn, line)
            } else {
                out(Tone::Ok, line)
            }
        }
        Some(Outcome::Existing) => out(Tone::Dim, m.get("photo.existing")),
        Some(Outcome::NotStarted) => out(Tone::Dim, m.get("photo.remaining")),
        Some(Outcome::Failed(why)) => out(Tone::Fail, problem(m, why)),
        None | Some(Outcome::Skipped) => match entry.status {
            Status::Ready(p) => {
                let mut line = m.fmt(
                    "photo.dimensions",
                    &[
                        ("from", &dimensions(p.original)),
                        ("to", &dimensions(p.output)),
                    ],
                );
                if p.assumed_srgb {
                    line.push_str(" · ");
                    line.push_str(m.get("photo.assumed"));
                }
                out(Tone::Plain, line)
            }
            Status::Other => out(Tone::Dim, m.get("photo.other")),
            Status::Existing => out(Tone::Dim, m.get("photo.existing")),
            Status::Rejected(why) => out(Tone::Fail, problem(m, why)),
        },
    }
}

pub fn detail(m: &Messages, entry: &Entry, result: Option<Outcome>) -> OutLine {
    let status = description(m, entry, result);
    out(status.tone, format!("{}: {}", name(entry), status.text))
}

pub fn progress(m: &Messages, n: usize, total: usize) -> String {
    m.fmt(
        "photo.processing",
        &[("n", &m.count(n as u64)), ("total", &m.count(total as u64))],
    )
}

#[derive(Default)]
pub struct Totals {
    pub saved: u64,
    pub bytes: u64,
    pub failed: u64,
    pub skipped: u64,
    pub left: u64,
    pub large: u64,
}

impl Totals {
    pub fn new(plan: &Plan, report: &Report) -> Self {
        let mut t = Self::default();
        for (entry, &outcome) in plan.entries().iter().zip(&report.outcomes) {
            match outcome {
                Outcome::Saved { bytes } => {
                    t.saved += 1;
                    t.bytes += bytes;
                    t.large += u64::from(outcome.over_45_mb());
                }
                Outcome::Skipped if matches!(entry.status, Status::Rejected(_)) => t.failed += 1,
                Outcome::Existing | Outcome::Skipped => t.skipped += 1,
                Outcome::Failed(_) => t.failed += 1,
                Outcome::NotStarted => t.left += 1,
            }
        }
        t
    }
}

pub fn summary(m: &Messages, plan: &Plan, report: &Report) -> Output {
    let t = Totals::new(plan, report);
    let mut lines = Vec::new();
    if let Some(stop) = report.stop {
        lines.push(out(
            Tone::Warn,
            m.get(match stop {
                Stop::Requested => "photo.stopped",
                Stop::SourceDirectory => "photo.stopped_source",
                Stop::Destination => "photo.stopped_output",
            }),
        ));
    }
    lines.push(out(
        if t.failed > 0 {
            Tone::Fail
        } else {
            Tone::Plain
        },
        m.fmt(
            "photo.totals",
            &[
                ("saved", &m.count(t.saved)),
                ("skipped", &m.count(t.skipped)),
                ("failed", &m.count(t.failed)),
                ("left", &m.count(t.left)),
            ],
        ),
    ));
    lines.push(out(
        if t.large == 0 {
            Tone::Plain
        } else {
            Tone::Warn
        },
        m.fmt(
            "photo.sizes",
            &[("size", &m.size(t.bytes)), ("large", &m.count(t.large))],
        ),
    ));
    lines
}
