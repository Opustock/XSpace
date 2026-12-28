// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! The commands, shared by the shell (`/doctor`) and the command line
//! (`xspace doctor`).

use std::{io, path::Path};

use serde_json::json;
use xspace_core::{
    COPYRIGHT, LICENSE_URL, NOTICE_URL, TRADEMARKS_URL, VERSION,
    config::{self, Config, LanguageSetting, LoadStatus, Update},
    credentials::{self, StoreState},
    i18n::Lang,
    paths,
};

use xspace_upload::agency::AGENCIES;

use crate::{
    accounts,
    context::{Ctx, PasswordState},
    output::{Output, Tone, out},
};

/// The shell's commands with the key of their description, in the order `/help` lists them.
/// In the home menu's order, so both lists read the same.
pub const COMMANDS: &[(&str, &str)] = &[
    ("/photo", "cmd.photo"),
    ("/upload", "cmd.upload"),
    ("/accounts", "cmd.accounts"),
    ("/settings", "cmd.settings"),
    ("/help", "cmd.help"),
    ("/doctor", "cmd.doctor"),
    ("/about", "cmd.about"),
    ("/exit", "cmd.exit"),
];

/// `xspace --version`: the Appropriate Legal Notices the GPL asks an interactive program to show.
pub const LONG_VERSION: &str = concat!(
    env!("CARGO_PKG_VERSION"),
    "\nCopyright © 2026 Debi Kurnia",
    "\nLicense GPL-3.0-only, with additional terms: https://github.com/Opustock/XSpace/blob/main/NOTICE.md",
    "\nThis is free software: you are free to change and redistribute it under those terms.",
    "\nThere is NO WARRANTY, to the extent permitted by law."
);

pub enum Outcome {
    Show(Output),
    /// Open a dialog in place of the input box.
    Open(Open),
    Exit,
}

/// The dialogs a command can open.
#[derive(Debug, PartialEq)]
pub enum Open {
    Accounts,
    Settings,
    Photo(String),
    Upload(String),
}

/// Runs a line typed in the shell.
pub fn run_line(ctx: &mut Ctx, line: &str) -> Outcome {
    let line = line.trim_start();
    if line.is_empty() {
        return Outcome::Show(Vec::new());
    }
    let Some(rest) = line.strip_prefix('/') else {
        return Outcome::Show(vec![out(Tone::Warn, ctx.msgs.get("shell.not_command"))]);
    };
    let mut parts = rest.split_whitespace();
    let name = parts.next().unwrap_or("").to_ascii_lowercase();
    let args: Vec<String> = parts.map(str::to_string).collect();
    // Paths can hold several spaces in a row. Keep the rest as typed.
    let rest_of_line = rest
        .split_once(char::is_whitespace)
        .map_or("", |(_, r)| r.trim_start());
    let known = COMMANDS.iter().any(|(n, _)| n[1..] == name) || name == "quit" || name.is_empty();
    // Only a known command's name is logged: anything else typed could be a path or a name.
    ctx.log.event(
        "cmd",
        &[("cmd", json!(if known { name.as_str() } else { "unknown" }))],
    );
    match name.as_str() {
        "" | "help" => Outcome::Show(help(ctx)),
        "about" => Outcome::Show(about(ctx)),
        "doctor" => Outcome::Show(doctor(ctx, true).0),
        "settings" if args.is_empty() => Outcome::Open(Open::Settings),
        "settings" => Outcome::Show(settings(ctx, &args).0),
        "photo" => Outcome::Open(Open::Photo(rest_of_line.to_string())),
        "upload" => Outcome::Open(Open::Upload(rest_of_line.trim_end().to_string())),
        "accounts" => Outcome::Open(Open::Accounts),
        "exit" | "quit" => Outcome::Exit,
        _ => Outcome::Show(vec![out(
            Tone::Warn,
            ctx.msgs.fmt("shell.unknown", &[("name", &name)]),
        )]),
    }
}

pub fn help(ctx: &Ctx) -> Output {
    let m = &ctx.msgs;
    let mut o = vec![out(Tone::Title, m.get("help.title"))];
    for (name, key) in COMMANDS {
        o.push(out(Tone::Plain, format!("  {name:<10} {}", m.get(key))));
    }
    o.push(out(Tone::Dim, m.get("help.keys")));
    o.push(out(Tone::Dim, m.get("help.workspace")));
    o.push(out(Tone::Dim, m.get("help.cli")));
    o
}

pub fn about(ctx: &Ctx) -> Output {
    let m = &ctx.msgs;
    vec![
        out(Tone::Title, m.fmt("about.title", &[("version", VERSION)])),
        out(Tone::Plain, COPYRIGHT),
        out(Tone::Plain, m.get("about.warranty")),
        out(Tone::Plain, m.get("about.license")),
        out(
            Tone::Dim,
            m.fmt("about.license_link", &[("url", LICENSE_URL)]),
        ),
        out(
            Tone::Dim,
            m.fmt("about.notice_link", &[("url", NOTICE_URL)]),
        ),
        out(
            Tone::Dim,
            m.fmt("about.trademark", &[("url", TRADEMARKS_URL)]),
        ),
    ]
}

/// What the command line prints when `xspace` runs without a terminal.
pub fn needs_terminal(ctx: &Ctx) -> Output {
    vec![
        out(Tone::Warn, ctx.msgs.get("shell.needs_terminal")),
        out(Tone::Plain, "  xspace about"),
        out(Tone::Plain, "  xspace doctor"),
        out(Tone::Plain, "  xspace settings"),
        out(Tone::Plain, "  xspace accounts"),
        out(Tone::Plain, "  xspace photo <folder> --dry-run"),
        out(
            Tone::Plain,
            "  xspace upload <folder> --to <agency> --dry-run",
        ),
    ]
}

fn os_name() -> &'static str {
    match std::env::consts::OS {
        "macos" => "macOS",
        "linux" => "Linux",
        "windows" => "Windows",
        other => other,
    }
}

/// Writes and removes an empty file, which proves a folder can be written.
fn probe_write(dir: &Path) -> io::Result<()> {
    paths::ensure_private_dir(dir)?;
    tempfile::tempfile_in(dir).map(drop)
}

fn terminal_name() -> String {
    for var in ["TERM_PROGRAM", "TERM"] {
        if let Ok(v) = std::env::var(var)
            && !v.is_empty()
        {
            return v;
        }
    }
    if std::env::var_os("WT_SESSION").is_some() {
        return "Windows Terminal".into();
    }
    String::new()
}

/// Checks that XSpace can run here. Returns what it found and how many problems.
pub fn doctor(ctx: &Ctx, is_terminal: bool) -> (Output, usize) {
    let m = &ctx.msgs;
    let unknown = m.get("doctor.unknown");
    let mut o = vec![out(
        Tone::Title,
        m.fmt(
            "doctor.title",
            &[
                ("version", VERSION),
                ("os", os_name()),
                ("arch", std::env::consts::ARCH),
            ],
        ),
    )];
    o.push(crate::update::doctor(ctx));
    let mut problems = 0;

    match &ctx.dir {
        None => {
            problems += 1;
            o.push(out(Tone::Fail, m.get("doctor.dir_none")));
        }
        Some(dir) => {
            let shown = paths::display(dir);
            match probe_write(dir) {
                Ok(()) => o.push(out(Tone::Ok, m.fmt("doctor.dir_ok", &[("path", &shown)]))),
                Err(e) => {
                    problems += 1;
                    o.push(out(
                        Tone::Fail,
                        m.fmt(
                            "doctor.dir_fail",
                            &[("path", &shown), ("error", &e.to_string())],
                        ),
                    ));
                }
            }
            match &ctx.config_status {
                LoadStatus::Loaded => o.push(out(
                    Tone::Ok,
                    m.fmt(
                        "doctor.config_ok",
                        &[("path", &paths::display(&paths::config_file(dir)))],
                    ),
                )),
                LoadStatus::Missing => o.push(out(Tone::Ok, m.get("doctor.config_missing"))),
                LoadStatus::Unreadable(error) => {
                    problems += 1;
                    o.push(out(
                        Tone::Warn,
                        m.fmt("doctor.config_bad", &[("error", error)]),
                    ));
                }
            }
            let logs = paths::logs_dir(dir);
            let shown = paths::display(&logs);
            match probe_write(&logs) {
                Ok(()) => o.push(out(Tone::Ok, m.fmt("doctor.log_ok", &[("path", &shown)]))),
                Err(e) => {
                    problems += 1;
                    o.push(out(
                        Tone::Fail,
                        m.fmt(
                            "doctor.log_fail",
                            &[("path", &shown), ("error", &e.to_string())],
                        ),
                    ));
                }
            }
        }
    }

    o.push(out(
        Tone::Ok,
        m.fmt(
            "doctor.language",
            &[
                ("lang", &ctx.lang_name(ctx.lang())),
                ("setting", ctx.setting().as_str()),
                ("locale", ctx.locale.as_deref().unwrap_or(unknown)),
            ],
        ),
    ));

    if is_terminal {
        // On Unix size() may spawn tput when there's no controlling TTY.
        // A child can keep a concurrent upload's file locks alive until exec.
        #[cfg(unix)]
        let measured = ratatui::crossterm::terminal::window_size().map(|s| (s.columns, s.rows));
        #[cfg(not(unix))]
        let measured = ratatui::crossterm::terminal::size();
        let size = measured
            .map(|(cols, rows)| format!("{cols}×{rows}"))
            .unwrap_or_else(|_| unknown.to_string());
        let term = terminal_name();
        let colors = if crate::output::color_enabled(true) {
            m.get("doctor.on")
        } else {
            m.get("doctor.off")
        };
        o.push(out(
            Tone::Ok,
            m.fmt(
                "doctor.terminal",
                &[
                    ("term", if term.is_empty() { unknown } else { &term }),
                    ("size", &size),
                    ("colors", colors),
                ],
            ),
        ));
    } else {
        o.push(out(Tone::Dim, m.get("doctor.not_terminal")));
    }

    let store = credentials::store_name();
    match credentials::probe(ctx.store.as_ref()) {
        StoreState::Available => {
            o.push(out(Tone::Ok, m.fmt("doctor.store_ok", &[("store", store)])))
        }
        StoreState::Unavailable(error) => {
            problems += 1;
            o.push(out(
                Tone::Warn,
                m.fmt("doctor.store_fail", &[("store", store), ("error", &error)]),
            ));
        }
    }

    let configured: Vec<_> = AGENCIES
        .iter()
        .filter_map(|agency| accounts::account(ctx, agency).map(|account| (agency, account)))
        .collect();
    if configured.is_empty() {
        o.push(out(Tone::Dim, m.get("doctor.accounts_none")));
    } else {
        let mut all_saved = true;
        let list: Vec<String> = configured
            .iter()
            .map(|(agency, account)| {
                let state = ctx.password_state(agency.id, &account.username);
                all_saved &= state == PasswordState::Saved;
                format!("{} ({})", agency.name, accounts::describe(ctx, &state).1)
            })
            .collect();
        let tone = if all_saved { Tone::Ok } else { Tone::Warn };
        o.push(out(
            tone,
            m.fmt("doctor.accounts", &[("list", &list.join(", "))]),
        ));
    }

    if problems == 0 {
        o.push(out(Tone::Plain, m.get("doctor.all_ok")));
    } else {
        o.push(out(
            Tone::Plain,
            m.fmt("doctor.problems", &[("count", &problems.to_string())]),
        ));
    }
    (o, problems)
}

/// `/settings`, `/settings language id`, `/settings update off`. Returns what
/// to show and whether it went as asked.
pub fn settings(ctx: &mut Ctx, args: &[String]) -> (Output, bool) {
    let is = |key: &String, name: &str| key.eq_ignore_ascii_case(name);
    let known = |key: &String| is(key, "language") || is(key, "update");
    match args {
        [] => (show_settings(ctx), true),
        [key] if known(key) => (show_settings(ctx), true),
        [key, value] if is(key, "language") => set_language(ctx, value),
        [key, value] if is(key, "update") => set_update(ctx, value),
        [key, ..] if !known(key) => (
            vec![out(
                Tone::Warn,
                ctx.msgs.fmt("settings.unknown_key", &[("key", key)]),
            )],
            false,
        ),
        _ => (vec![out(Tone::Warn, ctx.msgs.get("settings.usage"))], false),
    }
}

fn show_settings(ctx: &Ctx) -> Output {
    let m = &ctx.msgs;
    let saved = ctx.config.language;
    let meaning = match saved {
        LanguageSetting::Auto => {
            let lang = Lang::resolve(LanguageSetting::Auto, ctx.locale.as_deref());
            m.fmt("settings.lang_auto", &[("lang", &ctx.lang_name(lang))])
        }
        LanguageSetting::En => ctx.lang_name(Lang::En),
        LanguageSetting::Id => ctx.lang_name(Lang::Id),
    };
    let mut o = vec![
        out(Tone::Title, m.get("settings.title")),
        out(
            Tone::Plain,
            m.fmt(
                "settings.language",
                &[("value", saved.as_str()), ("meaning", &meaning)],
            ),
        ),
        out(
            Tone::Plain,
            if crate::update::enabled(ctx) {
                m.fmt(
                    "settings.update",
                    &[("value", "on"), ("meaning", m.get("settings.update_on"))],
                )
            } else {
                m.fmt(
                    "settings.update",
                    &[("value", "off"), ("meaning", m.get("settings.update_off"))],
                )
            },
        ),
        out(Tone::Dim, m.get("settings.usage")),
    ];
    if let Some(lang) = ctx.lang_override {
        o.push(out(
            Tone::Dim,
            m.fmt("settings.override", &[("lang", lang.as_str())]),
        ));
    }
    o
}

fn set_language(ctx: &mut Ctx, value: &str) -> (Output, bool) {
    let Some(setting) = LanguageSetting::parse(value) else {
        return (
            vec![out(
                Tone::Warn,
                ctx.msgs.fmt("settings.bad_value", &[("value", value)]),
            )],
            false,
        );
    };
    if let Err(failed) = save(ctx, |c| c.language = setting) {
        return failed;
    }
    let name = ctx.lang_name(Lang::resolve(setting, ctx.locale.as_deref()));
    let mut o = vec![out(
        Tone::Ok,
        ctx.msgs.fmt("settings.saved_language", &[("lang", &name)]),
    )];
    if let Some(lang) = ctx.lang_override {
        o.push(out(
            Tone::Dim,
            ctx.msgs
                .fmt("settings.override", &[("lang", lang.as_str())]),
        ));
    }
    (o, true)
}

fn set_update(ctx: &mut Ctx, value: &str) -> (Output, bool) {
    let check = match value.to_ascii_lowercase().as_str() {
        "on" => true,
        "off" => false,
        _ => {
            let text = ctx.msgs.fmt("settings.bad_update", &[("value", value)]);
            return (vec![out(Tone::Warn, text)], false);
        }
    };
    let change = |c: &mut Config| c.update.get_or_insert_with(Update::default).check = Some(check);
    if let Err(failed) = save(ctx, change) {
        return failed;
    }
    let said = if check {
        "settings.saved_update_on"
    } else {
        "settings.saved_update_off"
    };
    (vec![out(Tone::Ok, ctx.msgs.get(said))], true)
}

/// Writes one change into the settings file, keeping the rest of it. The
/// language then follows the file, which another window may have changed.
fn save(ctx: &mut Ctx, change: impl FnOnce(&mut Config)) -> Result<(), (Output, bool)> {
    let Some(dir) = ctx.dir.clone() else {
        return Err((
            vec![out(Tone::Fail, ctx.msgs.get("settings.no_folder"))],
            false,
        ));
    };
    let failed = |text: String| Err((vec![out(Tone::Fail, text)], false));
    match config::update(&dir, change) {
        Ok(written) => ctx.config = written,
        Err(config::UpdateError::Unreadable(reason)) => {
            return failed(ctx.msgs.fmt("settings.unreadable", &[("error", &reason)]));
        }
        Err(config::UpdateError::Write(e)) => {
            return failed(
                ctx.msgs
                    .fmt("settings.save_failed", &[("error", &e.to_string())]),
            );
        }
    }
    ctx.config_status = LoadStatus::Loaded;
    ctx.refresh_language();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> Ctx {
        Ctx::new(None, Some("en_US.UTF-8".into()), None)
    }

    fn text(o: &Output) -> String {
        o.iter().map(|l| l.plain()).collect::<Vec<_>>().join("\n")
    }

    #[test]
    fn the_write_check_never_replaces_an_existing_file() {
        let dir = crate::ui::tests::TempDir::new();
        let existing = dir.0.join(".xspace-write-check");
        std::fs::write(&existing, b"keep").unwrap();
        probe_write(&dir.0).unwrap();
        assert_eq!(std::fs::read(existing).unwrap(), b"keep");
        assert_eq!(dir.0.read_dir().unwrap().count(), 1);
    }

    #[test]
    fn the_version_carries_the_legal_notices() {
        assert!(LONG_VERSION.contains(COPYRIGHT));
        assert!(LONG_VERSION.contains("NO WARRANTY"));
        assert!(LONG_VERSION.contains(NOTICE_URL));
    }

    #[test]
    fn about_keeps_the_copyright_line_in_every_language() {
        for locale in ["en_US", "id_ID"] {
            let c = Ctx::new(None, Some(locale.into()), None);
            assert!(text(&about(&c)).contains(COPYRIGHT), "{locale}");
        }
    }

    #[test]
    fn lines_that_arent_commands_get_a_hint() {
        let mut c = ctx();
        let Outcome::Show(o) = run_line(&mut c, "hello") else {
            panic!("expected output")
        };
        assert!(text(&o).contains("/help"));
        let Outcome::Show(o) = run_line(&mut c, "/nope") else {
            panic!("expected output")
        };
        assert!(text(&o).contains("/nope"));
        assert!(matches!(run_line(&mut c, "/exit"), Outcome::Exit));
        assert!(matches!(run_line(&mut c, "/QUIT"), Outcome::Exit));
    }

    #[test]
    fn photo_keeps_the_path_as_typed() {
        let mut c = Ctx::new(None, Some("en".into()), None);
        let Outcome::Open(open) = run_line(&mut c, "/photo ~/New  photos ") else {
            panic!()
        };
        assert_eq!(open, Open::Photo("~/New  photos ".into()));
        assert!(
            matches!(run_line(&mut c, "/photo"), Outcome::Open(Open::Photo(text)) if text.is_empty())
        );
    }

    #[test]
    fn upload_and_settings_open_their_dialogs() {
        let mut c = ctx();
        let Outcome::Open(open) = run_line(&mut c, "/upload ~/My  Photos ") else {
            panic!("expected a dialog")
        };
        assert_eq!(open, Open::Upload("~/My  Photos".into()));
        let Outcome::Open(open) = run_line(&mut c, "/upload") else {
            panic!("expected a dialog")
        };
        assert_eq!(open, Open::Upload(String::new()));
        assert!(matches!(
            run_line(&mut c, "/settings"),
            Outcome::Open(Open::Settings)
        ));
        assert!(matches!(
            run_line(&mut c, "/settings language"),
            Outcome::Show(_)
        ));
    }

    #[test]
    fn settings_without_a_folder_say_so() {
        let mut c = ctx();
        let (o, ok) = settings(&mut c, &["language".into(), "id".into()]);
        assert!(!ok);
        assert_eq!(o[0].tone, Tone::Fail);
        let (o, ok) = settings(&mut c, &["language".into(), "fr".into()]);
        assert!(!ok);
        assert!(text(&o).contains("fr"));
        let (_, ok) = settings(&mut c, &["theme".into(), "dark".into()]);
        assert!(!ok);
    }
}
