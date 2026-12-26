// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Validate a single self-contained track before moving its chunk offsets.

use super::{Error, finish, take, word};

fn entries<const N: usize>(table: &mut [u8]) -> Result<&mut [[u8; N]], Error> {
    if word(table)? != 0 {
        return Err(Error::Unsupported);
    }
    let count = word(&table[4..])? as usize;
    let (data, tail) = table[8..].as_chunks_mut::<N>();
    if count == 0 || count != data.len() || !tail.is_empty() {
        return Err(Error::Invalid);
    }
    Ok(data)
}

fn local_reference(mut dinf: &mut [u8]) -> Result<(), Error> {
    let mut refs = take(&mut dinf, b"dref")?;
    finish(dinf)?;
    if word(refs)? != 0 || word(&refs[4..])? != 1 {
        return Err(Error::Unsupported);
    }
    refs = &mut refs[8..];
    // The self-contained flag is required. No URL or path may follow it.
    if take(&mut refs, b"url ")? != [0, 0, 0, 1] {
        return Err(Error::Unsupported);
    }
    finish(refs)
}

fn avc(mut stsd: &mut [u8]) -> Result<(), Error> {
    if word(stsd)? != 0 || word(&stsd[4..])? != 1 {
        return Err(Error::Unsupported);
    }
    stsd = &mut stsd[8..];
    let avc = take(&mut stsd, b"avc1")?;
    finish(stsd)?;
    if avc.len() < 78 || avc[6..8] != [0, 1] {
        return Err(Error::Unsupported);
    }
    let mut extensions = &mut avc[78..];
    if take(&mut extensions, b"avcC")?.first() != Some(&1) {
        return Err(Error::Unsupported);
    }
    for tag in [b"colr", b"pasp", b"btrt"] {
        if extensions.get(4..8) == Some(tag) {
            take(&mut extensions, tag)?;
        }
    }
    finish(extensions)
}

fn timed_samples(table: &mut [u8]) -> Result<u32, Error> {
    let mut count = 0u32;
    for pair in entries::<8>(table)? {
        count = count.checked_add(word(pair)?).ok_or(Error::Invalid)?;
    }
    Ok(count)
}

fn sample_sizes(table: &[u8], count: u32) -> Result<&[[u8; 4]], Error> {
    if word(table)? != 0 || word(&table[4..])? != 0 {
        return Err(Error::Unsupported);
    }
    if word(&table[8..])? != count {
        return Err(Error::Invalid);
    }
    let (sizes, tail) = table[12..].as_chunks::<4>();
    if sizes.len() != count as usize || !tail.is_empty() {
        return Err(Error::Invalid);
    }
    Ok(sizes)
}

fn chunks(
    groups: &[[u8; 12]],
    sizes: &[[u8; 4]],
    offsets: &mut [[u8; 4]],
    mut position: u32,
    end: u32,
    growth: u32,
) -> Result<(), Error> {
    let mut groups = groups.iter().peekable();
    let mut sizes = sizes.iter();
    let mut per_chunk = 0;
    for (i, entry) in offsets.iter_mut().enumerate() {
        // stsc describes runs, numbered from chunk 1, not byte offsets.
        if let Some(&group) = groups.peek()
            && word(group)? == i as u32 + 1
        {
            per_chunk = word(&group[4..])?;
            if per_chunk == 0 || word(&group[8..])? != 1 {
                return Err(Error::Invalid);
            }
            groups.next();
        }
        if per_chunk == 0 || word(entry)? != position {
            return Err(Error::Invalid);
        }
        *entry = position
            .checked_add(growth)
            .ok_or(Error::TooLarge)?
            .to_be_bytes();
        for _ in 0..per_chunk {
            let len = u32::from_be_bytes(*sizes.next().ok_or(Error::Invalid)?);
            if len == 0 {
                return Err(Error::Invalid);
            }
            position = position.checked_add(len).ok_or(Error::Invalid)?;
        }
    }
    if position != end || sizes.next().is_some() || groups.next().is_some() {
        return Err(Error::Invalid);
    }
    Ok(())
}

fn sample_table(mut stbl: &mut [u8], start: u32, end: u32, growth: u32) -> Result<(), Error> {
    avc(take(&mut stbl, b"stsd")?)?;
    let count = timed_samples(take(&mut stbl, b"stts")?)?;
    if stbl.get(4..8) == Some(b"stss") {
        let mut last = 0;
        for sample in entries::<4>(take(&mut stbl, b"stss")?)? {
            let n = word(sample)?;
            if n <= last || n > count {
                return Err(Error::Invalid);
            }
            last = n;
        }
    }
    if stbl.get(4..8) == Some(b"ctts") && timed_samples(take(&mut stbl, b"ctts")?)? != count {
        return Err(Error::Invalid);
    }
    let groups = entries::<12>(take(&mut stbl, b"stsc")?)?;
    let sizes = sample_sizes(take(&mut stbl, b"stsz")?, count)?;
    let offsets = entries::<4>(take(&mut stbl, b"stco")?)?;
    finish(stbl)?;
    chunks(groups, sizes, offsets, start, end, growth)
}

pub(super) fn relocate(
    mut track: &mut [u8],
    start: u32,
    end: u32,
    growth: u32,
) -> Result<(), Error> {
    let tkhd = take(&mut track, b"tkhd")?;
    if tkhd.len() != 84 || tkhd[0] != 0 {
        return Err(Error::Unsupported);
    }
    if track.get(4..8) == Some(b"edts") {
        let mut edits = take(&mut track, b"edts")?;
        entries::<12>(take(&mut edits, b"elst")?)?;
        finish(edits)?;
    }
    let mut mdia = take(&mut track, b"mdia")?;
    finish(track)?;
    let mdhd = take(&mut mdia, b"mdhd")?;
    let handler = take(&mut mdia, b"hdlr")?;
    if mdhd.len() != 24 || mdhd[0] != 0 || handler.len() < 24 || &handler[8..12] != b"vide" {
        return Err(Error::Unsupported);
    }
    let mut minf = take(&mut mdia, b"minf")?;
    finish(mdia)?;
    if take(&mut minf, b"vmhd")?.len() != 12 {
        return Err(Error::Unsupported);
    }
    local_reference(take(&mut minf, b"dinf")?)?;
    let stbl = take(&mut minf, b"stbl")?;
    finish(minf)?;
    sample_table(stbl, start, end, growth)
}
