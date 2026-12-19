// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! An image's size and color channels, read from its header without decoding
//! the image: a few kilobytes per file, so scanning hundreds stays quick.

use std::{
    fs,
    io::{self, BufReader, Read, Seek, SeekFrom},
    path::Path,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageInfo {
    pub width: u32,
    pub height: u32,
    /// A JPEG's color channels: 3 for RGB, 1 for grayscale, 4 for CMYK. None for PNG and TIFF.
    pub channels: Option<u8>,
}

impl ImageInfo {
    pub fn megapixels(&self) -> f64 {
        f64::from(self.width) * f64::from(self.height) / 1_000_000.0
    }
}

const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

/// The size of a JPEG, PNG or TIFF, told apart by their first bytes rather
/// than the extension. None for other files, and for headers that can't be read.
pub fn read(path: &Path) -> Option<ImageInfo> {
    let file = fs::File::open(path).ok()?;
    read_from(&mut BufReader::new(file)).ok().flatten()
}

fn read_from<R: Read + Seek>(r: &mut R) -> io::Result<Option<ImageInfo>> {
    let mut start = [0u8; 2];
    if !fill(r, &mut start)? {
        return Ok(None);
    }
    if start == [0xFF, 0xD8] {
        return jpeg(r);
    }
    if start == PNG_SIGNATURE[..2] {
        return png(r);
    }
    match &start {
        b"II" => tiff(r, true),
        b"MM" => tiff(r, false),
        _ => Ok(None),
    }
}

/// Reads exactly `buf.len()` bytes; false when the file ends first.
fn fill<R: Read>(r: &mut R, buf: &mut [u8]) -> io::Result<bool> {
    match r.read_exact(buf) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => Ok(false),
        Err(e) => Err(e),
    }
}

/// Start-of-frame markers, which carry the size. C4, C8 and CC share the range
/// but are tables, not frames.
fn is_frame(marker: u8) -> bool {
    matches!(marker, 0xC0..=0xCF) && !matches!(marker, 0xC4 | 0xC8 | 0xCC)
}

/// Walks the JPEG's segments up to the frame header. Metadata such as EXIF,
/// XMP or C2PA can come first and run to megabytes, so segments are skipped by
/// seeking, not read.
fn jpeg<R: Read + Seek>(r: &mut R) -> io::Result<Option<ImageInfo>> {
    let mut byte = [0u8; 1];
    loop {
        if !fill(r, &mut byte)? {
            return Ok(None);
        }
        if byte[0] != 0xFF {
            continue;
        }
        let mut marker = 0xFF;
        while marker == 0xFF {
            if !fill(r, &mut byte)? {
                return Ok(None);
            }
            marker = byte[0];
        }
        match marker {
            // Markers without a length.
            0x00 | 0x01 | 0xD0..=0xD8 => continue,
            // The end of the image, or its compressed data, before any frame header.
            0xD9 | 0xDA => return Ok(None),
            _ => {}
        }
        let mut len = [0u8; 2];
        if !fill(r, &mut len)? {
            return Ok(None);
        }
        let len = u16::from_be_bytes(len);
        if len < 2 {
            return Ok(None);
        }
        if is_frame(marker) {
            let mut frame = [0u8; 6];
            if len < 8 || !fill(r, &mut frame)? {
                return Ok(None);
            }
            let height = u16::from_be_bytes([frame[1], frame[2]]);
            let width = u16::from_be_bytes([frame[3], frame[4]]);
            // A height of 0 is defined later in the file, which is rare enough to leave unread.
            if width == 0 || height == 0 {
                return Ok(None);
            }
            return Ok(Some(ImageInfo {
                width: width.into(),
                height: height.into(),
                channels: Some(frame[5]),
            }));
        }
        r.seek_relative(i64::from(len) - 2)?;
    }
}

/// The PNG's IHDR chunk, which always comes first.
fn png<R: Read>(r: &mut R) -> io::Result<Option<ImageInfo>> {
    let mut head = [0u8; 22];
    if !fill(r, &mut head)? {
        return Ok(None);
    }
    if head[..6] != PNG_SIGNATURE[2..] || &head[10..14] != b"IHDR" {
        return Ok(None);
    }
    let width = u32::from_be_bytes([head[14], head[15], head[16], head[17]]);
    let height = u32::from_be_bytes([head[18], head[19], head[20], head[21]]);
    if width == 0 || height == 0 {
        return Ok(None);
    }
    Ok(Some(ImageInfo {
        width,
        height,
        channels: None,
    }))
}

/// The width and height tags of a TIFF's first image. BigTIFF, which only files
/// over 4 GB need, is left unread.
fn tiff<R: Read + Seek>(r: &mut R, little: bool) -> io::Result<Option<ImageInfo>> {
    let u16_at = |b: &[u8]| {
        let b = [b[0], b[1]];
        if little {
            u16::from_le_bytes(b)
        } else {
            u16::from_be_bytes(b)
        }
    };
    let u32_at = |b: &[u8]| {
        let b = [b[0], b[1], b[2], b[3]];
        if little {
            u32::from_le_bytes(b)
        } else {
            u32::from_be_bytes(b)
        }
    };
    let mut head = [0u8; 6];
    if !fill(r, &mut head)? || u16_at(&head) != 42 {
        return Ok(None);
    }
    r.seek(SeekFrom::Start(u32_at(&head[2..]).into()))?;
    let mut count = [0u8; 2];
    if !fill(r, &mut count)? {
        return Ok(None);
    }
    let (mut width, mut height) = (None, None);
    for _ in 0..u16_at(&count) {
        let mut entry = [0u8; 12];
        if !fill(r, &mut entry)? {
            return Ok(None);
        }
        // A SHORT value sits at the start of the value field, in either byte order.
        let value = match u16_at(&entry[2..]) {
            3 => u32::from(u16_at(&entry[8..])),
            4 => u32_at(&entry[8..]),
            _ => continue,
        };
        match u16_at(&entry) {
            256 => width = Some(value),
            257 => height = Some(value),
            _ => {}
        }
        if let (Some(width), Some(height)) = (width, height) {
            if width == 0 || height == 0 {
                return Ok(None);
            }
            return Ok(Some(ImageInfo {
                width,
                height,
                channels: None,
            }));
        }
    }
    Ok(None)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::Cursor;

    fn segment(marker: u8, body: &[u8]) -> Vec<u8> {
        let mut out = vec![0xFF, marker];
        out.extend_from_slice(&((body.len() + 2) as u16).to_be_bytes());
        out.extend_from_slice(body);
        out
    }

    /// A JPEG header: APP0, then `extra` segments, then a frame of this size, then
    /// the start of the compressed data.
    pub fn jpeg_bytes(width: u16, height: u16, channels: u8, extra: &[Vec<u8>]) -> Vec<u8> {
        let mut out = vec![0xFF, 0xD8];
        out.extend(segment(0xE0, b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0"));
        for s in extra {
            out.extend_from_slice(s);
        }
        let mut frame = vec![8];
        frame.extend_from_slice(&height.to_be_bytes());
        frame.extend_from_slice(&width.to_be_bytes());
        frame.push(channels);
        for c in 0..channels {
            frame.extend_from_slice(&[c + 1, 0x11, 0]);
        }
        out.extend(segment(0xC0, &frame));
        out.extend(segment(0xDA, &[1, 1, 0, 0, 63, 0]));
        out.extend_from_slice(&[0x12, 0x34, 0xFF, 0xD9]);
        out
    }

    pub fn png_bytes(width: u32, height: u32) -> Vec<u8> {
        let mut out = PNG_SIGNATURE.to_vec();
        out.extend_from_slice(&13u32.to_be_bytes());
        out.extend_from_slice(b"IHDR");
        out.extend_from_slice(&width.to_be_bytes());
        out.extend_from_slice(&height.to_be_bytes());
        out.extend_from_slice(&[8, 2, 0, 0, 0, 0, 0, 0, 0]);
        out
    }

    fn info(bytes: Vec<u8>) -> Option<ImageInfo> {
        read_from(&mut Cursor::new(bytes)).unwrap()
    }

    #[test]
    fn reads_a_jpeg_frame_after_large_metadata() {
        // C2PA and XMP live in APP11 and APP1 segments, each up to 64 KB, often several.
        let big = segment(0xEB, &vec![0u8; 65_000]);
        let xmp = segment(0xE1, &vec![b'x'; 30_000]);
        let bytes = jpeg_bytes(10_880, 6_120, 3, &[big.clone(), big, xmp]);
        let got = info(bytes).unwrap();
        assert_eq!(
            (got.width, got.height, got.channels),
            (10_880, 6_120, Some(3))
        );
        assert!((got.megapixels() - 66.5856).abs() < 1e-9);
    }

    #[test]
    fn tables_before_the_frame_are_not_mistaken_for_it() {
        // DHT (C4) sits in the frame range but carries no size.
        let dht = segment(0xC4, &[0x00, 0x00, 0x10, 0x20, 0x30]);
        let got = info(jpeg_bytes(3000, 2000, 4, &[dht])).unwrap();
        assert_eq!((got.width, got.height, got.channels), (3000, 2000, Some(4)));
    }

    #[test]
    fn fill_bytes_between_segments_are_skipped() {
        let mut bytes = jpeg_bytes(1000, 800, 1, &[]);
        // Insert 0xFF padding before the frame marker.
        let at = bytes.windows(2).position(|w| w == [0xFF, 0xC0]).unwrap();
        bytes.splice(at..at, [0xFF, 0xFF, 0xFF]);
        assert_eq!(info(bytes).unwrap().channels, Some(1));
    }

    #[test]
    fn reads_a_progressive_frame() {
        let mut bytes = jpeg_bytes(4000, 3000, 3, &[]);
        let at = bytes.windows(2).position(|w| w == [0xFF, 0xC0]).unwrap();
        bytes[at + 1] = 0xC2;
        assert_eq!(info(bytes).unwrap().width, 4000);
    }

    #[test]
    fn broken_or_cut_headers_give_nothing() {
        let full = jpeg_bytes(4000, 3000, 3, &[]);
        let at = full.windows(2).position(|w| w == [0xFF, 0xC0]).unwrap();
        assert_eq!(info(full[..at + 5].to_vec()), None, "cut inside the frame");
        assert_eq!(info(vec![0xFF, 0xD8, 0xFF, 0xD9]), None, "no frame");
        assert_eq!(info(vec![0xFF, 0xD8]), None);
        assert_eq!(info(b"GIF89a....".to_vec()), None);
        assert_eq!(info(Vec::new()), None);
        assert_eq!(info(jpeg_bytes(4000, 0, 3, &[])), None, "height set later");
    }

    /// A TIFF whose first image is `width` by `height`, with the width as a SHORT and
    /// the height as a LONG, after another tag.
    pub fn tiff_bytes(width: u16, height: u32, little: bool) -> Vec<u8> {
        let u16b = |v: u16| {
            if little {
                v.to_le_bytes()
            } else {
                v.to_be_bytes()
            }
        };
        let u32b = |v: u32| {
            if little {
                v.to_le_bytes()
            } else {
                v.to_be_bytes()
            }
        };
        let mut out = if little {
            b"II".to_vec()
        } else {
            b"MM".to_vec()
        };
        out.extend_from_slice(&u16b(42));
        out.extend_from_slice(&u32b(8));
        out.extend_from_slice(&u16b(3));
        let entry = |tag: u16, kind: u16, value: [u8; 4]| {
            let mut e = Vec::new();
            e.extend_from_slice(&u16b(tag));
            e.extend_from_slice(&u16b(kind));
            e.extend_from_slice(&u32b(1));
            e.extend_from_slice(&value);
            e
        };
        let short = |v: u16| {
            let b = u16b(v);
            [b[0], b[1], 0, 0]
        };
        out.extend(entry(254, 4, u32b(0)));
        out.extend(entry(256, 3, short(width)));
        out.extend(entry(257, 4, u32b(height)));
        out.extend_from_slice(&u32b(0));
        out
    }

    #[test]
    fn reads_a_tiff_header_in_both_byte_orders() {
        for little in [true, false] {
            let got = info(tiff_bytes(6000, 4000, little)).unwrap();
            assert_eq!((got.width, got.height, got.channels), (6000, 4000, None));
        }
        let mut big_tiff = tiff_bytes(6000, 4000, true);
        big_tiff[2] = 43;
        assert_eq!(info(big_tiff), None);
        assert_eq!(info(tiff_bytes(6000, 4000, false)[..20].to_vec()), None);
        assert_eq!(info(tiff_bytes(0, 4000, true)), None);
    }

    #[test]
    fn reads_a_png_header() {
        let got = info(png_bytes(5000, 4000)).unwrap();
        assert_eq!((got.width, got.height, got.channels), (5000, 4000, None));
        let mut bad = png_bytes(5000, 4000);
        bad[12..16].copy_from_slice(b"IDAT");
        assert_eq!(info(bad), None);
        assert_eq!(info(png_bytes(5000, 4000)[..20].to_vec()), None);
    }
}
