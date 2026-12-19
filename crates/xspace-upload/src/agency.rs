// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! The agencies XSpace uploads to: where their servers are and which files they
//! take. This is data, apart from the code that uses it, because it changes
//! when an agency changes its rules.

/// What a file holds, judged by its extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    Image,
    Video,
    Vector,
}

impl Kind {
    /// The kind of a lowercase extension with its dot, such as `.jpg`.
    pub fn of(ext: &str) -> Option<Kind> {
        match ext {
            ".jpg" | ".jpeg" | ".png" | ".tif" | ".tiff" | ".webp" | ".heic" => Some(Kind::Image),
            ".mov" | ".mp4" | ".m4v" | ".avi" | ".mxf" | ".mkv" | ".webm" => Some(Kind::Video),
            ".eps" | ".ai" | ".svg" => Some(Kind::Vector),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    Ftps,
    Sftp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    Mb,
    Gb,
}

/// A size as the agency writes it, such as "45 MB". Agencies don't say whether
/// a megabyte is 1,000,000 or 1,048,576 bytes, so a file is held back only when
/// it breaks the limit either way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Size {
    pub amount: u64,
    pub unit: Unit,
}

impl Size {
    pub const fn mb(amount: u64) -> Size {
        Size {
            amount,
            unit: Unit::Mb,
        }
    }

    pub const fn gb(amount: u64) -> Size {
        Size {
            amount,
            unit: Unit::Gb,
        }
    }

    /// The fewest bytes it can mean.
    pub fn low(self) -> u64 {
        self.amount
            * match self.unit {
                Unit::Mb => 1_000_000,
                Unit::Gb => 1_000_000_000,
            }
    }

    /// The most bytes it can mean.
    pub fn high(self) -> u64 {
        self.amount
            * match self.unit {
                Unit::Mb => 1 << 20,
                Unit::Gb => 1 << 30,
            }
    }

    /// As the agency writes it, without the number's formatting: the unit's symbol.
    pub fn unit_symbol(self) -> &'static str {
        match self.unit {
            Unit::Mb => "MB",
            Unit::Gb => "GB",
        }
    }
}

/// What an agency takes through FTPS or SFTP.
#[derive(Debug)]
pub struct Rules {
    /// The extensions it takes, lowercase with their dot.
    pub extensions: &'static [&'static str],
    /// The smallest image it takes, in megapixels.
    pub min_megapixels: Option<f64>,
    /// The smallest file of any kind.
    pub min_size: Option<Size>,
    /// The biggest file of a kind.
    pub max_size: &'static [(Kind, Size)],
    /// It drops JPEGs in grayscale or CMYK.
    pub jpeg_rgb_only: bool,
    /// The most it advises sending at once; more only gets a warning.
    pub upload_limit: Option<Size>,
    /// It advises against spaces in file names.
    pub avoid_spaces: bool,
}

impl Rules {
    pub fn takes(&self, ext: &str) -> bool {
        self.extensions.contains(&ext)
    }

    pub fn max_size(&self, kind: Kind) -> Option<Size> {
        self.max_size
            .iter()
            .find(|(k, _)| *k == kind)
            .map(|(_, size)| *size)
    }
}

#[derive(Debug)]
pub struct Agency {
    /// Its name on the command line and in the settings.
    pub id: &'static str,
    /// Its own name, which isn't translated.
    pub name: &'static str,
    pub protocol: Protocol,
    pub host: &'static str,
    pub port: u16,
    /// The folder on the server for a kind of file; the rest go to the top folder.
    pub folders: &'static [(Kind, &'static str)],
    /// Whether XSpace has uploaded to it for real yet.
    pub tested: bool,
    pub rules: Rules,
}

impl PartialEq for Agency {
    fn eq(&self, other: &Agency) -> bool {
        self.id == other.id
    }
}

impl Agency {
    pub fn folder(&self, kind: Option<Kind>) -> &'static str {
        kind.and_then(|k| self.folders.iter().find(|(f, _)| *f == k))
            .map(|(_, folder)| *folder)
            .unwrap_or("/")
    }
}

/// Every agency, in alphabetical order.
pub const AGENCIES: &[Agency] = &[
    Agency {
        id: "adobe",
        name: "Adobe Stock",
        protocol: Protocol::Sftp,
        host: "sftp.contributor.adobestock.com",
        port: 22,
        folders: &[],
        tested: false,
        rules: Rules {
            extensions: &[".jpg", ".jpeg", ".eps", ".ai", ".mov", ".mp4"],
            min_megapixels: Some(4.0),
            min_size: None,
            max_size: &[(Kind::Image, Size::mb(45))],
            jpeg_rgb_only: false,
            upload_limit: None,
            avoid_spaces: false,
        },
    },
    Agency {
        id: "dreamstime",
        name: "Dreamstime",
        protocol: Protocol::Ftps,
        host: "upload.dreamstime.com",
        port: 21,
        folders: &[(Kind::Video, "/video")],
        tested: true,
        rules: Rules {
            extensions: &[".jpg", ".jpeg", ".mov", ".mp4"],
            min_megapixels: Some(3.0),
            min_size: None,
            max_size: &[],
            jpeg_rgb_only: true,
            upload_limit: Some(Size::gb(1)),
            avoid_spaces: false,
        },
    },
    Agency {
        id: "shutterstock",
        name: "Shutterstock",
        protocol: Protocol::Ftps,
        host: "ftps.shutterstock.com",
        port: 21,
        folders: &[],
        tested: true,
        rules: Rules {
            extensions: &[".jpg", ".jpeg", ".eps", ".mov", ".mp4"],
            min_megapixels: Some(4.0),
            min_size: None,
            max_size: &[],
            jpeg_rgb_only: false,
            upload_limit: None,
            avoid_spaces: false,
        },
    },
    Agency {
        id: "vecteezy",
        name: "Vecteezy",
        protocol: Protocol::Sftp,
        host: "content-ftp.eezy.com",
        port: 22,
        folders: &[],
        tested: true,
        rules: Rules {
            extensions: &[".jpg", ".jpeg", ".png", ".eps", ".mov", ".mp4"],
            min_megapixels: None,
            min_size: Some(Size::mb(1)),
            max_size: &[],
            jpeg_rgb_only: false,
            upload_limit: None,
            avoid_spaces: true,
        },
    },
];

/// The agency with this id, ignoring case.
pub fn find(id: &str) -> Option<&'static Agency> {
    let id = id.trim();
    AGENCIES.iter().find(|a| a.id.eq_ignore_ascii_case(id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn the_table_is_well_formed() {
        let mut ids = HashSet::new();
        for a in AGENCIES {
            assert!(ids.insert(a.id), "{} twice", a.id);
            assert_eq!(a.id, a.id.to_ascii_lowercase());
            assert!(!a.name.is_empty() && !a.host.is_empty(), "{}", a.id);
            assert!(!a.rules.extensions.is_empty(), "{}", a.id);
            for ext in a.rules.extensions {
                assert!(ext.starts_with('.'), "{}: {ext}", a.id);
                assert_eq!(*ext, ext.to_ascii_lowercase(), "{}: {ext}", a.id);
                assert!(Kind::of(ext).is_some(), "{}: {ext} has no kind", a.id);
            }
            for (_, folder) in a.folders {
                assert!(folder.starts_with('/'), "{}: {folder}", a.id);
            }
        }
        let names: Vec<_> = AGENCIES.iter().map(|a| a.name).collect();
        let mut sorted = names.clone();
        sorted.sort();
        assert_eq!(names, sorted, "keep the table in alphabetical order");
    }

    #[test]
    fn agencies_are_found_by_id_in_any_case() {
        assert_eq!(find("Dreamstime").map(|a| a.name), Some("Dreamstime"));
        assert_eq!(find(" vecteezy ").map(|a| a.port), Some(22));
        assert!(find("pixta").is_none());
    }

    #[test]
    fn sizes_cover_both_meanings_of_a_megabyte() {
        assert_eq!(Size::mb(1).low(), 1_000_000);
        assert_eq!(Size::mb(1).high(), 1_048_576);
        assert_eq!(Size::gb(1).high(), 1_073_741_824);
    }

    #[test]
    fn dreamstime_videos_go_to_their_own_folder() {
        let ds = find("dreamstime").unwrap();
        assert_eq!(ds.folder(Some(Kind::Video)), "/video");
        assert_eq!(ds.folder(Some(Kind::Image)), "/");
        assert_eq!(find("shutterstock").unwrap().folder(Some(Kind::Video)), "/");
    }
}
