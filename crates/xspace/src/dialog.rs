// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! The dialogs that take the input box's place while they're open.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::{
    accounts_ui::AccountsPanel,
    commands::Open,
    context::Ctx,
    settings_ui::SettingsPanel,
    ui::{Step, Styles, View},
    upload_ui::UploadWizard,
};

pub enum Dialog {
    Accounts(AccountsPanel),
    Settings(SettingsPanel),
    Upload(Box<UploadWizard>),
}

impl Dialog {
    pub fn open(ctx: &Ctx, open: Open) -> Dialog {
        match open {
            Open::Accounts => Dialog::Accounts(AccountsPanel::new(ctx)),
            Open::Settings => Dialog::Settings(SettingsPanel::new(ctx)),
            Open::Upload(text) => Dialog::Upload(Box::new(UploadWizard::new(ctx, &text))),
        }
    }

    pub fn on_key(&mut self, ctx: &mut Ctx, key: KeyEvent) -> Step {
        // Ctrl+C leaves any dialog, as Esc does from its first screen.
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            return Step::close();
        }
        match self {
            Dialog::Accounts(panel) => panel.on_key(ctx, key),
            Dialog::Settings(panel) => panel.on_key(ctx, key),
            Dialog::Upload(wizard) => wizard.on_key(ctx, key),
        }
    }

    pub fn on_paste(&mut self, ctx: &Ctx, text: &str) -> Step {
        match self {
            Dialog::Accounts(panel) => panel.on_paste(text),
            Dialog::Settings(_) => Step::stay(),
            Dialog::Upload(wizard) => wizard.on_paste(ctx, text),
        }
    }

    pub fn view(&self, ctx: &Ctx, s: &Styles, cols: u16) -> View {
        match self {
            Dialog::Accounts(panel) => panel.view(ctx, s, cols),
            Dialog::Settings(panel) => panel.view(ctx, s),
            Dialog::Upload(wizard) => wizard.view(ctx, s, cols),
        }
    }
}
