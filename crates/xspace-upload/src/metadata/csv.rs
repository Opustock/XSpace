// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Strict comma-separated records. Guessing where a broken quote ends could
//! assign the next video's metadata to the wrong file.

use super::{CsvError, MAX_CSV_BYTES, Problem, cell};

const MAX_COLUMNS: usize = 64;
const MAX_FIELD_BYTES: usize = 16 * 1024;

pub(super) struct Rows<'a> {
    rest: &'a str,
    line: usize,
}

impl<'a> Rows<'a> {
    pub(super) fn new(bytes: &'a [u8]) -> Result<Self, CsvError> {
        if bytes.len() > MAX_CSV_BYTES {
            return Err(CsvError::TooLarge);
        }
        let text = std::str::from_utf8(bytes).map_err(|e| CsvError::InvalidUtf8 {
            line: 1 + bytes[..e.valid_up_to()]
                .iter()
                .filter(|&&b| b == b'\n')
                .count(),
        })?;
        Ok(Self {
            rest: text.strip_prefix('\u{feff}').unwrap_or(text),
            line: 1,
        })
    }

    pub(super) fn next(&mut self) -> Result<Option<(usize, Vec<String>)>, CsvError> {
        while !self.rest.is_empty() {
            let line = self.line;
            let quoted = self.rest.starts_with('"');
            let mut fields = Vec::new();
            loop {
                let i = fields.len();
                if i == MAX_COLUMNS {
                    return Err(cell(line, i, Problem::TooManyColumns));
                }
                let field = self.field(line, i)?;
                // XML 1.0 cannot represent these, even as character references.
                if field.chars().any(|c| {
                    (c < ' ' && !matches!(c, '\t' | '\r' | '\n'))
                        || matches!(c, '\u{fffe}' | '\u{ffff}')
                }) {
                    return Err(cell(line, i, Problem::InvalidText));
                }
                fields.push(field);
                if let Some(rest) = self.rest.strip_prefix(',') {
                    self.rest = rest;
                    continue;
                }
                if let Some(rest) = self
                    .rest
                    .strip_prefix("\r\n")
                    .or_else(|| self.rest.strip_prefix('\n'))
                {
                    self.rest = rest;
                    self.line += 1;
                } else if !self.rest.is_empty() {
                    return Err(cell(line, i, Problem::Syntax));
                }
                break;
            }
            if quoted || fields.len() > 1 || !fields[0].trim().is_empty() {
                return Ok(Some((line, fields)));
            }
        }
        Ok(None)
    }

    fn field(&mut self, line: usize, i: usize) -> Result<String, CsvError> {
        let Some(mut rest) = self.rest.strip_prefix('"') else {
            let end = self
                .rest
                .find([',', '"', '\r', '\n'])
                .unwrap_or(self.rest.len());
            if end > MAX_FIELD_BYTES {
                return Err(cell(line, i, Problem::TooLong));
            }
            let (field, rest) = self.rest.split_at(end);
            self.rest = rest;
            return Ok(field.to_owned());
        };
        let mut value = String::new();
        loop {
            let (part, tail) = rest
                .split_once('"')
                .ok_or_else(|| cell(line, i, Problem::Syntax))?;
            let escaped = tail.strip_prefix('"');
            if value.len() + part.len() + usize::from(escaped.is_some()) > MAX_FIELD_BYTES {
                return Err(cell(line, i, Problem::TooLong));
            }
            self.line += part.matches('\n').count();
            value.push_str(part);
            match escaped {
                Some(next) => {
                    value.push('"');
                    rest = next;
                }
                None => {
                    self.rest = tail;
                    return Ok(value);
                }
            }
        }
    }
}
