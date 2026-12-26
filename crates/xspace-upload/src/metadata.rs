// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Optional video metadata for Dreamstime. A CSV name is a lookup key, never a path to open.

mod csv;
pub mod mp4;

use std::collections::HashMap;

/// The file reader should stop at one byte past this limit.
pub const MAX_CSV_BYTES: usize = 8 * 1024 * 1024;
pub(crate) const MAX_ROWS: usize = 10_000;
const MAX_KEYWORDS: usize = 256;
const HEADERS: [&str; 4] = ["Filename", "Title", "Description", "Keywords"];

#[derive(Debug, PartialEq, Eq)]
pub struct Metadata {
    /// First physical line of the record, starting at 1.
    pub line: usize,
    title: String,
    description: String,
    keywords: String,
}

impl Metadata {
    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn description(&self) -> &str {
        &self.description
    }

    /// Each phrase is a separate XMP subject. QuickTime takes the joined text instead.
    pub fn keywords(&self) -> impl Iterator<Item = &str> {
        self.keywords.split(", ")
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Matches {
    /// In input video order, not spreadsheet order.
    pub videos: Vec<Metadata>,
    pub unused: usize,
}

/// Lines and columns start at 1. Video indexes refer to the slice passed to `match_csv`.
#[derive(Debug, PartialEq, Eq)]
pub enum CsvError {
    TooLarge,
    InvalidUtf8 {
        line: usize,
    },
    MissingColumn(&'static str),
    Cell {
        line: usize,
        column: usize,
        problem: Problem,
    },
    NoVideos,
    TooManyVideos,
    DuplicateVideo {
        first: usize,
        second: usize,
    },
    MissingVideo {
        index: usize,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub enum Problem {
    Syntax,
    TooManyColumns,
    TooManyRows,
    TooLong,
    InvalidText,
    DuplicateColumn,
    WrongWidth { expected: usize },
    InvalidFilename,
    DuplicateFilename { first_line: usize },
    Empty,
    TooManyKeywords,
}

fn cell(line: usize, index: usize, problem: Problem) -> CsvError {
    CsvError::Cell {
        line,
        column: index + 1,
        problem,
    }
}

fn columns(line: usize, header: &[String]) -> Result<[usize; 4], CsvError> {
    let mut columns = [0; 4];
    for (slot, name) in columns.iter_mut().zip(HEADERS) {
        let mut found = header
            .iter()
            .enumerate()
            .filter(|(_, h)| h.trim().eq_ignore_ascii_case(name));
        *slot = found.next().ok_or(CsvError::MissingColumn(name))?.0;
        if let Some((i, _)) = found.next() {
            return Err(cell(line, i, Problem::DuplicateColumn));
        }
    }
    Ok(columns)
}

fn filename(name: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(stem, ext)| !stem.trim().is_empty() && ext.eq_ignore_ascii_case("mp4"))
        && !name.contains(['/', '\\', ':'])
        && !name.chars().any(char::is_control)
}

fn text(line: usize, fields: &[String], i: usize) -> Result<&str, CsvError> {
    let value = fields[i].trim();
    if value.is_empty() {
        return Err(cell(line, i, Problem::Empty));
    }
    Ok(value)
}

fn keywords(line: usize, fields: &[String], i: usize) -> Result<String, CsvError> {
    let mut joined = String::new();
    let words = fields[i]
        .split([',', ';'])
        .map(str::trim)
        .filter(|s| !s.is_empty());
    for (n, word) in words.enumerate() {
        if n == MAX_KEYWORDS {
            return Err(cell(line, i, Problem::TooManyKeywords));
        }
        if n > 0 {
            joined.push_str(", ");
        }
        joined.push_str(word);
    }
    if joined.is_empty() {
        return Err(cell(line, i, Problem::Empty));
    }
    Ok(joined)
}

/// Match all selected Dreamstime videos before sending any. Pass their base names
/// before the ordinary upload preview drops duplicates. Unused rows are allowed
/// so a contributor can send just part of a batch.
pub fn match_csv(bytes: &[u8], names: &[&str]) -> Result<Matches, CsvError> {
    if names.is_empty() {
        return Err(CsvError::NoVideos);
    }
    if names.len() > MAX_ROWS {
        return Err(CsvError::TooManyVideos);
    }
    let mut seen = HashMap::new();
    for (second, name) in names.iter().enumerate() {
        if let Some(first) = seen.insert(name.to_lowercase(), second) {
            return Err(CsvError::DuplicateVideo { first, second });
        }
    }
    seen.clear();

    let mut csv = csv::Rows::new(bytes)?;
    let (line, header) = csv.next()?.ok_or(CsvError::MissingColumn(HEADERS[0]))?;
    let [file, title, description, tags] = columns(line, &header)?;
    let mut rows = HashMap::new();
    while let Some((line, fields)) = csv.next()? {
        if rows.len() == MAX_ROWS {
            return Err(cell(line, 0, Problem::TooManyRows));
        }
        if fields.len() != header.len() {
            return Err(cell(
                line,
                fields.len().min(header.len()),
                Problem::WrongWidth {
                    expected: header.len(),
                },
            ));
        }
        let name = &fields[file];
        if !filename(name) {
            return Err(cell(line, file, Problem::InvalidFilename));
        }
        // A server may conflate case variants, but folding must never pick a match.
        if let Some(first_line) = seen.insert(name.to_lowercase(), line) {
            return Err(cell(line, file, Problem::DuplicateFilename { first_line }));
        }
        let data = Metadata {
            line,
            title: text(line, &fields, title)?.to_owned(),
            description: text(line, &fields, description)?.to_owned(),
            keywords: keywords(line, &fields, tags)?,
        };
        rows.insert(name.clone(), data);
    }
    let mut videos = Vec::with_capacity(names.len());
    for (index, &name) in names.iter().enumerate() {
        videos.push(rows.remove(name).ok_or(CsvError::MissingVideo { index })?);
    }
    Ok(Matches {
        videos,
        unused: rows.len(),
    })
}

#[cfg(test)]
mod tests;
