// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

mod limits;
mod review;

use super::*;
use Size::{Max50Mp, Original};
use moxcms::ColorProfile;

const COLORS: [[u8; 3]; 4] = [[202, 45, 31], [37, 178, 35], [29, 38, 215], [205, 190, 17]];

pub(crate) fn sample(progressive: bool, segments: &[(u8, &[u8])]) -> Vec<u8> {
    let mut data = Vec::new();
    let mut enc = Encoder::new(&mut data, 100);
    enc.set_sampling_factor(SamplingFactor::R_4_4_4);
    enc.set_progressive(progressive);
    for &(number, bytes) in segments {
        enc.add_app_segment(number, bytes.to_vec()).unwrap();
    }
    let mut rgb = Vec::new();
    for y in 0..64 {
        for x in 0..96 {
            rgb.extend(COLORS[(y / 32) * 2 + (x / 48)]);
        }
    }
    enc.encode(&rgb, 96, 64, ColorType::Rgb).unwrap();
    data
}

fn orientation(n: u8, little: bool) -> Vec<u8> {
    let mut tag = b"Exif\0\0".to_vec();
    if little {
        tag.extend(b"II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0");
        tag.extend([n, 0]);
    } else {
        tag.extend(b"MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01");
        tag.extend([0, n]);
    }
    tag.extend([0; 6]);
    tag
}

fn icc(index: u8, count: u8, data: &[u8]) -> Vec<u8> {
    let mut segment = b"ICC_PROFILE\0".to_vec();
    segment.extend([index, count]);
    segment.extend_from_slice(data);
    segment
}

fn contains(bytes: &[u8], pattern: &[u8]) -> bool {
    bytes.windows(pattern.len()).any(|w| w == pattern)
}

#[test]
fn orientations_map_all_four_corners_for_both_byte_orders() {
    let orders = [
        "ABCD", "BADC", "DCBA", "CDAB", "ACBD", "CADB", "DBCA", "BDAC",
    ];
    for little in [false, true] {
        for (index, order) in orders.iter().enumerate() {
            let tag = orientation(index as u8 + 1, little);
            let jpeg = sample(false, &[(1, &tag)]);
            let plan = preview(&jpeg, Max50Mp).unwrap();
            let (w, h) = if index < 4 { (96, 64) } else { (64, 96) };
            assert_eq!(
                plan.original,
                Dimensions {
                    width: w,
                    height: h
                }
            );
            assert_eq!(plan.output, plan.original);
            assert!(plan.assumed_srgb);
            let output = prepare(&jpeg, Max50Mp).unwrap();
            let mut reader = JpegDecoder::new(ZCursor::new(output));
            let pixels = reader.decode().unwrap();
            assert!(reader.exif().is_none());
            assert_eq!(reader.dimensions(), Some((w.into(), h.into())));
            for (i, letter) in order.bytes().enumerate() {
                let x = (1 + 2 * (i % 2)) * usize::from(w) / 4;
                let y = (1 + 2 * (i / 2)) * usize::from(h) / 4;
                let start = 3 * (y * usize::from(w) + x);
                let expected = COLORS[(letter - b'A') as usize];
                for c in 0..3 {
                    assert!(
                        pixels[start + c].abs_diff(expected[c]) <= 4,
                        "{order} corner {i}"
                    );
                }
            }
        }
    }
}

#[test]
fn a_bad_or_ambiguous_orientation_is_not_assumed_upright() {
    for tag in [
        orientation(0, true),
        orientation(9, false),
        b"Exif\0\0II*\0".to_vec(),
    ] {
        let jpeg = sample(false, &[(1, &tag)]);
        assert_eq!(preview(&jpeg, Original), Err(Error::InvalidExif));
    }
    let tag = orientation(6, true);
    let jpeg = sample(false, &[(1, &tag), (1, &tag)]);
    assert_eq!(preview(&jpeg, Original), Err(Error::InvalidExif));
}

#[test]
fn uncalibrated_exif_without_an_icc_profile_is_not_srgb() {
    let mut tag =
        b"Exif\0\0II*\0\x08\0\0\0\x01\0\x69\x87\x04\0\x01\0\0\0\x1a\0\0\0\0\0\0\0".to_vec();
    tag.extend(b"\x01\0\x01\xa0\x03\0\x01\0\0\0\xff\xff\0\0\0\0\0\0");
    assert_eq!(
        preview(&sample(false, &[(1, &tag)]), Original),
        Err(Error::ColorProfile)
    );
    let pos = tag.len() - 8;
    tag[pos..pos + 2].copy_from_slice(&[1, 0]);
    assert!(
        !preview(&sample(false, &[(1, &tag)]), Original)
            .unwrap()
            .assumed_srgb
    );
}

#[test]
fn display_p3_is_converted_before_writing_a_new_profile() {
    let p3 = ColorProfile::new_display_p3().encode().unwrap();
    let a = icc(1, 2, &p3[..200]);
    let b = icc(2, 2, &p3[200..]);
    let input = sample(
        true,
        &[
            (2, &b),
            (2, &a),
            (1, b"http://ns.adobe.com/xap/1.0/\0private title"),
            (11, b"private manifest"),
        ],
    );
    assert!(!preview(&input, Original).unwrap().assumed_srgb);
    let result = prepare(&input, Original).unwrap();
    assert!(!contains(&result, b"private"));
    assert!(!preview(&result, Original).unwrap().assumed_srgb);
    let mut reader = JpegDecoder::new(ZCursor::new(result));
    let rgb = reader.decode().unwrap();
    assert_eq!(reader.icc_profile().unwrap(), color::srgb().unwrap());
    assert_eq!(
        reader.info().unwrap().sample_ratio,
        zune_jpeg::SampleRatios::None
    );
    // The red patch is outside the sRGB gamut. Just relabelling it leaves green at 45.
    let center = 3 * (96 * 16 + 24);
    assert!(
        rgb[center] > 214 && rgb[center + 1] < 20,
        "{:?}",
        &rgb[center..center + 3]
    );
}

#[test]
fn a_broken_profile_is_not_an_untagged_photo() {
    let profile = color::srgb().unwrap();
    let single = icc(1, 1, profile);
    for bad in [
        icc(0, 1, profile),
        icc(1, 2, profile),
        icc(1, 1, &profile[..200]),
        icc(1, 1, b"not a profile"),
        b"ICC_PROFILE\0".to_vec(),
    ] {
        assert_eq!(
            preview(&sample(false, &[(2, &bad)]), Original),
            Err(Error::ColorProfile)
        );
    }
    let dup = sample(false, &[(2, &single), (2, &single)]);
    assert_eq!(preview(&dup, Original), Err(Error::ColorProfile));
}

#[test]
fn reject_inconsistent_icc_chunks_and_unsupported_profiles() {
    let profile = color::srgb().unwrap();
    let first = icc(1, 2, &profile[..100]);
    for second in [
        icc(2, 3, &profile[100..]),
        icc(2, 2, &[]),
        icc(3, 2, &profile[100..]),
    ] {
        let jpeg = sample(false, &[(2, &first), (2, &second)]);
        assert_eq!(preview(&jpeg, Original), Err(Error::ColorProfile));
    }
    let mut lut = profile.to_vec();
    lut[132..136].copy_from_slice(b"A2B0");
    let mut invalid_size = profile.to_vec();
    invalid_size.push(0);
    let mut bad_table = profile.to_vec();
    bad_table[128..132].copy_from_slice(&u32::MAX.to_be_bytes());
    let mut duplicate = profile.to_vec();
    duplicate.copy_within(132..136, 144);
    let mut outside = profile.to_vec();
    outside[136..140].copy_from_slice(&u32::MAX.to_be_bytes());
    for invalid in [lut, invalid_size, bad_table, duplicate, outside] {
        let jpeg = sample(false, &[(2, &icc(1, 1, &invalid))]);
        assert_eq!(preview(&jpeg, Original), Err(Error::ColorProfile));
    }
}

#[test]
fn a_malformed_ifd_does_not_hide_the_orientation() {
    let mut tag = orientation(6, true);
    for (index, value) in [(10, 0xff), (14, 0xff), (18, 4), (20, 2)] {
        let before = tag[index];
        tag[index] = value;
        assert_eq!(
            preview(&sample(false, &[(1, &tag)]), Original),
            Err(Error::InvalidExif)
        );
        tag[index] = before;
    }
}

#[test]
fn the_pixel_limit_is_inclusive_and_independent_of_orientation() {
    for (w, h, ow, oh) in [
        (10880, 6120, 9428, 5303),
        (10000, 5000, 10000, 5000),
        (10001, 5000, 10000, 4999),
        (5504, 3072, 5504, 3072),
        (1, 1, 1, 1),
    ] {
        for (width, height, expected) in [(w, h, (ow, oh)), (h, w, (oh, ow))] {
            let original = Dimensions { width, height };
            assert_eq!(original.fit(Original), original);
            let out = original.fit(Max50Mp);
            assert_eq!((out.width, out.height), expected);
            assert!(out.area() <= 50_000_000);
        }
    }
}

#[test]
fn only_the_header_is_needed_for_preview() {
    let input = sample(false, &[]);
    let scan = input.windows(2).position(|p| p == [0xff, 0xda]).unwrap();
    let end = scan + 2 + usize::from(u16::from_be_bytes([input[scan + 2], input[scan + 3]]));
    for i in 0..end {
        assert!(preview(&input[..i], Original).is_err(), "length {i}");
    }
    assert_eq!(
        preview(&input[..end], Original).unwrap(),
        preview(&input, Original).unwrap()
    );
    assert_eq!(prepare(&input[..end], Original), Err(Error::InvalidJpeg));
}

#[test]
fn reject_unsupported_frames_before_decoding() {
    let mut input = sample(false, &[]);
    let sof = input.windows(2).position(|p| p == [0xff, 0xc0]).unwrap();
    for (width, height, err) in [
        (0u16, 1u16, Error::InvalidJpeg),
        (16_385, 1, Error::TooLarge),
        (12_000, 6001, Error::TooLarge),
    ] {
        input[sof + 5..sof + 7].copy_from_slice(&height.to_be_bytes());
        input[sof + 7..sof + 9].copy_from_slice(&width.to_be_bytes());
        assert_eq!(preview(&input, Max50Mp), Err(err));
    }
    input[sof + 4] = 12;
    assert_eq!(preview(&input, Original), Err(Error::UnsupportedJpeg));
    input[sof + 4] = 8;
    input[sof + 9] = 4;
    assert_eq!(preview(&input, Original), Err(Error::UnsupportedJpeg));
}

#[test]
fn preview_applies_orientation_before_the_size_limit() {
    let mut input = sample(false, &[(1, &orientation(6, true))]);
    let sof = input.windows(2).position(|p| p == [0xff, 0xc0]).unwrap();
    input[sof + 5..sof + 7].copy_from_slice(&6000u16.to_be_bytes());
    input[sof + 7..sof + 9].copy_from_slice(&12000u16.to_be_bytes());
    let plan = preview(&input, Max50Mp).unwrap();
    assert_eq!(
        plan.original,
        Dimensions {
            width: 6000,
            height: 12000
        }
    );
    assert_eq!(
        plan.output,
        Dimensions {
            width: 5000,
            height: 10000
        }
    );
    assert_eq!(preview(&input, Original).unwrap().output, plan.original);
}

#[test]
fn a_multiframe_input_is_not_silently_reduced_to_its_first_image() {
    let input = sample(false, &[(2, b"MPF\0")]);
    assert_eq!(preview(&input, Original), Err(Error::UnsupportedJpeg));
}

#[test]
fn downsampling_reuses_the_input_without_mixing_channels() {
    let from = Dimensions {
        width: 97,
        height: 65,
    };
    let to = Dimensions {
        width: 83,
        height: 53,
    };
    let mut input = Vec::with_capacity(3 * from.area() as usize);
    for y in 0..from.height {
        for x in 0..from.width {
            input.extend([x as u8 * 2, 121, y as u8 * 3]);
        }
    }
    let start = input.as_ptr();
    let output = pixels::resize(input, from, to).unwrap();
    assert_eq!(output.len(), 3 * to.area() as usize);
    assert_eq!(output.as_ptr(), start);
    for (y, row) in output.chunks_exact(3 * usize::from(to.width)).enumerate() {
        for (x, pixel) in row.as_chunks::<3>().0.iter().enumerate() {
            assert_eq!(pixel[0], output[3 * x]);
            assert_eq!(pixel[1], 121);
            assert_eq!(pixel[2], row[2]);
            if x > 0 {
                assert!(pixel[0] > row[3 * (x - 1)]);
            }
            if y > 0 {
                assert!(pixel[2] > output[3 * ((y - 1) * usize::from(to.width) + x) + 2]);
            }
        }
    }
}

#[test]
fn downsampling_averages_light_rather_than_srgb_bytes() {
    let input = [0, 0, 0, 255, 255, 255].repeat(128);
    let output = pixels::resize(
        input,
        Dimensions {
            width: 16,
            height: 16,
        },
        Dimensions {
            width: 1,
            height: 1,
        },
    )
    .unwrap();
    assert_eq!(output.len(), 3);
    assert!(output.iter().all(|&v| v.abs_diff(188) <= 1), "{output:?}");
}
