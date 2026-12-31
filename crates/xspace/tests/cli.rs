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

#[path = "cli/photo.rs"]
mod photo;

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
fn the_update_check_can_be_turned_off() {
    let t = TempDir::new();
    assert!(stdout(&xspace(&t.0, &["settings"])).contains("update = on"));
    let o = xspace(&t.0, &["settings", "update", "off"]);
    assert!(o.status.success(), "{}", stdout(&o));
    let file = fs::read_to_string(t.0.join("config.toml")).unwrap();
    assert!(file.contains("[update]\ncheck = false"), "{file}");
    assert!(stdout(&xspace(&t.0, &["doctor"])).contains("Updates: the daily check is off."));
    let o = xspace(&t.0, &["settings", "update", "maybe"]);
    assert!(!o.status.success());
    assert!(stdout(&o).contains("Choose on or off"), "{}", stdout(&o));
}

#[test]
fn a_settings_file_that_cant_be_read_isnt_overwritten() {
    let t = TempDir::new();
    let broken = "[accounts.dreamstime]\nusername = 12345\n";
    fs::write(t.0.join("config.toml"), broken).unwrap();
    let o = xspace(&t.0, &["settings", "language", "id"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(stdout(&o).contains("can't be read"), "{}", stdout(&o));
    assert_eq!(fs::read_to_string(t.0.join("config.toml")).unwrap(), broken);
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

fn write(path: &Path, data: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, data).unwrap();
}

/// The start of a JPEG of this size, padded to `size` bytes: enough for its size to be read.
fn jpeg(width: u16, height: u16, channels: u8, size: usize) -> Vec<u8> {
    let mut out = vec![0xFF, 0xD8, 0xFF, 0xC0];
    out.extend_from_slice(&(8 + 3 * u16::from(channels)).to_be_bytes());
    out.push(8);
    out.extend_from_slice(&height.to_be_bytes());
    out.extend_from_slice(&width.to_be_bytes());
    out.push(channels);
    for c in 0..channels {
        out.extend_from_slice(&[c + 1, 0x11, 0]);
    }
    out.extend_from_slice(&[0xFF, 0xD9]);
    out.resize(size, 0);
    out
}

/// A folder with a file for each rule the preview shows.
fn batch(t: &TempDir) -> PathBuf {
    let batch = t.0.join("batch");
    write(&batch.join("big.jpg"), &jpeg(4000, 3000, 3, 1_200_000));
    write(&batch.join("small.jpg"), &jpeg(1000, 1000, 3, 1_200_000));
    write(&batch.join("cmyk.jpg"), &jpeg(4000, 3000, 4, 1_200_000));
    write(&batch.join("clip.mp4"), &vec![0; 2_000_000]);
    write(&batch.join("notes.txt"), b"x");
    write(&batch.join("more/extra.mp4"), b"x");
    batch
}

#[test]
fn the_command_line_names_ten_files_then_counts_the_rest() {
    let t = TempDir::new();
    let batch = t.0.join("batch");
    for i in 1..=12 {
        write(
            &batch.join(format!("small-{i:02}.jpg")),
            &jpeg(1000, 1000, 3, 1_200_000),
        );
    }
    let args = [
        "upload",
        batch.to_str().unwrap(),
        "--to",
        "shutterstock",
        "--dry-run",
    ];
    let text = stdout(&xspace(&t.0, &args));
    assert!(text.contains("small-10.jpg and 2 more"), "{text}");
    assert!(!text.contains("small-11.jpg"), "{text}");
}

#[test]
fn upload_previews_what_each_agency_would_take() {
    let t = TempDir::new();
    let batch = batch(&t);
    let args = [
        "upload",
        batch.to_str().unwrap(),
        "--to",
        "shutterstock,dreamstime",
        "--dry-run",
    ];
    let o = xspace(&t.0, &args);
    let text = stdout(&o);
    assert_eq!(o.status.code(), Some(0), "{text}");
    assert!(text.contains(": 5 files, 5.6 MB"), "{text}");
    assert!(
        text.contains("1 subfolder left out; add --subfolders"),
        "{text}"
    );
    let id = stdout(&xspace(
        &t.0,
        &[
            "--lang",
            "id",
            "upload",
            args[1],
            "--to",
            "shutterstock",
            "--dry-run",
        ],
    ));
    assert!(
        id.contains("1 subfolder tidak ikut; tambahkan --subfolders"),
        "{id}"
    );
    assert!(
        text.contains("Shutterstock: 3 files to send, 4.4 MB"),
        "{text}"
    );
    assert!(
        text.contains("✗ 1 file not sent: Shutterstock doesn't take .txt files\n  notes.txt"),
        "{text}"
    );
    assert!(
        text.contains("✗ 1 file not sent: under 4 MP\n  small.jpg"),
        "{text}"
    );
    assert!(
        text.contains("Dreamstime: 2 files to send, 3.2 MB"),
        "{text}"
    );
    assert!(
        text.contains("a grayscale or CMYK JPEG; Dreamstime takes RGB only\n  cmyk.jpg"),
        "{text}"
    );
    assert!(text.contains("under 3 MP\n  small.jpg"), "{text}");
    assert!(
        text.contains("Nothing was sent: this was a preview."),
        "{text}"
    );

    let mut id_args = vec!["--lang", "id"];
    id_args.extend(args);
    let id = stdout(&xspace(&t.0, &id_args));
    assert!(id.contains(": 5 berkas, 5,6 MB"), "{id}");
    assert!(id.contains("1 berkas tidak dikirim: di bawah 4 MP"), "{id}");
}

#[test]
fn dreamstime_csv_previews_only_the_rewritten_destination_and_keeps_metadata_private() {
    let t = TempDir::new();
    let video = t.0.join("batch/dawn.mp4");
    let csv = t.0.join("video rows.csv");
    let original = xspace_upload::testing::mp4();
    write(&video, &original);
    let rows = b"Filename,Title,Description,keywords\ndawn.mp4,Morning,Misty hills,sunrise;river\nextra.mp4,Spare,Other,trees";
    write(&csv, rows);
    let row = xspace_upload::metadata::match_csv(rows, &["dawn.mp4"])
        .unwrap()
        .videos
        .remove(0);
    let size = original.len() as u64;
    let sent = xspace_upload::metadata::mp4::prepare(&mut original.as_slice(), size, &row)
        .unwrap()
        .size;
    let m = xspace_core::i18n::Messages::new(xspace_core::i18n::Lang::En);
    let args = [
        "upload",
        video.to_str().unwrap(),
        "--to",
        "dreamstime,shutterstock",
        "--dreamstime-csv",
        csv.to_str().unwrap(),
        "--dry-run",
        "--yes",
    ];
    let o = xspace(&t.0, &args);
    assert_eq!(o.status.code(), Some(0), "{o:?}");
    let text = stdout(&o);
    assert!(
        text.contains(&format!("Dreamstime: 1 file to send, {}", m.size(sent))),
        "{text}"
    );
    assert!(
        text.contains(&format!("Shutterstock: 1 file to send, {}", m.size(size))),
        "{text}"
    );
    assert!(
        text.contains("video rows.csv")
            && text.contains("1 MP4 matched")
            && text.contains("1 unused row"),
        "{text}"
    );
    let mut id = vec!["--lang", "id"];
    id.extend(args);
    let id = stdout(&xspace(&t.0, &id));
    assert!(
        id.contains("1 MP4 cocok") && id.contains("1 baris tidak terpakai"),
        "{id}"
    );
    let logs: String = fs::read_dir(xspace_core::paths::logs_dir(&t.0))
        .unwrap()
        .map(|e| fs::read_to_string(e.unwrap().path()).unwrap())
        .collect();
    for value in ["Morning", "Misty hills", "sunrise", "extra.mp4"] {
        assert!(!text.contains(value) && !id.contains(value) && !logs.contains(value));
    }
    assert!(!logs.contains("dawn.mp4") && !logs.contains("video rows.csv"));
    assert!(!xspace_core::paths::uploads_dir(&t.0).exists());
    assert_eq!(fs::read(video).unwrap(), original);
    assert_eq!(fs::read(csv).unwrap(), rows);
}

#[test]
fn dreamstime_csv_failures_block_every_destination_even_with_yes() {
    let t = TempDir::new();
    let video = t.0.join("batch/dawn.mp4");
    let photo = t.0.join("batch/dawn.jpg");
    let csv = t.0.join("rows.csv");
    write(&video, &xspace_upload::testing::mp4());
    write(&photo, &jpeg(3000, 2000, 3, 1000));
    let run = |source: &Path, to: &str, flag: &str, lang: &str| {
        let o = xspace(
            &t.0,
            &[
                "--lang",
                lang,
                "upload",
                source.to_str().unwrap(),
                "--to",
                to,
                "--dreamstime-csv",
                csv.to_str().unwrap(),
                flag,
            ],
        );
        assert_eq!(o.status.code(), Some(2), "{o:?}");
        let text = stdout(&o);
        assert!(
            !text.contains("account") && !text.contains("Private title"),
            "{text}"
        );
        assert!(!xspace_core::paths::uploads_dir(&t.0).exists());
        text
    };
    assert!(run(&video, "shutterstock", "--yes", "en").contains("No MP4"));
    assert!(run(&photo, "dreamstime", "--dry-run", "en").contains("No MP4"));
    assert!(run(&video, "dreamstime", "--yes", "en").contains("read the CSV"));
    write(
        &csv,
        b"Filename,Title,Description,Keywords\ndawn.mp4,Private title,,clouds",
    );
    for flag in ["--dry-run", "--yes"] {
        let text = run(&video, "shutterstock,dreamstime", flag, "en");
        assert!(text.contains("line 2, column 3"), "{text}");
        let text = run(&video, "dreamstime", flag, "id");
        assert!(text.contains("baris 2, kolom 3"), "{text}");
    }
    write(
        &csv,
        b"Filename,Title,Description,Keywords\nother.mp4,Private title,Day,clouds",
    );
    let text = run(&video, "dreamstime", "--yes", "en");
    assert!(
        text.contains("No matching row") && text.contains("dawn.mp4"),
        "{text}"
    );
    write(
        &csv,
        b"Filename,Title,Description,Keywords\ndawn.mp4,Private title,Day,clouds",
    );
    write(&video, b"broken");
    let text = run(&video, "dreamstime", "--yes", "en");
    assert!(
        text.contains("Invalid MP4") && text.contains("dawn.mp4"),
        "{text}"
    );
    let original = xspace(
        &t.0,
        &[
            "upload",
            video.to_str().unwrap(),
            "--to",
            "dreamstime",
            "--dry-run",
        ],
    );
    assert_eq!(original.status.code(), Some(0));
    assert!(!stdout(&original).contains("CSV"));
}

#[test]
fn dry_run_explains_skips_and_all_never_retries_uncertain_files() {
    let t = TempDir::new();
    let folder = batch(&t).canonicalize().unwrap();
    let record = serde_json::json!({
        "id": 1, "created": 1, "completed": null,
        "sources": [{ "path": folder, "subfolders": false }],
        "targets": [["shutterstock"]],
        "files": { "shutterstock": [
            {"path": folder.join("big.jpg"), "size": 1200000, "status": "sent"},
            {"path": folder.join("clip.mp4"), "size": 2000000, "status": "unconfirmed"}
        ] }
    });
    let path = xspace_core::paths::uploads_dir(&t.0).join("upload-1.json");
    write(&path, &serde_json::to_vec(&record).unwrap());
    let mut args = vec![
        "upload",
        folder.to_str().unwrap(),
        "--to",
        "shutterstock",
        "--dry-run",
    ];
    let rest = stdout(&xspace(&t.0, &args));
    assert!(
        rest.contains("Already sent: 1") && rest.contains("Delivery uncertain: 1"),
        "{rest}"
    );
    assert!(rest.contains("Shutterstock: 1 file to send"), "{rest}");
    assert!(rest.contains("Check with the agency first"), "{rest}");
    args.push("--all");
    let all = stdout(&xspace(&t.0, &args));
    assert!(
        all.contains("Shutterstock: 2 files to send") && all.contains("Delivery uncertain: 1"),
        "{all}"
    );
    assert_eq!(
        fs::read(&path).unwrap(),
        serde_json::to_vec(&record).unwrap()
    );
    assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
}

#[test]
fn upload_takes_subfolders_when_asked() {
    let t = TempDir::new();
    let batch = batch(&t);
    let o = xspace(
        &t.0,
        &[
            "upload",
            batch.to_str().unwrap(),
            "--to",
            "vecteezy",
            "--subfolders",
            "--dry-run",
        ],
    );
    let text = stdout(&o);
    assert!(text.contains(": 6 files"), "{text}");
    assert!(!text.contains("left out"), "{text}");
    // Vecteezy refuses files under 1 MB, whatever their kind. Names in subfolders
    // are shown with the system's separator.
    let extra = format!("more{}extra.mp4", std::path::MAIN_SEPARATOR);
    assert!(
        text.contains(&format!("✗ 1 file not sent: smaller than 1 MB\n  {extra}")),
        "{text}"
    );
}

#[test]
fn upload_refuses_unknown_agencies_and_missing_folders() {
    let t = TempDir::new();
    let batch = batch(&t);
    let o = xspace(
        &t.0,
        &[
            "upload",
            batch.to_str().unwrap(),
            "--to",
            "pixta",
            "--dry-run",
        ],
    );
    assert_eq!(o.status.code(), Some(2));
    assert!(
        stdout(&o).contains(
            "There's no agency pixta. Choose from adobe, dreamstime, shutterstock, vecteezy."
        ),
        "{}",
        stdout(&o)
    );
    let o = xspace(
        &t.0,
        &[
            "upload",
            batch.to_str().unwrap(),
            "--to",
            "vecteezy,,",
            "--dry-run",
        ],
    );
    assert_eq!(o.status.code(), Some(0), "{}", stdout(&o));
    let o = xspace(&t.0, &["upload", batch.to_str().unwrap(), "--to", ","]);
    assert_eq!(o.status.code(), Some(2));
    assert!(
        stdout(&o).contains("Choose at least one agency with --to"),
        "{}",
        stdout(&o)
    );
    let missing = t.0.join("nope");
    let o = xspace(
        &t.0,
        &[
            "upload",
            missing.to_str().unwrap(),
            "--to",
            "vecteezy",
            "--dry-run",
        ],
    );
    assert_eq!(o.status.code(), Some(2));
    let text = stdout(&o);
    assert!(text.contains("nope: not found"), "{text}");
    assert!(text.contains("No files found."), "{text}");
}

#[test]
fn upload_without_a_terminal_requires_yes_and_dry_run_always_wins() {
    let t = TempDir::new();
    let batch = batch(&t);
    let o = xspace(
        &t.0,
        &["upload", batch.to_str().unwrap(), "--to", "shutterstock"],
    );
    assert_eq!(o.status.code(), Some(0));
    assert!(
        stdout(&o).contains("Without a terminal, add --yes to send."),
        "{}",
        stdout(&o)
    );
    let mut args = vec![
        "upload",
        batch.to_str().unwrap(),
        "--to",
        "shutterstock",
        "--yes",
    ];
    let o = xspace(&t.0, &args);
    assert_eq!(o.status.code(), Some(2));
    assert!(stdout(&o).contains("No Shutterstock account"));
    args.push("--dry-run");
    let o = xspace(&t.0, &args);
    assert_eq!(o.status.code(), Some(0));
    assert!(stdout(&o).contains("Nothing was sent: this was a preview."));
    assert!(!xspace_core::paths::uploads_dir(&t.0).exists());
}

// Only paths that never reach the system's credential store: tests must not
// write to the Keychain of the machine they run on.
#[test]
fn accounts_lists_each_agency_and_how_to_add_one() {
    let t = TempDir::new();
    let o = xspace(&t.0, &["accounts"]);
    assert_eq!(o.status.code(), Some(0));
    let text = stdout(&o);
    assert!(text.contains("Agency accounts"), "{text}");
    assert!(text.contains("Shutterstock: not set"), "{text}");
    assert!(text.contains("xspace accounts add <agency>"), "{text}");
}

#[test]
fn accounts_add_needs_a_password_it_can_read() {
    let t = TempDir::new();
    let o = xspace(
        &t.0,
        &["accounts", "add", "vecteezy", "--username", "someone"],
    );
    assert_eq!(o.status.code(), Some(2));
    assert!(
        stdout(&o).contains("Give the password with --password-stdin"),
        "{}",
        stdout(&o)
    );
    assert!(!t.0.join("config.toml").exists());
    let o = xspace(&t.0, &["accounts", "add", "pixta", "--username", "x"]);
    assert_eq!(o.status.code(), Some(2));
    assert!(
        stdout(&o).contains("There's no agency pixta"),
        "{}",
        stdout(&o)
    );
}

#[test]
fn an_empty_password_from_stdin_is_refused() {
    let t = TempDir::new();
    let o = xspace(
        &t.0,
        &[
            "accounts",
            "add",
            "vecteezy",
            "--username",
            "someone",
            "--password-stdin",
        ],
    );
    assert_eq!(o.status.code(), Some(2));
    assert!(
        stdout(&o).contains("Fill in the password."),
        "{}",
        stdout(&o)
    );
    assert!(!t.0.join("config.toml").exists());
}

#[test]
fn accounts_test_needs_an_account() {
    let t = TempDir::new();
    let o = xspace(&t.0, &["accounts", "test", "vecteezy"]);
    assert_eq!(o.status.code(), Some(2));
    assert!(
        stdout(&o).contains(
            "There's no Vecteezy account to try. Add one with xspace accounts add vecteezy."
        ),
        "{}",
        stdout(&o)
    );
    let o = xspace(&t.0, &["accounts", "test", "pixta"]);
    assert_eq!(o.status.code(), Some(2));
    assert!(
        stdout(&o).contains("There's no agency pixta"),
        "{}",
        stdout(&o)
    );
}

#[test]
fn accounts_remove_says_when_there_is_nothing_to_remove() {
    let t = TempDir::new();
    let o = xspace(&t.0, &["accounts", "remove", "dreamstime"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(
        stdout(&o).contains("There's no Dreamstime account to remove."),
        "{}",
        stdout(&o)
    );
}
