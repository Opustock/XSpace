// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Settings in `config.toml`. Reading never fails: a missing or broken file
//! gives the defaults, and `/doctor` says why.

use std::{fs, io, path::Path};

use serde::{Deserialize, Serialize};

use crate::paths;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LanguageSetting {
    /// Follow the system's language.
    #[default]
    Auto,
    En,
    Id,
}

impl LanguageSetting {
    pub fn parse(s: &str) -> Option<LanguageSetting> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(LanguageSetting::Auto),
            "en" | "english" => Some(LanguageSetting::En),
            "id" | "indonesian" | "indonesia" => Some(LanguageSetting::Id),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            LanguageSetting::Auto => "auto",
            LanguageSetting::En => "en",
            LanguageSetting::Id => "id",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub language: LanguageSetting,
}

#[derive(Debug, Clone, PartialEq)]
pub enum LoadStatus {
    Loaded,
    Missing,
    /// The file exists but couldn't be read or parsed; the defaults are in use.
    Unreadable(String),
}

const HEADER: &str = "\
# XSpace settings. Change them with /settings, or edit this file.
# language: auto (follow the system), en or id.

";

pub fn load(dir: &Path) -> (Config, LoadStatus) {
    match fs::read_to_string(paths::config_file(dir)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => (Config::default(), LoadStatus::Missing),
        Err(e) => (Config::default(), LoadStatus::Unreadable(e.to_string())),
        Ok(text) => match toml::from_str::<Config>(&text) {
            Ok(config) => (config, LoadStatus::Loaded),
            Err(e) => {
                let reason = e
                    .to_string()
                    .lines()
                    .next()
                    .unwrap_or("")
                    .trim()
                    .to_string();
                (Config::default(), LoadStatus::Unreadable(reason))
            }
        },
    }
}

pub fn save(dir: &Path, config: &Config) -> io::Result<()> {
    let body = toml::to_string_pretty(config).map_err(io::Error::other)?;
    paths::write_private(
        &paths::config_file(dir),
        format!("{HEADER}{body}").as_bytes(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::tests::TempDir;

    #[test]
    fn a_missing_file_gives_the_defaults() {
        let t = TempDir::new();
        assert_eq!(load(&t.0), (Config::default(), LoadStatus::Missing));
    }

    #[test]
    fn saved_settings_load_back() {
        let t = TempDir::new();
        let config = Config {
            language: LanguageSetting::Id,
        };
        save(&t.0, &config).unwrap();
        assert_eq!(load(&t.0), (config, LoadStatus::Loaded));
        assert!(
            fs::read_to_string(paths::config_file(&t.0))
                .unwrap()
                .starts_with("# XSpace settings.")
        );
    }

    #[test]
    fn a_broken_file_gives_the_defaults_and_says_why() {
        let t = TempDir::new();
        fs::write(paths::config_file(&t.0), "language = \"klingon\"\n").unwrap();
        let (config, status) = load(&t.0);
        assert_eq!(config, Config::default());
        assert!(
            matches!(status, LoadStatus::Unreadable(ref r) if !r.is_empty()),
            "{status:?}"
        );
    }

    #[test]
    fn unknown_keys_are_ignored() {
        let t = TempDir::new();
        fs::write(
            paths::config_file(&t.0),
            "language = \"en\"\ntheme = \"dark\"\n",
        )
        .unwrap();
        assert_eq!(load(&t.0).0.language, LanguageSetting::En);
    }

    #[test]
    fn language_names() {
        assert_eq!(LanguageSetting::parse(" ID "), Some(LanguageSetting::Id));
        assert_eq!(LanguageSetting::parse("english"), Some(LanguageSetting::En));
        assert_eq!(LanguageSetting::parse("fr"), None);
    }
}
