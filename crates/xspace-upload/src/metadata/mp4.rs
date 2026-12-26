// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Prepare a replacement prefix for a self-contained, single-track AVC MP4.
//! Only the chunk offsets may point into the media. Reject other layouts rather
//! than moving data whose references we don't understand.

mod tables;
mod tags;

use std::io::{self, Read};

use sha2::{Digest, Sha256};

use super::Metadata;

const MAX_PREFIX: usize = 1024 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Read(io::ErrorKind),
    Invalid,
    Unsupported,
    ExistingMetadata,
    TooLarge,
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        match e.kind() {
            io::ErrorKind::UnexpectedEof => Self::Invalid,
            kind => Self::Read(kind),
        }
    }
}

#[derive(Debug)]
pub struct Prefix {
    /// The new file starts with these bytes, including the mdat header.
    pub bytes: Vec<u8>,
    /// Where the unchanged media starts in the source.
    pub source_offset: u64,
    /// All source bytes through the mdat header, before relocation.
    pub source_sha256: [u8; 32],
    /// Expected length after sending the prefix and the rest of the source.
    pub size: u64,
}

// All parts come from the bounded movie prefix and validated spreadsheet cells.
fn atom(tag: &[u8; 4], parts: &[&[u8]]) -> Vec<u8> {
    let len = 8 + parts.iter().map(|p| p.len()).sum::<usize>();
    let mut bytes = Vec::with_capacity(len);
    bytes.extend_from_slice(&(len as u32).to_be_bytes());
    bytes.extend_from_slice(tag);
    for part in parts {
        bytes.extend_from_slice(part);
    }
    bytes
}

fn word(bytes: &[u8]) -> Result<u32, Error> {
    Ok(u32::from_be_bytes(
        *bytes.first_chunk().ok_or(Error::Invalid)?,
    ))
}

fn unexpected(tag: &[u8]) -> Error {
    match tag {
        b"meta" | b"uuid" | b"XMP_" | b"\xa9nam" | b"\xa9des" | b"\xa9inf" | b"desc" | b"keyw" => {
            Error::ExistingMetadata
        }
        _ => Error::Unsupported,
    }
}

fn header(bytes: &[u8], expected: &[u8; 4]) -> Result<usize, Error> {
    let tag = bytes.get(4..8).ok_or(Error::Invalid)?;
    if tag != expected {
        return Err(unexpected(tag));
    }
    match word(bytes)? {
        0 | 1 => Err(Error::Unsupported), // to EOF or an extended size
        2..=7 => Err(Error::Invalid),
        len => Ok(len as usize),
    }
}

/// Return the payload, advancing only within the parent box.
fn take<'a>(rest: &mut &'a mut [u8], tag: &[u8; 4]) -> Result<&'a mut [u8], Error> {
    let len = header(rest, tag)?;
    let (child, tail) = std::mem::take(rest)
        .split_at_mut_checked(len)
        .ok_or(Error::Invalid)?;
    *rest = tail;
    Ok(&mut child[8..])
}

fn finish(rest: &[u8]) -> Result<(), Error> {
    if rest.is_empty() {
        Ok(())
    } else {
        Err(unexpected(rest.get(4..8).ok_or(Error::Invalid)?))
    }
}

fn top(
    reader: &mut impl Read,
    offset: &mut usize,
    hash: &mut Sha256,
    tag: &[u8; 4],
) -> Result<Vec<u8>, Error> {
    let mut h = [0; 8];
    reader.read_exact(&mut h)?;
    let len = header(&h, tag)?;
    if len > MAX_PREFIX - *offset {
        return Err(Error::TooLarge);
    }
    *offset += len;
    let mut bytes = vec![0; len - 8];
    reader.read_exact(&mut bytes)?;
    hash.update(h);
    hash.update(&bytes);
    Ok(bytes)
}

fn user_data(mut data: &mut [u8], row: &Metadata) -> Result<Vec<u8>, Error> {
    let mut meta = take(&mut data, b"meta")?;
    finish(data)?;
    if word(meta)? != 0 {
        return Err(Error::Unsupported);
    }
    meta = &mut meta[4..];
    let handler = take(&mut meta, b"hdlr")?;
    if handler.len() < 24 || &handler[8..12] != b"mdir" {
        return Err(Error::Unsupported);
    }
    let items = take(&mut meta, b"ilst")?;
    finish(meta)?;
    // Keep the encoder and comment intact, but never add a second title,
    // description, keyword list or an alternative metadata container.
    let mut rest = &mut items[..];
    for tag in [b"\xa9too", b"\xa9cmt"] {
        if rest.get(4..8) == Some(tag) {
            let mut entry = take(&mut rest, tag)?;
            if take(&mut entry, b"data")?.len() < 8 {
                return Err(Error::Invalid);
            }
            finish(entry)?;
        }
    }
    finish(rest)?;
    Ok(tags::user_data(handler, items, row))
}

/// Read only the prefix, leaving `source` at the first byte of media. `size`
/// comes from the open source, not a box in it. The sender must still check EOF.
pub fn prepare(source: &mut impl Read, size: u64, row: &Metadata) -> Result<Prefix, Error> {
    let file_size = u32::try_from(size).map_err(|_| Error::TooLarge)?;
    let mut offset = 0;
    let mut hash = Sha256::new();
    let brand = top(source, &mut offset, &mut hash, b"ftyp")?;
    if brand.len() < 8 || !brand.len().is_multiple_of(4) || !brand.starts_with(b"isom") {
        return Err(Error::Unsupported);
    }
    let mut movie = top(source, &mut offset, &mut hash, b"moov")?;
    let free = top(source, &mut offset, &mut hash, b"free")?;
    if !free.is_empty() {
        return Err(Error::Unsupported);
    }
    let mut media = [0; 8];
    source.read_exact(&mut media)?;
    hash.update(media);
    let media_len = header(&media, b"mdat")?;
    if offset.checked_add(media_len) != Some(file_size as usize) || media_len == 8 {
        return Err(Error::Invalid);
    }
    let source_offset = offset + 8;
    let mut rest = &mut movie[..];
    let mvhd = take(&mut rest, b"mvhd")?;
    if mvhd.len() != 100 || mvhd[0] != 0 {
        return Err(Error::Unsupported);
    }
    let track = take(&mut rest, b"trak")?;
    let old = take(&mut rest, b"udta")?;
    finish(rest)?;
    let user = user_data(old, row)?;
    let keys = tags::keys(row);
    let xmp = tags::xmp(row);
    let growth = (user.len() + keys.len() + xmp.len())
        .checked_sub(old.len() + 8)
        .ok_or(Error::Invalid)?;
    let growth = u32::try_from(growth).map_err(|_| Error::TooLarge)?;
    let size = file_size.checked_add(growth).ok_or(Error::TooLarge)?;
    tables::relocate(track, source_offset as u32, file_size, growth)?;

    let mut bytes = atom(b"ftyp", &[&brand]);
    let mvhd = atom(b"mvhd", &[mvhd]);
    let track = atom(b"trak", &[track]);
    bytes.extend(atom(b"moov", &[&mvhd, &track, &user, &keys]));
    bytes.extend(atom(b"free", &[]));
    bytes.extend(xmp);
    bytes.extend(media);
    if bytes.len() != source_offset + growth as usize {
        return Err(Error::Invalid);
    }
    Ok(Prefix {
        bytes,
        source_offset: source_offset as u64,
        source_sha256: hash.finalize().into(),
        size: u64::from(size),
    })
}

#[cfg(any(test, feature = "test-servers"))]
pub(crate) mod fixture;
#[cfg(test)]
mod tests;
