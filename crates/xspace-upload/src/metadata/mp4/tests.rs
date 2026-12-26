// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

use super::fixture::{pos, put, source};
use super::*;
use crate::metadata::match_csv;

fn row() -> Metadata {
    let csv =
        "Filename,Title,Description,Keywords\na.mp4,Café & 茶,A < B,\"red, two words; A & B\"";
    match_csv(csv.as_bytes(), &["a.mp4"])
        .unwrap()
        .videos
        .remove(0)
}

fn prepare_file(bytes: &[u8]) -> Result<Prefix, Error> {
    prepare(&mut &bytes[..], bytes.len() as u64, &row())
}

#[test]
fn the_prefix_moves_every_chunk_without_reading_or_changing_any_sample() {
    let file = source();
    let mut reader = file.as_slice();
    let prefix = prepare(&mut reader, file.len() as u64, &row()).unwrap();
    assert_eq!(reader, b"abcdefghijklmno");
    assert_eq!(prefix.source_offset as usize, file.len() - reader.len());
    let expected: [u8; 32] = Sha256::digest(&file[..file.len() - reader.len()]).into();
    assert_eq!(prefix.source_sha256, expected);
    let mut new = prefix.bytes;
    let first = new.len();
    assert_eq!(prepare_file(&file).unwrap().bytes, new);
    new.extend(reader);
    assert_eq!(prefix.size as usize, new.len());
    let offsets = pos(&new, b"stco") + 12;
    for (i, expected) in [b"abc".as_slice(), b"defghij", b"klmno"].iter().enumerate() {
        let start = word(&new[offsets + i * 4..]).unwrap() as usize;
        assert_eq!(&new[start..start + expected.len()], *expected);
    }
    assert_eq!(&new[first - 8..], &file[file.len() - 23..]);
    assert!(pos(&new, b"keep this stco comment") < first);
}

fn item<'a>(rest: &mut &'a mut [u8], tag: &[u8; 4]) -> &'a [u8] {
    let mut body = take(rest, tag).unwrap();
    let data = take(&mut body, b"data").unwrap();
    assert!(body.is_empty());
    assert_eq!(&data[..8], &[0, 0, 0, 1, 0, 0, 0, 0]);
    &data[8..]
}

#[test]
fn quicktime_and_xmp_agree_on_the_values_and_keyword_order() {
    let mut prefix = prepare_file(&source()).unwrap();
    let mut top = &mut prefix.bytes[..];
    take(&mut top, b"ftyp").unwrap();
    let mut movie = take(&mut top, b"moov").unwrap();
    take(&mut movie, b"mvhd").unwrap();
    take(&mut movie, b"trak").unwrap();
    let mut user = take(&mut movie, b"udta").unwrap();
    let mut meta = &mut take(&mut user, b"meta").unwrap()[4..];
    take(&mut meta, b"hdlr").unwrap();
    let mut list = take(&mut meta, b"ilst").unwrap();
    take(&mut list, b"\xa9cmt").unwrap();
    assert_eq!(item(&mut list, b"\xa9nam"), "Café & 茶".as_bytes());
    assert_eq!(item(&mut list, b"\xa9des"), b"A < B");
    assert_eq!(
        take(&mut user, b"\xa9inf").unwrap(),
        b"\x00\x05\x00\x00A < B"
    );
    assert!(list.is_empty() && meta.is_empty() && user.is_empty());
    let mut meta = take(&mut movie, b"meta").unwrap();
    assert_eq!(&take(&mut meta, b"hdlr").unwrap()[8..12], b"mdta");
    let keys = take(&mut meta, b"keys").unwrap();
    assert_eq!(word(&keys[4..]).unwrap(), 3);
    let mut names = &mut keys[8..];
    let mut list = take(&mut meta, b"ilst").unwrap();
    for (i, key, value) in [
        (1u32, "description", "A < B"),
        (2, "displayname", "Café & 茶"),
        (3, "keywords", "red, two words, A & B"),
    ] {
        assert_eq!(
            take(&mut names, b"mdta").unwrap(),
            format!("com.apple.quicktime.{key}").as_bytes()
        );
        assert_eq!(item(&mut list, &i.to_be_bytes()), value.as_bytes());
    }
    assert!(list.is_empty() && names.is_empty() && meta.is_empty() && movie.is_empty());
    take(&mut top, b"free").unwrap();
    let packet = take(&mut top, b"uuid").unwrap();
    assert_eq!(
        &packet[..16],
        &0xbe7acfcb97a942e89c71999491e3afacu128.to_be_bytes()
    );
    let xml = std::str::from_utf8(&packet[16..]).unwrap();
    assert!(xml.contains("Café &amp; 茶"));
    assert!(xml.contains("A &lt; B"));
    assert!(
        xml.contains("<rdf:li>red</rdf:li><rdf:li>two words</rdf:li><rdf:li>A &amp; B</rdf:li>")
    );
    assert!(xml.contains("<pdf:Keywords>red, two words, A &amp; B</pdf:Keywords>"));
    assert_eq!(&top[4..], b"mdat");
}

#[test]
fn prefix_and_file_growth_are_bounded_before_allocating_or_relocating() {
    let mut header = *b"\0\0\0\0ftyp";
    put(&mut header, 0, MAX_PREFIX as u32 + 1);
    assert_eq!(prepare_file(&header).unwrap_err(), Error::TooLarge);

    let mut file = source();
    let at = pos(&file, b"mdat") - 4;
    put(&mut file, at, u32::MAX - at as u32);
    assert_eq!(
        prepare(&mut &file[..], u32::MAX.into(), &row()).unwrap_err(),
        Error::TooLarge
    );
}

#[test]
fn a_short_prefix_or_false_box_size_never_reaches_the_sender() {
    let file = source();
    let row = row();
    for end in 0..file.len() - 15 {
        assert!(prepare(&mut &file[..end], file.len() as u64, &row).is_err());
    }
    for tag in [
        b"ftyp", b"moov", b"trak", b"stsz", b"stco", b"udta", b"mdat",
    ] {
        for len in [0, 1, 7, 8, 10, u32::MAX] {
            let mut bad = file.clone();
            put(&mut bad, pos(&file, tag) - 4, len);
            assert!(prepare_file(&bad).is_err(), "{tag:?}, {len}");
        }
    }
    for size in [0, file.len() as u64 - 1, file.len() as u64 + 1, u64::MAX] {
        assert!(prepare(&mut &file[..], size, &row).is_err());
    }
}

#[test]
fn foreign_references_other_tracks_and_existing_tags_are_not_rewritten() {
    for (from, to) in [
        (b"isom", b"qt  "),
        (b"vide", b"soun"),
        (b"avc1", b"encv"),
        (b"stco", b"co64"),
        (b"free", b"moof"),
        (b"edts", b"trak"),
    ] {
        let mut bad = source();
        let i = pos(&bad, from);
        bad[i..i + 4].copy_from_slice(to);
        assert_eq!(prepare_file(&bad).unwrap_err(), Error::Unsupported);
    }
    let mut external = source();
    let i = pos(&external, b"url ");
    put(&mut external, i + 4, 0);
    assert_eq!(prepare_file(&external).unwrap_err(), Error::Unsupported);
    for tag in [b"\xa9nam", b"\xa9des", b"XMP_", b"uuid"] {
        let mut tagged = source();
        let i = pos(&tagged, b"\xa9cmt");
        tagged[i..i + 4].copy_from_slice(tag);
        assert_eq!(prepare_file(&tagged).unwrap_err(), Error::ExistingMetadata);
    }
}

#[test]
fn the_tables_must_account_for_every_byte_of_media_in_order() {
    let file = source();
    for (tag, offset, value) in [
        (b"stco", 8, u32::MAX),
        (b"stco", 12, 1),
        (b"stco", 16, file.len() as u32 - 11),
        (b"stsc", 12, 2),
        (b"stsc", 16, u32::MAX),
        (b"stsc", 20, 2),
        (b"stsc", 24, 4),
        (b"stsz", 12, u32::MAX),
        (b"stsz", 16, 0),
        (b"stsz", 32, 4),
        (b"stts", 12, 4),
        (b"ctts", 12, 6),
        (b"stss", 12, 6),
    ] {
        let mut bad = file.clone();
        put(&mut bad, pos(&file, tag) + offset, value);
        assert_eq!(
            prepare_file(&bad).unwrap_err(),
            Error::Invalid,
            "{tag:?}, {offset}"
        );
    }
}
