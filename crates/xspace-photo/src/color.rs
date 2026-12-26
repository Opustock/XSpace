// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

use std::{
    collections::BTreeSet,
    sync::{Arc, LazyLock},
};

use moxcms::{
    ColorProfile, DataColorSpace, Layout, ParsingOptions, ProfileClass, RenderingIntent,
    TransferCharacteristics, Transform8BitExecutor, TransformOptions,
};

use crate::Error;

pub(super) const MAX_ICC: usize = 1024 * 1024;
pub(super) type Transform = Arc<Transform8BitExecutor>;

pub(super) fn srgb() -> Result<&'static [u8], Error> {
    // The profile includes its creation time. Generate it once rather than
    // giving otherwise identical exports different metadata a second apart.
    static PROFILE: LazyLock<Result<Vec<u8>, Error>> =
        LazyLock::new(|| ColorProfile::new_srgb().encode().map_err(|_| Error::Encode));
    PROFILE.as_deref().map_err(|e| *e)
}

#[test]
fn the_srgb_profile_is_shared_by_every_photo() {
    let first = srgb().unwrap();
    let next = srgb().unwrap();
    assert_eq!(first.as_ptr(), next.as_ptr());
}

pub(super) fn transform(icc: &[u8]) -> Result<Transform, Error> {
    let invalid = Error::ColorProfile;
    if icc.len() < 132 || icc.len() > MAX_ICC || icc[..4] != (icc.len() as u32).to_be_bytes() {
        return Err(invalid);
    }
    // Only RGB matrix profiles. Never approximate a lookup-table profile
    // with its fallback matrix or reinterpret an HDR transfer as sRGB.
    let tags = u32::from_be_bytes(icc[128..132].try_into().unwrap()) as usize;
    let table = icc[132..]
        .get(..tags.checked_mul(12).ok_or(invalid)?)
        .ok_or(invalid)?;
    let mut seen = BTreeSet::new();
    for entry in table.as_chunks::<12>().0 {
        let offset = u32::from_be_bytes(entry[4..8].try_into().unwrap()) as usize;
        let length = u32::from_be_bytes(entry[8..12].try_into().unwrap()) as usize;
        if offset < 132 + table.len()
            || length < 8
            || offset.saturating_add(length) > icc.len()
            || !seen.insert(&entry[..4])
            || matches!(&entry[..3], b"A2B" | b"B2A" | b"D2B" | b"B2D")
        {
            return Err(invalid);
        }
    }
    let options = ParsingOptions {
        max_profile_size: MAX_ICC + 1,
        max_allowed_clut_size: 0,
        ..Default::default()
    };
    let profile = ColorProfile::new_from_slice_with_options(icc, options).map_err(|_| invalid)?;
    if !profile.is_matrix_shaper()
        || profile.pcs != DataColorSpace::Xyz
        || !matches!(
            profile.profile_class,
            ProfileClass::InputDevice | ProfileClass::DisplayDevice
        )
        || profile
            .cicp
            .is_some_and(|c| c.transfer_characteristics != TransferCharacteristics::Srgb)
    {
        return Err(invalid);
    }
    let options = TransformOptions {
        rendering_intent: RenderingIntent::RelativeColorimetric,
        ..Default::default()
    };
    profile
        .create_transform_8bit(Layout::Rgb, &ColorProfile::new_srgb(), Layout::Rgb, options)
        .map_err(|_| invalid)
}

/// EXIF 1 declares sRGB. Check the transform rather than trusting an ICC
/// description string. Allow a rounding step on each channel.
pub(super) fn agrees_with_exif(space: Option<u16>, transform: Option<&Transform>) -> bool {
    match (space, transform) {
        (None, _) | (Some(1), None) | (Some(0xffff), Some(_)) => true,
        (Some(1), Some(transform)) => [32, 96, 160, 224].into_iter().all(|v| {
            let colors = [v, v, v, v, 64, 64, 64, v, 64, 64, 64, v];
            let mut out = [0; 12];
            transform.transform(&colors, &mut out).is_ok()
                && out.iter().zip(colors).all(|(a, b)| a.abs_diff(b) <= 1)
        }),
        _ => false,
    }
}

pub(super) fn convert(rgb: &mut [u8], transform: &Transform) -> Result<(), Error> {
    let mut scratch = [0; 3 * 4096];
    for chunk in rgb.chunks_mut(scratch.len()) {
        let out = &mut scratch[..chunk.len()];
        transform
            .transform(chunk, out)
            .map_err(|_| Error::ColorProfile)?;
        chunk.copy_from_slice(out);
    }
    Ok(())
}
