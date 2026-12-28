// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! The dialogs that take the input box's place while they're open.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::{
    accounts_ui::AccountsPanel,
    commands::Open,
    context::Ctx,
    photo_ui::PhotoWizard,
    settings_ui::SettingsPanel,
    ui::{Step, Styles, View},
    upload_ui::UploadWizard,
};

pub enum Dialog {
    Accounts(AccountsPanel),
    Settings(SettingsPanel),
    Photo(Box<PhotoWizard>),
    Upload(Box<UploadWizard>),
}

impl Dialog {
    pub fn open(ctx: &Ctx, open: Open) -> Dialog {
        match open {
            Open::Accounts => Dialog::Accounts(AccountsPanel::new(ctx)),
            Open::Settings => Dialog::Settings(SettingsPanel::new(ctx)),
            Open::Photo(text) => Dialog::Photo(Box::new(PhotoWizard::new(ctx, &text))),
            Open::Upload(text) => Dialog::Upload(Box::new(UploadWizard::new(ctx, &text))),
        }
    }

    pub fn on_key(&mut self, ctx: &mut Ctx, key: KeyEvent) -> Step {
        // Ctrl+C leaves any dialog, as Esc does from its first screen. What a
        // dialog waits on is stopped first, as Esc stops it, so it's told. An
        // upload, a record operation or a photo writer must finish first.
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            if let Dialog::Photo(wizard) = self {
                return wizard.dismiss(ctx);
            }
            if let Dialog::Upload(wizard) = self
                && wizard.keeps_open()
            {
                return wizard.on_key(ctx, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
            }
            let mut step = if self.busy() {
                self.on_key(ctx, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
            } else {
                Step::stay()
            };
            step.close = true;
            return step;
        }
        match self {
            Dialog::Accounts(panel) => panel.on_key(ctx, key),
            Dialog::Settings(panel) => panel.on_key(ctx, key),
            Dialog::Photo(wizard) => wizard.on_key(ctx, key),
            Dialog::Upload(wizard) => wizard.on_key(ctx, key),
        }
    }

    /// Returning from a reader must not leave a destructive action selected.
    pub fn reset_confirmation(&mut self) {
        match self {
            Dialog::Upload(wizard) => wizard.reset_confirmation(),
            Dialog::Photo(wizard) => wizard.reset_confirmation(),
            _ => {}
        }
    }

    /// Waiting on something other than a key, such as the network: the shell
    /// draws it again every so often, and ticks it.
    pub fn busy(&self) -> bool {
        match self {
            Dialog::Accounts(panel) => panel.busy(),
            Dialog::Photo(wizard) => wizard.busy(),
            Dialog::Upload(wizard) => wizard.busy(),
            Dialog::Settings(_) => false,
        }
    }

    pub fn tick(&mut self, ctx: &Ctx) -> Step {
        match self {
            Dialog::Accounts(panel) => panel.tick(ctx),
            Dialog::Photo(wizard) => wizard.tick(ctx),
            Dialog::Upload(wizard) => wizard.tick(ctx),
            Dialog::Settings(_) => Step::stay(),
        }
    }

    pub fn on_paste(&mut self, ctx: &Ctx, text: &str) -> Step {
        match self {
            Dialog::Accounts(panel) => panel.on_paste(text),
            Dialog::Settings(_) => Step::stay(),
            Dialog::Photo(wizard) => wizard.on_paste(ctx, text),
            Dialog::Upload(wizard) => wizard.on_paste(ctx, text),
        }
    }

    pub fn view(&self, ctx: &Ctx, s: &Styles, cols: u16) -> View {
        match self {
            Dialog::Accounts(panel) => panel.view(ctx, s, cols),
            Dialog::Settings(panel) => panel.view(ctx, s),
            Dialog::Photo(wizard) => wizard.view(ctx, s, cols),
            Dialog::Upload(wizard) => wizard.view(ctx, s, cols),
        }
    }
}
