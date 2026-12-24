// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! What XSpace ran and how it ended, one JSON line per event in
//! `logs/YYYY-MM.jsonl` (UTC months), kept for 12 months. Only the fields in
//! `FIELDS` are written, so a path, a name or a password can't slip in by
//! accident, and a log that can't be written never stops a command.

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use serde_json::{Map, Value, json};

use crate::{paths, time};

/// The fields a log line may carry. `reason` is a fixed code and `code` a
/// server's reply or status code, never the server's text, which can hold
/// names. For a file held to be checked, `cause` is why its transfer broke off
/// and `found` what the server then had under its name.
pub const FIELDS: &[&str] = &[
    "v", "at", "event", "session", "cmd", "rc", "dur_ms", "version", "os", "arch", "lang", "lvl",
    "agency", "stage", "reason", "code", "tls", "files", "bytes", "bps", "attempt", "resumed",
    "by_size", "trickled", "cause", "found",
];

/// Log files older than this many months are removed when a session starts.
pub const KEEP_MONTHS: i64 = 12;

pub struct Log {
    dir: Option<PathBuf>,
    session: String,
}

impl Log {
    /// A log for this run. `config_dir` is None when the system has no folder for XSpace;
    /// nothing is written then.
    pub fn open(config_dir: Option<&Path>) -> Log {
        let secs = time::now_ms() / 1000;
        let session = format!("{}-{}", time::stamp(secs), std::process::id());
        let log = Log {
            dir: config_dir.map(paths::logs_dir),
            session,
        };
        log.prune(secs);
        log
    }

    pub fn session(&self) -> &str {
        &self.session
    }

    pub fn dir(&self) -> Option<&Path> {
        self.dir.as_deref()
    }

    pub fn event(&self, event: &str, fields: &[(&str, Value)]) {
        let Some(dir) = &self.dir else { return };
        let now = time::now_ms();
        let mut line = Map::new();
        line.insert("v".into(), json!(1));
        line.insert("at".into(), json!(now as f64 / 1000.0));
        line.insert("event".into(), json!(event));
        line.insert("session".into(), json!(self.session));
        for (name, value) in fields {
            if FIELDS.contains(name) {
                line.insert((*name).into(), value.clone());
            }
        }
        let mut text = Value::Object(line).to_string();
        text.push('\n');
        let file = dir.join(format!("{}.jsonl", time::month_key(now / 1000)));
        let _ = paths::ensure_private_dir(dir)
            .and_then(|()| paths::open_private(&file, true))
            .and_then(|mut f| f.write_all(text.as_bytes()));
    }

    fn prune(&self, now_secs: i64) {
        let Some(dir) = &self.dir else { return };
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        let now = time::civil(now_secs);
        let current = now.year * 12 + i64::from(now.month) - 1;
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(stem) = name.to_str().and_then(|n| n.strip_suffix(".jsonl")) else {
                continue;
            };
            let Some((y, m)) = stem.split_once('-') else {
                continue;
            };
            let (Ok(y), Ok(m)) = (y.parse::<i64>(), m.parse::<i64>()) else {
                continue;
            };
            if (1..=12).contains(&m) && current - (y * 12 + m - 1) >= KEEP_MONTHS {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
}

/// Saves a crash report as `crash/<session>.txt` and returns its path. It holds
/// the version, the system and the panic's message and place, nothing else.
pub fn save_crash_report(
    config_dir: &Path,
    session: &str,
    message: &str,
    location: &str,
) -> Option<PathBuf> {
    let dir = paths::crash_dir(config_dir);
    let path = dir.join(format!("{session}.txt"));
    let text = format!(
        "XSpace {}\nsystem: {} {}\nsession: {session}\n\n{message}\nat {location}\n",
        crate::VERSION,
        std::env::consts::OS,
        std::env::consts::ARCH,
    );
    paths::ensure_private_dir(&dir).ok()?;
    paths::write_private(&path, text.as_bytes()).ok()?;
    Some(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::tests::TempDir;

    fn lines(dir: &Path) -> Vec<Value> {
        let logs = paths::logs_dir(dir);
        let mut out = Vec::new();
        for entry in fs::read_dir(logs).unwrap() {
            for line in fs::read_to_string(entry.unwrap().path()).unwrap().lines() {
                out.push(serde_json::from_str(line).unwrap());
            }
        }
        out
    }

    #[test]
    fn only_listed_fields_are_written() {
        let t = TempDir::new();
        let log = Log::open(Some(&t.0));
        log.event(
            "run",
            &[
                ("cmd", json!("doctor")),
                ("password", json!("hunter2")),
                ("path", json!("/tmp/x")),
            ],
        );
        let written = lines(&t.0);
        assert_eq!(written.len(), 1);
        let line = written[0].as_object().unwrap();
        assert_eq!(line["event"], "run");
        assert_eq!(line["cmd"], "doctor");
        assert!(
            line.keys().all(|k| FIELDS.contains(&k.as_str())),
            "{line:?}"
        );
    }

    #[test]
    fn old_months_are_removed_and_recent_ones_kept() {
        let t = TempDir::new();
        let logs = paths::logs_dir(&t.0);
        fs::create_dir_all(&logs).unwrap();
        for name in [
            "2025-11.jsonl",
            "2025-12.jsonl",
            "2026-01.jsonl",
            "notes.txt",
        ] {
            fs::write(logs.join(name), "").unwrap();
        }
        let log = Log {
            dir: Some(logs.clone()),
            session: "s".into(),
        };
        // 2026-12-19 12:00 UTC: twelve months back is December 2025.
        log.prune(1_797_681_600);
        let mut left: Vec<_> = fs::read_dir(&logs)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(left, ["2026-01.jsonl", "notes.txt"]);
    }

    #[test]
    fn crash_reports_land_in_the_crash_folder() {
        let t = TempDir::new();
        let path =
            save_crash_report(&t.0, "20261219T000000Z-1", "boom", "src/main.rs:1:1").unwrap();
        assert!(path.starts_with(paths::crash_dir(&t.0)));
        assert!(fs::read_to_string(path).unwrap().contains("boom"));
    }
}
