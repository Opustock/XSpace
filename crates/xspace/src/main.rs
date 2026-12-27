// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! `xspace`: the shell when run in a terminal, or one command for scripts.

mod accounts;
mod accounts_ui;
mod anim;
mod commands;
mod context;
mod dialog;
mod layout;
mod output;
mod photo;
mod photo_ui;
mod reasons;
mod settings_ui;
mod shell;
mod ui;
mod update;
mod upload;
mod upload_ui;
mod workspace;

use std::{io::IsTerminal, panic::PanicHookInfo, path::PathBuf, process::ExitCode, time::Instant};

use clap::{Parser, Subcommand};
use serde_json::json;
use xspace_core::{VERSION, config::LanguageSetting, i18n, log, paths};

use crate::context::Ctx;

#[derive(Parser)]
#[command(
    name = "xspace",
    version,
    long_version = commands::LONG_VERSION,
    about = "A terminal workspace for microstock contributors",
    disable_help_subcommand = true
)]
struct Cli {
    /// Language for this run: auto, en or id. The saved setting stays as it is.
    #[arg(long, global = true, value_name = "LANG", value_parser = parse_lang)]
    lang: Option<LanguageSetting>,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Show the version, copyright and license
    About,
    /// Check that XSpace can run here
    Doctor,
    /// Show the settings, or change one: xspace settings language auto|en|id, or update on|off
    Settings { args: Vec<String> },
    /// List the agency accounts, or add, remove or try one
    Accounts {
        #[command(subcommand)]
        action: Option<AccountsAction>,
    },
    #[command(about = cli_help("cmd.photo"))]
    Photo(photo::Request),
    /// Send files to one or more agencies, or preview the upload
    Upload {
        /// Folders or files to send
        #[arg(required = true, value_name = "FOLDER|FILE")]
        sources: Vec<PathBuf>,
        /// Agencies, separated by commas: adobe, dreamstime, shutterstock, vecteezy
        #[arg(long, required = true, value_delimiter = ',', value_name = "AGENCY")]
        to: Vec<String>,
        #[arg(long, value_name = "CSV", help = cli_help("upload.csv.help"))]
        dreamstime_csv: Option<PathBuf>,
        /// Include the files in subfolders
        #[arg(long)]
        subfolders: bool,
        /// Include files already sent in an unfinished upload
        #[arg(long)]
        all: bool,
        /// Only show what each agency would get, even with --yes
        #[arg(long)]
        dry_run: bool,
        /// Send without asking. Required to send without a terminal.
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Subcommand)]
enum AccountsAction {
    /// Add or change an agency's account. The password is asked for without showing it.
    Add {
        /// adobe, dreamstime, shutterstock or vecteezy
        agency: String,
        #[arg(long)]
        username: Option<String>,
        /// host or host:port, when it isn't the agency's usual server
        #[arg(long, value_name = "HOST[:PORT]")]
        server: Option<String>,
        /// Read the password from stdin, for scripts
        #[arg(long)]
        password_stdin: bool,
    },
    /// Remove an agency's account and its password
    Remove { agency: String },
    /// Log in to an agency and read the login folder, changing nothing
    Test {
        /// adobe, dreamstime, shutterstock or vecteezy
        agency: String,
    },
}

// Clap builds help before resolving the language saved in the config.
fn cli_help(key: &str) -> String {
    static EN: std::sync::LazyLock<std::collections::HashMap<String, String>> =
        std::sync::LazyLock::new(|| i18n::catalog(i18n::Lang::En));
    EN[key].clone()
}

// Keep one listener for the entire job. On Windows an unhandled Ctrl+C
// ends the process even while a file is being published or cleaned up.
#[cfg(unix)]
fn interrupts() -> std::io::Result<tokio::signal::unix::Signal> {
    use tokio::signal::unix::{SignalKind, signal};
    signal(SignalKind::interrupt())
}

#[cfg(windows)]
fn interrupts() -> std::io::Result<tokio::signal::windows::CtrlC> {
    tokio::signal::windows::ctrl_c()
}

fn read_answer() -> std::io::Result<String> {
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    Ok(answer)
}

fn parse_lang(value: &str) -> Result<LanguageSetting, String> {
    LanguageSetting::parse(value).ok_or_else(|| "choose auto, en or id".to_string())
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let started = Instant::now();
    let mut ctx = Ctx::load(cli.lang);
    install_panic_hook(&ctx);
    let name = match &cli.command {
        None => "shell",
        Some(Command::About) => "about",
        Some(Command::Doctor) => "doctor",
        Some(Command::Settings { .. }) => "settings",
        Some(Command::Upload { .. }) => "upload",
        Some(Command::Photo(_)) => "photo",
        Some(Command::Accounts { .. }) => "accounts",
    };
    ctx.log.event(
        "run",
        &[
            ("cmd", json!(name)),
            ("version", json!(VERSION)),
            ("os", json!(std::env::consts::OS)),
            ("arch", json!(std::env::consts::ARCH)),
            ("lang", json!(ctx.lang().code())),
        ],
    );
    let stdout_is_terminal = std::io::stdout().is_terminal();
    let color = output::color_enabled(stdout_is_terminal);
    let rc: u8 = match cli.command {
        Some(Command::About) => {
            output::print(&commands::about(&ctx), color);
            0
        }
        Some(Command::Doctor) => {
            let (out, problems) = commands::doctor(&ctx, stdout_is_terminal);
            output::print(&out, color);
            u8::from(problems > 0)
        }
        Some(Command::Settings { args }) => {
            let (out, ok) = commands::settings(&mut ctx, &args);
            output::print(&out, color);
            u8::from(!ok)
        }
        Some(Command::Accounts { action }) => {
            let (out, rc) = match action {
                None => (accounts::list(&ctx), 0),
                Some(AccountsAction::Add {
                    agency,
                    username,
                    server,
                    password_stdin,
                }) => accounts::add_command(&mut ctx, &agency, username, server, password_stdin),
                Some(AccountsAction::Remove { agency }) => {
                    accounts::remove_command(&mut ctx, &agency)
                }
                Some(AccountsAction::Test { agency }) => {
                    accounts::test_command(&mut ctx, &agency, |said| output::print(said, color))
                }
            };
            output::print(&out, color);
            rc
        }
        Some(Command::Photo(request)) => photo::run(
            &ctx,
            &request,
            stdout_is_terminal && std::io::stdin().is_terminal(),
            color,
        ),
        Some(Command::Upload {
            sources,
            to,
            dreamstime_csv,
            subfolders,
            all,
            dry_run,
            yes,
        }) => {
            let request = upload::Request {
                sources,
                to,
                dreamstime_csv,
                subfolders,
                all,
                dry_run,
                yes,
            };
            let terminal = stdout_is_terminal && std::io::stdin().is_terminal();
            upload::run(
                &ctx,
                &request,
                terminal,
                |lines| output::print(lines, color),
                read_answer,
            )
        }
        None if stdout_is_terminal && std::io::stdin().is_terminal() => {
            match shell::run(&mut ctx) {
                Ok(()) => 0,
                Err(err) => {
                    eprintln!("xspace: {err}");
                    1
                }
            }
        }
        None => {
            output::print(&commands::needs_terminal(&ctx), color);
            2
        }
    };
    ctx.log.event(
        "end",
        &[
            ("rc", json!(rc)),
            ("dur_ms", json!(started.elapsed().as_millis() as u64)),
        ],
    );
    ExitCode::from(rc)
}

/// On a crash: give the terminal back, save a report, then print the panic as
/// usual. A panic on another thread, such as a login test's, is only saved:
/// the shell is still running, and printing would land over it.
fn install_panic_hook(ctx: &Ctx) {
    let dir = ctx.dir.clone();
    let session = ctx.log.session().to_string();
    let main = std::thread::current().id();
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let on_main = std::thread::current().id() == main;
        if on_main {
            shell::restore();
        }
        let saved = dir.as_deref().and_then(|dir| {
            let location = info.location().map(ToString::to_string).unwrap_or_default();
            log::save_crash_report(dir, &session, &panic_message(info), &location)
        });
        if on_main {
            if let Some(path) = saved {
                eprintln!(
                    "XSpace stopped unexpectedly. A report was saved to {}",
                    paths::display(&path)
                );
            }
            previous(info);
        }
    }));
}

fn panic_message(info: &PanicHookInfo) -> String {
    let payload = info.payload();
    payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "panic".into())
}
