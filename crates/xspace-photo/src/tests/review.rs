// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

use std::{
    fs::{self, File, FileTimes},
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
    time::{Duration, SystemTime},
};

use tempfile::TempDir;

use super::*;

fn folder() -> (TempDir, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    // The system temp folder itself may be reached through a symlink.
    let path = temp.path().canonicalize().unwrap();
    (temp, path)
}

fn modified(path: &Path) -> SystemTime {
    path.metadata().unwrap().modified().unwrap()
}

fn set_modified(path: &Path, time: SystemTime) {
    File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_times(FileTimes::new().set_modified(time))
        .unwrap();
    assert_eq!(modified(path), time);
}

#[test]
fn a_review_is_shallow_sorted_and_does_not_create_the_destination() {
    let (_tmp, dir) = folder();
    let image = sample(false, &[]);
    fs::write(dir.join("b.JpEg"), &image).unwrap();
    fs::write(dir.join("a.jpg"), &image).unwrap();
    fs::write(dir.join("c.png"), &image).unwrap();
    fs::write(dir.join("d.JPG"), b"not an image").unwrap();
    fs::create_dir(dir.join("nested")).unwrap();
    fs::write(dir.join("nested").join("e.jpg"), &image).unwrap();

    let plan = Plan::review(&dir, None, Original).unwrap();
    assert_eq!(plan.input(), dir);
    assert_eq!(plan.output(), dir.join("Edited"));
    assert_eq!(
        plan.counts(),
        Counts {
            ready: 2,
            assumed_srgb: 2,
            other: 1,
            rejected: 1,
            ..Counts::default()
        }
    );
    let rows = plan.entries();
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0].name, "a.jpg");
    assert_eq!(rows[1].name, "b.JpEg");
    assert_eq!(rows[2].status, Status::Other);
    assert_eq!(
        rows[3].status,
        Status::Rejected(Problem::Image(Error::InvalidJpeg))
    );
    assert_eq!(plan.prepare(2), Err(Problem::NotReady));
    assert_eq!(plan.prepare(3), Err(Problem::NotReady));
    assert_eq!(plan.prepare(4), Err(Problem::NotReady));
    let result = plan.prepare(0).unwrap();
    assert_eq!(result, prepare(&image, Original).unwrap());
    assert!(!plan.output().exists());
    assert_eq!(fs::read(dir.join("a.jpg")).unwrap(), image);
}

#[test]
fn selecting_one_file_does_not_include_its_neighbours() {
    let (_tmp, dir) = folder();
    let path = dir.join("one.JPEG");
    let image = sample(true, &[(1, &orientation(6, false))]);
    fs::write(&path, &image).unwrap();
    fs::write(dir.join("two.jpeg"), &image).unwrap();
    let plan = Plan::review(&path, None, Max50Mp).unwrap();
    assert_eq!(plan.input(), dir);
    assert_eq!(plan.output(), dir.join("Edited-50MP"));
    assert_eq!(plan.entries().len(), 1);
    assert_eq!(plan.entries()[0].name, "one.JPEG");
    assert_eq!(
        plan.entries()[0].status,
        Status::Ready(preview(&image, Max50Mp).unwrap())
    );
    assert_eq!(plan.prepare(0).unwrap(), prepare(&image, Max50Mp).unwrap());
    assert!(!plan.output().exists());
}

#[test]
fn direct_non_jpegs_missing_paths_and_aliases_are_errors() {
    let (_tmp, dir) = folder();
    let photo = dir.join("image.jpg");
    let other = dir.join("other.txt");
    fs::write(&photo, sample(false, &[])).unwrap();
    fs::write(&other, b"x").unwrap();
    fs::create_dir(dir.join("sub")).unwrap();
    let alias = dir.join("sub").join("..");
    assert_eq!(
        Plan::review(&other, None, Original).unwrap_err(),
        PlanError::NotJpeg
    );
    assert_eq!(
        Plan::review(&dir.join("missing.jpg"), None, Original).unwrap_err(),
        PlanError::InvalidSource
    );
    for source in [&dir, &photo] {
        for output in [&dir, &alias] {
            assert_eq!(
                Plan::review(source, Some(output), Original).unwrap_err(),
                PlanError::SameDirectory
            );
        }
        for output in [&other, &other.join("child")] {
            assert_eq!(
                Plan::review(source, Some(output), Original).unwrap_err(),
                PlanError::InvalidOutput
            );
        }
    }
}

#[test]
fn counts_only_include_ready_photos_in_resize_and_color_totals() {
    let (_tmp, dir) = folder();
    let dest = dir.join("ready");
    fs::create_dir(&dest).unwrap();
    let mut image = sample(false, &[(1, &orientation(6, true))]);
    let sof = image.windows(2).position(|p| p == [0xff, 0xc0]).unwrap();
    image[sof + 5..sof + 7].copy_from_slice(&6120u16.to_be_bytes());
    image[sof + 7..sof + 9].copy_from_slice(&10880u16.to_be_bytes());
    fs::write(dir.join("a.jpg"), &image).unwrap();
    fs::write(dir.join("b.jpg"), &image).unwrap();
    fs::write(dest.join("a.jpg"), b"old").unwrap();
    fs::write(
        dir.join("c.jpg"),
        sample(false, &[(2, &icc(1, 1, &color::srgb().unwrap()))]),
    )
    .unwrap();
    let plan = Plan::review(&dir, Some(&dest), Max50Mp).unwrap();
    assert_eq!(plan.output(), dest);
    assert_eq!(
        plan.counts(),
        Counts {
            ready: 2,
            resize: 1,
            assumed_srgb: 1,
            existing: 1,
            ..Counts::default()
        }
    );
    assert_eq!(plan.entries()[0].status, Status::Existing);
    let Status::Ready(p) = plan.entries()[1].status else {
        panic!()
    };
    assert_eq!(
        p.output,
        Dimensions {
            width: 5303,
            height: 9428
        }
    );
    assert_eq!(fs::read(dest.join("a.jpg")).unwrap(), b"old");
    fs::remove_file(dest.join("a.jpg")).unwrap();
    assert_eq!(plan.prepare(0), Err(Problem::NotReady));
    assert!(!dest.join("b.jpg").exists());
}

#[test]
fn size_is_checked_on_the_open_file_not_the_prefix() {
    let (_tmp, dir) = folder();
    let path = dir.join("large.jpg");
    fs::write(&path, sample(false, &[])).unwrap();
    let file = File::options().write(true).open(&path).unwrap();
    file.set_len(MAX_FILE_BYTES as u64).unwrap();
    assert_eq!(
        Plan::review(&path, None, Original).unwrap().counts().ready,
        1
    );
    file.set_len(MAX_FILE_BYTES as u64 + 1).unwrap();
    let plan = Plan::review(&path, None, Max50Mp).unwrap();
    assert_eq!(
        plan.entries()[0].status,
        Status::Rejected(Problem::Image(Error::TooLarge))
    );
    assert_eq!(plan.prepare(0), Err(Problem::NotReady));
}

#[test]
fn a_long_header_is_checked_even_beyond_the_first_block() {
    let (_tmp, dir) = folder();
    let path = dir.join("metadata.jpg");
    let mut image = sample(false, &[(11, &[0; 60_000]), (1, &orientation(6, false))]);
    fs::write(&path, &image).unwrap();
    let plan = Plan::review(&path, None, Original).unwrap();
    let Status::Ready(p) = plan.entries()[0].status else {
        panic!()
    };
    assert_eq!(p.original.width, 64);
    let time = modified(&path);
    // Keep the length, time, file identity and dimensions the same.
    let offset = image.windows(6).position(|s| s == b"Exif\0\0").unwrap();
    image[offset + 25] = 8;
    fs::write(&path, &image).unwrap();
    set_modified(&path, time);
    assert_eq!(plan.prepare(0), Err(Problem::SourceChanged));
}

#[test]
fn changed_size_time_and_file_identity_each_invalidate_a_review() {
    let (_tmp, dir) = folder();
    let path = dir.join("one.jpg");
    let image = sample(false, &[]);
    fs::write(&path, &image).unwrap();
    let plan = Plan::review(&path, None, Original).unwrap();
    let time = modified(&path);
    set_modified(&path, time - Duration::from_secs(10));
    assert_eq!(plan.prepare(0), Err(Problem::SourceChanged));
    fs::write(&path, [&image[..], &[0]].concat()).unwrap();
    set_modified(&path, time);
    assert_eq!(plan.prepare(0), Err(Problem::SourceChanged));
    fs::rename(&path, dir.join("previous.jpg")).unwrap();
    assert_eq!(plan.prepare(0), Err(Problem::SourceChanged));
    fs::write(&path, image).unwrap();
    set_modified(&path, time);
    assert_eq!(plan.prepare(0), Err(Problem::SourceChanged));
}

#[test]
fn a_replaced_source_directory_is_not_the_reviewed_one_even_with_a_hard_link() {
    let (_tmp, dir) = folder();
    let root = dir.join("source");
    let old = dir.join("old");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("sample.jpg"), sample(false, &[])).unwrap();
    let plan = Plan::review(&root, Some(&dir.join("output")), Original).unwrap();
    fs::rename(&root, &old).unwrap();
    fs::create_dir(&root).unwrap();
    fs::hard_link(old.join("sample.jpg"), root.join("sample.jpg")).unwrap();
    assert_eq!(plan.prepare(0), Err(Problem::SourceChanged));
}

#[test]
fn newly_arrived_inputs_and_outputs_do_not_join_a_review() {
    let (_tmp, dir) = folder();
    let dest = dir.join("Edited");
    let image = sample(false, &[]);
    fs::write(dir.join("first.jpg"), &image).unwrap();
    fs::create_dir(&dest).unwrap();
    let plan = Plan::review(&dir, None, Original).unwrap();
    fs::write(dir.join("second.jpg"), &image).unwrap();
    assert_eq!(plan.entries().len(), 1);
    assert_eq!(plan.prepare(1), Err(Problem::NotReady));
    fs::write(dest.join("first.jpg"), b"other result").unwrap();
    assert_eq!(plan.prepare(0), Err(Problem::OutputChanged));
    assert_eq!(fs::read(dest.join("first.jpg")).unwrap(), b"other result");
    fs::rename(&dest, dir.join("moved")).unwrap();
    fs::create_dir(&dest).unwrap();
    assert_eq!(plan.prepare(0), Err(Problem::OutputChanged));
}

#[test]
fn a_new_directory_or_replaced_ancestor_needs_another_review() {
    let (_tmp, dir) = folder();
    let dest = dir.join("ready");
    let nested = dest.join("april").join("new");
    let input = dir.join("a.jpeg");
    fs::write(&input, sample(false, &[])).unwrap();
    let first = Plan::review(&input, Some(&nested), Original).unwrap();
    assert!(!dest.exists());
    fs::create_dir(&dest).unwrap();
    assert_eq!(first.prepare(0), Err(Problem::OutputChanged));
    let second = Plan::review(&input, Some(&nested), Original).unwrap();
    fs::rename(&dest, dir.join("old")).unwrap();
    fs::create_dir(&dest).unwrap();
    assert_eq!(second.prepare(0), Err(Problem::OutputChanged));
    assert!(!nested.exists());
}

#[test]
fn an_existing_hard_link_and_an_empty_folder_have_different_counts() {
    let (_tmp, dir) = folder();
    let dest = dir.join("Edited");
    fs::create_dir(&dest).unwrap();
    let empty = Plan::review(&dir, None, Original).unwrap();
    assert_eq!(empty.counts(), Counts::default());
    let path = dir.join("one.jpg");
    fs::write(&path, sample(false, &[])).unwrap();
    fs::hard_link(&path, dest.join("one.jpg")).unwrap();
    let plan = Plan::review(&dir, None, Original).unwrap();
    assert_eq!(
        plan.counts(),
        Counts {
            existing: 1,
            ..Counts::default()
        }
    );
    assert_eq!(plan.prepare(0), Err(Problem::NotReady));
}

#[test]
fn corruption_past_the_header_only_affects_the_selected_image() {
    let (_tmp, dir) = folder();
    let mut bytes = sample(false, &[]);
    fs::write(dir.join("good.jpeg"), &bytes).unwrap();
    bytes.truncate(bytes.len() - 2);
    fs::write(dir.join("bad.jpg"), &bytes).unwrap();
    let plan = Plan::review(&dir, None, Original).unwrap();
    assert_eq!(plan.counts().ready, 2);
    assert_eq!(plan.prepare(0), Err(Problem::Image(Error::InvalidJpeg)));
    assert!(plan.prepare(1).is_ok());
    assert!(!plan.output().exists());
}

#[cfg(target_os = "linux")]
#[test]
fn names_that_cannot_be_reviewed_as_text_are_not_processed() {
    use std::os::unix::ffi::OsStrExt;
    let (_tmp, dir) = folder();
    for name in [&b"not-text-\xff.jpg"[..], b"a\nname.jpg"] {
        fs::write(
            dir.join(std::ffi::OsStr::from_bytes(name)),
            sample(false, &[]),
        )
        .unwrap();
    }
    let plan = Plan::review(&dir, None, Original).unwrap();
    assert_eq!(plan.counts().rejected, 2);
    for (i, row) in plan.entries().iter().enumerate() {
        assert_eq!(row.status, Status::Rejected(Problem::InvalidName));
        assert_eq!(plan.prepare(i), Err(Problem::NotReady));
    }
}

#[cfg(target_os = "linux")]
#[test]
fn distinct_source_files_with_equivalent_destination_names_are_both_held() {
    let (_tmp, dir) = folder();
    let bytes = sample(false, &[]);
    for name in ["Café.jpg", "cafe\u{301}.JPG"] {
        fs::write(dir.join(name), &bytes).unwrap();
    }
    let plan = Plan::review(&dir, None, Original).unwrap();
    assert_eq!(plan.counts().rejected, 2);
    for (i, row) in plan.entries().iter().enumerate() {
        assert_eq!(row.status, Status::Rejected(Problem::NameConflict));
        assert_eq!(plan.prepare(i), Err(Problem::NotReady));
    }
}

#[test]
fn cancellation_never_returns_a_partial_plan() {
    let (_tmp, dir) = folder();
    let stop = AtomicBool::new(true);
    assert_eq!(
        Plan::review_until(&dir, None, Original, &stop).unwrap_err(),
        PlanError::Cancelled
    );
    assert_eq!(dir.read_dir().unwrap().count(), 0);
}

#[cfg(unix)]
#[test]
fn links_in_the_source_or_destination_are_not_followed() {
    use std::os::unix::fs::symlink;
    let (_tmp, dir) = folder();
    let source = dir.join("src");
    let alias = dir.join("alias");
    let dest = dir.join("out");
    fs::create_dir(&source).unwrap();
    fs::create_dir(&dest).unwrap();
    let file = source.join("a.jpg");
    let link = source.join("b.jpg");
    fs::write(&file, sample(false, &[])).unwrap();
    symlink(&source, &alias).unwrap();
    symlink(&file, &link).unwrap();
    symlink(dir.join("nonexistent"), dest.join("a.jpg")).unwrap();
    for path in [&link, &alias, &alias.join("a.jpg")] {
        assert_eq!(
            Plan::review(path, None, Original).unwrap_err(),
            PlanError::InvalidSource
        );
    }
    for path in [
        &alias,
        &alias.join("child"),
        &alias.join("..").join("target"),
    ] {
        assert_eq!(
            Plan::review(&source, Some(path), Original).unwrap_err(),
            PlanError::InvalidOutput
        );
    }
    let plan = Plan::review(&source, Some(&dest), Original).unwrap();
    assert_eq!(plan.entries()[0].status, Status::Existing);
    assert_eq!(
        plan.entries()[1].status,
        Status::Rejected(Problem::NotRegular)
    );
    assert_eq!(plan.counts().ready, 0);
    assert!(!dir.join("nonexistent").exists());
}

#[cfg(windows)]
#[test]
fn a_directory_reparse_point_is_not_an_input_or_an_output() {
    let (_tmp, dir) = folder();
    let folder = dir.join("folder");
    let linked = dir.join("linked");
    fs::create_dir(&folder).unwrap();
    if let Err(e) = std::os::windows::fs::symlink_dir(&folder, &linked) {
        assert_eq!(e.raw_os_error(), Some(1314)); // No symlink privilege.
        return;
    }
    assert_eq!(
        Plan::review(&linked, None, Original).unwrap_err(),
        PlanError::InvalidSource
    );
    assert_eq!(
        Plan::review(&dir, Some(&linked.join("child")), Original).unwrap_err(),
        PlanError::InvalidOutput
    );
}

#[test]
fn a_link_to_the_original_file_is_not_a_regular_source() {
    let (_tmp, dir) = folder();
    let file = dir.join("a.jpg");
    let old = dir.join("original");
    fs::write(&file, sample(false, &[])).unwrap();
    let plan = Plan::review(&file, None, Original).unwrap();
    fs::rename(&file, &old).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(old, file).unwrap();
    #[cfg(windows)]
    if let Err(e) = std::os::windows::fs::symlink_file(old, file) {
        assert_eq!(e.raw_os_error(), Some(1314)); // No symlink privilege.
        return;
    }
    assert_eq!(plan.prepare(0), Err(Problem::SourceChanged));
}
