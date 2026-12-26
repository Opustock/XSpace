// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

use crate::{
    Dimensions, Error,
    Error::{ColorProfile, InvalidJpeg, TooLarge, UnsupportedJpeg},
    MAX_FILE_BYTES, MAX_HEADER_BYTES, MAX_PIXELS, MAX_SIDE, Preview, Size, color, exif,
};

pub(super) struct Header {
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

pub(super) fn read(jpeg: &[u8]) -> Result<Header, Error> {
    if jpeg.len() > MAX_FILE_BYTES {
        return Err(TooLarge);
    }
    let prefix = &jpeg[..jpeg.len().min(MAX_HEADER_BYTES)];
    let mut bytes = prefix.strip_prefix(&[0xff, 0xd8]).ok_or(InvalidJpeg)?;
    let mut dimensions = None;
    let mut exif = None;
    let mut profile = Profile::default();
    loop {
        bytes = bytes.strip_prefix(&[0xff]).ok_or(InvalidJpeg)?;
        while let Some(rest) = bytes.strip_prefix(&[0xff]) {
            bytes = rest;
        }
        let [marker, hi, lo, rest @ ..] = bytes else {
            return Err(InvalidJpeg);
        };
        let len = usize::from(u16::from_be_bytes([*hi, *lo]))
            .checked_sub(2)
            .ok_or(InvalidJpeg)?;
        if prefix.len() - rest.len() + len > MAX_HEADER_BYTES {
            return Err(TooLarge);
        }
        let (data, next) = rest.split_at_checked(len).ok_or(InvalidJpeg)?;
        bytes = next;
        match *marker {
            0xda => {
                if !matches!(data.first(), Some(1..=3))
                    || data.len() != 4 + 2 * usize::from(data[0])
                {
                    return Err(InvalidJpeg);
                }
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
    if transform.is_none() && exif.color_space.is_some_and(|space| space != 1) {
        return Err(ColorProfile);
    }
    Ok(Header {
        frame,
        orientation: exif.orientation.unwrap_or(1),
        assumed_srgb: transform.is_none() && exif.color_space.is_none(),
        transform,
    })
}
