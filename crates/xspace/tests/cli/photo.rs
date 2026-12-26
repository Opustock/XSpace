// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

use super::{TempDir, stdout, write, xspace};
use jpeg_encoder::{ColorType, Encoder};
use std::{
    fs,
    path::{Path, PathBuf},
};
use xspace_photo::{Dimensions, Size, preview};

fn jpeg() -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut encoder = Encoder::new(&mut bytes, 97);
    encoder
        .add_app_segment(11, b"private original description".to_vec())
        .unwrap();
    encoder
        .encode(&[95; 32 * 24 * 3], 32, 24, ColorType::Rgb)
        .unwrap();
    bytes
}

fn folder(t: &TempDir) -> PathBuf {
    let path = t.0.canonicalize().unwrap().join("private batch");
    fs::create_dir(&path).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    path
}

fn logs(t: &TempDir) -> String {
    fs::read_dir(t.0.join("logs"))
        .unwrap()
        .map(|item| fs::read_to_string(item.unwrap().path()).unwrap())
        .collect()
}

fn check_copy(path: &Path) {
    let bytes = fs::read(path).unwrap();
    let p = preview(&bytes, Size::Original).unwrap();
    assert_eq!(
        p.original,
        Dimensions {
            width: 32,
            height: 24
        }
    );
    assert!(!p.assumed_srgb);
    assert!(!String::from_utf8_lossy(&bytes).contains("private original description"));
}

#[test]
fn dry_run_wins_over_yes_in_both_languages_and_only_reads_headers() {
    let t = TempDir::new();
    let dir = folder(&t);
    let mut large = jpeg();
    let frame = large.windows(2).position(|p| p == [0xff, 0xc0]).unwrap();
    large[frame + 5..frame + 7].copy_from_slice(&6120u16.to_be_bytes());
    large[frame + 7..frame + 9].copy_from_slice(&10880u16.to_be_bytes());
    write(&dir.join("landscape.JPG"), &large);
    write(&dir.join("nested").join("omit.jpg"), b"not a JPEG");
    let out = dir.join("custom output");
    for (lang, ready, preview_note) in [
        ("en", "To resize: 1", "Preview only"),
        ("id", "Diperkecil: 1", "Hanya pratinjau"),
    ] {
        let o = xspace(
            &t.0,
            &[
                "--lang",
                lang,
                "photo",
                dir.to_str().unwrap(),
                "--output",
                out.to_str().unwrap(),
                "--max-mp",
                "50",
                "--yes",
                "--dry-run",
            ],
        );
        let text = stdout(&o);
        assert_eq!(o.status.code(), Some(0), "{text}");
        for needle in [
            ready,
            preview_note,
            "landscape.JPG",
            "10880×6120 → 9428×5303",
            "custom output",
            "sRGB",
        ] {
            assert!(text.contains(needle), "missing {needle}: {text}");
        }
        assert!(!text.contains("omit.jpg"));
        assert!(!out.exists());
    }
    assert_eq!(fs::read(dir.join("landscape.JPG")).unwrap(), large);
    assert!(!logs(&t).contains("photo_start"));
}

#[test]
fn scripts_must_confirm_and_existing_copies_are_never_replaced() {
    let t = TempDir::new();
    let dir = folder(&t);
    let file = dir.join("private source.JpEg");
    let src = file.to_str().unwrap();
    let dest = dir.join("Edited").join(file.file_name().unwrap());
    let image = jpeg();
    write(&file, &image);
    write(&dir.join("unselected.jpg"), &image);
    let dry = xspace(&t.0, &["photo", src, "--dry-run", "--yes"]);
    assert!(dry.status.success());
    assert!(!dir.join("Edited").exists());
    let o = xspace(&t.0, &["photo", src]);
    assert_eq!(o.status.code(), Some(2));
    assert!(stdout(&o).contains("--yes"));
    assert!(!dir.join("Edited").exists());
    let o = xspace(&t.0, &["photo", src, "--yes"]);
    let text = stdout(&o);
    assert!(o.status.success(), "{text}");
    for s in [
        "Processing 1 of 1",
        "Saved: 1",
        "32×24 → 32×24",
        "not the original metadata",
    ] {
        assert!(text.contains(s), "{text}");
    }
    check_copy(&dest);
    assert!(!dir.join("Edited").join("unselected.jpg").exists());
    write(&dest, b"an unrelated file");
    let o = xspace(&t.0, &["photo", src, "--yes"]);
    assert!(o.status.success());
    assert!(stdout(&o).contains("Already there: 1"));
    assert_eq!(fs::read(dest).unwrap(), b"an unrelated file");
    assert_eq!(fs::read(file).unwrap(), image);
    assert!(!t.0.join("uploads").exists());
    let log = logs(&t);
    for private in [
        "private batch",
        "private source",
        "private original",
        "Edited",
        "JpEg",
    ] {
        assert!(!log.contains(private));
    }
    assert_eq!(log.matches("photo_start").count(), 1);
    assert_eq!(log.matches("photo_end").count(), 1);
    for row in log.lines() {
        let line: serde_json::Value = serde_json::from_str(row).unwrap();
        assert!(
            line.as_object()
                .unwrap()
                .keys()
                .all(|key| xspace_core::log::FIELDS.contains(&key.as_str()))
        );
    }
}

#[test]
fn mixed_batches_only_process_valid_jpegs_and_exit_nonzero() {
    let t = TempDir::new();
    let dir = folder(&t);
    let out = dir.join("Edited-50MP");
    write(&dir.join("one.jpg"), &jpeg());
    write(&dir.join("two.jpg"), b"not a jpeg");
    write(&dir.join("notes.txt"), b"notes");
    let o = xspace(
        &t.0,
        &[
            "photo",
            dir.to_str().unwrap(),
            "--max-mp",
            "50",
            "--yes",
            "--lang",
            "id",
        ],
    );
    let text = stdout(&o);
    assert_eq!(o.status.code(), Some(1), "{text}");
    for s in [
        "Berkas lain: 1",
        "Ditolak: 1",
        "Memproses 1 dari 1",
        "Tersimpan: 1",
        "Gagal: 1",
        "JPEG rusak",
    ] {
        assert!(text.contains(s), "{s}: {text}");
    }
    check_copy(&out.join("one.jpg"));
    assert_eq!(out.read_dir().unwrap().count(), 1);
}

#[test]
fn bad_arguments_and_source_aliases_cannot_write_even_with_yes() {
    let t = TempDir::new();
    let dir = folder(&t);
    let src = dir.to_str().unwrap();
    let file = dir.join("x.png");
    write(&file, &jpeg());
    let other = file.to_str().unwrap();
    let empty = xspace(&t.0, &["photo", src, "--yes"]);
    assert_eq!(empty.status.code(), Some(2));
    assert!(stdout(&empty).contains("No JPEG files"));
    write(&dir.join("valid.jpg"), &jpeg());
    for args in [
        vec!["photo", other, "--yes"],
        vec!["photo", src, "--max-mp", "51", "--yes"],
        vec!["photo", src, other, "--yes"],
        vec!["photo", src, "--output", src, "--yes"],
    ] {
        let output = xspace(&t.0, &args);
        assert_eq!(
            output.status.code(),
            Some(2),
            "{args:?}: {}",
            stdout(&output)
        );
    }
    assert_eq!(dir.read_dir().unwrap().count(), 2);
    assert!(!logs(&t).contains("photo_start"));
}

#[test]
fn an_explicit_output_folder_is_used_and_the_default_is_left_alone() {
    let t = TempDir::new();
    let dir = folder(&t);
    let out = dir.join("ready copies");
    write(&dir.join("x.jpg"), &jpeg());
    let o = xspace(
        &t.0,
        &[
            "photo",
            dir.to_str().unwrap(),
            "--yes",
            "--output",
            out.to_str().unwrap(),
        ],
    );
    assert!(o.status.success(), "{}", stdout(&o));
    check_copy(&out.join("x.jpg"));
    assert!(!dir.join("Edited").exists());
}

#[test]
fn photo_help_lists_all_options() {
    let t = TempDir::new();
    let o = xspace(&t.0, &["photo", "--help"]);
    assert!(o.status.success());
    let text = stdout(&o);
    for flag in ["--output", "--max-mp", "--dry-run", "--yes"] {
        assert!(text.contains(flag), "{text}");
    }
}
