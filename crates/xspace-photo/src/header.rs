// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

use crate::{
    Dimensions, Error,
    Error::{ColorProfile, InvalidJpeg, TooLarge, UnsupportedJpeg},
    MAX_FILE_BYTES, MAX_HEADER_BYTES, MAX_PIXELS, MAX_SIDE, Preview, Size, color, exif,
};

pub(super) struct Header {
    pub len: usize,
    pub frame: Dimensions,
    pub orientation: u8,
    pub transform: Option<color::Transform>,
    assumed_srgb: bool,
}

impl Header {
    pub fn preview(&self, size: Size) -> Preview {
        let mut original = self.frame;
        if self.orientation >= 5 {
            std::mem::swap(&mut original.width, &mut original.height);
        }
        Preview {
            original,
            output: original.fit(size),
            assumed_srgb: self.assumed_srgb,
        }
    }
}

// The decoder reports both absent and incomplete profiles as None. Only
// the former allows us to assume sRGB. Sequence numbers start at one.
#[derive(Default)]
struct Profile<'a> {
    chunks: Vec<Option<&'a [u8]>>,
    size: usize,
}

impl<'a> Profile<'a> {
    fn add(&mut self, segment: &'a [u8]) -> Result<(), Error> {
        let Some([index, count, data @ ..]) = segment.strip_prefix(b"ICC_PROFILE\0") else {
            return Err(ColorProfile);
        };
        if *index == 0 || index > count || data.is_empty() {
            return Err(ColorProfile);
        }
        if self.chunks.is_empty() {
            self.chunks.resize((*count).into(), None);
        }
        self.size += data.len();
        if self.size > color::MAX_ICC
            || self.chunks.len() != usize::from(*count)
            || self.chunks[usize::from(*index) - 1].replace(data).is_some()
        {
            return Err(ColorProfile);
        }
        Ok(())
    }

    fn transform(self) -> Result<Option<color::Transform>, Error> {
        if self.chunks.is_empty() {
            return Ok(None);
        }
        let mut bytes = Vec::with_capacity(self.size);
        for chunk in self.chunks {
            bytes.extend_from_slice(chunk.ok_or(ColorProfile)?);
        }
        color::transform(&bytes).map(Some)
    }
}

fn frame(data: &[u8]) -> Result<Dimensions, Error> {
    let [precision, h1, h2, w1, w2, components, rest @ ..] = data else {
        return Err(InvalidJpeg);
    };
    if *precision != 8 || *components != 3 {
        return Err(UnsupportedJpeg);
    }
    let width = u16::from_be_bytes([*w1, *w2]);
    let height = u16::from_be_bytes([*h1, *h2]);
    let size = Dimensions { width, height };
    if rest.len() != 9 || width == 0 || height == 0 {
        return Err(InvalidJpeg);
    }
    if width.max(height) > MAX_SIDE || size.area() > MAX_PIXELS {
        return Err(TooLarge);
    }
    Ok(size)
}

fn payload<'a>(bytes: &mut &'a [u8]) -> Result<Option<&'a [u8]>, Error> {
    let Some((length, rest)) = bytes.split_first_chunk::<2>() else {
        return Ok(None);
    };
    let len = usize::from(u16::from_be_bytes(*length))
        .checked_sub(2)
        .ok_or(InvalidJpeg)?;
    let Some((data, next)) = rest.split_at_checked(len) else {
        return Ok(None);
    };
    *bytes = next;
    Ok(Some(data))
}

fn scan_header(data: &[u8]) -> Result<(), Error> {
    if !matches!(data.first(), Some(1..=3)) || data.len() != 4 + 2 * usize::from(data[0]) {
        return Err(InvalidJpeg);
    }
    Ok(())
}

pub(super) fn read(jpeg: &[u8]) -> Result<Header, Error> {
    inspect(jpeg)?.ok_or(InvalidJpeg)
}

/// None means the next chunk may complete the header. Never request the
/// rest of the image just to distinguish a short read from a bad marker.
pub(super) fn inspect(jpeg: &[u8]) -> Result<Option<Header>, Error> {
    if jpeg.len() > MAX_FILE_BYTES {
        return Err(TooLarge);
    }
    if jpeg.len() < 2 {
        return Ok(None);
    }
    let prefix = &jpeg[..jpeg.len().min(MAX_HEADER_BYTES)];
    let incomplete = || {
        if prefix.len() == MAX_HEADER_BYTES {
            Err(TooLarge)
        } else {
            Ok(None)
        }
    };
    let mut bytes = prefix.strip_prefix(&[0xff, 0xd8]).ok_or(InvalidJpeg)?;
    let mut dimensions = None;
    let mut exif = None;
    let mut profile = Profile::default();
    loop {
        if bytes.is_empty() {
            return incomplete();
        }
        if bytes[0] != 0xff {
            return Err(InvalidJpeg);
        }
        let Some((&marker, rest)) = skip_fill(bytes).split_first() else {
            return incomplete();
        };
        bytes = rest;
        let Some(data) = payload(&mut bytes)? else {
            return incomplete();
        };
        match marker {
            0xda => {
                scan_header(data)?;
                break;
            }
            0xc0 | 0xc2 if dimensions.is_none() => dimensions = Some(frame(data)?),
            0xe1 if data.starts_with(b"Exif") => {
                if exif.is_some() {
                    return Err(Error::InvalidExif);
                }
                let tiff = data.strip_prefix(b"Exif\0\0").ok_or(Error::InvalidExif)?;
                exif = Some(exif::read(tiff)?);
            }
            0xe2 if data.starts_with(b"ICC_PROFILE") => profile.add(data)?,
            0xe2 if data.starts_with(b"MPF\0") => return Err(UnsupportedJpeg),
            0xc4 | 0xdb | 0xdd | 0xe0..=0xef | 0xfe => {}
            _ => return Err(UnsupportedJpeg),
        }
    }
    let frame = dimensions.ok_or(InvalidJpeg)?;
    let exif = exif.unwrap_or_default();
    let transform = profile.transform()?;
    if !color::agrees_with_exif(exif.color_space, transform.as_ref()) {
        return Err(ColorProfile);
    }
    Ok(Some(Header {
        len: prefix.len() - bytes.len(),
        frame,
        orientation: exif.orientation.unwrap_or(1),
        assumed_srgb: transform.is_none() && exif.color_space.is_none(),
        transform,
    }))
}

/// A decoder may stop at the first EOI or accept metadata between scans.
/// Reject additional images and anything that could change the preview.
pub(super) fn check_scans(mut bytes: &[u8]) -> Result<(), Error> {
    let mut scans = 1;
    let mut in_scan = true;
    let mut data = false;
    loop {
        let next = bytes.iter().position(|&b| b == 0xff).ok_or(InvalidJpeg)?;
        if next != 0 && !in_scan {
            return Err(InvalidJpeg);
        }
        data |= next != 0;
        let (&marker, rest) = skip_fill(&bytes[next..]).split_first().ok_or(InvalidJpeg)?;
        bytes = rest;
        match marker {
            0 if in_scan => data = true,
            0xd0..=0xd7 if in_scan => {}
            _ if in_scan && !data => return Err(InvalidJpeg),
            0xd9 if bytes.is_empty() && in_scan => return Ok(()),
            0xda => {
                scans += 1;
                if scans > crate::MAX_SCANS {
                    return Err(TooLarge);
                }
                scan_header(payload(&mut bytes)?.ok_or(InvalidJpeg)?)?;
                in_scan = true;
                data = false;
            }
            0xc4 | 0xdb | 0xdd | 0xfe => {
                payload(&mut bytes)?.ok_or(InvalidJpeg)?;
                in_scan = false;
            }
            0xe0..=0xef => return Err(UnsupportedJpeg),
            _ => return Err(InvalidJpeg),
        }
    }
}

fn skip_fill(mut bytes: &[u8]) -> &[u8] {
    while let Some(rest) = bytes.strip_prefix(&[0xff]) {
        bytes = rest;
    }
    bytes
}
