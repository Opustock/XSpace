// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Telling the shell's user that a newer version is out. The shell asks
//! GitHub at most once a day, and XSpace never downloads or runs anything
//! itself: the line says how to update.

use std::{
    fs, io,
    path::Path,
    sync::mpsc::{self, TryRecvError},
    time::Duration,
};

use serde::{Deserialize, Serialize};
use xspace_core::{config::LoadStatus, paths, time};
use xspace_upload::release;

use crate::{
    context::Ctx,
    output::{OutLine, Output, Tone, out},
};

const VERSION: &str = env!("CARGO_PKG_VERSION");
/// How long the shell waits for GitHub's answer.
const LIMIT: Duration = Duration::from_secs(5);
/// Where the README says how to install, which is also how to update. A
/// link stays whole where a long command would be broken across lines.
const INSTALL: &str = "https://github.com/Opustock/XSpace#install";
const DAY_MS: i64 = 24 * 60 * 60 * 1000;
/// Around the year 5000: past any real clock, and far from overflowing.
const MAX_MS: i64 = 100_000_000_000_000;

#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Seen {
    /// When GitHub was last asked, answer or not.
    asked_ms: i64,
    /// When it last answered, and the latest version it named then.
    answered_ms: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    latest: Option<String>,
}

impl Seen {
    /// What the file says, or nothing when it says something no clock could.
    fn read(dir: &Path) -> Seen {
        let seen: Seen = fs::read(paths::update_file(dir))
            .ok()
            .and_then(|data| serde_json::from_slice(&data).ok())
            .unwrap_or_default();
        let real = |ms: i64| (0..=MAX_MS).contains(&ms);
        if real(seen.asked_ms) && real(seen.answered_ms) {
            seen
        } else {
            Seen::default()
        }
    }

    fn write(&self, dir: &Path) -> io::Result<()> {
        let data = serde_json::to_vec(self).map_err(io::Error::other)?;
        paths::write_private(&paths::update_file(dir), &data)
    }

    /// Only a version: the file may have been edited.
    fn latest(&self) -> Option<&str> {
        self.latest.as_deref().filter(|v| release::is_version(v))
    }
}

/// A check running on a thread of its own.
pub struct Check {
    done: mpsc::Receiver<Option<String>>,
}

impl Check {
    /// What to show once the check is done, maybe nothing. None until then.
    pub fn poll(&self, ctx: &Ctx) -> Option<Output> {
        match self.done.try_recv() {
            Ok(_) if !enabled(ctx) => Some(Vec::new()),
            Ok(latest) => Some(notice(ctx, latest.as_deref()).into_iter().collect()),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Vec::new()),
        }
    }
}

/// Whether the shell may ask GitHub: on unless turned off, and off while the
/// settings file can't be read, since it may say off.
pub fn enabled(ctx: &Ctx) -> bool {
    !matches!(ctx.config_status, LoadStatus::Unreadable(_)) && ctx.config.update_check()
}

/// At the shell's start: what a check under a day old found, or a check to
/// run now.
pub fn start(ctx: &Ctx) -> (Output, Option<Check>) {
    let Some(trust) = ctx.trust() else {
        return (Vec::new(), None);
    };
    start_with(ctx, time::now_ms(), move || release::latest(&trust, LIMIT))
}

fn start_with(
    ctx: &Ctx,
    now: i64,
    ask: impl FnOnce() -> Result<Option<String>, release::Error> + Send + 'static,
) -> (Output, Option<Check>) {
    let Some(dir) = ctx.dir.clone() else {
        return (Vec::new(), None);
    };
    if !enabled(ctx) {
        return (Vec::new(), None);
    }
    let seen = Seen::read(&dir);
    // A clock set back makes the last check look recent: then it's asked again.
    if (0..DAY_MS).contains(&now.saturating_sub(seen.asked_ms)) {
        return (notice(ctx, seen.latest()).into_iter().collect(), None);
    }
    // Counted before asking, so neither a shell closed at once nor one
    // started meanwhile asks again within the day; and never asked when it
    // can't be counted.
    let asked = Seen {
        asked_ms: now,
        ..seen
    };
    if asked.write(&dir).is_err() {
        return (notice(ctx, asked.latest()).into_iter().collect(), None);
    }
    let (send, done) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("xspace-update".to_owned())
        .spawn(move || {
            let latest = match ask() {
                Ok(latest) => {
                    let heard = Seen {
                        asked_ms: now,
                        answered_ms: now,
                        latest,
                    };
                    let _ = heard.write(&dir);
                    heard.latest
                }
                // What was known stays, so a day offline hides no newer version.
                Err(_) => asked.latest,
            };
            let _ = send.send(latest.filter(|v| release::is_version(v)));
        });
    (Vec::new(), spawned.ok().map(|_| Check { done }))
}

/// The line saying that `latest` is out, when it's newer than this version.
fn notice(ctx: &Ctx, latest: Option<&str>) -> Option<OutLine> {
    let latest = latest.filter(|latest| release::newer(latest, VERSION))?;
    let exe = std::env::current_exe().and_then(|p| p.canonicalize()).ok();
    let key = if brewed(exe.as_deref()) {
        // With the full name: Homebrew may look for new formulae only once a
        // day before upgrading a short one.
        "update.brew"
    } else {
        "update.script"
    };
    let text = ctx.msgs.fmt(
        key,
        &[("version", latest), ("current", VERSION), ("url", INSTALL)],
    );
    Some(out(Tone::Warn, text))
}

/// A binary that Homebrew installed: it keeps each formula under
/// Cellar/<name>, whatever its prefix.
fn brewed(exe: Option<&Path>) -> bool {
    exe.is_some_and(|exe| {
        let parts: Vec<_> = exe.components().map(|c| c.as_os_str()).collect();
        parts
            .windows(2)
            .any(|w| w[0] == "Cellar" && w[1] == "xspace")
    })
}

/// A day as `2026-12-20`: the minute a shell started isn't for a pasted
/// report.
fn day(ms: i64) -> String {
    let c = time::civil(ms.div_euclid(1000));
    format!("{:04}-{:02}-{:02}", c.year, c.month, c.day)
}

/// What the shell's last check heard, for `/doctor`, which never asks GitHub
/// itself.
pub fn doctor(ctx: &Ctx) -> OutLine {
    let m = &ctx.msgs;
    let seen = match &ctx.dir {
        _ if matches!(ctx.config_status, LoadStatus::Unreadable(_)) => {
            return out(Tone::Dim, m.get("doctor.update_unreadable"));
        }
        Some(dir) if ctx.config.update_check() => Seen::read(dir),
        _ => return out(Tone::Dim, m.get("doctor.update_off")),
    };
    if seen.answered_ms == 0 {
        return out(Tone::Dim, m.get("doctor.update_never"));
    }
    if let Some(line) = notice(ctx, seen.latest()) {
        return line;
    }
    let date = day(seen.answered_ms);
    match seen.latest() {
        Some(latest) => out(
            Tone::Ok,
            m.fmt(
                "doctor.update_latest",
                &[("version", latest), ("date", &date)],
            ),
        ),
        None => out(Tone::Dim, m.fmt("doctor.update_none", &[("date", &date)])),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::tests::TempDir;
    use ratatui::widgets::{Paragraph, Wrap};
    use std::{path::PathBuf, time::Instant};
    use xspace_core::{
        config::Update,
        i18n::{Lang, Messages},
    };

    const HOUR: i64 = 60 * 60 * 1000;
    const NOW: i64 = 100 * DAY_MS;

    fn ctx(t: &TempDir) -> Ctx {
        Ctx::new(Some(t.0.clone()), Some("en_US".into()), None)
    }

    fn remember(t: &TempDir, seen: &Seen) {
        let data = serde_json::to_vec(seen).unwrap();
        paths::write_private(&paths::update_file(&t.0), &data).unwrap();
    }

    fn known(latest: &str, at: i64) -> Seen {
        Seen {
            asked_ms: at,
            answered_ms: at,
            latest: Some(latest.into()),
        }
    }

    fn settle(check: Option<Check>, ctx: &Ctx) -> Output {
        let check = check.expect("a check was started");
        let deadline = Instant::now() + std::time::Duration::from_secs(30);
        loop {
            if let Some(said) = check.poll(ctx) {
                return said;
            }
            assert!(Instant::now() < deadline, "the check didn't end");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[test]
    fn a_newer_version_is_told_with_how_to_update_once_a_day() {
        let t = TempDir::new();
        let ctx = ctx(&t);
        let (said, check) = start_with(&ctx, NOW, || Ok(Some("9.0.0".into())));
        assert!(said.is_empty());
        let said = settle(check, &ctx);
        let start = format!(
            "XSpace 9.0.0 is out; this is {VERSION}. To update, run the install command again: {INSTALL}"
        );
        assert!(said[0].text.starts_with(&start), "{}", said[0].text);
        assert_eq!(said[0].tone, Tone::Warn);
        // Within a day it's told again from what was heard, without asking.
        let (said, check) = start_with(&ctx, NOW + 23 * HOUR, || panic!("asked twice"));
        assert!(check.is_none());
        assert!(said[0].text.starts_with(&start));
        let (said, check) = start_with(&ctx, NOW + 24 * HOUR, || Ok(Some(VERSION.into())));
        assert!(said.is_empty());
        assert!(
            settle(check, &ctx).is_empty(),
            "nothing to tell when up to date"
        );
    }

    #[test]
    fn a_failed_check_waits_a_day_and_keeps_what_was_known() {
        let t = TempDir::new();
        let ctx = ctx(&t);
        let before = NOW - 2 * DAY_MS;
        remember(&t, &known("9.0.0", before));
        let (_, check) = start_with(&ctx, NOW, || Err(release::Error::Timeout));
        assert!(settle(check, &ctx)[0].text.contains("9.0.0"));
        assert_eq!(
            Seen::read(&t.0),
            Seen {
                asked_ms: NOW,
                ..known("9.0.0", before)
            }
        );
        assert!(
            start_with(&ctx, NOW + HOUR, || panic!("asked again"))
                .1
                .is_none()
        );
        // A clock set back asks again, and no release named clears the old one.
        let (_, check) = start_with(&ctx, NOW - HOUR, || Ok(None));
        assert!(settle(check, &ctx).is_empty());
        assert_eq!(Seen::read(&t.0).latest, None);
    }

    #[test]
    fn a_check_is_counted_before_it_asks() {
        let t = TempDir::new();
        let ctx = ctx(&t);
        let (release, gate) = mpsc::channel::<()>();
        let (_, first) = start_with(&ctx, NOW, move || {
            let _ = gate.recv();
            Ok(Some("9.0.0".into()))
        });
        assert_eq!(Seen::read(&t.0).asked_ms, NOW);
        let (_, second) = start_with(&ctx, NOW + 60_000, || panic!("asked twice"));
        assert!(second.is_none());
        drop(release);
        assert!(settle(first, &ctx)[0].text.contains("9.0.0"));
        // Where it can't be counted, it isn't asked.
        let t = TempDir::new();
        fs::create_dir(paths::update_file(&t.0)).unwrap();
        let ctx = super::tests::ctx(&t);
        assert!(start_with(&ctx, NOW, || panic!("asked")).1.is_none());
    }

    #[test]
    fn times_no_clock_could_give_are_ignored() {
        let t = TempDir::new();
        let ctx = ctx(&t);
        remember(
            &t,
            &Seen {
                asked_ms: i64::MIN,
                answered_ms: i64::MAX,
                latest: Some("9.0.0".into()),
            },
        );
        assert_eq!(
            doctor(&ctx).text,
            "Updates: no answer from GitHub yet; the shell asks once a day."
        );
        let (said, check) = start_with(&ctx, NOW, || Ok(None));
        assert!(said.is_empty());
        assert!(settle(check, &ctx).is_empty());
    }

    #[test]
    fn turned_off_it_neither_asks_nor_tells() {
        let t = TempDir::new();
        let mut ctx = ctx(&t);
        remember(&t, &known("9.0.0", NOW));
        ctx.config.update = Some(Update { check: Some(false) });
        for now in [NOW, NOW + 2 * DAY_MS] {
            let (said, check) = start_with(&ctx, now, || panic!("asked while off"));
            assert!(said.is_empty() && check.is_none());
        }
        assert_eq!(doctor(&ctx).text, "Updates: the daily check is off.");
        // Turned off while a check runs: what it hears isn't told.
        let t = TempDir::new();
        let mut ctx = super::tests::ctx(&t);
        let (_, check) = start_with(&ctx, NOW, || Ok(Some("9.0.0".into())));
        ctx.config.update = Some(Update { check: Some(false) });
        assert!(settle(check, &ctx).is_empty());
    }

    #[test]
    fn a_settings_file_that_cant_be_read_keeps_it_off() {
        let t = TempDir::new();
        let mut ctx = ctx(&t);
        remember(&t, &known("9.0.0", 1));
        ctx.config_status = LoadStatus::Unreadable("bad".into());
        let (said, check) = start_with(&ctx, NOW, || panic!("asked"));
        assert!(said.is_empty() && check.is_none());
        assert_eq!(
            doctor(&ctx).text,
            "Updates: not checked while the settings file can't be read."
        );
    }

    #[test]
    fn only_a_version_from_the_file_reaches_the_screen() {
        let t = TempDir::new();
        let ctx = ctx(&t);
        remember(&t, &known("9.0.0\u{1b}]0;hi\u{7}", NOW));
        let (said, check) = start_with(&ctx, NOW, || panic!("asked"));
        assert!(said.is_empty() && check.is_none());
        let line = doctor(&ctx).text;
        assert!(
            !line.contains('\u{1b}') && !line.contains("9.0.0"),
            "{line}"
        );
    }

    #[test]
    fn doctor_tells_what_github_last_answered() {
        let t = TempDir::new();
        let ctx = ctx(&t);
        assert_eq!(
            doctor(&ctx).text,
            "Updates: no answer from GitHub yet; the shell asks once a day."
        );
        remember(&t, &known(VERSION, 1));
        assert_eq!(
            doctor(&ctx).text,
            format!("Updates: the latest release is {VERSION}, as of 1970-01-01.")
        );
        remember(&t, &known("9.0.0", 1));
        assert!(doctor(&ctx).text.starts_with("XSpace 9.0.0 is out"));
        remember(
            &t,
            &Seen {
                latest: None,
                ..known("", DAY_MS)
            },
        );
        assert_eq!(
            doctor(&ctx).text,
            "Updates: GitHub had no release yet, as of 1970-01-02."
        );
    }

    #[test]
    fn homebrew_installs_are_updated_with_brew() {
        let cellar = PathBuf::from("/opt/homebrew/Cellar/xspace/0.1.0/bin/xspace");
        assert!(brewed(Some(&cellar)));
        for other in ["/srv/bin/xspace", "/srv/Cellar/other/bin/xspace"] {
            assert!(!brewed(Some(Path::new(other))), "{other}");
        }
        assert!(!brewed(None));
        let t = TempDir::new();
        let ctx = ctx(&t);
        let said = notice(&ctx, Some("9.0.0")).unwrap().text;
        assert!(said.ends_with(&format!(": {INSTALL}")), "{said}");
    }

    #[test]
    fn homebrews_command_stays_on_one_line() {
        for lang in [Lang::En, Lang::Id] {
            let versions = [("version", "0.2.0"), ("current", "0.1.0")];
            let line = out(
                Tone::Warn,
                Messages::new(lang).fmt("update.brew", &versions),
            );
            assert!(line.text.ends_with(": brew upgrade opustock/tap/xspace"));
            // As the shell prints it, on a terminal of the usual width.
            let shown = Paragraph::new(line.to_line(false)).wrap(Wrap { trim: false });
            assert_eq!(shown.line_count(80), 1, "{}", line.text);
        }
    }
}
