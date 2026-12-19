// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! `/accounts` in the shell: each agency with its account, a form to fill one
//! in, and removing one after asking.

use ratatui::{crossterm::event::KeyEvent, text::Line};
use xspace_upload::agency::{AGENCIES, Agency};

use crate::{
    accounts,
    context::Ctx,
    output::{Tone, out},
    ui::{self, Field, Form, FormKey, Item, Menu, Pick, Step, Styles, View},
};

/// The form's fields, in order.
const USERNAME: usize = 0;
const PASSWORD: usize = 1;
const SERVER: usize = 2;

/// The menu for an agency that has an account, in order.
const CHANGE: usize = 0;
const REMOVE: usize = 2;

enum Screen {
    List,
    Actions(usize, Menu),
    Edit(usize, Form),
    Remove(usize, Menu),
}

pub struct AccountsPanel {
    screen: Screen,
    list: Menu,
    notice: Option<String>,
}

impl AccountsPanel {
    pub fn new(ctx: &Ctx) -> AccountsPanel {
        AccountsPanel {
            screen: Screen::List,
            list: list_menu(ctx),
            notice: None,
        }
    }

    fn back_to_list(&mut self, ctx: &Ctx, chosen: usize) {
        self.list = list_menu(ctx);
        self.list.selected = chosen;
        self.screen = Screen::List;
        self.notice = None;
    }

    pub fn on_key(&mut self, ctx: &mut Ctx, key: KeyEvent) -> Step {
        match &mut self.screen {
            Screen::List => match self.list.on_key(key) {
                Pick::Chose(i) => {
                    self.screen = if accounts::account(ctx, &AGENCIES[i]).is_some() {
                        Screen::Actions(i, actions_menu(ctx))
                    } else {
                        Screen::Edit(i, edit_form(ctx, &AGENCIES[i]))
                    };
                    Step::stay()
                }
                Pick::Back => Step::close(),
                Pick::None => Step::stay(),
            },
            Screen::Actions(i, menu) => {
                let i = *i;
                match menu.on_key(key) {
                    Pick::Chose(CHANGE) => {
                        self.screen = Screen::Edit(i, edit_form(ctx, &AGENCIES[i]));
                        Step::stay()
                    }
                    Pick::Chose(REMOVE) => {
                        self.screen = Screen::Remove(i, remove_menu(ctx));
                        Step::stay()
                    }
                    Pick::Chose(_) | Pick::Back => {
                        self.back_to_list(ctx, i);
                        Step::stay()
                    }
                    Pick::None => Step::stay(),
                }
            }
            Screen::Edit(i, form) => {
                let i = *i;
                match form.on_key(key) {
                    FormKey::None => Step::stay(),
                    FormKey::Cancel => {
                        self.back_to_list(ctx, i);
                        Step::stay()
                    }
                    FormKey::Submit => {
                        let agency = &AGENCIES[i];
                        let (username, password, server) = (
                            form.value(USERNAME).to_string(),
                            form.value(PASSWORD).to_string(),
                            form.value(SERVER).to_string(),
                        );
                        match accounts::save(ctx, agency, &username, &password, &server, true) {
                            Ok(saved) => {
                                self.back_to_list(ctx, i);
                                Step::print(accounts::saved_text(ctx, agency, &saved))
                            }
                            Err(error) => {
                                self.notice = Some(accounts::error_text(ctx, &error));
                                Step::stay()
                            }
                        }
                    }
                }
            }
            Screen::Remove(i, menu) => {
                let i = *i;
                match menu.on_key(key) {
                    Pick::Chose(0) => {
                        let agency = &AGENCIES[i];
                        let said = match accounts::remove(ctx, agency) {
                            Ok(_) => out(
                                Tone::Ok,
                                ctx.msgs.fmt("accounts.removed", &[("agency", agency.name)]),
                            ),
                            Err(error) => out(Tone::Fail, accounts::error_text(ctx, &error)),
                        };
                        self.back_to_list(ctx, i);
                        Step::print(vec![said])
                    }
                    Pick::Chose(_) | Pick::Back => {
                        self.screen = Screen::Actions(i, actions_menu(ctx));
                        Step::stay()
                    }
                    Pick::None => Step::stay(),
                }
            }
        }
    }

    pub fn on_paste(&mut self, text: &str) -> Step {
        if let Screen::Edit(_, form) = &mut self.screen {
            form.paste(text);
        }
        Step::stay()
    }

    pub fn view(&self, ctx: &Ctx, s: &Styles, cols: u16) -> View {
        let m = &ctx.msgs;
        let inner = ui::inner_width(cols);
        let mut cursor = None;
        let (title, mut body, keys) = match &self.screen {
            Screen::List => (
                m.get("accounts.ui.title").to_string(),
                self.list.lines(s),
                m.get("accounts.ui.keys.list"),
            ),
            Screen::Actions(i, menu) => (
                AGENCIES[*i].name.to_string(),
                menu.lines(s),
                m.get("accounts.ui.keys.menu"),
            ),
            Screen::Edit(i, form) => {
                let agency = &AGENCIES[*i];
                let (mut lines, at) = form.lines(s, inner, m.get("accounts.ui.save"));
                cursor = at;
                let hint = m.get(&format!("accounts.hint.{}", agency.id)).to_string();
                lines.push(Line::raw(""));
                lines.push(Line::styled(hint, s.dim));
                (
                    m.fmt("accounts.ui.edit_title", &[("agency", agency.name)]),
                    lines,
                    m.get("accounts.ui.keys.form"),
                )
            }
            Screen::Remove(i, menu) => (
                m.fmt("accounts.ui.remove_title", &[("agency", AGENCIES[*i].name)]),
                menu.lines(s),
                m.get("accounts.ui.keys.confirm"),
            ),
        };
        if let Some(notice) = &self.notice {
            body.push(Line::styled(notice.clone(), s.fail));
        }
        View {
            title,
            body,
            keys: keys.to_string(),
            cursor,
        }
    }
}

fn list_menu(ctx: &Ctx) -> Menu {
    let m = &ctx.msgs;
    let items = AGENCIES
        .iter()
        .map(|agency| {
            let mut detail = match accounts::account(ctx, agency) {
                Some(account) => {
                    let (_, state) = accounts::state_text(ctx, agency, account);
                    format!("{}  ·  {state}", account.username)
                }
                None => m.get("accounts.ui.empty").to_string(),
            };
            if !agency.tested {
                detail.push_str(&format!("  ·  {}", m.get("upload.ui.untested")));
            }
            Item::new(agency.name).detail(detail)
        })
        .collect();
    Menu::new(items, false)
}

fn actions_menu(ctx: &Ctx) -> Menu {
    let m = &ctx.msgs;
    Menu::new(
        vec![
            Item::new(m.get("accounts.ui.change")),
            Item::new(m.get("accounts.ui.test"))
                .detail(m.get("upload.ui.send_later"))
                .disabled(),
            Item::new(m.get("accounts.ui.remove")),
            Item::new(m.get("upload.ui.back")),
        ],
        true,
    )
}

fn remove_menu(ctx: &Ctx) -> Menu {
    let m = &ctx.msgs;
    let mut menu = Menu::new(
        vec![
            Item::new(m.get("accounts.ui.remove_yes")),
            Item::new(m.get("accounts.ui.remove_no")),
        ],
        true,
    );
    // Enter alone shouldn't remove anything.
    menu.selected = 1;
    menu
}

fn edit_form(ctx: &Ctx, agency: &Agency) -> Form {
    let m = &ctx.msgs;
    let account = accounts::account(ctx, agency);
    let password = Field::new(m.get("accounts.ui.password"), "").masked();
    let password = if account.is_some() {
        password.placeholder(m.get("accounts.ui.keep_password"))
    } else {
        password
    };
    Form::new(vec![
        Field::new(
            m.get("accounts.ui.username"),
            account.map_or("", |a| a.username.as_str()),
        ),
        password,
        Field::new(
            m.get("accounts.ui.server"),
            &accounts::server_text(agency, account),
        ),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::tests::{TempDir, key, text_of};
    use ratatui::crossterm::event::KeyCode;
    use xspace_core::credentials::MemoryStore;

    fn ctx(t: &TempDir) -> Ctx {
        let mut ctx = Ctx::new(Some(t.0.clone()), Some("en_US".into()), None);
        ctx.store = Box::new(MemoryStore::default());
        ctx
    }

    fn shown(panel: &AccountsPanel, ctx: &Ctx) -> String {
        let view = panel.view(ctx, &Styles::new(false), 80);
        format!("{}\n{}\n{}", view.title, text_of(&view.body), view.keys)
    }

    fn type_text(panel: &mut AccountsPanel, ctx: &mut Ctx, text: &str) {
        for c in text.chars() {
            panel.on_key(ctx, key(KeyCode::Char(c)));
        }
    }

    #[test]
    fn adding_an_account_through_the_form() {
        let t = TempDir::new();
        let mut c = ctx(&t);
        let mut panel = AccountsPanel::new(&c);
        let list = shown(&panel, &c);
        assert!(list.starts_with("Agency accounts"), "{list}");
        assert!(
            list.contains("Adobe Stock") && list.contains("not set  ·  not tried yet"),
            "{list}"
        );
        // Vecteezy is the fourth agency.
        for _ in 0..3 {
            panel.on_key(&mut c, key(KeyCode::Down));
        }
        panel.on_key(&mut c, key(KeyCode::Enter));
        let form = shown(&panel, &c);
        assert!(form.starts_with("Vecteezy account"), "{form}");
        assert!(form.contains("content-ftp.eezy.com:22"), "{form}");
        assert!(form.contains("SFTP panel"), "the agency's hint: {form}");
        type_text(&mut panel, &mut c, "someone");
        panel.on_key(&mut c, key(KeyCode::Enter));
        type_text(&mut panel, &mut c, "hunter2");
        let masked = shown(&panel, &c);
        assert!(
            masked.contains("•••••••") && !masked.contains("hunter2"),
            "{masked}"
        );
        panel.on_key(&mut c, key(KeyCode::Enter));
        panel.on_key(&mut c, key(KeyCode::Enter));
        let step = panel.on_key(&mut c, key(KeyCode::Enter));
        assert_eq!(step.print[0].text, "Vecteezy account saved.");
        assert_eq!(c.store.get("vecteezy:someone"), Ok(Some("hunter2".into())));
        let list = shown(&panel, &c);
        assert!(list.contains("someone  ·  saved"), "{list}");
    }

    #[test]
    fn a_form_missing_its_password_says_so() {
        let t = TempDir::new();
        let mut c = ctx(&t);
        let mut panel = AccountsPanel::new(&c);
        panel.on_key(&mut c, key(KeyCode::Down));
        panel.on_key(&mut c, key(KeyCode::Enter));
        type_text(&mut panel, &mut c, "12345");
        // Through the password and the server to "Save", then save.
        for _ in 0..4 {
            panel.on_key(&mut c, key(KeyCode::Enter));
        }
        assert!(shown(&panel, &c).contains("Fill in the password."));
        assert!(c.config.accounts.is_empty());
    }

    #[test]
    fn removing_asks_first_and_enter_alone_keeps_the_account() {
        let t = TempDir::new();
        let mut c = ctx(&t);
        accounts::save(&mut c, &AGENCIES[2], "me", "pw", "", false).unwrap();
        let mut panel = AccountsPanel::new(&c);
        panel.on_key(&mut c, key(KeyCode::Char('x')));
        panel.on_key(&mut c, key(KeyCode::Down));
        panel.on_key(&mut c, key(KeyCode::Down));
        panel.on_key(&mut c, key(KeyCode::Enter));
        let actions = shown(&panel, &c);
        assert!(actions.starts_with("Shutterstock"), "{actions}");
        assert!(
            actions.contains("2. Try logging in") && actions.contains("not in this version yet"),
            "{actions}"
        );
        panel.on_key(&mut c, key(KeyCode::Char('3')));
        assert!(shown(&panel, &c).starts_with("Remove the Shutterstock account?"));
        panel.on_key(&mut c, key(KeyCode::Enter));
        assert!(
            c.config.accounts.contains_key("shutterstock"),
            "Enter chose Cancel"
        );
        panel.on_key(&mut c, key(KeyCode::Char('3')));
        let step = panel.on_key(&mut c, key(KeyCode::Char('1')));
        assert_eq!(step.print[0].text, "Shutterstock account removed.");
        assert!(c.config.accounts.is_empty());
        assert_eq!(c.store.get("shutterstock:me"), Ok(None));
    }
}
