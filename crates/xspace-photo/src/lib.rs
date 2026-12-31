// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Prepare sRGB JPEGs without changing the original files.

mod color;
mod exif;
mod header;
mod pixels;
mod plan;

pub use plan::{Counts, Entry, Event, Outcome, Plan, PlanError, Problem, Report, Status, Stop};

use jpeg_encoder::{ColorType, Encoder, SamplingFactor};
use zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};
use zune_jpeg::JpegDecoder;

#[cfg(test)]
mod tests;

pub const MAX_FILE_BYTES: usize = 128 * 1024 * 1024;
pub const MAX_HEADER_BYTES: usize = 8 * 1024 * 1024;
const MAX_SIDE: u16 = 16_384;
const MAX_PIXELS: u64 = 72_000_000;
const MAX_SCANS: usize = 64;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    InvalidJpeg,
    UnsupportedJpeg,
    TooLarge,
    InvalidExif,
    ColorProfile,
    Resize,
    Encode,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Size {
    Original,
    Max50Mp,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Dimensions {
    pub width: u16,
    pub height: u16,
}

impl Dimensions {
    fn area(self) -> u64 {
        u64::from(self.width) * u64::from(self.height)
    }

    fn fit(self, size: Size) -> Self {
        const LIMIT: u64 = 50_000_000;
        if size == Size::Original || self.area() <= LIMIT {
            return self;
        }
        // Round both sides down so that rounding can't put us over the limit.
        let w = u64::from(self.width);
        let h = u64::from(self.height);
        Self {
            width: (LIMIT * w / h).isqrt() as u16,
            height: (LIMIT * h / w).isqrt() as u16,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Preview {
    /// Dimensions as displayed, after applying the EXIF orientation.
    pub original: Dimensions,
    pub output: Dimensions,
    pub assumed_srgb: bool,
}

/// Only needs the JPEG header through the first start-of-scan segment. This
/// checks the processing choices, not the integrity of the compressed data.
pub fn preview(jpeg: &[u8], size: Size) -> Result<Preview, Error> {
    Ok(header::read(jpeg)?.preview(size))
}

/// Decode and encode once. Only the new sRGB profile goes into the output.
pub fn prepare(input: impl AsRef<[u8]>, size: Size) -> Result<Vec<u8>, Error> {
    let jpeg = input.as_ref();
    let header = header::read(jpeg)?;
    let plan = header.preview(size);
    header::check_scans(&jpeg[header.len..])?;
    let options = DecoderOptions::default()
        .set_strict_mode(true)
        .set_max_width(MAX_SIDE.into())
        .set_max_height(MAX_SIDE.into())
        .jpeg_set_max_metadata_size(MAX_HEADER_BYTES)
        .jpeg_set_max_scans(MAX_SCANS)
        .jpeg_set_out_colorspace(ColorSpace::RGB);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(jpeg), options);
    decoder.decode_headers().map_err(|_| Error::InvalidJpeg)?;
    let Dimensions { width, height } = header.frame;
    if decoder.dimensions() != Some((width.into(), height.into()))
        || !matches!(
            decoder.input_colorspace(),
            Some(ColorSpace::RGB | ColorSpace::YCbCr)
        )
    {
        return Err(Error::UnsupportedJpeg);
    }
    let mut rgb = decoder.decode().map_err(|_| Error::InvalidJpeg)?;
    drop(decoder);
    // A reviewed file owns its compressed input. Release it before resizing.
    drop(input);
    if rgb.len() != 3 * header.frame.area() as usize {
        return Err(Error::InvalidJpeg);
    }
    if let Some(transform) = header.transform {
        color::convert(&mut rgb, &transform)?;
    }
    let upright = pixels::orient(rgb, header.frame, header.orientation);
    let result = pixels::resize(upright, plan.original, plan.output)?;
    encode(&result, plan.output)
}

fn encode(rgb: &[u8], size: Dimensions) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    let mut encoder = Encoder::new(&mut out, 97);
    encoder.set_sampling_factor(SamplingFactor::R_4_4_4);
    encoder.set_optimized_huffman_tables(true);
    encoder
        .add_icc_profile(color::srgb()?)
        .map_err(|_| Error::Encode)?;
    encoder
        .encode(rgb, size.width, size.height, ColorType::Rgb)
        .map_err(|_| Error::Encode)?;
    Ok(out)
}
