// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Every message the user sees, in English and Indonesian. The catalogs are
//! `locales/en.toml` and `locales/id.toml`, built into the program; a test
//! keeps their keys and placeholders in step.

use std::{collections::HashMap, env, sync::LazyLock};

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

fn parse(source: &str) -> HashMap<String, String> {
    toml::from_str(source).expect("the built-in message catalogs are valid TOML")
}

/// Help, the shell and language changes share one catalog per language.
pub fn catalog(lang: Lang) -> &'static HashMap<String, String> {
    static EN: LazyLock<HashMap<String, String>> =
        LazyLock::new(|| parse(include_str!("../locales/en.toml")));
    static ID: LazyLock<HashMap<String, String>> =
        LazyLock::new(|| parse(include_str!("../locales/id.toml")));
    match lang {
        Lang::En => &EN,
        Lang::Id => &ID,
    }
}

pub struct Messages {
    lang: Lang,
    messages: &'static HashMap<String, String>,
}

impl Messages {
    pub fn new(lang: Lang) -> Messages {
        Messages {
            lang,
            messages: catalog(lang),
        }
    }

    pub fn lang(&self) -> Lang {
        self.lang
    }

    /// The message for a key, in English if this language lacks it, or the key itself.
    pub fn get<'a>(&'a self, key: &'a str) -> &'a str {
        self.messages
            .get(key)
            .or_else(|| catalog(Lang::En).get(key))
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

    /// A count with its noun, from the `key.one` or `key.other` message, which
    /// hold `{n}`. Indonesian has one form for both.
    pub fn plural(&self, key: &str, n: u64) -> String {
        let form = if n == 1 { "one" } else { "other" };
        self.fmt(&format!("{key}.{form}"), &[("n", &self.count(n))])
    }

    /// A whole number with this language's thousands separator: 37,781 or 37.781.
    pub fn count(&self, n: u64) -> String {
        let separator = match self.lang {
            Lang::En => ',',
            Lang::Id => '.',
        };
        let digits = n.to_string();
        let mut out = String::with_capacity(digits.len() + digits.len() / 3);
        for (i, c) in digits.chars().enumerate() {
            if i > 0 && (digits.len() - i).is_multiple_of(3) {
                out.push(separator);
            }
            out.push(c);
        }
        out
    }

    /// A number with a fixed count of decimals and this language's decimal mark: 3.1 or 3,1.
    pub fn decimal(&self, value: f64, places: usize) -> String {
        let text = format!("{value:.places$}");
        match self.lang {
            Lang::En => text,
            Lang::Id => text.replace('.', ","),
        }
    }

    /// A size in bytes, in decimal units as macOS shows them: 950 KB, 12.5 MB, 3.1 GB.
    pub fn size(&self, bytes: u64) -> String {
        const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
        if bytes < 1000 {
            return format!("{bytes} B");
        }
        let mut value = bytes as f64 / 1000.0;
        let mut unit = 0;
        loop {
            let places = if value < 99.95 { 1 } else { 0 };
            let shown = (value * 10f64.powi(places)).round() / 10f64.powi(places);
            if shown < 1000.0 || unit == UNITS.len() - 1 {
                return format!("{} {}", self.decimal(shown, places as usize), UNITS[unit]);
            }
            value /= 1000.0;
            unit += 1;
        }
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
        for (key, text) in en {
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
    fn messages_share_their_catalog_across_contexts() {
        for lang in [Lang::En, Lang::Id] {
            let first = Messages::new(lang);
            let other = Messages::new(lang);
            assert!(std::ptr::eq(
                first.get("shell.unknown"),
                other.get("shell.unknown")
            ));
        }
    }

    #[test]
    fn messages_fill_in_placeholders_and_fall_back() {
        let m = Messages::new(Lang::Id);
        assert!(m.fmt("shell.unknown", &[("name", "foo")]).contains("/foo"));
        assert_eq!(m.get("no.such.key"), "no.such.key");
    }

    #[test]
    fn numbers_follow_the_language() {
        let en = Messages::new(Lang::En);
        let id = Messages::new(Lang::Id);
        assert_eq!(en.count(37_781), "37,781");
        assert_eq!(id.count(37_781), "37.781");
        assert_eq!(en.count(412), "412");
        assert_eq!(en.count(1_000_000), "1,000,000");
        assert_eq!(en.decimal(66.5856, 1), "66.6");
        assert_eq!(id.decimal(66.5856, 1), "66,6");
    }

    #[test]
    fn sizes_use_decimal_units() {
        let en = Messages::new(Lang::En);
        let id = Messages::new(Lang::Id);
        assert_eq!(en.size(999), "999 B");
        assert_eq!(en.size(950_000), "950 KB");
        assert_eq!(en.size(12_500_000), "12.5 MB");
        assert_eq!(id.size(3_100_000_000), "3,1 GB");
        // Rounding up to the next unit shows it in that unit.
        assert_eq!(en.size(999_960), "1.0 MB");
        assert_eq!(en.size(281_000_000_000), "281 GB");
    }

    #[test]
    fn plurals_take_the_right_form() {
        let en = Messages::new(Lang::En);
        let id = Messages::new(Lang::Id);
        assert_eq!(en.plural("upload.files", 1), "1 file");
        assert_eq!(en.plural("upload.files", 1_200), "1,200 files");
        assert_eq!(id.plural("upload.files", 1_200), "1.200 berkas");
    }
}
