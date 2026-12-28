// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! `/accounts` in the shell: each agency with its account, a form to fill one
//! in, trying one by logging in, and removing one after asking.

use ratatui::{
    crossterm::event::{KeyCode, KeyEvent},
    text::Line,
};
use xspace_upload::agency::{AGENCIES, Agency};

use crate::{
    accounts::{self, Test},
    context::{Ctx, PasswordState},
    output::{Tone, out},
    ui::{self, Field, Form, FormKey, Item, Menu, Pick, Step, Styles, View},
};

/// The form's fields, in order.
const USERNAME: usize = 0;
const PASSWORD: usize = 1;
const SERVER: usize = 2;

/// The menu for an agency that has an account, in order.
const CHANGE: usize = 0;
const TEST: usize = 1;
const REMOVE: usize = 2;

enum Screen {
    List,
    Actions(usize, Menu),
    Edit(usize, Form),
    Remove(usize, Menu),
    Testing(usize, Test),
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

    /// Back to an agency's menu, on the line chosen last.
    fn back_to_actions(&mut self, ctx: &Ctx, i: usize, chosen: usize) {
        let mut menu = actions_menu(ctx, &AGENCIES[i]);
        menu.selected = chosen;
        self.screen = Screen::Actions(i, menu);
    }

    /// Waiting on the network, so the shell should draw again soon.
    pub fn busy(&self) -> bool {
        matches!(self.screen, Screen::Testing(..))
    }

    /// Picks up the outcome of a login test once it's there.
    pub fn tick(&mut self, ctx: &Ctx) -> Step {
        let Screen::Testing(i, test) = &self.screen else {
            return Step::stay();
        };
        let i = *i;
        match test.finished(ctx) {
            Some((said, _)) => {
                self.back_to_actions(ctx, i, TEST);
                Step::print(said)
            }
            None => Step::stay(),
        }
    }

    pub fn on_key(&mut self, ctx: &mut Ctx, key: KeyEvent) -> Step {
        match &mut self.screen {
            Screen::List => match self.list.on_key(key) {
                Pick::Chose(i) => {
                    self.screen = if accounts::account(ctx, &AGENCIES[i]).is_some() {
                        Screen::Actions(i, actions_menu(ctx, &AGENCIES[i]))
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
                    Pick::Chose(TEST) => match accounts::start_test(ctx, &AGENCIES[i]) {
                        Ok(test) => {
                            self.screen = Screen::Testing(i, test);
                            Step::stay()
                        }
                        Err((said, _)) => Step::print(said),
                    },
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
                        self.back_to_actions(ctx, i, REMOVE);
                        Step::stay()
                    }
                    Pick::None => Step::stay(),
                }
            }
            Screen::Testing(i, test) if key.code == KeyCode::Esc => {
                let (i, said) = (*i, test.stopped(ctx));
                // Leaving the screen drops the test, which stops it.
                self.back_to_actions(ctx, i, TEST);
                Step::print(said)
            }
            Screen::Testing(..) => Step::stay(),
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
                &*ui::numbered_keys(m, m.get("accounts.ui.keys.list"), self.list.items.len()),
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
            Screen::Testing(i, test) => {
                let waited = test.elapsed().as_secs().to_string();
                let line = m.fmt(
                    "accounts.test.waiting",
                    &[("server", &test.server()), ("seconds", &waited)],
                );
                (
                    AGENCIES[*i].name.to_string(),
                    vec![Line::raw(line)],
                    m.get("accounts.ui.keys.testing"),
                )
            }
        };
        if let Some(notice) = &self.notice {
            body.push(Line::styled(notice.clone(), s.fail));
        }
        View {
            title,
            body,
            keys: keys.to_string(),
            cursor,
            focus: None,
            pinned: 0,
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
    Menu::new(items, true)
}

fn actions_menu(ctx: &Ctx, agency: &Agency) -> Menu {
    let m = &ctx.msgs;
    // Logging in needs the password.
    let test = Item::new(m.get("accounts.ui.test"));
    let state = accounts::account(ctx, agency)
        .map(|account| ctx.password_state(agency.id, &account.username));
    let test = match state {
        Some(PasswordState::Saved | PasswordState::ThisSession) => test,
        Some(state) => test.detail(accounts::describe(ctx, &state).1).disabled(),
        None => test.disabled(),
    };
    Menu::new(
        vec![
            Item::new(m.get("accounts.ui.change")),
            test,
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
    use std::{
        io::{self, Read},
        net::{TcpListener, TcpStream},
        time::Duration,
    };

    use ratatui::crossterm::event::KeyModifiers;

    use super::*;
    use crate::{
        dialog::Dialog,
        ui::tests::{TempDir, key, text_of},
    };
    use xspace_core::{
        config::{self, Account},
        credentials::{MemoryStore, Store},
        paths,
    };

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

    /// Knows which passwords it keeps, but must never open one.
    struct Sealed;

    impl Store for Sealed {
        fn get(&self, _: &str) -> Result<Option<String>, String> {
            panic!("a password was opened")
        }
        fn set(&self, _: &str, _: &str) -> Result<(), String> {
            unreachable!()
        }
        fn delete(&self, _: &str) -> Result<(), String> {
            unreachable!()
        }
        fn has(&self, key: &str) -> Result<bool, String> {
            Ok(key == "vecteezy:someone")
        }
    }

    #[test]
    fn listing_accounts_and_their_actions_opens_no_password() {
        let t = TempDir::new();
        let mut c = ctx(&t);
        c.store = Box::new(Sealed);
        for (agency, username) in [("vecteezy", "someone"), ("dreamstime", "other")] {
            let account = Account {
                username: username.into(),
                host: None,
                port: None,
            };
            c.config.accounts.insert(agency.into(), account);
        }
        let mut panel = AccountsPanel::new(&c);
        let list = shown(&panel, &c);
        assert!(list.contains("someone  ·  saved"), "{list}");
        // Vecteezy is the fourth agency.
        for _ in 0..3 {
            panel.on_key(&mut c, key(KeyCode::Down));
        }
        panel.on_key(&mut c, key(KeyCode::Enter));
        let actions = shown(&panel, &c);
        assert!(actions.contains("Try logging in"), "{actions}");
        assert!(!actions.contains("no password"), "{actions}");
        // An empty password field keeps the saved password, still unopened.
        let vecteezy = &AGENCIES[3];
        config::save(&t.0, &c.config).unwrap();
        let saved = accounts::save(&mut c, vecteezy, "someone", "", "", false);
        assert!(matches!(saved, Ok(accounts::Saved::Stored)), "{saved:?}");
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
        assert!(actions.contains("2. Try logging in"), "{actions}");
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

    /// A Vecteezy account on this machine's `port`, open on its menu.
    fn vecteezy_on(t: &TempDir, port: u16) -> (Ctx, AccountsPanel) {
        let mut c = ctx(t);
        let server = format!("127.0.0.1:{port}");
        accounts::save(&mut c, &AGENCIES[3], "someone", "pw", &server, false).unwrap();
        let mut panel = AccountsPanel::new(&c);
        for _ in 0..3 {
            panel.on_key(&mut c, key(KeyCode::Down));
        }
        panel.on_key(&mut c, key(KeyCode::Enter));
        (c, panel)
    }

    /// Ticks the panel until it says something, for up to ten seconds.
    fn said(panel: &mut AccountsPanel, ctx: &Ctx) -> Step {
        for _ in 0..1000 {
            let step = panel.tick(ctx);
            if !step.print.is_empty() {
                return step;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the login test never ended");
    }

    fn logged(t: &TempDir) -> String {
        let mut text = String::new();
        for entry in std::fs::read_dir(paths::logs_dir(&t.0)).unwrap() {
            text.push_str(&std::fs::read_to_string(entry.unwrap().path()).unwrap());
        }
        text
    }

    #[test]
    fn trying_an_account_shows_the_wait_then_what_came_of_it() {
        let t = TempDir::new();
        // A port nothing listens on once the listener is gone.
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let (mut c, mut panel) = vecteezy_on(&t, port);
        panel.on_key(&mut c, key(KeyCode::Char('2')));
        assert!(panel.busy());
        let waiting = shown(&panel, &c);
        assert!(waiting.starts_with("Vecteezy\n"), "{waiting}");
        assert!(
            waiting.contains(&format!("Logging in to 127.0.0.1:{port}…")),
            "{waiting}"
        );
        assert!(waiting.ends_with("\nEsc stop"), "{waiting}");
        let step = said(&mut panel, &c);
        assert_eq!(
            step.print[0].text,
            "Couldn't log in to Vecteezy: the server couldn't be reached."
        );
        assert!(!panel.busy() && !step.close);
        assert!(shown(&panel, &c).contains("› 2. Try logging in"));
        let log = logged(&t);
        assert!(
            log.contains(r#""agency":"vecteezy""#) && log.contains(r#""reason":"connect""#),
            "{log}"
        );
        assert!(
            !log.contains("someone") && !log.contains("127.0.0.1"),
            "{log}"
        );
    }

    /// The connection a login test opened, within ten seconds.
    fn accepted(listener: &TcpListener) -> TcpStream {
        listener.set_nonblocking(true).unwrap();
        for _ in 0..1000 {
            match listener.accept() {
                Ok((tcp, _)) => {
                    tcp.set_nonblocking(false).unwrap();
                    return tcp;
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(e) => panic!("{e}"),
            }
        }
        panic!("the login test never connected");
    }

    #[test]
    fn esc_stops_a_login_test_and_closes_its_connection() {
        let t = TempDir::new();
        // A server that takes the connection and never answers.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (mut c, mut panel) = vecteezy_on(&t, port);
        panel.on_key(&mut c, key(KeyCode::Char('2')));
        let mut tcp = accepted(&listener);
        assert!(panel.tick(&c).print.is_empty() && panel.busy());
        let step = panel.on_key(&mut c, key(KeyCode::Esc));
        assert_eq!(step.print[0].text, "Stopped trying the Vecteezy account.");
        assert!(!panel.busy() && !step.close);
        assert!(shown(&panel, &c).contains("› 2. Try logging in"));
        assert!(logged(&t).contains(r#""reason":"stopped""#));
        // What the client sent before it stopped, then the end.
        tcp.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut buf = [0u8; 4096];
        let closed = loop {
            match tcp.read(&mut buf) {
                Ok(0) => break true,
                Ok(_) => {}
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    break false;
                }
                Err(_) => break true,
            }
        };
        assert!(closed, "the connection stayed open");
    }

    #[test]
    fn ctrl_c_stops_a_login_test_as_esc_does_then_closes() {
        let t = TempDir::new();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (mut c, mut panel) = vecteezy_on(&t, port);
        panel.on_key(&mut c, key(KeyCode::Char('2')));
        let mut dialog = Dialog::Accounts(panel);
        assert!(dialog.busy());
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        let step = dialog.on_key(&mut c, ctrl_c);
        assert!(step.close);
        assert_eq!(step.print[0].text, "Stopped trying the Vecteezy account.");
        assert!(logged(&t).contains(r#""reason":"stopped""#));
    }

    #[test]
    fn trying_an_account_needs_its_password() {
        let t = TempDir::new();
        let mut c = ctx(&t);
        c.config.accounts.insert(
            "shutterstock".into(),
            Account {
                username: "me".into(),
                ..Account::default()
            },
        );
        let mut panel = AccountsPanel::new(&c);
        panel.on_key(&mut c, key(KeyCode::Down));
        panel.on_key(&mut c, key(KeyCode::Down));
        panel.on_key(&mut c, key(KeyCode::Enter));
        let actions = shown(&panel, &c);
        assert!(
            actions.contains("2. Try logging in") && actions.contains("no password"),
            "{actions}"
        );
        panel.on_key(&mut c, key(KeyCode::Char('2')));
        assert!(!panel.busy());
    }
}
