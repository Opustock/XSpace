// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

use std::{io::Read, path::Path};

use sha2::{Digest, Sha256};

use super::{Problem, fs};
use crate::{Error, MAX_FILE_BYTES, MAX_HEADER_BYTES, Preview, Size, header};

#[derive(Debug)]
pub(super) struct Source {
    stamp: fs::Stamp,
    header_len: usize,
    digest: [u8; 32],
}

impl Source {
    pub fn inspect(path: &Path, size: Size) -> Result<(Self, Preview), Problem> {
        let (mut file, stamp) = fs::open(path).map_err(|_| Problem::Unreadable)?;
        if stamp.len > MAX_FILE_BYTES as u64 {
            return Err(Problem::Image(Error::TooLarge));
        }
        let (data, header) = prefix(&mut file, stamp.len as usize)?;
        if fs::stamp(&file).ok() != Some(stamp) {
            return Err(Problem::SourceChanged);
        }
        let source = Self {
            stamp,
            header_len: header.len,
            digest: Sha256::digest(&data[..header.len]).into(),
        };
        Ok((source, header.preview(size)))
    }

    pub fn current(&self, path: &Path) -> bool {
        fs::open(path).is_ok_and(|(_, stamp)| stamp == self.stamp)
    }

    /// Encoding can take much longer than reading the source. Check the
    /// reviewed header again just before the result becomes visible.
    pub fn verify(&self, path: &Path) -> Result<(), Problem> {
        let (mut file, stamp) = fs::open(path).map_err(|_| Problem::SourceChanged)?;
        if stamp != self.stamp {
            return Err(Problem::SourceChanged);
        }
        let mut bytes = vec![0; self.header_len];
        file.read_exact(&mut bytes)
            .map_err(|_| Problem::SourceChanged)?;
        if <[u8; 32]>::from(Sha256::digest(&bytes)) != self.digest
            || fs::stamp(&file).ok() != Some(stamp)
        {
            return Err(Problem::SourceChanged);
        }
        Ok(())
    }

    pub fn read(&self, path: &Path) -> Result<Vec<u8>, Problem> {
        let (file, stamp) = fs::open(path).map_err(|_| Problem::SourceChanged)?;
        if stamp != self.stamp {
            return Err(Problem::SourceChanged);
        }
        let mut data = Vec::with_capacity(stamp.len as usize + 1);
        (&file)
            .take(stamp.len + 1)
            .read_to_end(&mut data)
            .map_err(|_| Problem::Unreadable)?;
        if data.len() as u64 != stamp.len
            || fs::stamp(&file).ok() != Some(stamp)
            || <[u8; 32]>::from(Sha256::digest(&data[..self.header_len])) != self.digest
        {
            return Err(Problem::SourceChanged);
        }
        Ok(data)
    }
}

// Start small for ordinary JPEGs. Grow only if metadata spans more than
// one block. The review retains neither the header nor decoded pixels.
fn prefix(input: &mut impl Read, len: usize) -> Result<(Vec<u8>, header::Header), Problem> {
    let limit = len.min(MAX_HEADER_BYTES);
    let mut data = Vec::new();
    while data.len() < limit {
        let start = data.len();
        data.resize((start * 2).max(4096).min(limit), 0);
        input
            .read_exact(&mut data[start..])
            .map_err(|_| Problem::Unreadable)?;
        if let Some(header) = header::inspect(&data).map_err(Problem::Image)? {
            return Ok((data, header));
        }
    }
    Err(Problem::Image(Error::InvalidJpeg))
}

#[cfg(test)]
mod tests {
    use super::*;
    use jpeg_encoder::{ColorType, Encoder};
    use std::io::Cursor;

    #[test]
    fn a_short_header_does_not_read_a_large_photo() {
        let mut bytes = Vec::new();
        Encoder::new(&mut bytes, 97)
            .encode(&[128; 3 * 8 * 8], 8, 8, ColorType::Rgb)
            .unwrap();
        bytes.resize(4096, 0);
        let mut input = Cursor::new(bytes);
        let (_, header) = prefix(&mut input, MAX_FILE_BYTES).unwrap();
        assert!(header.len < 4096);
        assert_eq!(input.position(), 4096);
    }
}
