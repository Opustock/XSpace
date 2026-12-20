// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Settings in `config.toml`. Reading never fails: a missing or broken file
//! gives the defaults, and `/doctor` says why.

use std::{collections::BTreeMap, fs, io, path::Path};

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
    /// Agency accounts by agency id. Their passwords live in the system's
    /// credential store, never here.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub accounts: BTreeMap<String, Account>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub upload: Option<Upload>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub update: Option<Update>,
}

impl Config {
    /// Whether the shell may ask once a day for a newer version. On unless
    /// turned off.
    pub fn update_check(&self) -> bool {
        self.update.as_ref().and_then(|u| u.check).unwrap_or(true)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Upload {
    /// Per agency. None lets the scheduler choose its default.
    pub connections: Option<usize>,
    /// Restart a transfer that has slowed to a trickle. Off when None.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub restart_slow: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Update {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub check: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Account {
    pub username: String,
    /// The server, when it isn't the one XSpace knows for the agency.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum LoadStatus {
    Loaded,
    Missing,
    /// The file exists but couldn't be read or parsed; the defaults are in use.
    Unreadable(String),
}

const HEADER: &str = "\
# XSpace settings. Change them with /settings and /accounts, or edit this file.
# language: auto (follow the system), en or id.
# [accounts.<agency>]: username, and host and port when they differ from XSpace's.
# Passwords are never kept here: they're in the system's credential store.
# [upload]: connections per agency (default 4, at most 8), and restart_slow = true to restart
# transfers that slow to a trickle (off by default).
# [update]: check = false stops the shell from asking GitHub once a day for a newer version.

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

#[derive(Debug)]
pub enum UpdateError {
    /// The file is there but can't be read; writing would lose what's in it.
    Unreadable(String),
    Write(io::Error),
}

/// Changes the settings on disk: reads the file again, so a change another
/// window made meanwhile isn't lost, applies `change`, and writes it back.
/// A file that can't be read is left alone. Returns the settings as written.
pub fn update(dir: &Path, change: impl FnOnce(&mut Config)) -> Result<Config, UpdateError> {
    let (mut config, status) = load(dir);
    if let LoadStatus::Unreadable(reason) = status {
        return Err(UpdateError::Unreadable(reason));
    }
    change(&mut config);
    save(dir, &config).map_err(UpdateError::Write)?;
    Ok(config)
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
    fn changing_language_preserves_the_upload_connection_count() {
        let t = TempDir::new();
        fs::write(
            paths::config_file(&t.0),
            "[upload]\nconnections = 2\nrestart_slow = true\n",
        )
        .unwrap();
        update(&t.0, |c| c.language = LanguageSetting::Id).unwrap();
        let upload = load(&t.0).0.upload.unwrap();
        assert_eq!(
            (upload.connections, upload.restart_slow),
            (Some(2), Some(true))
        );
    }

    #[test]
    fn the_update_check_is_on_unless_turned_off() {
        let t = TempDir::new();
        assert!(load(&t.0).0.update_check());
        fs::write(paths::config_file(&t.0), "[update]\ncheck = false\n").unwrap();
        assert!(!load(&t.0).0.update_check());
        update(&t.0, |c| c.language = LanguageSetting::Id).unwrap();
        assert!(
            !load(&t.0).0.update_check(),
            "kept when saving something else"
        );
        fs::write(paths::config_file(&t.0), "[update]\n").unwrap();
        assert!(load(&t.0).0.update_check());
    }

    #[test]
    fn saved_settings_load_back() {
        let t = TempDir::new();
        let mut config = Config {
            language: LanguageSetting::Id,
            ..Config::default()
        };
        config.accounts.insert(
            "vecteezy".into(),
            Account {
                username: "someone".into(),
                host: Some("sftp.example.com".into()),
                port: Some(2222),
            },
        );
        config.accounts.insert(
            "shutterstock".into(),
            Account {
                username: "other".into(),
                ..Account::default()
            },
        );
        save(&t.0, &config).unwrap();
        assert_eq!(load(&t.0), (config, LoadStatus::Loaded));
        let text = fs::read_to_string(paths::config_file(&t.0)).unwrap();
        assert!(text.starts_with("# XSpace settings."), "{text}");
        assert!(
            text.contains("[accounts.shutterstock]\nusername = \"other\"\n"),
            "{text}"
        );
        assert!(!text.contains("password"), "{text}");
    }

    #[test]
    fn updates_keep_what_another_window_wrote_and_leave_a_broken_file_alone() {
        let t = TempDir::new();
        save(&t.0, &Config::default()).unwrap();
        // Another window adds an account after this one loaded the settings.
        update(&t.0, |c| {
            c.accounts.insert(
                "vecteezy".into(),
                Account {
                    username: "someone".into(),
                    ..Account::default()
                },
            );
        })
        .unwrap();
        let written = update(&t.0, |c| c.language = LanguageSetting::Id).unwrap();
        assert!(written.accounts.contains_key("vecteezy"));
        assert_eq!(load(&t.0).0, written);

        let broken = "username = 12345\n[accounts.dreamstime]\nusername = 12345\n";
        fs::write(paths::config_file(&t.0), broken).unwrap();
        let result = update(&t.0, |c| c.language = LanguageSetting::En);
        assert!(
            matches!(result, Err(UpdateError::Unreadable(_))),
            "{result:?}"
        );
        assert_eq!(
            fs::read_to_string(paths::config_file(&t.0)).unwrap(),
            broken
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
