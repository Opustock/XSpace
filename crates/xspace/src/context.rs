// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! What a run of XSpace knows: its folder, its settings, the language it
//! speaks and its log.

use std::path::PathBuf;

use xspace_core::{
    config::{self, Config, LanguageSetting, LoadStatus},
    i18n::{self, Lang, Messages},
    log::Log,
    paths,
};

pub struct Ctx {
    /// XSpace's folder, or None when the system has none.
    pub dir: Option<PathBuf>,
    pub config: Config,
    pub config_status: LoadStatus,
    pub locale: Option<String>,
    /// `--lang` for this run, which wins over the saved setting.
    pub lang_override: Option<LanguageSetting>,
    pub msgs: Messages,
    pub log: Log,
}

impl Ctx {
    /// The context for this run, from the system.
    pub fn load(lang_override: Option<LanguageSetting>) -> Ctx {
        Ctx::new(paths::config_dir(), i18n::system_locale(), lang_override)
    }

    pub fn new(
        dir: Option<PathBuf>,
        locale: Option<String>,
        lang_override: Option<LanguageSetting>,
    ) -> Ctx {
        let (config, config_status) = match &dir {
            Some(d) => config::load(d),
            None => (Config::default(), LoadStatus::Missing),
        };
        let log = Log::open(dir.as_deref());
        let setting = lang_override.unwrap_or(config.language);
        let msgs = Messages::new(Lang::resolve(setting, locale.as_deref()));
        Ctx {
            dir,
            config,
            config_status,
            locale,
            lang_override,
            msgs,
            log,
        }
    }

    /// The language setting in effect: `--lang` if given, else the saved one.
    pub fn setting(&self) -> LanguageSetting {
        self.lang_override.unwrap_or(self.config.language)
    }

    pub fn lang(&self) -> Lang {
        self.msgs.lang()
    }

    /// Switches the messages to the language the settings now mean.
    pub fn refresh_language(&mut self) {
        let lang = Lang::resolve(self.setting(), self.locale.as_deref());
        if lang != self.msgs.lang() {
            self.msgs = Messages::new(lang);
        }
    }

    /// A language's name, in the language XSpace speaks now.
    pub fn lang_name(&self, lang: Lang) -> String {
        self.msgs
            .get(match lang {
                Lang::En => "lang.en",
                Lang::Id => "lang.id",
            })
            .to_string()
    }
}
