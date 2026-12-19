// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Agency accounts: the username and server in the settings file, the password
//! in the system's credential store, and trying one by logging in. Shared by
//! `/accounts` and `xspace accounts`.

use std::{
    io::{self, IsTerminal, Read, Write},
    path::PathBuf,
    time::{Duration, Instant},
};

use ratatui::crossterm::{
    event::{self, Event, KeyCode, KeyEventKind, KeyModifiers},
    terminal,
};
use serde_json::{Value, json};
use xspace_core::{
    config::{self, Account},
    credentials::{self, Store},
    paths,
};
use xspace_upload::{
    agency::{self, AGENCIES, Agency},
    check::{self, Checked, Failed, Running, Target},
    known_hosts, sftp,
};

use crate::{
    context::{Ctx, PasswordState},
    output::{Output, Tone, out},
    reasons, ui,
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

/// The account's server: its own host and port, or the agency's.
fn server(agency: &Agency, account: Option<&Account>) -> (String, u16) {
    let host = account
        .and_then(|a| a.host.as_deref())
        .unwrap_or(agency.host);
    let port = account.and_then(|a| a.port).unwrap_or(agency.port);
    (host.to_string(), port)
}

/// The account's server as `host:port`.
pub fn server_text(agency: &Agency, account: Option<&Account>) -> String {
    let (host, port) = server(agency, account);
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

/// Trying an account, under way: logging in and reading the login folder,
/// on a thread of its own. Dropping it stops the check.
pub struct Test {
    place: Place,
    started: Instant,
    running: Running,
}

/// Where a test logs in, for what it says afterwards.
struct Place {
    agency: &'static Agency,
    host: String,
    port: u16,
    known_hosts: PathBuf,
}

impl Place {
    fn server(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }
}

/// Read a password only after the user asks to connect to this agency.
pub fn target(ctx: &Ctx, agency: &'static Agency) -> Result<Target, (Output, u8)> {
    let Some(account) = account(ctx, agency).cloned() else {
        let text = ctx.msgs.fmt(
            "accounts.cli.test_not_set",
            &[("agency", agency.name), ("id", agency.id)],
        );
        return Err((vec![out(Tone::Fail, text)], 2));
    };
    let password = match ctx.password(agency.id, &account.username) {
        Ok(Some(password)) => password,
        Ok(None) => {
            let text = ctx.msgs.fmt(
                "accounts.cli.test_no_password",
                &[("agency", agency.name), ("id", agency.id)],
            );
            return Err((vec![out(Tone::Fail, text)], 2));
        }
        Err(error) => {
            let text = ctx.msgs.fmt(
                "accounts.error.read",
                &[("store", credentials::store_name()), ("error", &error)],
            );
            return Err((vec![out(Tone::Fail, text)], 1));
        }
    };
    let (host, port) = server(agency, Some(&account));
    Ok(Target {
        protocol: agency.protocol,
        host,
        port,
        username: account.username,
        password,
    })
}

/// Starts trying an agency's account. When it can't start, what to say and
/// the exit code for the command line.
pub fn start_test(ctx: &mut Ctx, agency: &'static Agency) -> Result<Test, (Output, u8)> {
    let target = target(ctx, agency)?;
    let Some(trust) = ctx.trust() else {
        return Err((vec![out(Tone::Fail, ctx.msgs.get("settings.no_folder"))], 1));
    };
    let place = Place {
        agency,
        host: target.host.clone(),
        port: target.port,
        known_hosts: trust.known_hosts().path().to_path_buf(),
    };
    let running = check::start(trust, target);
    Ok(Test {
        place,
        started: Instant::now(),
        running,
    })
}

impl Test {
    /// The server as `host:port`.
    pub fn server(&self) -> String {
        self.place.server()
    }

    pub fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }

    /// What came of it, once it's over, in words and logged. True when the
    /// account works.
    pub fn finished(&self, ctx: &Ctx) -> Option<(Output, bool)> {
        let outcome = self.running.outcome()?;
        Some(report(ctx, &self.place, self.elapsed(), outcome))
    }

    /// Waits until it's over.
    pub fn wait(&self, ctx: &Ctx) -> (Output, bool) {
        let outcome = self.running.wait();
        report(ctx, &self.place, self.elapsed(), outcome)
    }

    /// Says it was stopped, and logs that. Dropping it is what stops it and
    /// closes its connection.
    pub fn stopped(&self, ctx: &Ctx) -> Output {
        let agency = self.place.agency;
        ctx.log.event(
            "login_test",
            &[
                ("agency", json!(agency.id)),
                ("reason", json!("stopped")),
                ("dur_ms", json!(millis(self.elapsed()))),
            ],
        );
        vec![out(
            Tone::Dim,
            ctx.msgs
                .fmt("accounts.test.stopped", &[("agency", agency.name)]),
        )]
    }
}

/// What a login test came to, in words, and logged with codes and numbers
/// only. `waited` is how long it took when it failed. True when the account
/// works.
fn report(
    ctx: &Ctx,
    place: &Place,
    waited: Duration,
    outcome: Result<Checked, Failed>,
) -> (Output, bool) {
    let m = &ctx.msgs;
    let agency = place.agency;
    let record = paths::display(&place.known_hosts);
    let mut fields: Vec<(&str, Value)> = vec![("agency", json!(agency.id))];
    let mut o = Vec::new();
    // Lines under the first one, with what more is known.
    let mut more = Vec::new();
    let (ok, host_key) = match outcome {
        Ok(checked) => {
            fields.push(("reason", json!("ok")));
            fields.push(("dur_ms", json!(millis(checked.took))));
            if let Some(tls) = checked.tls {
                fields.push(("tls", json!(tls.as_str())));
            }
            let time = seconds(ctx, checked.took);
            o.push(out(
                Tone::Ok,
                m.fmt(
                    "accounts.test.ok",
                    &[("agency", agency.name), ("time", &time)],
                ),
            ));
            (true, checked.host_key)
        }
        Err(failed) => {
            let error = &failed.error;
            let stage = if failed.logged_in { "folder" } else { "login" };
            fields.push(("stage", json!(stage)));
            fields.push(("reason", json!(error.reason())));
            if let Some(code) = error.code() {
                fields.push(("code", json!(code)));
            }
            fields.push(("dur_ms", json!(millis(waited))));
            let key = if failed.logged_in {
                "accounts.test.folder_failed"
            } else {
                "accounts.test.failed"
            };
            let reason = reasons::clause(ctx, error, failed.logged_in);
            o.push(out(
                Tone::Fail,
                m.fmt(key, &[("agency", agency.name), ("reason", &reason)]),
            ));
            more.extend(reasons::detail(error));
            match error {
                check::Error::Sftp(sftp::Error::HostKeyChanged { shown, recorded }) => {
                    more.push(match recorded {
                        Some(recorded) => m.fmt(
                            "accounts.test.key_changed",
                            &[("shown", shown), ("recorded", recorded)],
                        ),
                        None => m.fmt("accounts.test.key_unreadable", &[("shown", shown)]),
                    });
                    more.push(m.fmt(
                        "accounts.test.key_fix",
                        &[
                            ("agency", agency.name),
                            ("name", &known_hosts::entry_name(&place.host, place.port)),
                            ("path", &record),
                        ],
                    ));
                }
                check::Error::Sftp(sftp::Error::KnownHosts(_)) => {
                    more.push(m.fmt("accounts.test.record", &[("path", &record)]));
                }
                _ => {}
            }
            (false, failed.host_key)
        }
    };
    // A key recorded now is told also when the login failed after it: the
    // next try finds it on record and says nothing.
    if let Some(key) = host_key.filter(|key| key.learned) {
        let shown = format!("{} {}", key.algorithm, key.fingerprint);
        more.push(m.fmt(
            "accounts.test.key_learned",
            &[
                ("server", &place.server()),
                ("key", &shown),
                ("path", &record),
            ],
        ));
    }
    o.extend(
        more.into_iter()
            .map(|line| out(Tone::Dim, format!("  {line}"))),
    );
    ctx.log.event("login_test", &fields);
    (o, ok)
}

fn millis(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

/// A duration as "1.4 s", in the language's numbers.
fn seconds(ctx: &Ctx, d: Duration) -> String {
    format!("{} s", ctx.msgs.decimal(d.as_secs_f64(), 1))
}

/// `xspace accounts test <agency>`: logs in, reads the login folder and
/// changes nothing. `say` shows the line that's printed while it waits.
pub fn test_command(ctx: &mut Ctx, id: &str, say: impl FnOnce(&Output)) -> (Output, u8) {
    let Some(agency) = agency::find(id) else {
        return (vec![unknown_agency(ctx, id)], 2);
    };
    let test = match start_test(ctx, agency) {
        Ok(test) => test,
        Err(not_started) => return not_started,
    };
    say(&vec![out(
        Tone::Dim,
        ctx.msgs.fmt(
            "accounts.test.start",
            &[("agency", agency.name), ("server", &test.server())],
        ),
    )]);
    let (o, ok) = test.wait(ctx);
    (o, u8::from(!ok))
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
    use xspace_upload::ftps;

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

    fn place(id: &str, host: &str, port: u16) -> Place {
        Place {
            agency: agency(id),
            host: host.into(),
            port,
            known_hosts: PathBuf::from("/srv/xspace/known_hosts"),
        }
    }

    fn plain(o: &Output) -> Vec<String> {
        o.iter().map(|l| l.plain()).collect()
    }

    /// The log's lines for login tests.
    fn logged(t: &TempDir) -> Vec<serde_json::Map<String, Value>> {
        let mut found = Vec::new();
        for entry in std::fs::read_dir(paths::logs_dir(&t.0)).unwrap() {
            let text = std::fs::read_to_string(entry.unwrap().path()).unwrap();
            for line in text.lines() {
                let Value::Object(line) = serde_json::from_str(line).unwrap() else {
                    panic!("{line}");
                };
                if line["event"] == "login_test" {
                    found.push(line);
                }
            }
        }
        found
    }

    #[test]
    fn a_working_account_says_how_long_and_which_key_was_recorded() {
        let t = TempDir::new();
        let c = ctx(&t);
        let checked = Checked {
            took: Duration::from_millis(1430),
            entries: 3,
            tls: None,
            host_key: Some(sftp::HostKey {
                algorithm: "ssh-rsa".into(),
                fingerprint: "SHA256:abc".into(),
                learned: true,
            }),
        };
        let place = place("vecteezy", "content-ftp.eezy.com", 22);
        let (o, ok) = report(&c, &place, Duration::ZERO, Ok(checked));
        assert!(ok);
        assert_eq!(
            plain(&o),
            [
                "✓ Logged in to Vecteezy in 1.4 s, and its folder could be read. Nothing on the \
                 server was changed.",
                "  First connection to content-ftp.eezy.com:22: its key, ssh-rsa SHA256:abc, is now \
                 on record in /srv/xspace/known_hosts.",
            ]
        );
        let line = &logged(&t)[0];
        assert_eq!(line["agency"], "vecteezy");
        assert_eq!(line["reason"], "ok");
        assert_eq!(line["dur_ms"], 1430);
    }

    #[test]
    fn a_changed_host_key_shows_both_keys_and_where_the_record_is() {
        let t = TempDir::new();
        let c = ctx(&t);
        let failed = Failed {
            logged_in: false,
            host_key: None,
            error: check::Error::Sftp(sftp::Error::HostKeyChanged {
                shown: "SHA256:new".into(),
                recorded: Some("SHA256:old".into()),
            }),
        };
        let place = place("adobe", "sftp.contributor.adobestock.com", 22);
        let (o, ok) = report(&c, &place, Duration::from_millis(900), Err(failed));
        assert!(!ok);
        assert_eq!(
            plain(&o),
            [
                "✗ Couldn't log in to Adobe Stock: the server's key isn't the one on record, so \
                 nothing was sent, not even the password.",
                "  Key shown: SHA256:new. Key on record: SHA256:old.",
                "  Someone may be in between. If Adobe Stock has changed its key, remove the line \
                 for sftp.contributor.adobestock.com from /srv/xspace/known_hosts, then try again.",
            ]
        );
    }

    #[test]
    fn a_key_recorded_before_a_refused_login_is_told() {
        let t = TempDir::new();
        let c = ctx(&t);
        let failed = Failed {
            logged_in: false,
            host_key: Some(sftp::HostKey {
                algorithm: "ssh-rsa".into(),
                fingerprint: "SHA256:abc".into(),
                learned: true,
            }),
            error: check::Error::Sftp(sftp::Error::Login("publickey,password".into())),
        };
        let place = place("vecteezy", "content-ftp.eezy.com", 22);
        let (o, _) = report(&c, &place, Duration::from_secs(1), Err(failed));
        assert_eq!(
            plain(&o),
            [
                "✗ Couldn't log in to Vecteezy: the username or password was refused.",
                "  First connection to content-ftp.eezy.com:22: its key, ssh-rsa SHA256:abc, is now \
                 on record in /srv/xspace/known_hosts.",
            ]
        );
    }

    #[test]
    fn a_folder_that_cant_be_read_says_the_login_went_through() {
        let t = TempDir::new();
        let mut c = Ctx::new(Some(t.0.clone()), Some("id_ID".into()), None);
        c.store = Box::new(MemoryStore::default());
        let failed = Failed {
            logged_in: true,
            host_key: None,
            error: check::Error::Ftps(ftps::Error::Refused(ftps::Reply {
                code: 550,
                text: "No listing for someone".into(),
            })),
        };
        let place = place("shutterstock", "ftps.shutterstock.com", 21);
        let (o, ok) = report(&c, &place, Duration::from_millis(2100), Err(failed));
        assert!(!ok);
        assert_eq!(
            plain(&o),
            [
                "✗ Berhasil login ke Shutterstock, tapi foldernya tidak bisa dibaca: server \
                 menolak permintaan.",
                "  550 No listing for someone",
            ]
        );
        // Codes and numbers only: the server's words can hold names.
        let line = &logged(&t)[0];
        assert_eq!(line["stage"], "folder");
        assert_eq!(line["reason"], "refused");
        assert_eq!(line["code"], 550);
        assert_eq!(line["dur_ms"], 2100);
        let text = Value::Object(line.clone()).to_string();
        assert!(
            !text.contains("someone") && !text.contains("ftps."),
            "{text}"
        );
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
