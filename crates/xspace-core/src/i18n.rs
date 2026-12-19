// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Every message the user sees, in English and Indonesian. The catalogs are
//! `locales/en.toml` and `locales/id.toml`, built into the program; a test
//! keeps their keys and placeholders in step.

use std::{collections::HashMap, env};

use crate::config::LanguageSetting;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    En,
    Id,
}

impl Lang {
    pub fn code(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::Id => "id",
        }
    }

    /// The language a setting means here, given the system's locale
    /// (`id-ID`, `en_US.UTF-8` and the like).
    pub fn resolve(setting: LanguageSetting, locale: Option<&str>) -> Lang {
        match setting {
            LanguageSetting::En => Lang::En,
            LanguageSetting::Id => Lang::Id,
            LanguageSetting::Auto if locale.is_some_and(is_indonesian) => Lang::Id,
            LanguageSetting::Auto => Lang::En,
        }
    }
}

fn is_indonesian(locale: &str) -> bool {
    let lower = locale.trim().to_ascii_lowercase();
    let primary = lower.split(['-', '_', '.', '@']).next().unwrap_or("");
    // "in" is the old code for Indonesian, which some systems still report.
    primary == "id" || primary == "in"
}

/// The system's locale. As in other command-line programs, LC_ALL,
/// LC_MESSAGES and LANG come before the system setting.
pub fn system_locale() -> Option<String> {
    for var in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(value) = env::var(var)
            && !value.is_empty()
            && value != "C"
            && value != "POSIX"
        {
            return Some(value);
        }
    }
    sys_locale::get_locale()
}

const EN: &str = include_str!("../locales/en.toml");
const ID: &str = include_str!("../locales/id.toml");

/// A catalog, as `key = "message"` pairs.
pub fn catalog(lang: Lang) -> HashMap<String, String> {
    let source = match lang {
        Lang::En => EN,
        Lang::Id => ID,
    };
    toml::from_str(source).expect("the built-in message catalogs are valid TOML")
}

pub struct Messages {
    lang: Lang,
    messages: HashMap<String, String>,
    english: HashMap<String, String>,
}

impl Messages {
    pub fn new(lang: Lang) -> Messages {
        Messages {
            lang,
            messages: catalog(lang),
            english: catalog(Lang::En),
        }
    }

    pub fn lang(&self) -> Lang {
        self.lang
    }

    /// The message for a key, in English if this language lacks it, or the key itself.
    pub fn get<'a>(&'a self, key: &'a str) -> &'a str {
        self.messages
            .get(key)
            .or_else(|| self.english.get(key))
            .map(String::as_str)
            .unwrap_or(key)
    }

    /// The message with each `{name}` replaced.
    pub fn fmt(&self, key: &str, args: &[(&str, &str)]) -> String {
        let mut text = self.get(key).to_string();
        for (name, value) in args {
            text = text.replace(&format!("{{{name}}}"), value);
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn placeholders(text: &str) -> BTreeSet<String> {
        text.split('{')
            .skip(1)
            .filter_map(|s| s.split_once('}').map(|(name, _)| name.to_string()))
            .collect()
    }

    #[test]
    fn both_catalogs_have_the_same_keys_and_placeholders() {
        let en = catalog(Lang::En);
        let id = catalog(Lang::Id);
        let en_keys: BTreeSet<_> = en.keys().collect();
        let id_keys: BTreeSet<_> = id.keys().collect();
        assert_eq!(en_keys, id_keys, "keys differ between en.toml and id.toml");
        for (key, text) in &en {
            assert!(!text.trim().is_empty(), "{key} is empty in en.toml");
            assert!(!id[key].trim().is_empty(), "{key} is empty in id.toml");
            assert_eq!(
                placeholders(text),
                placeholders(&id[key]),
                "placeholders differ for {key}"
            );
        }
    }

    #[test]
    fn auto_follows_the_system_language() {
        let auto = LanguageSetting::Auto;
        assert_eq!(Lang::resolve(auto, Some("id-ID")), Lang::Id);
        assert_eq!(Lang::resolve(auto, Some("id_ID.UTF-8")), Lang::Id);
        assert_eq!(Lang::resolve(auto, Some("in_ID")), Lang::Id);
        assert_eq!(Lang::resolve(auto, Some("en_ID.UTF-8")), Lang::En);
        assert_eq!(Lang::resolve(auto, Some("fr-FR")), Lang::En);
        assert_eq!(Lang::resolve(auto, None), Lang::En);
        assert_eq!(Lang::resolve(LanguageSetting::Id, Some("en-US")), Lang::Id);
        assert_eq!(Lang::resolve(LanguageSetting::En, Some("id-ID")), Lang::En);
    }

    #[test]
    fn messages_fill_in_placeholders_and_fall_back() {
        let m = Messages::new(Lang::Id);
        assert!(m.fmt("shell.unknown", &[("name", "foo")]).contains("/foo"));
        assert_eq!(m.get("no.such.key"), "no.such.key");
    }
}
