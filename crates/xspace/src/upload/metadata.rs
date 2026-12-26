// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! The CSV review shared by the command line and the upload dialog.

use std::path::Path;

use xspace_core::{i18n::Messages, paths};
use xspace_upload::{
    agency,
    metadata::{CsvError, Metadata, Problem, mp4},
    record::{MetadataError, Plan},
};

use super::{escaped, reason_text};
use crate::output::{OutLine, Tone, out};

pub fn filename(path: &Path) -> String {
    escaped(&path.file_name().unwrap_or_default().to_string_lossy())
}

pub fn rows(plan: &Plan) -> impl Iterator<Item = (usize, &Metadata)> {
    plan.previews()
        .iter()
        .filter(|p| p.agency.id == "dreamstime")
        .flat_map(|p| {
            p.send
                .iter()
                .filter_map(move |&i| p.metadata(i).map(|row| (i, row)))
        })
}

pub fn summary(m: &Messages, plan: &Plan) -> Option<OutLine> {
    match plan.dreamstime_csv() {
        Ok(None) => None,
        Ok(Some((path, unused))) => {
            let matched = rows(plan).count();
            Some(out(
                Tone::Ok,
                m.fmt(
                    "upload.csv.summary",
                    &[
                        ("count", &m.count(matched as u64)),
                        ("unused", &m.plural("upload.csv.unused", unused as u64)),
                        ("name", &filename(path)),
                    ],
                ),
            ))
        }
        Err(error) => Some(out(
            Tone::Fail,
            m.fmt(
                "upload.csv.problem",
                &[("reason", &explain(m, plan, error))],
            ),
        )),
    }
}

fn explain(m: &Messages, plan: &Plan, error: &MetadataError) -> String {
    let file = |i: usize| filename(&plan.scan().files[i].path);
    let number = |n: usize| m.count(n as u64);
    let key = match error {
        MetadataError::Cancelled => "accounts.cli.cancelled",
        MetadataError::ReadCsv(_) => "upload.csv.read",
        MetadataError::CsvPath => "upload.csv.path",
        MetadataError::CsvInBatch { index } => {
            return m.fmt("upload.csv.in_batch", &[("file", &file(*index))]);
        }
        MetadataError::CsvChanged => "upload.csv.changed",
        MetadataError::DifferentCsv => "upload.csv.different",
        MetadataError::UnsupportedWriter => "upload.csv.writer",
        MetadataError::ProfileConflict { index } => {
            return m.fmt("upload.csv.conflict", &[("file", &file(*index))]);
        }
        MetadataError::SourceChanged { index } => {
            return m.fmt("upload.csv.source_changed", &[("file", &file(*index))]);
        }
        MetadataError::Video { index, error } => {
            let reason = m.get(match error {
                mp4::Error::Read(_) => "upload.csv.video_read",
                mp4::Error::Invalid => "upload.csv.invalid_mp4",
                mp4::Error::Unsupported => "upload.csv.unsupported",
                mp4::Error::ExistingMetadata => "upload.csv.existing",
                mp4::Error::TooLarge => "upload.csv.prefix",
            });
            return m.fmt(
                "upload.csv.video",
                &[("reason", reason), ("file", &file(*index))],
            );
        }
        MetadataError::Refused { index, reason } => {
            let reason = reason_text(
                m,
                agency::find("dreamstime").unwrap(),
                &plan.scan().files[*index],
                reason,
            );
            return m.fmt(
                "upload.csv.video",
                &[("reason", &reason), ("file", &file(*index))],
            );
        }
        MetadataError::Csv(error) => match error {
            CsvError::TooLarge => "upload.csv.too_large",
            CsvError::InvalidUtf8 { line } => {
                return m.fmt("upload.csv.utf8", &[("line", &number(*line))]);
            }
            CsvError::MissingColumn(name) => {
                return m.fmt("upload.csv.missing_column", &[("name", name)]);
            }
            CsvError::Cell {
                line,
                column,
                problem,
            } => {
                return m.fmt(
                    "upload.csv.cell",
                    &[
                        ("line", &number(*line)),
                        ("column", &number(*column)),
                        ("reason", &cell(m, problem)),
                    ],
                );
            }
            CsvError::NoVideos => "upload.csv.no_videos",
            CsvError::TooManyVideos => "upload.csv.too_many_videos",
            CsvError::DuplicateVideo { first, second } => {
                let path = |i: usize| escaped(&paths::display(&plan.scan().files[i].path));
                return m.fmt(
                    "upload.csv.duplicate_video",
                    &[("first", &path(*first)), ("second", &path(*second))],
                );
            }
            CsvError::MissingVideo { index } => {
                return m.fmt("upload.csv.missing_video", &[("file", &file(*index))]);
            }
        },
    };
    m.get(key).to_owned()
}

fn cell(m: &Messages, problem: &Problem) -> String {
    let key = match problem {
        Problem::Syntax => "upload.csv.syntax",
        Problem::TooManyColumns => "upload.csv.too_many_columns",
        Problem::TooManyRows => "upload.csv.too_many_rows",
        Problem::TooLong => "upload.csv.too_long",
        Problem::InvalidText => "upload.csv.invalid_text",
        Problem::DuplicateColumn => "upload.csv.duplicate_column",
        Problem::WrongWidth { expected } => {
            return m.fmt(
                "upload.csv.wrong_width",
                &[("count", &m.count(*expected as u64))],
            );
        }
        Problem::InvalidFilename => "upload.csv.invalid_filename",
        Problem::DuplicateFilename { first_line } => {
            return m.fmt(
                "upload.csv.duplicate_filename",
                &[("line", &m.count(*first_line as u64))],
            );
        }
        Problem::Empty => "upload.csv.empty",
        Problem::TooManyKeywords => "upload.csv.too_many_keywords",
    };
    m.get(key).to_owned()
}
