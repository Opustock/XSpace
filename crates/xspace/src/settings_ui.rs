// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! `/settings` in the shell: the settings as a list, each opening its choices.

use ratatui::crossterm::event::KeyEvent;
use xspace_core::{config::LanguageSetting, i18n::Lang};

use crate::{
    commands,
    context::Ctx,
    ui::{self, Item, Menu, Pick, Step, Styles, View},
};

/// The rows of the list.
const LANGUAGE: usize = 0;
const UPDATE: usize = 1;

const LANGUAGES: [LanguageSetting; 3] = [
    LanguageSetting::Auto,
    LanguageSetting::En,
    LanguageSetting::Id,
];

pub struct SettingsPanel {
    menu: Menu,
    choosing: Option<Menu>,
}

impl SettingsPanel {
    pub fn new(ctx: &Ctx) -> SettingsPanel {
        SettingsPanel {
            menu: main_menu(ctx),
            choosing: None,
        }
    }

    pub fn on_key(&mut self, ctx: &mut Ctx, key: KeyEvent) -> Step {
        if let Some(choices) = &mut self.choosing {
            return match choices.on_key(key) {
                Pick::Chose(i) => {
                    let value = LANGUAGES[i].as_str().to_string();
                    let (out, _) = commands::settings(ctx, &["language".into(), value]);
                    self.choosing = None;
                    self.menu = main_menu(ctx);
                    Step::print(out)
                }
                Pick::Back => {
                    self.choosing = None;
                    Step::stay()
                }
                Pick::None => Step::stay(),
            };
        }
        match self.menu.on_key(key) {
            Pick::Chose(UPDATE) => {
                let value = if crate::update::enabled(ctx) {
                    "off"
                } else {
                    "on"
                };
                let (out, _) = commands::settings(ctx, &["update".into(), value.into()]);
                self.menu = main_menu(ctx);
                self.menu.selected = UPDATE;
                Step::print(out)
            }
            Pick::Chose(LANGUAGE) => {
                self.choosing = Some(language_menu(ctx));
                Step::stay()
            }
            Pick::Chose(_) => Step::stay(),
            Pick::Back => Step::close(),
            Pick::None => Step::stay(),
        }
    }

    pub fn view(&self, ctx: &Ctx, s: &Styles) -> View {
        let m = &ctx.msgs;
        let (title, menu, keys) = match &self.choosing {
            Some(choices) => (
                m.get("settings.ui.language"),
                choices,
                m.get("settings.ui.keys_choose"),
            ),
            None => (
                m.get("settings.title"),
                &self.menu,
                m.get("settings.ui.keys"),
            ),
        };
        View {
            title: title.to_string(),
            body: menu.lines(s),
            keys: ui::numbered_keys(m, keys, menu.items.len()),
            cursor: None,
            focus: None,
            pinned: 0,
        }
    }
}

fn meaning(ctx: &Ctx, setting: LanguageSetting) -> String {
    match setting {
        LanguageSetting::Auto => {
            let now = Lang::resolve(LanguageSetting::Auto, ctx.locale.as_deref());
            ctx.msgs
                .fmt("settings.ui.auto", &[("lang", &ctx.lang_name(now))])
        }
        LanguageSetting::En => ctx.lang_name(Lang::En),
        LanguageSetting::Id => ctx.lang_name(Lang::Id),
    }
}

fn main_menu(ctx: &Ctx) -> Menu {
    let m = &ctx.msgs;
    let language =
        Item::new(m.get("settings.ui.language")).detail(meaning(ctx, ctx.config.language));
    let state = if crate::update::enabled(ctx) {
        m.get("settings.ui.on")
    } else {
        m.get("settings.ui.off")
    };
    let update = Item::new(m.get("settings.ui.update")).detail(state);
    let menu = Menu::new(vec![language, update], true);
    debug_assert_eq!(menu.items.len(), 2, "LANGUAGE and UPDATE");
    menu
}

fn language_menu(ctx: &Ctx) -> Menu {
    let saved = ctx.config.language;
    let items = LANGUAGES
        .iter()
        .map(|&setting| {
            let item = Item::new(meaning(ctx, setting));
            if setting == saved {
                item.detail("✔")
            } else {
                item
            }
        })
        .collect();
    let mut menu = Menu::new(items, true);
    menu.selected = LANGUAGES.iter().position(|&l| l == saved).unwrap_or(0);
    menu
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::tests::{TempDir, key, text_of};
    use ratatui::crossterm::event::KeyCode;
    use xspace_core::config;

    #[test]
    fn choosing_a_language_saves_it_and_says_so_in_that_language() {
        let t = TempDir::new();
        let mut ctx = Ctx::new(Some(t.0.clone()), Some("en_US".into()), None);
        let mut panel = SettingsPanel::new(&ctx);
        let s = Styles::new(false);
        let text = text_of(&panel.view(&ctx, &s).body);
        assert!(
            text.contains("Language") && text.contains("Follow the system (English)"),
            "{text}"
        );
        assert!(panel.on_key(&mut ctx, key(KeyCode::Enter)).print.is_empty());
        let choices = text_of(&panel.view(&ctx, &s).body);
        assert_eq!(
            panel.view(&ctx, &s).keys,
            "↑↓ or 1–3 pick · Enter choose · Esc back"
        );
        assert!(
            choices.contains("› 1. Follow the system (English)") && choices.contains("✔"),
            "{choices}"
        );
        panel.on_key(&mut ctx, key(KeyCode::Down));
        panel.on_key(&mut ctx, key(KeyCode::Down));
        let step = panel.on_key(&mut ctx, key(KeyCode::Enter));
        assert!(!step.close);
        assert_eq!(step.print[0].text, "Bahasa diganti ke Indonesia.");
        assert_eq!(config::load(&t.0).0.language, LanguageSetting::Id);
        let text = text_of(&panel.view(&ctx, &s).body);
        assert!(
            text.contains("Bahasa") && text.contains("Indonesia"),
            "{text}"
        );
        assert!(panel.on_key(&mut ctx, key(KeyCode::Esc)).close);
    }

    #[test]
    fn the_update_check_turns_off_and_on_with_enter() {
        let t = TempDir::new();
        let mut ctx = Ctx::new(Some(t.0.clone()), Some("en_US".into()), None);
        let mut panel = SettingsPanel::new(&ctx);
        let s = Styles::new(false);
        let row = |panel: &SettingsPanel, ctx: &Ctx| {
            let text = text_of(&panel.view(ctx, &s).body);
            let row = text.lines().find(|l| l.contains("Check for updates"));
            row.unwrap().to_owned()
        };
        assert!(row(&panel, &ctx).ends_with(" On"));
        panel.on_key(&mut ctx, key(KeyCode::Down));
        let step = panel.on_key(&mut ctx, key(KeyCode::Enter));
        assert_eq!(
            step.print[0].text,
            "The shell won't ask GitHub for newer versions."
        );
        assert!(!config::load(&t.0).0.update_check());
        let off = row(&panel, &ctx);
        assert!(off.starts_with("› ") && off.ends_with(" Off"), "{off}");
        panel.on_key(&mut ctx, key(KeyCode::Enter));
        assert!(config::load(&t.0).0.update_check());
        assert_eq!(config::load(&t.0).0.language, LanguageSetting::Auto);
    }

    #[test]
    fn saving_one_setting_keeps_the_others_and_follows_the_file() {
        let t = TempDir::new();
        let mut ctx = Ctx::new(Some(t.0.clone()), Some("en_US".into()), None);
        // Another window has chosen Indonesian meanwhile.
        config::update(&t.0, |c| c.language = LanguageSetting::Id).unwrap();
        let (said, ok) = commands::settings(&mut ctx, &["update".into(), "off".into()]);
        assert!(ok);
        assert_eq!(
            said[0].text,
            "Shell tidak akan bertanya ke GitHub soal versi baru."
        );
        let saved = config::load(&t.0).0;
        assert_eq!(saved.language, LanguageSetting::Id);
        assert!(!saved.update_check());
    }

    #[test]
    fn esc_in_the_choices_goes_back_without_saving() {
        let t = TempDir::new();
        let mut ctx = Ctx::new(Some(t.0.clone()), Some("en_US".into()), None);
        let mut panel = SettingsPanel::new(&ctx);
        panel.on_key(&mut ctx, key(KeyCode::Enter));
        panel.on_key(&mut ctx, key(KeyCode::Down));
        let step = panel.on_key(&mut ctx, key(KeyCode::Esc));
        assert!(!step.close && step.print.is_empty());
        assert!(!xspace_core::paths::config_file(&t.0).exists());
    }
}
