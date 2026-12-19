// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Agency accounts: the username and server in the settings file, the password
//! in the system's credential store. Shared by `/accounts` and `xspace accounts`.

use std::io::{self, IsTerminal, Read, Write};

use ratatui::crossterm::{
    event::{self, Event, KeyCode, KeyEventKind, KeyModifiers},
    terminal,
};
use xspace_core::{
    config::{self, Account},
    credentials::{self, Store},
};
use xspace_upload::agency::{self, AGENCIES, Agency};

use crate::{
    context::{Ctx, PasswordState},
    output::{Output, Tone, out},
    ui,
};

/// Why an account wasn't saved or removed.
#[derive(Debug, PartialEq)]
pub enum SaveError {
    NoUsername,
    NoPassword,
    BadServer,
    NoFolder,
    /// The settings file can't be read; writing it would lose what's in it.
    Unreadable(String),
    Settings(String),
    /// The store refused the password, and keeping it for the session wasn't allowed.
    Store(String),
    /// The store couldn't remove the password, so the account was kept.
    Remove(String),
}

impl From<config::UpdateError> for SaveError {
    fn from(error: config::UpdateError) -> SaveError {
        match error {
            config::UpdateError::Unreadable(reason) => SaveError::Unreadable(reason),
            config::UpdateError::Write(e) => SaveError::Settings(e.to_string()),
        }
    }
}

/// Where the password went.
#[derive(Debug, PartialEq)]
pub enum Saved {
    Stored,
    /// Kept in memory for this session, because the store said this.
    ThisSession(String),
}

/// The account's server as `host:port`.
pub fn server_text(agency: &Agency, account: Option<&Account>) -> String {
    let host = account
        .and_then(|a| a.host.as_deref())
        .unwrap_or(agency.host);
    let port = account.and_then(|a| a.port).unwrap_or(agency.port);
    format!("{host}:{port}")
}

/// "host" or "host:port" as typed, or None for nonsense. Empty means the agency's own.
fn parse_server(agency: &Agency, text: &str) -> Option<(Option<String>, Option<u16>)> {
    let text = text.trim();
    if text.is_empty() {
        return Some((None, None));
    }
    let (host, port) = match text.rsplit_once(':') {
        Some((host, port)) => (host, port.parse::<u16>().ok().filter(|p| *p > 0)?),
        None => (text, agency.port),
    };
    if host.is_empty() || host.chars().any(|c| c.is_whitespace() || c == '/') {
        return None;
    }
    let host = (host != agency.host).then(|| host.to_string());
    let port = (port != agency.port).then_some(port);
    Some((host, port))
}

/// Saves an agency's account. The password goes first, so a store that
/// refuses it leaves the settings as they were. `password` may be empty when
/// the username stays the same and a password is already kept, which keeps
/// it. `this_session` lets a refused password be kept in memory instead.
pub fn save(
    ctx: &mut Ctx,
    agency: &Agency,
    username: &str,
    password: &str,
    server: &str,
    this_session: bool,
) -> Result<Saved, SaveError> {
    let username = username.trim();
    if username.is_empty() {
        return Err(SaveError::NoUsername);
    }
    let (host, port) = parse_server(agency, server).ok_or(SaveError::BadServer)?;
    let Some(dir) = ctx.dir.clone() else {
        return Err(SaveError::NoFolder);
    };
    // What's on disk now, which another window may have changed.
    let (current, status) = config::load(&dir);
    if let config::LoadStatus::Unreadable(reason) = status {
        return Err(SaveError::Unreadable(reason));
    }
    let old = current.accounts.get(agency.id).cloned();
    let same_user = old.as_ref().is_some_and(|a| a.username == username);
    let key = credentials::account_key(agency.id, username);
    let kept = matches!(
        ctx.password_state(agency.id, username),
        PasswordState::Saved | PasswordState::ThisSession
    );
    if password.is_empty() && !(same_user && kept) {
        return Err(SaveError::NoPassword);
    }

    let mut saved = Saved::Stored;
    if !password.is_empty() {
        if let Err(error) = ctx.store.set(&key, password) {
            if !this_session {
                return Err(SaveError::Store(error));
            }
            let _ = ctx.session.set(&key, password);
            saved = Saved::ThisSession(error);
        } else {
            let _ = ctx.session.delete(&key);
        }
    }

    let account = Account {
        username: username.to_string(),
        host,
        port,
    };
    let written = config::update(&dir, |c| {
        c.accounts.insert(agency.id.to_string(), account);
    });
    let written = match written {
        Ok(written) => written,
        Err(error) => {
            // A password stored for a new username would be left with no account.
            if !password.is_empty() && !same_user {
                let _ = ctx.store.delete(&key);
                let _ = ctx.session.delete(&key);
            }
            return Err(error.into());
        }
    };
    ctx.config = written;
    ctx.config_status = config::LoadStatus::Loaded;

    // A new username replaces the old one; its password goes with it. Some
    // stores, such as Windows', ignore case in names, so a name that only
    // changed case is the same entry and stays.
    if let Some(old) = old {
        let old_key = credentials::account_key(agency.id, &old.username);
        if old_key.to_lowercase() != key.to_lowercase() {
            let _ = ctx.store.delete(&old_key);
            let _ = ctx.session.delete(&old_key);
        }
    }
    Ok(saved)
}

/// Removes an agency's account and its password. False when there wasn't one.
/// The password goes first: if the store can't remove it, the account stays,
/// so removing it can be tried again rather than leaving a password behind.
pub fn remove(ctx: &mut Ctx, agency: &Agency) -> Result<bool, SaveError> {
    let Some(dir) = ctx.dir.clone() else {
        return Err(SaveError::NoFolder);
    };
    let (current, status) = config::load(&dir);
    if let config::LoadStatus::Unreadable(reason) = status {
        return Err(SaveError::Unreadable(reason));
    }
    let Some(old) = current.accounts.get(agency.id) else {
        return Ok(false);
    };
    let key = credentials::account_key(agency.id, &old.username);
    ctx.store.delete(&key).map_err(SaveError::Remove)?;
    let _ = ctx.session.delete(&key);
    ctx.config = config::update(&dir, |c| {
        c.accounts.remove(agency.id);
    })?;
    ctx.config_status = config::LoadStatus::Loaded;
    Ok(true)
}

/// The account set for an agency, if its username is filled in.
pub fn account<'a>(ctx: &'a Ctx, agency: &Agency) -> Option<&'a Account> {
    ctx.config
        .accounts
        .get(agency.id)
        .filter(|a| !a.username.trim().is_empty())
}

/// How an account's password stands, in words.
pub fn state_text(ctx: &Ctx, agency: &Agency, account: &Account) -> (Tone, String) {
    describe(ctx, &ctx.password_state(agency.id, &account.username))
}

pub fn describe(ctx: &Ctx, state: &PasswordState) -> (Tone, String) {
    let m = &ctx.msgs;
    match state {
        PasswordState::Saved => (Tone::Ok, m.get("accounts.state.saved").into()),
        PasswordState::ThisSession => (Tone::Warn, m.get("accounts.state.session").into()),
        PasswordState::Missing => (Tone::Warn, m.get("accounts.state.missing").into()),
        PasswordState::Unreachable(_) => (
            Tone::Warn,
            m.fmt(
                "accounts.state.unreachable",
                &[("store", credentials::store_name())],
            ),
        ),
    }
}

pub fn error_text(ctx: &Ctx, error: &SaveError) -> String {
    let m = &ctx.msgs;
    match error {
        SaveError::NoUsername => m.get("accounts.error.username").into(),
        SaveError::NoPassword => m.get("accounts.error.password").into(),
        SaveError::BadServer => m.get("accounts.error.server").into(),
        SaveError::NoFolder => m.get("settings.no_folder").into(),
        SaveError::Unreadable(e) => m.fmt("accounts.error.unreadable", &[("error", e)]),
        SaveError::Settings(e) => m.fmt("accounts.error.save", &[("error", e)]),
        SaveError::Remove(e) => m.fmt(
            "accounts.error.remove",
            &[("store", credentials::store_name()), ("error", e)],
        ),
        SaveError::Store(e) => m.fmt(
            "accounts.error.store",
            &[("store", credentials::store_name()), ("error", e)],
        ),
    }
}

/// What saving said, for the scrollback.
pub fn saved_text(ctx: &Ctx, agency: &Agency, saved: &Saved) -> Output {
    let m = &ctx.msgs;
    match saved {
        Saved::Stored => vec![out(
            Tone::Ok,
            m.fmt("accounts.saved", &[("agency", agency.name)]),
        )],
        Saved::ThisSession(error) => vec![out(
            Tone::Warn,
            m.fmt(
                "accounts.saved_session",
                &[
                    ("agency", agency.name),
                    ("store", credentials::store_name()),
                    ("error", error),
                ],
            ),
        )],
    }
}

/// `xspace accounts`: every agency and its account.
pub fn list(ctx: &Ctx) -> Output {
    let m = &ctx.msgs;
    let mut o = vec![out(Tone::Title, m.get("accounts.ui.title"))];
    let mut any = false;
    for agency in AGENCIES {
        match account(ctx, agency) {
            Some(account) => {
                any = true;
                let (tone, state) = state_text(ctx, agency, account);
                o.push(out(
                    tone,
                    m.fmt(
                        "accounts.cli.line",
                        &[
                            ("agency", agency.name),
                            ("username", &account.username),
                            ("state", &state),
                        ],
                    ),
                ));
            }
            None => o.push(out(
                Tone::Dim,
                m.fmt("accounts.cli.unset", &[("agency", agency.name)]),
            )),
        }
    }
    if !any {
        o.push(out(Tone::Dim, m.get("accounts.cli.how")));
    }
    o
}

/// `xspace accounts add <agency>`. The username comes from `--username` or a
/// prompt, the password from stdin with `--password-stdin` or a prompt that
/// doesn't show it. Without a credential store the account isn't added: there'd
/// be nowhere to keep the password past this command.
pub fn add_command(
    ctx: &mut Ctx,
    id: &str,
    username: Option<String>,
    server: Option<String>,
    password_stdin: bool,
) -> (Output, u8) {
    let m = &ctx.msgs;
    let Some(agency) = agency::find(id) else {
        return (vec![unknown_agency(ctx, id)], 2);
    };
    let terminal = io::stdin().is_terminal();
    let username = match username {
        Some(u) => u,
        None if terminal => {
            match prompt_line(&m.fmt("accounts.cli.prompt_username", &[("agency", agency.name)])) {
                Ok(u) => u,
                Err(e) => return (vec![out(Tone::Fail, e.to_string())], 1),
            }
        }
        None => {
            return (
                vec![out(Tone::Fail, m.get("accounts.cli.need_username"))],
                2,
            );
        }
    };
    // Typed into a terminal, `--password-stdin` would echo the password; the
    // prompt that hides it does the same job there.
    let password = if password_stdin && !terminal {
        let mut text = String::new();
        if let Err(e) = io::stdin().read_to_string(&mut text) {
            return (vec![out(Tone::Fail, e.to_string())], 1);
        }
        text.trim_end_matches(['\n', '\r']).to_string()
    } else if terminal {
        let label = m.fmt("accounts.cli.prompt_password", &[("agency", agency.name)]);
        match prompt_hidden(&label) {
            Ok(Some(p)) => p,
            Ok(None) => return (vec![out(Tone::Warn, m.get("accounts.cli.cancelled"))], 1),
            Err(e) => return (vec![out(Tone::Fail, e.to_string())], 1),
        }
    } else {
        return (
            vec![out(Tone::Fail, m.get("accounts.cli.need_password"))],
            2,
        );
    };
    // An empty password here is more likely an unset variable than a choice.
    if password.is_empty() {
        return (vec![out(Tone::Fail, m.get("accounts.error.password"))], 2);
    }
    let server = server.unwrap_or_default();
    match save(ctx, agency, &username, &password, &server, false) {
        Ok(saved) => (saved_text(ctx, agency, &saved), 0),
        Err(SaveError::Store(error)) => {
            let text = ctx.msgs.fmt(
                "accounts.cli.no_store",
                &[("store", credentials::store_name()), ("error", &error)],
            );
            (vec![out(Tone::Fail, text)], 1)
        }
        Err(error) => (vec![out(Tone::Fail, error_text(ctx, &error))], 2),
    }
}

/// `xspace accounts remove <agency>`.
pub fn remove_command(ctx: &mut Ctx, id: &str) -> (Output, u8) {
    let Some(agency) = agency::find(id) else {
        return (vec![unknown_agency(ctx, id)], 2);
    };
    match remove(ctx, agency) {
        Ok(true) => (
            vec![out(
                Tone::Ok,
                ctx.msgs.fmt("accounts.removed", &[("agency", agency.name)]),
            )],
            0,
        ),
        Ok(false) => (
            vec![out(
                Tone::Warn,
                ctx.msgs
                    .fmt("accounts.cli.not_set", &[("agency", agency.name)]),
            )],
            1,
        ),
        Err(error) => (vec![out(Tone::Fail, error_text(ctx, &error))], 1),
    }
}

fn unknown_agency(ctx: &Ctx, id: &str) -> crate::output::OutLine {
    let list = AGENCIES.iter().map(|a| a.id).collect::<Vec<_>>().join(", ");
    out(
        Tone::Fail,
        ctx.msgs.fmt(
            "upload.unknown_agency",
            &[("name", id.trim()), ("list", &list)],
        ),
    )
}

fn prompt_line(label: &str) -> io::Result<String> {
    let mut stdout = io::stdout();
    stdout.write_all(label.as_bytes())?;
    stdout.flush()?;
    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    Ok(line.trim().to_string())
}

/// Turns raw mode off again, also when reading fails.
struct RawMode;

impl Drop for RawMode {
    fn drop(&mut self) {
        let _ = terminal::disable_raw_mode();
    }
}

/// Reads a line without showing it. None when Esc or Ctrl+C cancels.
fn prompt_hidden(label: &str) -> io::Result<Option<String>> {
    let mut stdout = io::stdout();
    stdout.write_all(label.as_bytes())?;
    stdout.flush()?;
    let text = {
        terminal::enable_raw_mode()?;
        let _raw = RawMode;
        let mut text = String::new();
        loop {
            let Event::Key(key) = event::read()? else {
                continue;
            };
            if key.kind != KeyEventKind::Press {
                continue;
            }
            if let Some(c) = ui::typed_char(&key) {
                text.push(c);
                continue;
            }
            match key.code {
                KeyCode::Enter => break Some(text),
                KeyCode::Esc => break None,
                KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => break None,
                KeyCode::Backspace => {
                    text.pop();
                }
                _ => {}
            }
        }
    };
    stdout.write_all(b"\n")?;
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::tests::TempDir;
    use xspace_core::credentials::{MemoryStore, NoStore, Store};

    fn ctx(t: &TempDir) -> Ctx {
        let mut ctx = Ctx::new(Some(t.0.clone()), Some("en_US".into()), None);
        ctx.store = Box::new(MemoryStore::default());
        ctx
    }

    fn agency(id: &str) -> &'static Agency {
        agency::find(id).unwrap()
    }

    #[test]
    fn saving_keeps_the_password_out_of_the_settings_file() {
        let t = TempDir::new();
        let mut c = ctx(&t);
        let vz = agency("vecteezy");
        assert_eq!(
            save(&mut c, vz, " someone ", "s3cret", "", false),
            Ok(Saved::Stored)
        );
        assert_eq!(
            c.password_state("vecteezy", "someone"),
            PasswordState::Saved
        );
        assert_eq!(c.store.get("vecteezy:someone"), Ok(Some("s3cret".into())));
        let file = std::fs::read_to_string(xspace_core::paths::config_file(&t.0)).unwrap();
        assert!(
            file.contains("[accounts.vecteezy]\nusername = \"someone\""),
            "{file}"
        );
        assert!(!file.contains("s3cret"), "{file}");
        assert!(
            !file
                .lines()
                .any(|l| l.starts_with("host") || l.starts_with("port")),
            "the default server isn't written: {file}"
        );
    }

    #[test]
    fn an_empty_password_keeps_the_saved_one_only_for_the_same_user() {
        let t = TempDir::new();
        let mut c = ctx(&t);
        let ss = agency("shutterstock");
        save(&mut c, ss, "one", "first", "", false).unwrap();
        assert_eq!(save(&mut c, ss, "one", "", "", false), Ok(Saved::Stored));
        assert_eq!(c.store.get("shutterstock:one"), Ok(Some("first".into())));
        assert_eq!(
            save(&mut c, ss, "two", "", "", false),
            Err(SaveError::NoPassword)
        );
        // A new username takes a new password, and the old one is forgotten.
        save(&mut c, ss, "two", "second", "", false).unwrap();
        assert_eq!(c.store.get("shutterstock:one"), Ok(None));
        assert_eq!(c.config.accounts["shutterstock"].username, "two");
    }

    #[test]
    fn servers_other_than_the_agencys_are_kept() {
        let t = TempDir::new();
        let mut c = ctx(&t);
        let adobe = agency("adobe");
        assert_eq!(
            server_text(adobe, None),
            "sftp.contributor.adobestock.com:22"
        );
        save(&mut c, adobe, "123", "p", "sftp.example.com", false).unwrap();
        let account = &c.config.accounts["adobe"];
        assert_eq!(account.host.as_deref(), Some("sftp.example.com"));
        assert_eq!(account.port, None);
        save(
            &mut c,
            adobe,
            "123",
            "",
            "sftp.contributor.adobestock.com:2222",
            false,
        )
        .unwrap();
        let account = &c.config.accounts["adobe"];
        assert_eq!((account.host.clone(), account.port), (None, Some(2222)));
        for bad in ["host:0", "host:99999", ":21", "a b", "x/y"] {
            assert_eq!(
                save(&mut c, adobe, "123", "", bad, false),
                Err(SaveError::BadServer),
                "{bad}"
            );
        }
    }

    #[test]
    fn without_a_store_the_shell_keeps_the_password_for_the_session() {
        let t = TempDir::new();
        let mut c = ctx(&t);
        c.store = Box::new(NoStore("no Secret Service".into()));
        let ds = agency("dreamstime");
        // The command line has nowhere to keep it, so nothing is saved.
        assert_eq!(
            save(&mut c, ds, "12345", "pw", "", false),
            Err(SaveError::Store("no Secret Service".into()))
        );
        assert!(c.config.accounts.is_empty());
        assert!(!xspace_core::paths::config_file(&t.0).exists());
        // The shell keeps it in memory.
        assert_eq!(
            save(&mut c, ds, "12345", "pw", "", true),
            Ok(Saved::ThisSession("no Secret Service".into()))
        );
        assert_eq!(
            c.password_state("dreamstime", "12345"),
            PasswordState::ThisSession
        );
    }

    /// A store whose entries can't be removed, as when the Keychain is locked.
    struct Locked(MemoryStore);

    impl Store for Locked {
        fn get(&self, key: &str) -> Result<Option<String>, String> {
            self.0.get(key)
        }
        fn set(&self, key: &str, password: &str) -> Result<(), String> {
            self.0.set(key, password)
        }
        fn delete(&self, _: &str) -> Result<(), String> {
            Err("locked".into())
        }
    }

    /// A store that ignores case in names, as Windows' does.
    #[derive(Default)]
    struct IgnoresCase(MemoryStore);

    impl Store for IgnoresCase {
        fn get(&self, key: &str) -> Result<Option<String>, String> {
            self.0.get(&key.to_lowercase())
        }
        fn set(&self, key: &str, password: &str) -> Result<(), String> {
            self.0.set(&key.to_lowercase(), password)
        }
        fn delete(&self, key: &str) -> Result<(), String> {
            self.0.delete(&key.to_lowercase())
        }
    }

    #[test]
    fn removing_a_session_only_account_works_without_a_store() {
        let t = TempDir::new();
        let mut c = ctx(&t);
        c.store = Box::new(NoStore("no Secret Service".into()));
        let ds = agency("dreamstime");
        save(&mut c, ds, "12345", "pw", "", true).unwrap();
        assert_eq!(remove(&mut c, ds), Ok(true));
        assert_eq!(c.session.get("dreamstime:12345"), Ok(None));
        assert!(c.config.accounts.is_empty());
    }

    #[test]
    fn an_account_whose_password_cant_be_removed_stays() {
        let t = TempDir::new();
        let mut c = ctx(&t);
        c.store = Box::new(Locked(MemoryStore::default()));
        let vz = agency("vecteezy");
        save(&mut c, vz, "someone", "pw", "", false).unwrap();
        assert_eq!(remove(&mut c, vz), Err(SaveError::Remove("locked".into())));
        assert!(
            c.config.accounts.contains_key("vecteezy"),
            "kept, so it can be removed later"
        );
        assert_eq!(c.store.get("vecteezy:someone"), Ok(Some("pw".into())));
    }

    #[test]
    fn a_settings_file_that_cant_be_read_is_left_alone() {
        let t = TempDir::new();
        let mut c = ctx(&t);
        let file = xspace_core::paths::config_file(&t.0);
        let broken = "[accounts.dreamstime]\nusername = 12345\n";
        std::fs::write(&file, broken).unwrap();
        let ss = agency("shutterstock");
        assert!(matches!(
            save(&mut c, ss, "me", "pw", "", true),
            Err(SaveError::Unreadable(_))
        ));
        assert!(matches!(remove(&mut c, ss), Err(SaveError::Unreadable(_))));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), broken);
        assert_eq!(
            c.store.get("shutterstock:me"),
            Ok(None),
            "no password without an account"
        );
    }

    #[test]
    fn an_account_another_window_added_is_kept() {
        let t = TempDir::new();
        let mut c = ctx(&t);
        let mut other = ctx(&t);
        save(&mut other, agency("vecteezy"), "someone", "pw", "", false).unwrap();
        // `c` loaded the settings before the other window saved.
        save(&mut c, agency("shutterstock"), "me", "pw", "", false).unwrap();
        let (on_disk, _) = config::load(&t.0);
        assert!(on_disk.accounts.contains_key("vecteezy"));
        assert!(on_disk.accounts.contains_key("shutterstock"));
        assert_eq!(c.config, on_disk);
    }

    #[test]
    fn a_username_that_only_changes_case_keeps_its_new_password() {
        let t = TempDir::new();
        let mut c = ctx(&t);
        c.store = Box::new(IgnoresCase::default());
        let vz = agency("vecteezy");
        save(&mut c, vz, "Someone", "old", "", false).unwrap();
        save(&mut c, vz, "someone", "new", "", false).unwrap();
        assert_eq!(c.store.get("vecteezy:someone"), Ok(Some("new".into())));
    }

    #[test]
    fn an_empty_password_needs_one_already_kept() {
        let t = TempDir::new();
        let mut c = ctx(&t);
        let vz = agency("vecteezy");
        c.config.accounts.insert(
            "vecteezy".into(),
            Account {
                username: "someone".into(),
                ..Account::default()
            },
        );
        config::save(&t.0, &c.config).unwrap();
        assert_eq!(
            save(&mut c, vz, "someone", "", "", false),
            Err(SaveError::NoPassword)
        );
    }

    #[test]
    fn removing_forgets_the_password_too() {
        let t = TempDir::new();
        let mut c = ctx(&t);
        let vz = agency("vecteezy");
        assert_eq!(remove(&mut c, vz), Ok(false));
        save(&mut c, vz, "someone", "pw", "", false).unwrap();
        assert_eq!(remove(&mut c, vz), Ok(true));
        assert_eq!(c.store.get("vecteezy:someone"), Ok(None));
        assert!(c.config.accounts.is_empty());
        let file = std::fs::read_to_string(xspace_core::paths::config_file(&t.0)).unwrap();
        assert!(!file.contains("vecteezy"), "{file}");
    }

    #[test]
    fn the_list_names_each_agency_and_its_state() {
        let t = TempDir::new();
        let mut c = ctx(&t);
        let text = |c: &Ctx| {
            list(c)
                .iter()
                .map(|l| l.plain())
                .collect::<Vec<_>>()
                .join("\n")
        };
        let empty = text(&c);
        assert!(empty.contains("Shutterstock: not set"), "{empty}");
        assert!(empty.contains("xspace accounts add"), "{empty}");
        save(&mut c, agency("shutterstock"), "me", "pw", "", false).unwrap();
        c.config.accounts.insert(
            "vecteezy".into(),
            Account {
                username: "you".into(),
                ..Account::default()
            },
        );
        let listed = text(&c);
        assert!(listed.contains("✓ Shutterstock: me (saved)"), "{listed}");
        assert!(listed.contains("! Vecteezy: you (no password)"), "{listed}");
    }
}
