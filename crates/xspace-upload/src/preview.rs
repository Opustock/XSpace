// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! What each agency would get from an upload, and why the rest stays behind.
//! Rules work on the scan's results. The upload plan may then prepare a
//! different version of a video for Dreamstime alone.

use std::collections::{BTreeMap, HashMap};

use crate::{
    agency::{Agency, Kind, Rules, Size},
    metadata::Metadata,
    scan::File,
};

/// Why a file isn't sent to an agency. A file is refused for the first reason
/// it meets, in this order.
#[derive(Debug, Clone, PartialEq)]
pub enum Refusal {
    /// The name holds control characters or a backslash, which FTP and the
    /// agencies' folders can't take as they are.
    UnsafeName,
    /// The name isn't valid UTF-8.
    NameNotText,
    Empty,
    /// The agency doesn't take this extension, or files without one.
    Type,
    TooSmall(Size),
    TooBig(Size),
    /// An image with fewer megapixels than the agency's minimum.
    FewMegapixels(f64),
    /// An image with more megapixels than the agency's maximum.
    ManyMegapixels(f64),
    /// A JPEG in grayscale (1 channel) or CMYK (4), which the agency drops.
    NotRgb(u8),
    /// Another file going to the same agency has the same name. The agency's
    /// folder is flat and its metadata CSV matches files by name, so only the
    /// first one goes.
    SameName {
        first: usize,
    },
}

/// Something worth knowing about a file that is still sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Caution {
    /// The image's header couldn't be read, so its size and colors went unchecked.
    UnreadImage,
    /// The agency advises against spaces in names.
    Spaces,
    /// Letters outside ASCII, which some FTP servers garble.
    NonAscii,
    /// The agency asks for names with letters, digits and underscores only.
    NotPlain,
    /// The agency's metadata CSV can't match names longer than this.
    LongName(usize),
}

#[derive(Debug)]
pub struct AgencyPreview {
    pub agency: &'static Agency,
    /// The files to send, as indexes into the scan's files, in scan order.
    pub send: Vec<usize>,
    pub bytes: u64,
    pub refused: Vec<(usize, Refusal)>,
    pub cautions: Vec<(usize, Caution)>,
    pub(crate) videos: BTreeMap<usize, Video>,
}

/// Keep the recipe, not a batch's worth of MP4 prefixes.
#[derive(Debug)]
pub(crate) struct Video {
    pub row: Metadata,
    pub size: u64,
    pub source_sha256: [u8; 32],
}

impl AgencyPreview {
    /// Bytes to send for this scan index. The source size never changes.
    pub fn size(&self, files: &[File], index: usize) -> u64 {
        self.videos
            .get(&index)
            .map_or_else(|| files[index].size, |v| v.size)
    }

    pub fn metadata(&self, index: usize) -> Option<&Metadata> {
        self.videos.get(&index).map(|v| &v.row)
    }

    pub(crate) fn recount(&mut self, files: &[File]) {
        self.bytes = self.send.iter().map(|&i| self.size(files, i)).sum();
    }
}

/// The preview for each agency, in the order they first appear in `targets`,
/// which gives the agencies for each source.
pub fn preview(files: &[File], targets: &[Vec<&'static Agency>]) -> Vec<AgencyPreview> {
    matching(files, targets, |_, _| true)
}

/// On resume, a newly arrived file must not claim a name in the original batch.
pub(crate) fn matching(
    files: &[File],
    targets: &[Vec<&'static Agency>],
    include: impl Fn(&Agency, &File) -> bool,
) -> Vec<AgencyPreview> {
    let mut agencies: Vec<&'static Agency> = Vec::new();
    for &agency in targets.iter().flatten() {
        if !agencies.contains(&agency) {
            agencies.push(agency);
        }
    }
    agencies
        .into_iter()
        .map(|agency| preview_one(files, targets, agency, &include))
        .collect()
}

fn preview_one(
    files: &[File],
    targets: &[Vec<&'static Agency>],
    agency: &'static Agency,
    include: &impl Fn(&Agency, &File) -> bool,
) -> AgencyPreview {
    let mut p = AgencyPreview {
        agency,
        send: Vec::new(),
        bytes: 0,
        refused: Vec::new(),
        cautions: Vec::new(),
        videos: BTreeMap::new(),
    };
    // Names already going, ignoring case: servers and spreadsheets may not tell them apart.
    let mut taken: HashMap<String, usize> = HashMap::new();
    for (i, file) in files.iter().enumerate() {
        if !targets
            .get(file.source)
            .is_some_and(|t| t.contains(&agency))
            || !include(agency, file)
        {
            continue;
        }
        match check(file, &agency.rules) {
            Err(refusal) => p.refused.push((i, refusal)),
            Ok(cautions) => {
                let key = file.name.as_deref().unwrap_or_default().to_lowercase();
                if let Some(&first) = taken.get(&key) {
                    p.refused.push((i, Refusal::SameName { first }));
                    continue;
                }
                taken.insert(key, i);
                p.send.push(i);
                p.bytes += file.size;
                p.cautions.extend(cautions.into_iter().map(|c| (i, c)));
            }
        }
    }
    p
}

/// Letters, digits, underscores and hyphens.
fn is_plain(stem: &str) -> bool {
    stem.chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// One file against one agency's rules, except for names shared with other
/// files, which `preview` handles.
pub fn check(file: &File, rules: &Rules) -> Result<Vec<Caution>, Refusal> {
    check_size(file, rules, file.size)
}

pub(crate) fn check_size(file: &File, rules: &Rules, size: u64) -> Result<Vec<Caution>, Refusal> {
    let Some(name) = file.name.as_deref() else {
        return Err(Refusal::NameNotText);
    };
    if name.chars().any(|c| c.is_control() || c == '\\') {
        return Err(Refusal::UnsafeName);
    }
    if size == 0 {
        return Err(Refusal::Empty);
    }
    let Some(format) = rules.format(&file.ext) else {
        return Err(Refusal::Type);
    };
    if let Some(min) = format.min_size
        && size < min.low()
    {
        return Err(Refusal::TooSmall(min));
    }
    if let Some(max) = format.max_size
        && size > max.high()
    {
        return Err(Refusal::TooBig(max));
    }
    let mut cautions = Vec::new();
    let checks_image =
        format.min_megapixels.is_some() || format.max_megapixels.is_some() || format.rgb_only;
    if file.kind == Some(Kind::Image) && checks_image {
        match file.image {
            None => cautions.push(Caution::UnreadImage),
            Some(image) => {
                let mp = image.megapixels();
                if let Some(min) = format.min_megapixels
                    && mp < min
                {
                    return Err(Refusal::FewMegapixels(min));
                }
                if let Some(max) = format.max_megapixels
                    && mp > max
                {
                    return Err(Refusal::ManyMegapixels(max));
                }
                if format.rgb_only
                    && let Some(channels) = image.channels
                    && channels != 3
                {
                    return Err(Refusal::NotRgb(channels));
                }
            }
        }
    }
    let names = &rules.names;
    if names.avoid_spaces && name.contains(' ') {
        cautions.push(Caution::Spaces);
    }
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    if names.plain {
        if !is_plain(stem) {
            cautions.push(Caution::NotPlain);
        }
    } else if !name.is_ascii() {
        cautions.push(Caution::NonAscii);
    }
    if let Some(max) = names.csv_max
        && name.chars().count() > max
    {
        cautions.push(Caution::LongName(max));
    }
    Ok(cautions)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{agency::find, header::ImageInfo};
    use std::path::PathBuf;

    fn file(name: &str, size: u64) -> File {
        let ext = name
            .rsplit_once('.')
            .map(|(_, e)| format!(".{}", e.to_lowercase()))
            .unwrap_or_default();
        File {
            path: PathBuf::from(name),
            name: Some(name.to_string()),
            kind: Kind::of(&ext),
            ext,
            size,
            identity: None,
            image: None,
            source: 0,
        }
    }

    fn image(name: &str, width: u32, height: u32, channels: Option<u8>) -> File {
        File {
            image: Some(ImageInfo {
                width,
                height,
                channels,
            }),
            ..file(name, 5_000_000)
        }
    }

    fn rules(id: &str) -> &'static Rules {
        &find(id).unwrap().rules
    }

    #[test]
    fn names_that_servers_cant_take_are_refused() {
        let ss = rules("shutterstock");
        assert_eq!(check(&file("a\nb.mp4", 9), ss), Err(Refusal::UnsafeName));
        assert_eq!(check(&file("a\\b.mp4", 9), ss), Err(Refusal::UnsafeName));
        let mut nameless = file("x.mp4", 9);
        nameless.name = None;
        assert_eq!(check(&nameless, ss), Err(Refusal::NameNotText));
    }

    #[test]
    fn types_follow_each_agencys_formats() {
        let ss = rules("shutterstock");
        assert_eq!(check(&file("a.mp4", 0), ss), Err(Refusal::Empty));
        assert_eq!(check(&file("a.png", 9), ss), Err(Refusal::Type));
        assert_eq!(check(&file("README", 9), ss), Err(Refusal::Type));
        assert_eq!(check(&file("a.MP4", 9), ss), Ok(vec![]));
        assert_eq!(check(&file("a.svg", 9), rules("adobe")), Ok(vec![]));
        assert_eq!(check(&file("a.svg", 9), ss), Err(Refusal::Type));
        assert_eq!(
            check(&file("a.png", 2_000_000), rules("vecteezy")),
            Ok(vec![Caution::UnreadImage])
        );
    }

    #[test]
    fn sizes_are_refused_only_when_certainly_out_of_bounds() {
        // Vecteezy's 1 MB minimum: refused only below 1,000,000 bytes.
        let vz = rules("vecteezy");
        assert_eq!(
            check(&file("a.mp4", 999_999), vz),
            Err(Refusal::TooSmall(Size::mb(1)))
        );
        assert_eq!(check(&file("a.mp4", 1_000_000), vz), Ok(vec![]));
        // Adobe's 45 MB photo limit: refused only above 45 × 1,048,576 bytes.
        let adobe = rules("adobe");
        let mut big = image("a.jpg", 8000, 6000, Some(3));
        big.size = 45 * 1_048_576;
        assert_eq!(check(&big, adobe), Ok(vec![]));
        big.size += 1;
        assert_eq!(check(&big, adobe), Err(Refusal::TooBig(Size::mb(45))));
        // Each format has its own limit.
        assert_eq!(check(&file("a.mp4", 3_900_000_000), adobe), Ok(vec![]));
        assert_eq!(
            check(&file("a.mp4", 3900 * 1_048_576 + 1), adobe),
            Err(Refusal::TooBig(Size::mb(3900)))
        );
        // Dreamstime's 1 GB is per file.
        let ds = rules("dreamstime");
        assert_eq!(check(&file("a.mov", 1 << 30), ds), Ok(vec![]));
        assert_eq!(
            check(&file("a.mov", (1 << 30) + 1), ds),
            Err(Refusal::TooBig(Size::gb(1)))
        );
    }

    #[test]
    fn megapixels_and_colors() {
        let ss = rules("shutterstock");
        assert_eq!(
            check(&image("a.jpg", 2000, 1999, Some(3)), ss),
            Err(Refusal::FewMegapixels(4.0))
        );
        assert_eq!(check(&image("a.jpg", 2000, 2000, Some(3)), ss), Ok(vec![]));
        // An 8K image is 66.6 MP: over Vecteezy's 50 for JPEG, under Shutterstock's 150.
        let eight_k = image("a.jpg", 10_880, 6_120, Some(3));
        assert_eq!(
            check(&eight_k, rules("vecteezy")),
            Err(Refusal::ManyMegapixels(50.0))
        );
        assert_eq!(check(&eight_k, ss), Ok(vec![]));
        assert_eq!(
            check(&image("a.png", 6000, 5000, None), rules("vecteezy")),
            Err(Refusal::ManyMegapixels(25.0))
        );
        assert_eq!(check(&image("a.tif", 6000, 4000, None), ss), Ok(vec![]));
        // Only Dreamstime drops JPEGs that aren't RGB.
        assert_eq!(check(&image("a.jpg", 3000, 2000, Some(4)), ss), Ok(vec![]));
        let ds = rules("dreamstime");
        assert_eq!(
            check(&image("a.jpg", 3000, 2000, Some(4)), ds),
            Err(Refusal::NotRgb(4))
        );
        assert_eq!(
            check(&image("a.jpg", 3000, 2000, Some(1)), ds),
            Err(Refusal::NotRgb(1))
        );
        // An unreadable header is sent, with a caution.
        assert_eq!(
            check(&file("a.jpg", 5_000_000), ds),
            Ok(vec![Caution::UnreadImage])
        );
        // Vectors have no megapixel rule here, so their header doesn't matter.
        assert_eq!(check(&file("a.eps", 5_000_000), ss), Ok(vec![]));
    }

    #[test]
    fn cautions_for_names() {
        let vz = rules("vecteezy");
        let ss = rules("shutterstock");
        assert_eq!(
            check(&file("sunset beach.mp4", 2_000_000), vz),
            Ok(vec![Caution::Spaces])
        );
        assert_eq!(
            check(&file("café.mp4", 2_000_000), vz),
            Ok(vec![Caution::NonAscii])
        );
        // Shutterstock asks for plain names; hyphens and the extension's dot are fine.
        assert_eq!(check(&file("sunset-beach_01.mp4", 9), ss), Ok(vec![]));
        assert_eq!(
            check(&file("sunset beach.mp4", 9), ss),
            Ok(vec![Caution::NotPlain])
        );
        assert_eq!(check(&file("café.mp4", 9), ss), Ok(vec![Caution::NotPlain]));
        // Adobe's CSV matches names up to 30 characters, extension included.
        let adobe = rules("adobe");
        assert_eq!(
            check(&file("abcdefghijklmnopqrstuvwxyz.mp4", 9), adobe),
            Ok(vec![])
        );
        assert_eq!(
            check(&file("abcdefghijklmnopqrstuvwxyz1.mp4", 9), adobe),
            Ok(vec![Caution::LongName(30)])
        );
    }

    #[test]
    fn each_source_goes_only_to_its_agencies() {
        let ss = find("shutterstock").unwrap();
        let ds = find("dreamstime").unwrap();
        let vz = find("vecteezy").unwrap();
        let mut files = vec![file("a.mp4", 2_000_000), file("b.mp4", 2_000_000)];
        files[1].source = 1;
        let p = preview(&files, &[vec![ss, vz], vec![ds]]);
        let got: Vec<_> = p.iter().map(|p| (p.agency.id, p.send.clone())).collect();
        assert_eq!(
            got,
            [
                ("shutterstock", vec![0]),
                ("vecteezy", vec![0]),
                ("dreamstime", vec![1])
            ]
        );
    }

    #[test]
    fn the_second_file_with_a_name_stays_behind() {
        let ss = find("shutterstock").unwrap();
        let mut files = vec![
            file("Clip.mp4", 10),
            file("clip.MP4", 20),
            file("other.mp4", 30),
        ];
        files[1].source = 1;
        let p = &preview(&files, &[vec![ss], vec![ss]])[0];
        assert_eq!(p.send, [0, 2]);
        assert_eq!(p.refused, [(1, Refusal::SameName { first: 0 })]);
        assert_eq!(p.bytes, 40);
    }

    #[test]
    fn a_refused_file_doesnt_take_its_name() {
        let ss = find("shutterstock").unwrap();
        let files = vec![file("clip.mp4", 0), file("clip.mp4", 20)];
        let p = &preview(&files, &[vec![ss]])[0];
        assert_eq!(p.send, [1]);
        assert_eq!(p.refused, [(0, Refusal::Empty)]);
    }
}
