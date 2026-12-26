// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

use super::atom;

pub(super) fn pos(bytes: &[u8], pattern: &[u8]) -> usize {
    bytes
        .windows(pattern.len())
        .position(|w| w == pattern)
        .unwrap()
}

pub(super) fn put(bytes: &mut [u8], at: usize, number: u32) {
    bytes[at..at + 4].copy_from_slice(&number.to_be_bytes());
}

fn table(tag: &[u8; 4], values: &[u32]) -> Vec<u8> {
    let payload: Vec<_> = values.iter().flat_map(|n| n.to_be_bytes()).collect();
    atom(tag, &[&[0; 4], &payload])
}

/// Three chunks, containing two, two and one samples. The media is a marker,
/// not decodable video.
pub fn source() -> Vec<u8> {
    let mut avc = [0; 78];
    avc[7] = 1;
    let config = atom(b"avcC", &[&[1, 66, 0, 10]]);
    let avc = atom(b"avc1", &[&avc, &config]);
    let stsd = atom(b"stsd", &[&[0; 4], &1u32.to_be_bytes(), &avc]);
    let stts = table(b"stts", &[1, 5, 1]);
    let stss = table(b"stss", &[1, 1]);
    let ctts = table(b"ctts", &[1, 5, 0]);
    let stsc = table(b"stsc", &[2, 1, 2, 1, 3, 1, 1]);
    let stsz = table(b"stsz", &[0, 5, 1, 2, 3, 4, 5]);
    let stco = table(b"stco", &[3, 0, 0, 0]);
    let stbl = atom(b"stbl", &[&stsd, &stts, &stss, &ctts, &stsc, &stsz, &stco]);
    let url = atom(b"url ", &[&1u32.to_be_bytes()]);
    let dref = atom(b"dref", &[&[0; 4], &1u32.to_be_bytes(), &url]);
    let dinf = atom(b"dinf", &[&dref]);
    let vmhd = atom(b"vmhd", &[&[0; 12]]);
    let minf = atom(b"minf", &[&vmhd, &dinf, &stbl]);
    let mdhd = atom(b"mdhd", &[&[0; 24]]);
    let video = atom(b"hdlr", &[&[0; 8], b"vide", &[0; 12]]);
    let mdia = atom(b"mdia", &[&mdhd, &video, &minf]);
    let tkhd = atom(b"tkhd", &[&[0; 84]]);
    let elst = table(b"elst", &[1, 5, 0, 65536]);
    let edits = atom(b"edts", &[&elst]);
    let track = atom(b"trak", &[&tkhd, &edits, &mdia]);
    let handler = atom(b"hdlr", &[&[0; 8], b"mdir", &[0; 12]]);
    let data = atom(b"data", &[&[0; 8], b"keep this stco comment"]);
    let comment = atom(b"\xa9cmt", &[&data]);
    let list = atom(b"ilst", &[&comment]);
    let meta = atom(b"meta", &[&[0; 4], &handler, &list]);
    let user = atom(b"udta", &[&meta]);
    let mvhd = atom(b"mvhd", &[&[0; 100]]);
    let movie = atom(b"moov", &[&mvhd, &track, &user]);
    let mut file = atom(b"ftyp", &[b"isom", &[0; 4]]);
    file.extend(movie);
    file.extend(atom(b"free", &[]));
    let first = file.len() as u32 + 8;
    let offsets = pos(&file, b"stco") + 12;
    for (i, delta) in [0, 3, 10].into_iter().enumerate() {
        put(&mut file, offsets + 4 * i, first + delta);
    }
    file.extend(atom(b"mdat", &[b"abcdefghijklmno"]));
    file
}

/// Only the last sample grows. The caller can use a sparse file for its data.
#[cfg(test)]
pub(crate) fn extended_header(len: u32) -> Vec<u8> {
    let mut bytes = source();
    let extra = len - bytes.len() as u32;
    let last = pos(&bytes, b"stsz") + 32;
    let mdat = pos(&bytes, b"mdat") - 4;
    put(&mut bytes, last, 5 + extra);
    put(&mut bytes, mdat, 23 + extra);
    bytes
}
