// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

use std::sync::LazyLock;

use fast_image_resize::{
    FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer, create_srgb_mapper,
    images::{Image, TypedImage},
    pixels::U16,
};

use crate::{Dimensions, Error};

pub(super) fn orient(rgb: Vec<u8>, frame: Dimensions, orientation: u8) -> Vec<u8> {
    if orientation == 1 {
        return rgb;
    }
    let w = usize::from(frame.width);
    let h = usize::from(frame.height);
    let mut upright = vec![0; rgb.len()];
    for (y, row) in rgb.chunks_exact(3 * w).enumerate() {
        for (x, pixel) in row.as_chunks::<3>().0.iter().enumerate() {
            let dx = if matches!(orientation, 2 | 3 | 7 | 8) {
                w - 1 - x
            } else {
                x
            };
            let dy = if matches!(orientation, 3 | 4 | 6 | 7) {
                h - 1 - y
            } else {
                y
            };
            let index = if orientation >= 5 {
                dx * h + dy
            } else {
                dy * w + dx
            };
            upright[3 * index..3 * index + 3].copy_from_slice(pixel);
        }
    }
    upright
}

// Map the two ramps once, using the same sRGB rounding as the image mapper.
// This lets us read and write interleaved RGB without a full-size staging plane.
struct Tables {
    linear: Vec<U16>,
    srgb: Vec<u8>,
}

fn tables() -> Result<Tables, Error> {
    let mapper = create_srgb_mapper();
    let mut bytes = Image::new(256, 1, PixelType::U8);
    for (value, byte) in (0..=u8::MAX).zip(bytes.buffer_mut()) {
        *byte = value;
    }
    let mut linear = Image::new(256, 1, PixelType::U16);
    mapper
        .forward_map(&bytes, &mut linear)
        .map_err(|_| Error::Resize)?;
    let mut words = TypedImage::<U16>::new(256, 256);
    for (value, word) in (0..=u16::MAX).zip(words.pixels_mut()) {
        *word = U16::new(value);
    }
    let ramp = fast_image_resize::images::ImageRef::from_pixels(256, 256, words.pixels())
        .map_err(|_| Error::Resize)?;
    let mut srgb = Image::new(256, 256, PixelType::U8);
    mapper
        .backward_map(&ramp, &mut srgb)
        .map_err(|_| Error::Resize)?;
    Ok(Tables {
        linear: linear
            .typed_image::<U16>()
            .ok_or(Error::Resize)?
            .pixels()
            .to_vec(),
        srgb: srgb.into_vec(),
    })
}

pub(super) fn resize(mut rgb: Vec<u8>, from: Dimensions, to: Dimensions) -> Result<Vec<u8>, Error> {
    if from == to {
        return Ok(rgb);
    }
    let pixels = to.area() as usize;
    if pixels > from.area() as usize || rgb.len() != from.area() as usize * 3 {
        return Err(Error::Resize);
    }
    static TABLES: LazyLock<Result<Tables, Error>> = LazyLock::new(tables);
    let lut = TABLES.as_ref().map_err(|_| Error::Resize)?;
    let mut linear = TypedImage::<U16>::new(from.width.into(), from.height.into());
    let mut scaled = TypedImage::<U16>::new(to.width.into(), to.height.into());
    let options = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Mitchell));
    let mut resizer = Resizer::new();

    // Mitchell filters channels independently. Read an entire channel before
    // writing its shorter result back, leaving the other channels untouched.
    for channel in 0..3 {
        for (word, pixel) in linear.pixels_mut().iter_mut().zip(rgb.as_chunks::<3>().0) {
            *word = lut.linear[usize::from(pixel[channel])];
        }
        resizer
            .resize_typed(&linear, &mut scaled, &options)
            .map_err(|_| Error::Resize)?;
        for (pixel, word) in rgb.as_chunks_mut::<3>().0.iter_mut().zip(scaled.pixels()) {
            pixel[channel] = lut.srgb[usize::from(word.0)];
        }
    }
    rgb.truncate(3 * pixels);
    Ok(rgb)
}
