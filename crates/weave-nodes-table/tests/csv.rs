// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Tests for `CsvReader` and `CsvWriter`.

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use encoding_rs::WINDOWS_1252;
use weave_core::node::{Context, KernelOutput, Ui};
use weave_core::table::{Column, Table as Frame, days_from_civil};
use weave_core::value::{Value, ValueMap};
use weave_nodes_table::csv_io::{
    CsvEncoding, DecimalSign, HeaderMode, LineEnding, Quoting, ReadOptions, Separator, WriteEncoding,
    WriteOptions, read_csv, write_csv,
};

static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

fn scratch_dir(label: &str) -> PathBuf {
    let n = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("weave-csv-test-{}-{label}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_bytes(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
    let path = dir.join(name);
    let mut f = File::create(&path).unwrap();
    f.write_all(bytes).unwrap();
    path
}

fn encode_utf16le(text: &str, bom: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len() * 2 + 2);
    if bom {
        out.extend_from_slice(&[0xFF, 0xFE]);
    }
    for u in text.encode_utf16() {
        out.extend_from_slice(&u.to_le_bytes());
    }
    out
}

fn encode_utf16be(text: &str, bom: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len() * 2 + 2);
    if bom {
        out.extend_from_slice(&[0xFE, 0xFF]);
    }
    for u in text.encode_utf16() {
        out.extend_from_slice(&u.to_be_bytes());
    }
    out
}

fn encode_cp1252(text: &str) -> Vec<u8> {
    let (bytes, _, bad) = WINDOWS_1252.encode(text);
    assert!(!bad, "test string not representable in Windows-1252: {text}");
    bytes.into_owned()
}

fn run_kernel(kind: &str, inputs: &[(&str, Value)]) -> (Result<ValueMap, String>, Vec<(String, Value)>) {
    let entry = weave_nodes_table::entries().into_iter().find(|e| e.kind == kind).unwrap();
    let mut kernel = (entry.make)();
    let names = entry.spec.outputs.iter().map(|p| p.name.clone()).collect();
    let mut ctx = Context::new(Arc::new(AtomicBool::new(false)), names);
    let map: ValueMap = inputs.iter().map(|(k, v)| ((*k).to_string(), v.clone())).collect();
    let result = kernel.compute(&map, &mut ctx).map_err(|e| e.message).map(|o| match o {
        KernelOutput::Map(m) => m,
        other => panic!("{kind}: unexpected output {other:?}"),
    });
    (result, ctx.displays().to_vec())
}

fn status_text(displays: &[(String, Value)]) -> String {
    match displays.iter().rev().find(|(k, _)| k == "status") {
        Some((_, Value::Str(s))) => s.to_string(),
        other => panic!("missing status display: {other:?}"),
    }
}

#[test]
fn reader_handles_empty_path_and_errors() {
    let (res, displays) = run_kernel("CsvReader", &[("path", Value::str("   "))]);
    let out = res.unwrap();
    assert!(matches!(out["table"], Value::None));
    assert!(matches!(out["info"], Value::None));
    assert_eq!(status_text(&displays), "Pick a CSV file.");

    let (res, displays) = run_kernel("CsvReader", &[("path", Value::str("definitely_missing_xyz.csv"))]);
    let err = res.unwrap_err();
    assert!(err.contains("No file at"), "{err}");
    assert!(status_text(&displays).starts_with("Failed: "), "{displays:?}");

    let dir = scratch_dir("folder");
    let (res, _) = run_kernel("CsvReader", &[("path", Value::str(dir.to_string_lossy()))]);
    assert!(res.unwrap_err().contains("folder"));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn reader_detects_encodings_boms_and_umlauts() {
    let dir = scratch_dir("enc");
    let text = "stadt,preis\nMünchen,12.5\nKöln,3.25\nDüsseldorf,7.0\nGroßstadt,1.5\n";

    type EncCase<'a> = (&'a str, Vec<u8>, CsvEncoding, bool, Option<CsvEncoding>);
    let cases: [EncCase<'_>; 8] = [
        ("utf8.csv", text.as_bytes().to_vec(), CsvEncoding::Utf8, false, None),
        ("utf8_bom.csv", [&[0xEF, 0xBB, 0xBF][..], text.as_bytes()].concat(), CsvEncoding::Utf8, true, None),
        ("utf16le_bom.csv", encode_utf16le(text, true), CsvEncoding::Utf16Le, true, None),
        ("utf16be_bom.csv", encode_utf16be(text, true), CsvEncoding::Utf16Be, true, None),
        ("utf16le_nobom.csv", encode_utf16le(text, false), CsvEncoding::Utf16Le, false, None),
        ("utf16be_nobom.csv", encode_utf16be(text, false), CsvEncoding::Utf16Be, false, None),
        ("cp1252.csv", encode_cp1252(text), CsvEncoding::Windows1252, false, None),
        (
            "cp1252_manual.csv",
            encode_cp1252(text),
            CsvEncoding::Windows1252,
            false,
            Some(CsvEncoding::Windows1252),
        ),
    ];

    for (name, bytes, expected_enc, expected_bom, manual) in cases {
        let p = write_bytes(&dir, name, &bytes);
        let opts = ReadOptions { encoding: manual, ..Default::default() };
        let (frame, info) = read_csv(&p, &opts, None).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(info.encoding, expected_enc, "{name}");
        assert_eq!(info.bom, expected_bom, "{name}");
        assert_eq!(frame.height(), 4, "{name}");
        assert_eq!(frame.columns()[0].text(0).as_deref(), Some("München"), "{name}");
        assert_eq!(frame.columns()[0].text(3).as_deref(), Some("Großstadt"), "{name}");
    }

    // Wrong encoding set by hand must fail loudly.
    let cp_path = dir.join("cp1252.csv");
    let err =
        read_csv(&cp_path, &ReadOptions { encoding: Some(CsvEncoding::Utf8), ..Default::default() }, None)
            .unwrap_err();
    assert!(err.contains("Invalid UTF-8") && err.contains("line"), "{err}");

    let odd_path = write_bytes(&dir, "odd.bin", b"abc");
    let err = read_csv(
        &odd_path,
        &ReadOptions { encoding: Some(CsvEncoding::Utf16Le), ..Default::default() },
        None,
    )
    .unwrap_err();
    assert!(err.contains("odd"), "{err}");

    let bom_le_path = dir.join("utf16le_bom.csv");
    let err = read_csv(
        &bom_le_path,
        &ReadOptions { encoding: Some(CsvEncoding::Windows1252), ..Default::default() },
        None,
    )
    .unwrap_err();
    assert!(err.contains("UTF-16 LE"), "{err}");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn reader_auto_falls_back_from_ascii_prefix_to_windows1252() {
    let dir = scratch_dir("late_cp1252");
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"name,n\n");
    for i in 0..10_000 {
        bytes.extend_from_slice(format!("item_{i},{i}\n").as_bytes());
    }
    // Non-UTF-8 Windows-1252 byte past the 64 KiB detection sample.
    bytes.extend_from_slice(&encode_cp1252("Größe,99999\n"));
    let p = write_bytes(&dir, "late_cp1252.csv", &bytes);
    let (frame, info) = read_csv(&p, &ReadOptions::default(), None).unwrap();
    assert_eq!(info.encoding, CsvEncoding::Windows1252);
    assert_eq!(frame.height(), 10_001);
    assert_eq!(frame.columns()[0].text(10_000).as_deref(), Some("Größe"));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn reader_detects_separators_decimal_comma_and_sep_directive() {
    let dir = scratch_dir("sep");

    // "a;1,5" must be semicolon with decimal comma.
    let p = write_bytes(&dir, "semi_dec.csv", b"a;1,5\nb;2,75\n");
    let (frame, info) =
        read_csv(&p, &ReadOptions { has_header: HeaderMode::No, ..Default::default() }, None).unwrap();
    assert_eq!(info.separator, Some(Separator::Semicolon));
    assert_eq!(info.decimal, DecimalSign::Comma);
    assert_eq!(frame.columns()[1].as_ref(), &Column::Float(vec![Some(1.5), Some(2.75)]));

    // Single row "a;1,5" detection.
    let p1 = write_bytes(&dir, "single.csv", b"a;1,5");
    let (_, info1) = read_csv(&p1, &ReadOptions::default(), None).unwrap();
    assert_eq!(info1.separator, Some(Separator::Semicolon));
    assert_eq!(info1.decimal, DecimalSign::Comma);

    // Excel sep=; directive.
    let p2 = write_bytes(&dir, "directive.csv", b"sep=;\r\nname;val\r\nalpha;10\r\nbeta;20\r\n");
    let (frame2, info2) = read_csv(&p2, &ReadOptions::default(), None).unwrap();
    assert!(info2.sep_directive);
    assert_eq!(info2.separator, Some(Separator::Semicolon));
    assert_eq!(frame2.names(), &["name", "val"]);
    assert_eq!(frame2.height(), 2);

    // Tab and pipe.
    let pt = write_bytes(&dir, "tab.tsv", b"a\tb\tc\n1\t2\t3\n4\t5\t6\n");
    let (_, it) = read_csv(&pt, &ReadOptions::default(), None).unwrap();
    assert_eq!(it.separator, Some(Separator::Tab));

    let pp = write_bytes(&dir, "pipe.csv", b"a|b|c\n1|2|3\n4|5|6\n");
    let (_, ip) = read_csv(&pp, &ReadOptions::default(), None).unwrap();
    assert_eq!(ip.separator, Some(Separator::Pipe));

    // Quoted comma must not fool separator detection.
    let pq = write_bytes(&dir, "quoted_sep.csv", b"a;b\n\"1,2,3,4\";5\n\"6,7,8,9\";10\n");
    let (fq, iq) = read_csv(&pq, &ReadOptions::default(), None).unwrap();
    assert_eq!(iq.separator, Some(Separator::Semicolon));
    assert_eq!(fq.columns()[0].text(0).as_deref(), Some("1,2,3,4"));

    // Manual separator overriding sep= emits a warning.
    let (_, iw) =
        read_csv(&p2, &ReadOptions { separator: Some(Separator::Comma), ..Default::default() }, None)
            .unwrap();
    assert!(iw.warnings.iter().any(|w| w.contains("sep=")), "{:?}", iw.warnings);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn reader_handles_thousands_and_ambiguous_numbers() {
    let dir = scratch_dir("nums");
    let content = "\
eu_num;ambig;leading;big_int;exact_i64;bools;mixed_bool
1.234,56;1,234;00123;9223372036854775808;9007199254740993;true;0
12.345.678,9;2,345;01234;-9223372036854775809;-9223372036854775808;FALSE;1
";
    let p = write_bytes(&dir, "nums.csv", content.as_bytes());
    let (frame, info) =
        read_csv(&p, &ReadOptions { decimal: Some(DecimalSign::Point), ..Default::default() }, None).unwrap();
    assert_eq!(info.separator, Some(Separator::Semicolon));

    // With decimal=point, "1,234" is ambiguous and must NOT be parsed as 1234.
    assert!(
        matches!(frame.columns()[1].as_ref(), Column::Str(_)),
        "expected Str, got {:?}",
        frame.columns()[1]
    );
    assert_eq!(frame.columns()[1].text(0).as_deref(), Some("1,234"));
    // Leading zeros stay text.
    assert_eq!(frame.columns()[2].text(0).as_deref(), Some("00123"));
    assert_eq!(frame.columns()[2].text(1).as_deref(), Some("01234"));
    // Beyond i64 stays text.
    assert_eq!(frame.columns()[3].text(0).as_deref(), Some("9223372036854775808"));
    // Exact i64 stays exact Int.
    assert_eq!(frame.columns()[4].as_ref(), &Column::Int(vec![Some(9_007_199_254_740_993), Some(i64::MIN)]));
    // true/FALSE -> Bool, 0/1 -> Int (NOT Bool).
    assert_eq!(frame.columns()[5].as_ref(), &Column::Bool(vec![Some(true), Some(false)]));
    assert_eq!(frame.columns()[6].as_ref(), &Column::Int(vec![Some(0), Some(1)]));

    // With auto decimal detection (seeing 1.234,56 -> comma decimal).
    let (frame_auto, info_auto) = read_csv(&p, &ReadOptions::default(), None).unwrap();
    assert_eq!(info_auto.decimal, DecimalSign::Comma);
    assert_eq!(frame_auto.columns()[0].as_ref(), &Column::Float(vec![Some(1234.56), Some(12_345_678.9)]));

    // "1,234" alone in auto mode stays ambiguous and is NOT taken as 1234.
    let pa = write_bytes(&dir, "ambig_only.csv", b"v\n1,234\n");
    let (fa, _) = read_csv(&pa, &ReadOptions::default(), None).unwrap();
    assert!(matches!(fa.columns()[0].as_ref(), Column::Str(_)));
    assert_eq!(fa.columns()[0].text(0).as_deref(), Some("1,234"));

    // Multiple groups of 3 are unmistakable integers.
    let pg = write_bytes(&dir, "grouped_int.csv", b"id;v\n1;1,234,567\n2;2,000,000\n");
    let (fg, _) = read_csv(&pg, &ReadOptions::default(), None).unwrap();
    assert_eq!(fg.columns()[1].as_ref(), &Column::Int(vec![Some(1_234_567), Some(2_000_000)]));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn reader_handles_dates_regional_ambiguity_and_headers() {
    let dir = scratch_dir("dates");
    let csv = "\
iso,when,dmy,mdy,ambig
2024-01-02,2024-01-02 03:04:05,31/01/2024,01/31/2024,05/06/2024
2024-05-06,2024-02-03T00:00:00.250000,05/06/2024,05/06/2024,06/05/2024
";
    let p = write_bytes(&dir, "dates.csv", csv.as_bytes());
    let (frame, info) = read_csv(&p, &ReadOptions::default(), None).unwrap();
    assert!(info.has_header);
    assert_eq!(
        frame.columns()[0].as_ref(),
        &Column::Date(vec![
            Some(days_from_civil(2024, 1, 2) as i32),
            Some(days_from_civil(2024, 5, 6) as i32)
        ])
    );
    assert!(matches!(frame.columns()[1].as_ref(), Column::Datetime(_)));
    assert_eq!(
        frame.columns()[2].as_ref(),
        &Column::Date(vec![
            Some(days_from_civil(2024, 1, 31) as i32),
            Some(days_from_civil(2024, 6, 5) as i32)
        ])
    );
    assert_eq!(
        frame.columns()[3].as_ref(),
        &Column::Date(vec![
            Some(days_from_civil(2024, 1, 31) as i32),
            Some(days_from_civil(2024, 5, 6) as i32)
        ])
    );
    assert!(matches!(frame.columns()[4].as_ref(), Column::Str(_)));

    // Duplicate and empty header names are made unique with warnings.
    let ph = write_bytes(&dir, "dup_hdr.csv", b"a,,a,a_1\n1,2,3,4\n");
    let (fh, ih) = read_csv(&ph, &ReadOptions::default(), None).unwrap();
    assert_eq!(fh.names(), &["a", "column_2", "a_1", "a_1_1"]);
    assert!(ih.warnings.iter().any(|w| w.contains("empty header")), "{:?}", ih.warnings);
    assert!(ih.warnings.iter().any(|w| w.contains("duplicate header")), "{:?}", ih.warnings);

    // Header auto = false when row 0 matches types below.
    let pnh = write_bytes(&dir, "no_hdr.csv", b"1,2.5,true\n3,4.5,false\n");
    let (fnh, inh) = read_csv(&pnh, &ReadOptions::default(), None).unwrap();
    assert!(!inh.has_header);
    assert_eq!(fnh.height(), 2);
    assert_eq!(fnh.names(), &["column_1", "column_2", "column_3"]);

    // Skip lines + all_text.
    let psk = write_bytes(&dir, "skip.csv", b"# comment 1\n# comment 2\ncode,val\n007,1.50\n");
    let (fsk, isk) =
        read_csv(&psk, &ReadOptions { skip_lines: 2, all_text: true, ..Default::default() }, None).unwrap();
    assert_eq!(isk.skipped_lines, 2);
    assert_eq!(fsk.columns()[0].text(0).as_deref(), Some("007"));
    assert_eq!(fsk.columns()[1].text(0).as_deref(), Some("1.50"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn reader_handles_quotes_newlines_edge_files_and_empty_vs_null() {
    let dir = scratch_dir("edges");

    // Quoted separators, doubled quotes, embedded LF/CRLF, missing trailing newline.
    let tricky = "a,b,c\r\n\"x,y\",\"say \"\"hi\"\"\",\"line1\nline2\"\r\n\"\",,end";
    let p = write_bytes(&dir, "tricky.csv", tricky.as_bytes());
    let (f, _) = read_csv(&p, &ReadOptions::default(), None).unwrap();
    assert_eq!(f.height(), 2);
    assert_eq!(f.columns()[0].text(0).as_deref(), Some("x,y"));
    assert_eq!(f.columns()[1].text(0).as_deref(), Some("say \"hi\""));
    assert_eq!(f.columns()[2].text(0).as_deref(), Some("line1\nline2"));
    // Quoted empty -> Some(""), unquoted empty -> None in text column.
    assert_eq!(f.columns()[0].text(1).as_deref(), Some(""));
    assert_eq!(f.columns()[1].text(1), None);
    assert_eq!(f.columns()[2].text(1).as_deref(), Some("end"));

    // Empty file.
    let pe = write_bytes(&dir, "empty.csv", b"");
    let (fe, ie) = read_csv(&pe, &ReadOptions::default(), None).unwrap();
    assert_eq!((fe.height(), fe.width(), ie.rows, ie.columns), (0, 0, 0, 0));

    // Only a header.
    let ph = write_bytes(&dir, "header_only.csv", b"x,y,z\n");
    let (fh, _) = read_csv(&ph, &ReadOptions::default(), None).unwrap();
    assert_eq!((fh.height(), fh.width()), (0, 3));
    assert_eq!(fh.names(), &["x", "y", "z"]);

    // One column only (no separator at all).
    let po = write_bytes(&dir, "one_col.csv", b"item\napple\nbanana\ncherry");
    let (fo, _) = read_csv(&po, &ReadOptions::default(), None).unwrap();
    assert_eq!((fo.height(), fo.width()), (3, 1));
    assert_eq!(fo.columns()[0].text(2).as_deref(), Some("cherry"));

    // Short and long rows.
    let ps = write_bytes(&dir, "short.csv", b"a,b,c\n1,2\n3,4,5\n");
    let (fs_frame, is_info) = read_csv(&ps, &ReadOptions::default(), None).unwrap();
    assert_eq!(is_info.short_rows, 1);
    assert!(fs_frame.columns()[2].is_null(0));
    assert!(is_info.warnings.iter().any(|w| w.contains("short row")));

    let pl = write_bytes(&dir, "long.csv", b"a,b\n1,2\n3,4,5\n6,7,8,9\n");
    let err = read_csv(&pl, &ReadOptions::default(), None).unwrap_err();
    assert!(err.contains("Line 3") && err.contains("3 fields") && err.contains("expected 2"), "{err}");

    let (fl, il) = read_csv(&pl, &ReadOptions { keep_going: true, ..Default::default() }, None).unwrap();
    assert_eq!(fl.height(), 3);
    assert_eq!(il.long_rows, 2);
    assert!(il.warnings.iter().any(|w| w.contains("2 long rows")), "{:?}", il.warnings);

    // Unclosed quote errors with line number when separator is known.
    let pu = write_bytes(&dir, "unclosed.csv", b"a,b\n1,\"oops\nstill open");
    let err = read_csv(&pu, &ReadOptions { separator: Some(Separator::Comma), ..Default::default() }, None)
        .unwrap_err();
    assert!(err.contains("line 2") || err.contains("Unclosed"), "{err}");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn reader_late_type_change_preserves_original_text() {
    let dir = scratch_dir("late_type");
    let path = dir.join("late.csv");
    {
        let mut w = std::io::BufWriter::new(File::create(&path).unwrap());
        writeln!(w, "code,amount").unwrap();
        writeln!(w, "007,1.50").unwrap();
        for i in 1..200_000 {
            writeln!(w, "{i},2.00").unwrap();
        }
        writeln!(w, "oops,not_a_number").unwrap();
    }
    let (frame, _) = read_csv(&path, &ReadOptions::default(), None).unwrap();
    assert_eq!(frame.height(), 200_001);
    assert!(matches!(frame.columns()[0].as_ref(), Column::Str(_)));
    assert!(matches!(frame.columns()[1].as_ref(), Column::Str(_)));
    assert_eq!(frame.columns()[0].text(0).as_deref(), Some("007"));
    assert_eq!(frame.columns()[1].text(0).as_deref(), Some("1.50"));
    assert_eq!(frame.columns()[0].text(200_000).as_deref(), Some("oops"));
    assert_eq!(frame.columns()[1].text(200_000).as_deref(), Some("not_a_number"));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn reader_honours_cancellation() {
    let dir = scratch_dir("cancel");
    let path = dir.join("big.csv");
    {
        let mut w = std::io::BufWriter::new(File::create(&path).unwrap());
        writeln!(w, "a,b").unwrap();
        for i in 0..50_000 {
            writeln!(w, "{i},text_{i}").unwrap();
        }
    }
    let cancel = Arc::new(AtomicBool::new(true));
    let mut ctx = Context::new(cancel, vec!["table".into(), "info".into()]);
    let err = read_csv(&path, &ReadOptions::default(), Some(&mut ctx)).unwrap_err();
    assert!(err.contains("Cancel"), "{err}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn writer_round_trips_all_combinations_with_nasty_content() {
    let dir = scratch_dir("combos");
    let frame = Frame::new(
        vec!["id".into(), "val".into(), "txt".into(), "ok".into(), "day".into(), "when".into()],
        vec![
            Column::Int(vec![Some(1), None, Some(9_007_199_254_740_993), Some(-42)]),
            Column::Float(vec![Some(1.5), Some(1.0), Some(-1234.56789), None]),
            Column::Str(vec![
                Some("plain,with;tab\tpipe|\"quote\"".into()),
                Some("line1\nline2\r\nline3".into()),
                Some("".into()),
                Some("=SUM(A1:A2) + @cmd - München".into()),
            ]),
            Column::Bool(vec![Some(true), Some(false), None, Some(true)]),
            Column::Date(vec![Some(19_724), None, Some(19_725), Some(20_000)]),
            Column::Datetime(vec![
                Some(1_704_164_645_000),
                Some(1_704_164_645_250),
                None,
                Some(1_704_164_646_000),
            ]),
        ],
    )
    .unwrap();

    let seps = [Separator::Comma, Separator::Semicolon, Separator::Tab, Separator::Pipe];
    let decs = [DecimalSign::Point, DecimalSign::Comma];
    let encs =
        [WriteEncoding::Utf8, WriteEncoding::Utf8Bom, WriteEncoding::Utf16Le, WriteEncoding::Windows1252];
    let mut idx = 0usize;
    for sep in seps {
        for dec in decs {
            for enc in encs {
                idx += 1;
                let p = dir.join(format!("combo_{idx}.csv"));
                let wopts = WriteOptions {
                    separator: sep,
                    encoding: enc,
                    decimal: dec,
                    has_header: true,
                    quoting: if idx.is_multiple_of(2) { Quoting::Always } else { Quoting::Minimal },
                    line_ending: if idx.is_multiple_of(3) { LineEnding::Unix } else { LineEnding::Windows },
                };
                write_csv(&frame, &p, &wopts, None).unwrap();
                let ropts = ReadOptions {
                    separator: Some(sep),
                    decimal: Some(dec),
                    has_header: HeaderMode::Yes,
                    ..Default::default()
                };
                let (back, info) = read_csv(&p, &ropts, None).unwrap_or_else(|e| {
                    panic!("combo {idx} ({sep:?} {dec:?} {enc:?}): {e}");
                });
                assert_eq!(back, frame, "combo {idx} ({sep:?} {dec:?} {enc:?})");
                assert_eq!(info.separator, Some(sep));
                assert_eq!(info.decimal, dec);
            }
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn writer_encoding_error_keeps_old_file_and_names_character() {
    let dir = scratch_dir("atomic");
    let target = dir.join("keep_me.csv");
    fs::write(&target, b"old,data\n1,2\n").unwrap();

    let bad_frame = Frame::new(
        vec!["word".into()],
        vec![Column::Str(vec![Some("ok".into()), Some("lambda λ here".into())])],
    )
    .unwrap();
    let err = write_csv(
        &bad_frame,
        &target,
        &WriteOptions { encoding: WriteEncoding::Windows1252, ..Default::default() },
        None,
    )
    .unwrap_err();
    assert!(err.contains('λ') && err.contains("U+03BB"), "{err}");
    assert_eq!(fs::read(&target).unwrap(), b"old,data\n1,2\n");
    let leftovers: Vec<_> = fs::read_dir(&dir).unwrap().filter_map(Result::ok).collect();
    assert_eq!(leftovers.len(), 1, "partial file must be cleaned up: {leftovers:?}");

    // Overwriting with valid content replaces cleanly.
    let good_frame = Frame::new(vec!["n".into()], vec![Column::Int(vec![Some(42)])]).unwrap();
    write_csv(&good_frame, &target, &WriteOptions::default(), None).unwrap();
    let (back, _) = read_csv(&target, &ReadOptions::default(), None).unwrap();
    assert_eq!(back, good_frame);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn writer_is_manual_and_umlaut_paths_work() {
    let entry = weave_nodes_table::entries().into_iter().find(|e| e.kind == "CsvWriter").unwrap();
    assert!(entry.spec.manual);
    let hooks = (entry.make)().hooks().expect("CsvWriter has hooks");
    let mut ui = Ui::new(ValueMap::new(), ValueMap::new());
    hooks.on_action("btn_save", &mut ui).unwrap();
    assert!(!ui.effects().is_empty());

    // Declaration help text must mention formula characters.
    let decl = weave_nodes_table::declaration("CsvWriter");
    let quoting = decl.controls.iter().find(|c| c.name.as_deref() == Some("quoting")).unwrap();
    let desc = quoting.description.as_deref().unwrap_or("");
    assert!(desc.contains('=') && desc.contains('+') && desc.contains('-') && desc.contains('@'), "{desc}");

    // Paths with umlauts work end to end.
    let dir = scratch_dir("umlaut_üäö");
    let file = dir.join("daten_größer.csv");
    let frame = Frame::new(vec!["ort".into()], vec![Column::Str(vec![Some("Zürich".into())])]).unwrap();
    let (res, _) = run_kernel(
        "CsvWriter",
        &[("table", frame.clone().into_value()), ("target", Value::str(file.to_string_lossy()))],
    );
    assert!(res.is_ok(), "{res:?}");
    let (res, _) = run_kernel("CsvReader", &[("path", Value::str(file.to_string_lossy()))]);
    let out = res.unwrap();
    assert_eq!(Frame::of(&out["table"]).unwrap(), &frame);
    let _ = fs::remove_dir_all(&dir);
}

/// Simple deterministic xorshift64 PRNG for the seeded round-trip test.
struct Rng(u64);
impl Rng {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn range(&mut self, n: usize) -> usize {
        (self.next_u64() as usize) % n
    }
}

#[test]
fn randomised_round_trip_with_fixed_seed() {
    let dir = scratch_dir("fuzz");
    let mut rng = Rng(0xC1C5_7EED_2026_1229);
    let seps = [Separator::Comma, Separator::Semicolon, Separator::Tab, Separator::Pipe];
    let decs = [DecimalSign::Point, DecimalSign::Comma];
    let encs =
        [WriteEncoding::Utf8, WriteEncoding::Utf8Bom, WriteEncoding::Utf16Le, WriteEncoding::Windows1252];
    let text_pieces = [
        "hello",
        "äöü",
        "a,b",
        "c;d",
        "e\tf",
        "g|h",
        "say \"hi\"",
        "5\" pipe",
        "Size 10\" x 4\"",
        "+491701234567",
        "1E10",
        "12E5",
        "l1\nl2",
        "l1\r\nl2",
        "=1+1",
        "",
        "00123",
        "  spaced  ",
    ];

    for trial in 0..50 {
        let rows = 5 + rng.range(60);
        let enc = encs[rng.range(encs.len())];
        let mut ints = Vec::with_capacity(rows);
        let mut floats = Vec::with_capacity(rows);
        let mut strs = Vec::with_capacity(rows);
        let mut bools = Vec::with_capacity(rows);
        let mut dates = Vec::with_capacity(rows);
        let mut plus_nums = Vec::with_capacity(rows);
        let mut part_nums = Vec::with_capacity(rows);
        for r in 0..rows {
            // Include an all-missing multi-column row periodically.
            if r == 2 {
                ints.push(None);
                floats.push(None);
                strs.push(None);
                bools.push(None);
                dates.push(None);
                plus_nums.push(None);
                part_nums.push(None);
                continue;
            }
            ints.push(if rng.range(5) == 0 { None } else { Some((rng.next_u64() as i64) / 2) });
            floats.push(if rng.range(5) == 0 {
                None
            } else {
                let raw = ((rng.next_u64() % 1_000_000) as f64 - 500_000.0) / 137.0;
                Some(raw)
            });
            strs.push(if rng.range(6) == 0 {
                None
            } else {
                let mut s = String::from("t:");
                let parts = 1 + rng.range(3);
                for _ in 0..parts {
                    s.push_str(text_pieces[rng.range(text_pieces.len())]);
                }
                if enc != WriteEncoding::Windows1252 && rng.range(8) == 0 {
                    s.push('\0');
                }
                Some(Arc::from(s))
            });
            bools.push(if rng.range(5) == 0 { None } else { Some(rng.range(2) == 1) });
            dates.push(if rng.range(5) == 0 { None } else { Some(18_000 + rng.range(3_000) as i32) });
            plus_nums.push(if rng.range(4) == 0 {
                None
            } else {
                Some(Arc::from(format!("+{}", 1000 + rng.range(9_999_999))))
            });
            part_nums.push(if rng.range(4) == 0 {
                None
            } else {
                Some(Arc::from(format!("{}E{}", 1 + rng.range(99), 1 + rng.range(12))))
            });
        }
        let frame = Frame::new(
            vec!["i".into(), "f".into(), "s".into(), "b".into(), "d".into(), "p".into(), "e".into()],
            vec![
                Column::Int(ints),
                Column::Float(floats),
                Column::Str(strs),
                Column::Bool(bools),
                Column::Date(dates),
                Column::Str(plus_nums),
                Column::Str(part_nums),
            ],
        )
        .unwrap();

        let sep = seps[rng.range(seps.len())];
        let dec = decs[rng.range(decs.len())];
        let quoting = if rng.range(2) == 0 { Quoting::Minimal } else { Quoting::Always };
        let eol = if rng.range(2) == 0 { LineEnding::Windows } else { LineEnding::Unix };

        let p = dir.join(format!("rand_{trial}.csv"));
        write_csv(
            &frame,
            &p,
            &WriteOptions {
                separator: sep,
                encoding: enc,
                decimal: dec,
                has_header: true,
                quoting,
                line_ending: eol,
            },
            None,
        )
        .unwrap();
        let (back, _) = read_csv(
            &p,
            &ReadOptions {
                separator: Some(sep),
                decimal: Some(dec),
                has_header: HeaderMode::Yes,
                ..Default::default()
            },
            None,
        )
        .unwrap_or_else(|e| panic!("trial {trial} ({sep:?} {dec:?} {enc:?}): {e}"));
        assert_eq!(back, frame, "trial {trial} ({sep:?} {dec:?} {enc:?} {quoting:?} {eol:?})");
    }

    // Single-column round-trip with missing values, empty text, quotes, and NUL.
    let single = Frame::new(
        vec!["col".into()],
        vec![Column::Str(vec![Some("a\0b".into()), None, Some("".into()), Some("5\" pipe".into()), None])],
    )
    .unwrap();
    let ps = dir.join("single_roundtrip.csv");
    write_csv(&single, &ps, &WriteOptions::default(), None).unwrap();
    let (back, info) = read_csv(&ps, &ReadOptions::default(), None).unwrap();
    assert_eq!(back, single);
    assert_eq!(info.separator, None);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn review_plus_integers_and_unsigned_exponents_stay_text() {
    let dir = scratch_dir("rev_nums");
    let content = "\
phone,signed_float,part,sci_dec,sci_plus,sci_minus,big_mix
+491701234567,+1.5,12E5,1.5e3,1e+16,1e-05,9007199254740993
+493012345678,-2.5,1E10,2.5e2,2e+17,2e-06,1.5
";
    let p = write_bytes(&dir, "nums.csv", content.as_bytes());
    let (frame, _) = read_csv(&p, &ReadOptions::default(), None).unwrap();

    // 1. Plain whole number with leading '+' stays text; '+1.5' is float.
    assert!(matches!(frame.columns()[0].as_ref(), Column::Str(_)), "{:?}", frame.columns()[0]);
    assert_eq!(frame.columns()[0].text(0).as_deref(), Some("+491701234567"));
    assert_eq!(frame.columns()[1].as_ref(), &Column::Float(vec![Some(1.5), Some(-2.5)]));

    // 2. '12E5' and '1E10' stay text; decimal or signed exponents are floats.
    assert!(matches!(frame.columns()[2].as_ref(), Column::Str(_)), "{:?}", frame.columns()[2]);
    assert_eq!(frame.columns()[2].text(0).as_deref(), Some("12E5"));
    assert_eq!(frame.columns()[2].text(1).as_deref(), Some("1E10"));
    assert_eq!(frame.columns()[3].as_ref(), &Column::Float(vec![Some(1500.0), Some(250.0)]));
    assert_eq!(frame.columns()[4].as_ref(), &Column::Float(vec![Some(1e16), Some(2e17)]));
    assert_eq!(frame.columns()[5].as_ref(), &Column::Float(vec![Some(1e-5), Some(2e-6)]));

    // 3. Integer above 2^53 mixed with float stays text (no lost digits).
    assert!(matches!(frame.columns()[6].as_ref(), Column::Str(_)), "{:?}", frame.columns()[6]);
    assert_eq!(frame.columns()[6].text(0).as_deref(), Some("9007199254740993"));
    assert_eq!(frame.columns()[6].text(1).as_deref(), Some("1.5"));

    // Writer output for large/small floats still reads back as float.
    let floats = Frame::new(
        vec!["x".into()],
        vec![Column::Float(vec![Some(1e16), Some(1e-5), Some(1.0), Some(-2.5e20)])],
    )
    .unwrap();
    let pw = dir.join("sci_rt.csv");
    write_csv(&floats, &pw, &WriteOptions::default(), None).unwrap();
    let (back, _) = read_csv(&pw, &ReadOptions::default(), None).unwrap();
    assert_eq!(back, floats);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn review_utc_z_datetimes_mixed_vs_all_utc() {
    let dir = scratch_dir("rev_utc");
    let content = "\
utc_only,mixed
2024-01-02T03:04:05Z,2024-01-02T03:04:05Z
2024-01-03T04:05:06Z,2024-01-03T04:05:06
";
    let p = write_bytes(&dir, "utc.csv", content.as_bytes());
    let (frame, info) = read_csv(&p, &ReadOptions::default(), None).unwrap();
    assert!(matches!(frame.columns()[0].as_ref(), Column::Datetime(_)));
    assert!(matches!(frame.columns()[1].as_ref(), Column::Str(_)));
    assert_eq!(info.utc_columns, vec!["utc_only".to_string()]);
    assert!(info.notes.iter().any(|n| n.contains("times are UTC")), "{:?}", info.notes);
    assert!(info.status_text("utc.csv").contains("times are UTC"));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn review_auto_utf8_with_non_ascii_before_bad_byte_errors() {
    let dir = scratch_dir("rev_utf8");

    // Within first 64 KiB: valid UTF-8 umlaut followed by invalid byte 0xE4.
    let mut short_bad = "stadt,n\nMünchen,1\n".as_bytes().to_vec();
    short_bad.extend_from_slice(b"K\xF6ln,2\n");
    let ps = write_bytes(&dir, "short_bad.csv", &short_bad);
    let err = read_csv(&ps, &ReadOptions::default(), None).unwrap_err();
    assert!(err.contains("Invalid UTF-8") && err.contains("line 3") && err.contains("by hand"), "{err}");

    // Past first 64 KiB: valid UTF-8 umlaut in prefix, invalid byte after 64 KiB.
    let mut long_bad = "stadt,n\nMünchen,0\n".as_bytes().to_vec();
    for i in 1..10_000 {
        long_bad.extend_from_slice(format!("item_{i},{i}\n").as_bytes());
    }
    long_bad.extend_from_slice(b"K\xF6ln,10000\n");
    let pl = write_bytes(&dir, "long_bad.csv", &long_bad);
    let err = read_csv(&pl, &ReadOptions::default(), None).unwrap_err();
    assert!(err.contains("Invalid UTF-8") && err.contains("line 10002") && err.contains("by hand"), "{err}");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn review_quotes_in_unquoted_fields_and_closing_quote_error() {
    let dir = scratch_dir("rev_quotes");
    let p = write_bytes(&dir, "pipes.csv", b"desc,qty\n5\" pipe,10\nSize 10\" x 4\",20\n");
    let (frame, info) = read_csv(&p, &ReadOptions::default(), None).unwrap();
    assert_eq!(info.separator, Some(Separator::Comma));
    assert_eq!(frame.columns()[0].text(0).as_deref(), Some("5\" pipe"));
    assert_eq!(frame.columns()[0].text(1).as_deref(), Some("Size 10\" x 4\""));

    // Text after a closing quote stays an error naming the line.
    let pb = write_bytes(&dir, "after_close.csv", b"desc,qty\n\"5\" pipe,10\n");
    let err = read_csv(&pb, &ReadOptions::default(), None).unwrap_err();
    assert!(err.contains("Malformed quoted field") && err.contains("line 2"), "{err}");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn review_empty_lines_multi_vs_single_column_and_nul() {
    let dir = scratch_dir("rev_empty");

    // Multi-column: empty lines before header and between rows are skipped and counted.
    let pm = write_bytes(&dir, "multi_empty.csv", b"\n\na,b\n1,2\n\n3,4\n\n");
    let (fm, im) = read_csv(&pm, &ReadOptions::default(), None).unwrap();
    assert_eq!(fm.names(), &["a", "b"]);
    assert_eq!(fm.height(), 2);
    assert_eq!(im.empty_lines, 4);

    // Single-column: empty line stays a missing value; NUL is preserved; separator is "none".
    let ps = write_bytes(&dir, "single_nul.csv", b"item\na\0b\n\nc\n");
    let (fs_frame, is_info) = read_csv(&ps, &ReadOptions::default(), None).unwrap();
    assert_eq!(fs_frame.height(), 3);
    assert_eq!(fs_frame.columns()[0].text(0).as_deref(), Some("a\0b"));
    assert!(fs_frame.columns()[0].is_null(1));
    assert_eq!(fs_frame.columns()[0].text(2).as_deref(), Some("c"));
    assert_eq!(is_info.separator, None);
    let info_val = is_info.to_value().to_json().unwrap();
    assert_eq!(info_val["separator"], serde_json::json!("none"));
    assert!(is_info.status_text("single_nul.csv").contains("none"));

    // Multi-column all-null row still has its separator and is NOT skipped.
    let all_null = Frame::new(
        vec!["a".into(), "b".into()],
        vec![
            Column::Int(vec![Some(1), None, Some(3)]),
            Column::Str(vec![Some("x".into()), None, Some("z".into())]),
        ],
    )
    .unwrap();
    let p_rt = dir.join("all_null_rt.csv");
    write_csv(&all_null, &p_rt, &WriteOptions::default(), None).unwrap();
    let (back, back_info) = read_csv(&p_rt, &ReadOptions::default(), None).unwrap();
    assert_eq!(back, all_null);
    assert_eq!(back_info.empty_lines, 0);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn review_late_decimal_comma_and_leading_zero_decimals() {
    let dir = scratch_dir("rev_dec");

    // 100 integer rows, first decimal comma arrives in row 100 (past 64-row sample).
    let mut buf = String::from("name;val\n");
    for i in 0..100 {
        buf.push_str(&format!("r{i};{i}\n"));
    }
    buf.push_str("r100;1,5\n");
    let p = write_bytes(&dir, "late_dec.csv", buf.as_bytes());
    let (frame, info) = read_csv(&p, &ReadOptions::default(), None).unwrap();
    assert_eq!(info.decimal, DecimalSign::Comma);
    assert!(matches!(frame.columns()[1].as_ref(), Column::Float(_)), "{:?}", frame.columns()[1]);
    assert_eq!(frame.columns()[1].text(100).as_deref(), Some("1.5"));

    // 0,125 is unmistakable comma decimal; 0.125 is unmistakable point decimal.
    let pc = write_bytes(&dir, "zero_comma.csv", b"v\n0,125\n");
    let (fc, ic) = read_csv(&pc, &ReadOptions::default(), None).unwrap();
    assert_eq!(ic.decimal, DecimalSign::Comma);
    assert_eq!(fc.columns()[0].as_ref(), &Column::Float(vec![Some(0.125)]));

    let pp = write_bytes(&dir, "zero_point.csv", b"v\n0.125\n");
    let (fp, ip) = read_csv(&pp, &ReadOptions::default(), None).unwrap();
    assert_eq!(ip.decimal, DecimalSign::Point);
    assert_eq!(fp.columns()[0].as_ref(), &Column::Float(vec![Some(0.125)]));

    // Empty headers use 1-based column_N naming.
    let peh = write_bytes(&dir, "empty_hdr3.csv", b"a,b,,d\n1,2,3,4\n");
    let (feh, _) = read_csv(&peh, &ReadOptions::default(), None).unwrap();
    assert_eq!(feh.names(), &["a", "b", "column_3", "d"]);

    let _ = fs::remove_dir_all(&dir);
}

#[cfg(windows)]
#[test]
fn reader_fails_loudly_on_locked_file() {
    use std::os::windows::fs::OpenOptionsExt;
    let dir = scratch_dir("locked");
    let path = write_bytes(&dir, "locked.csv", b"a,b\n1,2\n");
    let _guard = fs::OpenOptions::new().read(true).write(true).share_mode(0).open(&path).unwrap();
    let err = read_csv(&path, &ReadOptions::default(), None).unwrap_err();
    assert!(err.contains("Could not open"), "{err}");
    drop(_guard);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
#[ignore]
fn bench_100mb_csv_read_release() {
    let dir = scratch_dir("bench100");
    let path = dir.join("big_100mb.csv");
    let target_bytes: u64 = 100 * 1024 * 1024;
    let mut written: u64 = 0;
    {
        let mut w = std::io::BufWriter::with_capacity(256 * 1024, File::create(&path).unwrap());
        let hdr = b"id,score,ratio,flag,day,label\n";
        w.write_all(hdr).unwrap();
        written += hdr.len() as u64;
        let mut i: u64 = 0;
        while written < target_bytes {
            let line = format!(
                "{i},{},1.25,{},2024-06-15,item_{i}_sample_text\n",
                i * 7,
                if i.is_multiple_of(2) { "true" } else { "false" }
            );
            w.write_all(line.as_bytes()).unwrap();
            written += line.len() as u64;
            i += 1;
        }
        w.flush().unwrap();
    }
    let size = fs::metadata(&path).unwrap().len();
    let start = std::time::Instant::now();
    let (frame, info) = read_csv(&path, &ReadOptions::default(), None).unwrap();
    let elapsed = start.elapsed();
    let _ = fs::remove_dir_all(&dir);
    eprintln!(
        "BENCH 100MB: file={:.2} MiB, rows={}, cols={}, elapsed={:.3} s, throughput={:.1} MiB/s, enc={}, sep={}",
        size as f64 / (1024.0 * 1024.0),
        frame.height(),
        frame.width(),
        elapsed.as_secs_f64(),
        (size as f64 / (1024.0 * 1024.0)) / elapsed.as_secs_f64(),
        info.encoding.name(),
        info.separator.map_or("none", Separator::name)
    );
}
