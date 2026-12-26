// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

use super::*;

fn exif_space(space: u16) -> Vec<u8> {
    let mut data =
        b"Exif\0\0II*\0\x08\0\0\0\x01\0\x69\x87\x04\0\x01\0\0\0\x1a\0\0\0\0\0\0\0".to_vec();
    data.extend(b"\x01\0\x01\xa0\x03\0\x01\0\0\0");
    data.extend(space.to_le_bytes());
    data.extend([0; 6]);
    data
}

#[test]
fn an_explicit_srgb_tag_must_agree_with_the_profile() {
    let srgb = icc(1, 1, color::srgb().unwrap());
    let p3 = icc(1, 1, &ColorProfile::new_display_p3().encode().unwrap());
    let tagged = |space, profile: &[u8]| sample(false, &[(1, &exif_space(space)), (2, profile)]);
    assert!(preview(&tagged(1, &srgb), Original).is_ok());
    assert!(preview(&tagged(0xffff, &p3), Original).is_ok());
    for bad in [tagged(1, &p3), tagged(2, &srgb)] {
        assert_eq!(preview(&bad, Original), Err(Error::ColorProfile));
        assert_eq!(prepare(&bad, Original), Err(Error::ColorProfile));
    }
}

#[test]
fn a_second_picture_or_late_color_information_is_not_discarded() {
    let mut jpeg = sample(false, &[]);
    let second = jpeg.clone();
    jpeg.extend_from_slice(&second);
    assert!(prepare(&jpeg, Original).is_err());

    let mut late = sample(true, &[]);
    let scan = late.windows(2).rposition(|s| s == [0xff, 0xda]).unwrap();
    let mut segment = vec![0xff, 0xe1, 0, 0];
    segment.extend(orientation(6, true));
    let n = (segment.len() - 2) as u16;
    segment[2..4].copy_from_slice(&n.to_be_bytes());
    late.splice(scan..scan, segment);
    assert!(preview(&late, Original).is_ok());
    assert!(prepare(&late, Original).is_err());
}

#[test]
fn truncation_in_the_image_is_detected_after_preview() {
    let original = sample(false, &[]);
    let mut short = original[..original.len() - 2].to_vec();
    assert!(preview(&short, Original).is_ok());
    assert_eq!(prepare(&short, Original), Err(Error::InvalidJpeg));
    let start = short.windows(2).position(|s| s == [0xff, 0xda]).unwrap();
    short.truncate(start + 14);
    short.extend([0xff, 0xd9]);
    assert_eq!(prepare(&short, Original), Err(Error::InvalidJpeg));
}

#[test]
fn the_header_limit_includes_the_first_scan_header_but_not_pixels() {
    let jpeg = sample(false, &[]);
    let start = jpeg.windows(2).position(|s| s == [0xff, 0xda]).unwrap();
    let end = start + 2 + usize::from(u16::from_be_bytes([jpeg[start + 2], jpeg[start + 3]]));
    let mut padded = jpeg[..2].to_vec();
    let mut remaining = MAX_HEADER_BYTES - end;
    while remaining >= 4 {
        let segment = remaining.min(65537);
        padded.extend([0xff, 0xfe]);
        padded.extend(((segment - 2) as u16).to_be_bytes());
        padded.resize(padded.len() + segment - 4, 0);
        remaining -= segment;
    }
    padded.resize(padded.len() + remaining, 0xff);
    padded.extend_from_slice(&jpeg[2..]);
    assert_eq!(preview(&padded, Original), preview(&jpeg, Original));
    padded.insert(2, 0xff);
    assert_eq!(preview(&padded, Original), Err(Error::TooLarge));
}

#[test]
fn the_icc_cap_is_on_the_whole_profile_not_each_segment() {
    let mut profile = color::srgb().unwrap().to_vec();
    for (len, expected) in [(color::MAX_ICC, true), (color::MAX_ICC + 1, false)] {
        profile.resize(len, 0);
        profile[..4].copy_from_slice(&(len as u32).to_be_bytes());
        let count = len.div_ceil(60_000) as u8;
        let chunks: Vec<_> = profile
            .chunks(60_000)
            .enumerate()
            .map(|(i, data)| icc(i as u8 + 1, count, data))
            .collect();
        let parts: Vec<_> = chunks.iter().map(|chunk| (2, chunk.as_slice())).collect();
        let result = preview(&sample(false, &parts), Original);
        assert_eq!(result.is_ok(), expected, "{result:?}");
        if !expected {
            assert_eq!(result, Err(Error::ColorProfile));
        }
    }
}

#[test]
fn include_the_first_scan_in_the_scan_budget() {
    // Entropy, stuffed 0xff, restart and a fill byte before the next marker.
    let mut scans = vec![1, 0xff, 0, 0xff, 0xd0, 2, 0xff];
    let scan = [0xff, 0xda, 0, 8, 1, 1, 0, 1, 1, 0, 1];
    for _ in 1..64 {
        scans.extend(scan);
    }
    scans.extend([0xff, 0xd9]);
    assert_eq!(header::check_scans(&scans), Ok(()));
    scans.splice(0..0, [1].into_iter().chain(scan));
    assert_eq!(header::check_scans(&scans), Err(Error::TooLarge));
}

#[test]
fn a_single_pixel_above_either_limit_changes_the_decision() {
    let mut jpeg = sample(false, &[]);
    let sof = jpeg.windows(2).position(|s| s == [0xff, 0xc0]).unwrap();
    for (w, h) in [(3561u16, 14041u16), (6323, 11387)] {
        jpeg[sof + 5..sof + 7].copy_from_slice(&h.to_be_bytes());
        jpeg[sof + 7..sof + 9].copy_from_slice(&w.to_be_bytes());
        let result = preview(&jpeg, Max50Mp);
        if u64::from(w) * u64::from(h) == 50_000_001 {
            assert!(result.unwrap().output.area() <= 50_000_000);
        } else {
            assert_eq!(u64::from(w) * u64::from(h), 72_000_001);
            assert_eq!(result, Err(Error::TooLarge));
        }
    }
}

#[test]
fn the_longest_side_is_allowed_even_if_only_one_pixel_wide() {
    let mut jpeg = sample(false, &[]);
    let sof = jpeg.windows(2).position(|s| s == [0xff, 0xc0]).unwrap();
    jpeg[sof + 5..sof + 7].copy_from_slice(&1u16.to_be_bytes());
    jpeg[sof + 7..sof + 9].copy_from_slice(&MAX_SIDE.to_be_bytes());
    assert_eq!(preview(&jpeg, Original).unwrap().original.width, MAX_SIDE);
    jpeg[sof + 7..sof + 9].copy_from_slice(&(MAX_SIDE + 1).to_be_bytes());
    assert_eq!(preview(&jpeg, Original), Err(Error::TooLarge));
}
