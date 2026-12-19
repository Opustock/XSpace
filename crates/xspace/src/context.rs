// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! What a run of XSpace knows: its folder, its settings, the language it
//! speaks, its log, and where agency passwords are.

use std::path::PathBuf;

use xspace_core::{
    config::{self, Config, LanguageSetting, LoadStatus},
    credentials::{self, MemoryStore, Store, SystemStore},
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
    /// The system's credential store once `load` has set it up; memory before,
    /// so tests never reach the store of the machine they run on.
    pub store: Box<dyn Store>,
    /// Passwords kept for this session only, when the system has no store.
    pub session: MemoryStore,
}

/// Where an account's password is.
#[derive(Debug, Clone, PartialEq)]
pub enum PasswordState {
    Saved,
    ThisSession,
    Missing,
    /// The store couldn't be asked; its message.
    Unreachable(String),
}

impl Ctx {
    /// The context for this run, from the system, with its credential store.
    pub fn load(lang_override: Option<LanguageSetting>) -> Ctx {
        let mut ctx = Ctx::new(paths::config_dir(), i18n::system_locale(), lang_override);
        ctx.store = Box::new(SystemStore);
        ctx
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
            store: Box::new(MemoryStore::default()),
            session: MemoryStore::default(),
        }
    }

    pub fn password_state(&self, agency: &str, username: &str) -> PasswordState {
        let key = credentials::account_key(agency, username);
        let stored = self.store.get(&key);
        if let Ok(Some(_)) = stored {
            return PasswordState::Saved;
        }
        if let Ok(Some(_)) = self.session.get(&key) {
            return PasswordState::ThisSession;
        }
        match stored {
            Err(error) => PasswordState::Unreachable(error),
            _ => PasswordState::Missing,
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
