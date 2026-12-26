// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

use super::*;

const HEADER: &str = "Filename,Title,Description,Keywords\n";

fn one(rows: &str) -> Result<Matches, CsvError> {
    match_csv(format!("{HEADER}{rows}").as_bytes(), &["a.mp4"])
}

#[test]
fn quoted_fields_can_span_lines_and_include_commas_and_quotes() {
    let sheet = concat!(
        "\u{feff}Keywords,Category,DESCRIPTION,Filename,Title\r\n",
        "\r\n",
        "\" blue sky; island,  sea; ; \",1,\"Sea,\r\nshore\",a.mp4,\" Café \"\"A\"\" & B \"\r\n",
        "bamboo,,A grove,B.MP4,竹林"
    );
    let m = match_csv(sheet.as_bytes(), &["B.MP4", "a.mp4"]).unwrap();
    assert_eq!(m.unused, 0);
    assert_eq!(m.videos[0].line, 5);
    assert_eq!(m.videos[0].title, "竹林");
    let a = &m.videos[1];
    assert_eq!(a.line, 3);
    assert_eq!(a.title, "Café \"A\" & B");
    assert_eq!(a.description, "Sea,\r\nshore");
    assert_eq!(a.keywords, "blue sky, island, sea");
    assert_eq!(
        a.keywords().collect::<Vec<_>>(),
        ["blue sky", "island", "sea"]
    );
}

#[test]
fn a_batch_matches_in_video_order_and_a_subset_leaves_unused_rows() {
    use std::fmt::Write;
    let mut sheet = String::from("Filename,Title,Description,Category 1,Category 2,keywords\n");
    let names: Vec<_> = (0..197).map(|i| format!("scene.{i}.mp4")).collect();
    for (i, name) in names.iter().enumerate().rev() {
        writeln!(sheet, "{name},Shot {i},Morning,1,,\"light, fog\"").unwrap();
    }
    let names: Vec<_> = names.iter().map(String::as_str).collect();
    let m = match_csv(sheet.as_bytes(), &names).unwrap();
    assert_eq!(m.unused, 0);
    assert_eq!(m.videos.len(), names.len());
    for (i, video) in m.videos.iter().enumerate() {
        assert_eq!(video.title, format!("Shot {i}"));
        assert_eq!(video.description, "Morning");
        assert_eq!(video.keywords, "light, fog");
    }
    let subset = match_csv(sheet.as_bytes(), &names[1..3]).unwrap();
    assert_eq!(subset.unused, names.len() - 2);
    assert_eq!(subset.videos, m.videos[1..3]);
}

#[test]
fn a_missing_or_ambiguous_header_stops_the_batch() {
    for (header, missing) in [
        ("", "Filename"),
        ("Source,Title,Description,Keywords", "Filename"),
        ("Filename,Description,Keywords", "Title"),
        ("Filename,Title,Keywords", "Description"),
        ("Filename,Title,Description,Tags", "Keywords"),
    ] {
        assert_eq!(
            match_csv(header.as_bytes(), &["a.mp4"]),
            Err(CsvError::MissingColumn(missing))
        );
    }
    let sheet = b"Filename, Title ,Description,Keywords,TITLE\n";
    assert_eq!(
        match_csv(sheet, &["a.mp4"]),
        Err(cell(1, 4, Problem::DuplicateColumn))
    );
}

#[test]
fn no_text_is_invented_or_replaced() {
    for (row, column) in [
        ("a.mp4, ,Caption,k", 2),
        ("a.mp4,Title,\"\",k", 3),
        ("a.mp4,Title,Caption,", 4),
        ("a.mp4,Title,Caption,\" ;, ; \"", 4),
    ] {
        assert_eq!(
            one(row),
            Err(CsvError::Cell {
                line: 2,
                column,
                problem: Problem::Empty
            })
        );
    }
    for c in ['\0', '\u{1b}', '\u{fffe}', '\u{ffff}'] {
        assert_eq!(
            one(&format!("a.mp4,A,x{c}y,k")),
            Err(cell(2, 2, Problem::InvalidText))
        );
    }
    let sheet = b"Filename,Title,Description,Keywords\r\n\r\na.mp4,\xff,B,c";
    assert_eq!(
        match_csv(sheet, &["a.mp4"]),
        Err(CsvError::InvalidUtf8 { line: 3 })
    );
}

#[test]
fn a_bad_quote_or_width_is_not_repaired() {
    for row in [
        "a.mp4,\"A,B,k",
        "a.mp4,A\",B,k",
        "a.mp4,\"A\"x,B,k",
        "a.mp4,A\r,B,k",
    ] {
        assert_eq!(one(row), Err(cell(2, 1, Problem::Syntax)));
    }
    assert_eq!(
        one("a.mp4,A,B,\"k\nb.mp4,C,D,k"),
        Err(cell(2, 3, Problem::Syntax))
    );
    for (row, index) in [("a.mp4,A,B", 3), ("a.mp4,A,B,k,", 4)] {
        assert_eq!(
            one(row),
            Err(cell(2, index, Problem::WrongWidth { expected: 4 }))
        );
    }
}

#[test]
fn video_names_are_exact_and_never_paths() {
    for name in [
        "a",
        ".mp4",
        "a.mov",
        "../a.mp4",
        "/a.mp4",
        "dir\\a.mp4",
        "D:a.mp4",
        "a\t.mp4",
    ] {
        assert_eq!(
            one(&format!("{name},A,B,k")),
            Err(cell(2, 0, Problem::InvalidFilename))
        );
    }
    for name in ["A.mp4", "a.MP4", " a.mp4"] {
        assert_eq!(
            one(&format!("{name},A,B,k")),
            Err(CsvError::MissingVideo { index: 0 })
        );
    }
    let sheet = b"Filename,Title,Description,Keywords\na.mp4,A,B,k";
    assert_eq!(match_csv(sheet, &[]), Err(CsvError::NoVideos));
    assert_eq!(
        match_csv(sheet, &["a.mp4", "b.mp4"]),
        Err(CsvError::MissingVideo { index: 1 })
    );
}

#[test]
fn neither_side_can_claim_a_name_twice() {
    for name in ["a.mp4", "A.MP4"] {
        let rows = format!("a.mp4,A,\"B\nC\",k\n{name},C,D,k");
        assert_eq!(
            one(&rows),
            Err(cell(4, 0, Problem::DuplicateFilename { first_line: 2 }))
        );
        let sheet = b"Filename,Title,Description,Keywords\na.mp4,A,B,k";
        assert_eq!(
            match_csv(sheet, &["a.mp4", name]),
            Err(CsvError::DuplicateVideo {
                first: 0,
                second: 1
            })
        );
    }
}

#[test]
fn blank_lines_are_not_records_but_empty_cells_are() {
    let rows = "\n  \r\n\na.mp4,A,B,k\n";
    assert_eq!(one(rows).unwrap().videos[0].line, 5);
    assert_eq!(
        one(",,,\na.mp4,A,B,k"),
        Err(cell(2, 0, Problem::InvalidFilename))
    );
    assert_eq!(
        one("a.mp4,A,B,k\n,"),
        Err(cell(3, 2, Problem::WrongWidth { expected: 4 }))
    );
}

#[test]
fn unused_records_count_toward_the_limit() {
    use std::fmt::Write;
    let mut rows = String::from("a.mp4,A,B,k\n");
    for i in 1..MAX_ROWS {
        writeln!(rows, "{i}.mp4,A,B,k").unwrap();
    }
    assert_eq!(one(&rows).unwrap().unused, MAX_ROWS - 1);
    rows.push_str("extra.mp4,A,B,k");
    assert_eq!(one(&rows), Err(cell(MAX_ROWS + 2, 0, Problem::TooManyRows)));
}

#[test]
fn resource_limits_reject_rather_than_truncate() {
    let huge = vec![b' '; MAX_CSV_BYTES + 1];
    assert_eq!(match_csv(&huge, &["a.mp4"]), Err(CsvError::TooLarge));
    let words = "one;".repeat(MAX_KEYWORDS);
    assert_eq!(
        one(&format!("a.mp4,A,B,{words}")).unwrap().videos[0]
            .keywords()
            .count(),
        MAX_KEYWORDS
    );
    assert_eq!(
        one(&format!("a.mp4,A,B,{words}two")),
        Err(cell(2, 3, Problem::TooManyKeywords))
    );
    let long = "é".repeat(8192);
    assert!(one(&format!("a.mp4,{long},B,k")).is_ok());
    for value in [format!("{long}x"), format!("\"{long}\"\"\"")] {
        assert_eq!(
            one(&format!("a.mp4,{value},B,k")),
            Err(cell(2, 1, Problem::TooLong))
        );
    }
    assert_eq!(
        one(&",".repeat(64)),
        Err(cell(2, 64, Problem::TooManyColumns))
    );
    assert_eq!(
        match_csv(b"", &vec!["a.mp4"; MAX_ROWS + 1]),
        Err(CsvError::TooManyVideos)
    );
}
