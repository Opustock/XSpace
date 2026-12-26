// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Only IFD0 describes the main image. The thumbnail can have its own orientation.

use crate::Error::{self, InvalidExif};

#[derive(Default)]
pub(super) struct Exif {
    pub orientation: Option<u8>,
    pub color_space: Option<u16>,
}

pub(super) fn read(tiff: &[u8]) -> Result<Exif, Error> {
    let little = match tiff.get(..4) {
        Some(b"II*\0") => true,
        Some(b"MM\0*") => false,
        _ => return Err(InvalidExif),
    };
    let short = |bytes: &[u8]| {
        let pair = [bytes[0], bytes[1]];
        if little {
            u16::from_le_bytes(pair)
        } else {
            u16::from_be_bytes(pair)
        }
    };
    let long = |bytes: &[u8]| {
        let four = [bytes[0], bytes[1], bytes[2], bytes[3]];
        if little {
            u32::from_le_bytes(four)
        } else {
            u32::from_be_bytes(four)
        }
    };
    let directory = |offset: u32| {
        if offset < 8 {
            return Err(InvalidExif);
        }
        let start = tiff.get(offset as usize..).ok_or(InvalidExif)?;
        let count = short(start.get(..2).ok_or(InvalidExif)?);
        let entries = start
            .get(2..2 + usize::from(count) * 12)
            .ok_or(InvalidExif)?;
        Ok(entries.as_chunks::<12>().0)
    };
    let value = |entry: &[u8]| {
        if short(&entry[2..]) != 3 || long(&entry[4..]) != 1 {
            return Err(InvalidExif);
        }
        Ok(short(&entry[8..]))
    };
    let mut exif = Exif::default();
    let mut subdir = None;
    for entry in directory(long(tiff.get(4..8).ok_or(InvalidExif)?))? {
        match short(entry) {
            0x0112 => {
                let o = value(entry)?;
                if !(1..=8).contains(&o) || exif.orientation.is_some() {
                    return Err(InvalidExif);
                }
                exif.orientation = Some(o as u8);
            }
            0x8769 => {
                if subdir.is_some() || short(&entry[2..]) != 4 || long(&entry[4..]) != 1 {
                    return Err(InvalidExif);
                }
                subdir = Some(long(&entry[8..]));
            }
            _ => {}
        }
    }
    if let Some(offset) = subdir {
        for entry in directory(offset)? {
            if short(entry) == 0xa001 && exif.color_space.replace(value(entry)?).is_some() {
                return Err(InvalidExif);
            }
        }
    }
    Ok(exif)
}
