// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

use fast_image_resize::{
    FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer, create_srgb_mapper, images::Image,
    pixels::U16x3,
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

pub(super) fn resize(rgb: Vec<u8>, from: Dimensions, to: Dimensions) -> Result<Vec<u8>, Error> {
    if from == to {
        return Ok(rgb);
    }
    let mapper = create_srgb_mapper();
    let image = |d: Dimensions, kind| Image::new(d.width.into(), d.height.into(), kind);
    // Filter light, not gamma-encoded bytes. Release each full-size buffer
    // before allocating the next stage, especially for 8K photographs.
    let mut linear = image(from, PixelType::U16x3);
    let source = Image::from_vec_u8(from.width.into(), from.height.into(), rgb, PixelType::U8x3)
        .map_err(|_| Error::Resize)?;
    mapper
        .forward_map(&source, &mut linear)
        .map_err(|_| Error::Resize)?;
    drop(source);
    let mut scaled = image(to, PixelType::U16x3);
    let options = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Mitchell));
    Resizer::new()
        .resize_typed(
            &linear.typed_image::<U16x3>().ok_or(Error::Resize)?,
            &mut scaled.typed_image_mut::<U16x3>().ok_or(Error::Resize)?,
            &options,
        )
        .map_err(|_| Error::Resize)?;
    drop(linear);
    let mut output = image(to, PixelType::U8x3);
    mapper
        .backward_map(&scaled, &mut output)
        .map_err(|_| Error::Resize)?;
    Ok(output.into_vec())
}
