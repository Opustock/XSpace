// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! `xspace` run as a process, the way scripts and people run it, with its
//! folder in a temporary place.

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
};

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> TempDir {
        static N: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "xspace-cli-test-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        fs::create_dir_all(&path).unwrap();
        TempDir(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn xspace(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_xspace"))
        .args(args)
        .env("XSPACE_CONFIG_DIR", dir)
        .env("LANG", "en_US.UTF-8")
        .env_remove("LC_ALL")
        .env_remove("LC_MESSAGES")
        .env("NO_COLOR", "1")
        .output()
        .unwrap()
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

#[test]
fn version_shows_the_legal_notices() {
    let t = TempDir::new();
    let o = xspace(&t.0, &["--version"]);
    assert!(o.status.success());
    let text = stdout(&o);
    assert!(text.contains("Copyright © 2026 Debi Kurnia"), "{text}");
    assert!(text.contains("NO WARRANTY"), "{text}");
    assert!(text.contains("NOTICE.md"), "{text}");
}

#[test]
fn about_speaks_the_chosen_language() {
    let t = TempDir::new();
    let en = stdout(&xspace(&t.0, &["about"]));
    assert!(en.contains("free software under the GNU GPL"), "{en}");
    let id = stdout(&xspace(&t.0, &["--lang", "id", "about"]));
    assert!(id.contains("perangkat lunak bebas"), "{id}");
    assert!(id.contains("Copyright © 2026 Debi Kurnia"), "{id}");
}

#[test]
fn the_language_setting_is_saved() {
    let t = TempDir::new();
    let o = xspace(&t.0, &["settings", "language", "id"]);
    assert!(o.status.success(), "{}", stdout(&o));
    assert!(
        stdout(&o).contains("Bahasa diganti ke Indonesia."),
        "{}",
        stdout(&o)
    );
    let file = fs::read_to_string(t.0.join("config.toml")).unwrap();
    assert!(file.contains("language = \"id\""), "{file}");
    assert!(stdout(&xspace(&t.0, &["settings"])).contains("Pengaturan"));
}

#[test]
fn an_unknown_language_is_refused() {
    let t = TempDir::new();
    let o = xspace(&t.0, &["settings", "language", "fr"]);
    assert!(!o.status.success());
    assert!(
        stdout(&o).contains("There's no language fr"),
        "{}",
        stdout(&o)
    );
    assert!(!t.0.join("config.toml").exists());
}

#[test]
fn doctor_names_the_folders() {
    let t = TempDir::new();
    let text = stdout(&xspace(&t.0, &["doctor"]));
    assert!(
        text.contains(&format!("XSpace {}", env!("CARGO_PKG_VERSION"))),
        "{text}"
    );
    assert!(text.contains("Settings folder"), "{text}");
    assert!(text.contains("Log folder"), "{text}");
}

#[test]
fn without_a_terminal_the_shell_points_to_the_commands() {
    let t = TempDir::new();
    let o = xspace(&t.0, &[]);
    assert_eq!(o.status.code(), Some(2));
    assert!(stdout(&o).contains("xspace doctor"));
}

#[test]
fn every_run_is_logged_with_listed_fields_only() {
    let t = TempDir::new();
    xspace(&t.0, &["about"]);
    let logs: Vec<_> = fs::read_dir(t.0.join("logs"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(logs.len(), 1);
    let text = fs::read_to_string(&logs[0]).unwrap();
    let lines: Vec<serde_json::Value> = text
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let events: Vec<_> = lines
        .iter()
        .map(|l| l["event"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(events, ["run", "end"]);
    assert_eq!(lines[0]["cmd"], "about");
    for line in &lines {
        for key in line.as_object().unwrap().keys() {
            assert!(
                xspace_core::log::FIELDS.contains(&key.as_str()),
                "unexpected field {key}"
            );
        }
    }
}
