// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The native Polars suite against V6: saved state (the state manifest),
//! the Excel Reader against what polars' `read_excel` reads from a
//! workbook xlsxwriter wrote (`fixture.xlsx` / `fixture.json`, written by
//! `make_fixture.py`), the Excel Writer by reading back what it saved, and
//! the Polars Table by its display.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use serde_json::Value as Json;
use weave_core::node::{Context, KernelOutput, Ui};
use weave_core::table::{Column, Table as Frame};
use weave_core::value::{Value, ValueMap};
use weave_lint::{Options, Severity, check_manifest};

const MANIFEST: &str = include_str!("../../../weave_lint/node_state_manifest.json");
const FIXTURE: &str = include_str!("fixture.json");

fn fixture_book() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests").join("fixture.xlsx")
}

fn run(kind: &str, inputs: ValueMap) -> (Result<ValueMap, String>, Vec<(String, Value)>) {
    let entry = weave_nodes_table::entries().into_iter().find(|e| e.kind == kind).unwrap();
    let mut kernel = (entry.make)();
    let names = entry.spec.outputs.iter().map(|p| p.name.clone()).collect();
    let mut ctx = Context::new(Arc::new(AtomicBool::new(false)), names);
    let result = kernel.compute(&inputs, &mut ctx).map_err(|e| e.message).map(|o| match o {
        KernelOutput::Map(m) => m,
        other => panic!("{kind}: {other:?}"),
    });
    (result, ctx.displays().to_vec())
}

fn inputs(items: &[(&str, Value)]) -> ValueMap {
    items.iter().map(|(k, v)| (k.to_string(), v.clone())).collect()
}

fn status(displays: &[(String, Value)]) -> String {
    match displays.iter().rev().find(|(k, _)| k == "status") {
        Some((_, Value::Str(s))) => s.to_string(),
        other => panic!("no status: {other:?}"),
    }
}

fn as_json(f: &Frame) -> Json {
    use weave_core::value::TableSource;
    let cells: Vec<Json> = (0..f.height())
        .map(|r| {
            Json::Array(f.columns().iter().map(|c| c.text(r).map_or(Json::Null, Json::String)).collect())
        })
        .collect();
    serde_json::json!({"columns": f.names(), "dtypes": TableSource::dtypes(f), "cells": cells})
}

#[test]
fn saved_state_matches_the_v6_manifest() {
    let manifest: Json = serde_json::from_str(MANIFEST).unwrap();
    let kinds = weave_nodes_table::kinds();
    assert_eq!(
        kinds,
        [
            "AppendTables",
            "ArrayToTable",
            "CalculateColumn",
            "ChangeColumnType",
            "CsvReader",
            "CsvWriter",
            "DescribeTable",
            "ExcelReader",
            "ExcelWriter",
            "FilterRows",
            "Group",
            "JoinTables",
            "MissingValues",
            "Pivot",
            "RemoveDuplicates",
            "RenameColumns",
            "SelectColumns",
            "SortRows",
            "TableToArray",
            "TableView",
            "TakeRows",
            "TransposeTable",
            "Unpivot",
        ]
    );
    let v6_kinds = ["CsvReader", "CsvWriter", "ExcelReader", "ExcelWriter", "TableView"];
    let decls: Vec<_> = v6_kinds.iter().map(|k| (*weave_nodes_table::declaration(k)).clone()).collect();
    for d in &decls {
        let recorded = manifest["classes"][&d.kind]["declaration_signature"].as_str();
        assert_eq!(recorded, Some(d.signature().as_str()), "{}: declaration signature", d.kind);
        assert_eq!(d.state.signature, d.signature(), "{}: the exported signature is V6's", d.kind);
    }
    for k in [
        "AppendTables",
        "ArrayToTable",
        "CalculateColumn",
        "ChangeColumnType",
        "DescribeTable",
        "FilterRows",
        "Group",
        "JoinTables",
        "MissingValues",
        "Pivot",
        "RemoveDuplicates",
        "RenameColumns",
        "SelectColumns",
        "SortRows",
        "TableToArray",
        "TakeRows",
        "TransposeTable",
        "Unpivot",
    ] {
        let d = weave_nodes_table::declaration(k);
        assert_eq!(d.state.signature, d.signature(), "{k}: declaration signature");
    }
    let findings = check_manifest(&manifest, &decls, &Options::default()).unwrap();
    let ours: Vec<_> = findings
        .iter()
        .filter(|f| decls.iter().any(|d| d.kind == f.kind) && f.severity != Severity::Info)
        .collect();
    assert!(ours.is_empty(), "{ours:#?}");
}

#[test]
fn the_reader_reads_a_sheet_as_polars_does() {
    let cases: Vec<Json> = serde_json::from_str(FIXTURE).unwrap();
    for case in &cases {
        let sheet = case["sheet"].as_str().unwrap();
        let header = case["has_header"].as_bool().unwrap();
        let (result, displays) = run(
            "ExcelReader",
            inputs(&[
                ("path", Value::str(fixture_book().to_string_lossy())),
                ("sheet", Value::str(sheet)),
                ("has_header", Value::Bool(header)),
            ]),
        );
        let out = result.unwrap();
        let df = Frame::of(&out["table"]).expect("a frame");
        let mut want = case.clone();
        let obj = want.as_object_mut().unwrap();
        obj.remove("sheet");
        obj.remove("has_header");
        assert_eq!(as_json(df), want, "sheet {sheet:?}, header {header}");
        let shown = if sheet.is_empty() { "Data" } else { sheet };
        assert_eq!(
            status(&displays),
            format!(
                "fixture.xlsx [{shown}]: {} {} x {} {}. Sheets: Data, Second.",
                df.height(),
                if df.height() == 1 { "row" } else { "rows" },
                df.width(),
                if df.width() == 1 { "column" } else { "columns" }
            )
        );
        assert_eq!(out["sheets"].to_json().unwrap(), serde_json::json!(["Data", "Second"]));
    }
}

#[test]
fn the_reader_reports_as_v6_does() {
    let (result, displays) = run("ExcelReader", inputs(&[("path", Value::str("  "))]));
    let out = result.unwrap();
    assert!(matches!(out["table"], Value::None) && matches!(out["sheets"], Value::None));
    assert_eq!(status(&displays), "Pick a workbook.");

    let (result, displays) = run("ExcelReader", inputs(&[("path", Value::str("nowhere.xlsx"))]));
    assert_eq!(result.unwrap_err(), "No file at nowhere.xlsx.");
    assert_eq!(status(&displays), "Failed: No file at nowhere.xlsx.");

    let path = Value::str(fixture_book().to_string_lossy());
    let (result, _) = run("ExcelReader", inputs(&[("path", path), ("sheet", Value::str("Nope"))]));
    assert_eq!(result.unwrap_err(), "fixture.xlsx has no sheet 'Nope'; it has Data, Second.");
}

fn sample() -> Frame {
    Frame::new(
        ["id", "value", "label", "ok", "when", "day"].map(String::from).to_vec(),
        vec![
            Column::Int(vec![Some(1), Some(2), Some(3)]),
            Column::Float(vec![Some(0.5), None, Some(-2.25)]),
            Column::Str(vec![Some("a".into()), Some("b c".into()), None]),
            Column::Bool(vec![Some(true), Some(false), Some(true)]),
            Column::Datetime(vec![Some(1_704_164_645_000), None, Some(1_704_164_645_250)]),
            Column::Date(vec![Some(19_724), Some(19_725), None]),
        ],
    )
    .unwrap()
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("weave-nodes-table-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir.join(name)
}

#[test]
fn the_writer_saves_what_the_reader_reads_back() {
    let target = scratch("saved");
    let (result, displays) = run(
        "ExcelWriter",
        inputs(&[
            ("table", sample().into_value()),
            ("target", Value::str(target.to_string_lossy())),
            ("sheet", Value::str("Results")),
            ("autofit", Value::Bool(true)),
        ]),
    );
    let out = result.unwrap();
    let saved = target.with_extension("xlsx");
    assert_eq!(out["path"].to_json().unwrap(), Json::String(saved.to_string_lossy().into_owned()));
    assert_eq!(status(&displays), "Saved 3 rows x 6 columns to saved.xlsx [Results] with rust_xlsxwriter.");
    assert!(!saved.with_file_name(".saved.partial.xlsx").exists(), "the partial file is gone");
    let back = weave_nodes_table::excel::read_excel(&saved, "Results", true).unwrap();
    assert_eq!(as_json(&back), as_json(&sample()));
    // A copy for V6's polars to read (`WEAVE_POLARS_KEEP=<path>`).
    if let Ok(keep) = std::env::var("WEAVE_POLARS_KEEP") {
        std::fs::copy(&saved, keep).unwrap();
    }
    let _ = std::fs::remove_file(saved);
}

#[test]
fn the_writer_refuses_as_v6_does() {
    let target = Value::str(scratch("refused.xlsx").to_string_lossy());
    let cases = [
        (inputs(&[]), "Nothing to save: connect a table first."),
        (inputs(&[("table", Value::Int(3))]), "Expected a table, got an integer."),
        (inputs(&[("table", sample().into_value())]), "Pick where to save the workbook."),
        (
            inputs(&[
                ("table", sample().into_value()),
                ("target", target.clone()),
                ("sheet", Value::str("a/b")),
            ]),
            "Sheet 'a/b': a sheet name cannot contain /.",
        ),
        (
            inputs(&[("table", sample().into_value()), ("target", Value::str("out.csv"))]),
            "out.csv: Excel files are written as .xlsx.",
        ),
    ];
    for (given, why) in cases {
        let (result, displays) = run("ExcelWriter", given);
        assert_eq!(result.unwrap_err(), why);
        assert_eq!(status(&displays), format!("Failed: {why}"));
    }
}

#[test]
fn save_runs_the_writer() {
    let entry = weave_nodes_table::entries().into_iter().find(|e| e.kind == "ExcelWriter").unwrap();
    assert!(entry.spec.manual, "the writer runs on Save only");
    let hooks = (entry.make)().hooks().expect("the writer has hooks");
    let mut ui = Ui::new(ValueMap::new(), ValueMap::new());
    hooks.on_action("btn_save", &mut ui).unwrap();
    assert!(!ui.effects().is_empty(), "Save executes the node");
}

#[test]
fn the_table_shows_a_frame_and_its_size() {
    let (result, displays) = run("TableView", inputs(&[("table", sample().into_value())]));
    assert!(result.unwrap().is_empty());
    let shown: std::collections::HashMap<_, _> = displays.into_iter().collect();
    assert_eq!(shown["shape"].to_json().unwrap(), Json::String("3 rows × 6 cols".into()));
    let Value::Opaque(o) = &shown["table_data"] else { panic!("a frame") };
    let t = o.as_table().expect("a table");
    assert_eq!(
        (0..6).map(|c| if t.is_null(2, c) { None } else { Some(t.cell_text(2, c)) }).collect::<Vec<_>>(),
        [
            Some("3".into()),
            Some("-2.25".into()),
            None,
            Some("true".into()),
            Some("2024-01-02 03:04:05.250000".into()),
            None,
        ]
    );

    let (_, displays) = run("TableView", inputs(&[]));
    let shown: std::collections::HashMap<_, _> = displays.into_iter().collect();
    assert_eq!(shown["shape"].to_json().unwrap(), Json::String("empty".into()));
    assert!(matches!(shown["table_data"], Value::None));

    // A dict of lists converts, as V6's wire converts it.
    let mut m = indexmap::IndexMap::new();
    m.insert("a".to_string(), Value::list(vec![Value::Int(1), Value::Float(2.5)]));
    let (_, displays) = run("TableView", inputs(&[("table", Value::map(m))]));
    let shown: std::collections::HashMap<_, _> = displays.into_iter().collect();
    assert_eq!(shown["shape"].to_json().unwrap(), Json::String("2 rows × 1 col".into()));
}

#[test]
fn the_table_shows_arrays_and_rejects_unreadable_values() {
    use weave_core::array::{Array, Complex64};

    // 0-D (scalar) array: one cell, g6 formatting.
    let scalar = Array::from_vec(vec![1.0f64 / 3.0], vec![]).unwrap();
    let (res, displays) = run("TableView", inputs(&[("table", Value::Array(Arc::new(scalar)))]));
    assert!(res.is_ok());
    let shown: std::collections::HashMap<_, _> = displays.into_iter().collect();
    assert_eq!(shown["shape"].to_json().unwrap(), Json::String("scalar (1 row × 1 col)".into()));
    let Value::Array(a) = &shown["table_data"] else { panic!("kept as array") };
    assert_eq!((a.grid(), a.cell_text(0, 0).as_str()), ((1, 1), "0.333333"));

    // 1-D array: one column.
    let vec1 = Array::from_vec(vec![2.0f64, -3.5, 4.0], vec![3]).unwrap();
    let (_, displays) = run("TableView", inputs(&[("table", Value::Array(Arc::new(vec1)))]));
    let shown: std::collections::HashMap<_, _> = displays.into_iter().collect();
    assert_eq!(shown["shape"].to_json().unwrap(), Json::String("3 rows × 1 col".into()));
    let Value::Array(a) = &shown["table_data"] else { panic!("kept as array") };
    assert_eq!((a.cell_text(0, 0).as_str(), a.cell_text(1, 0).as_str()), ("2", "-3.5"));

    // 2-D array.
    let mat2 = Array::from_vec(vec![1i64, 2, 3, 4, 5, 6], vec![2, 3]).unwrap();
    let (_, displays) = run("TableView", inputs(&[("table", Value::Array(Arc::new(mat2)))]));
    let shown: std::collections::HashMap<_, _> = displays.into_iter().collect();
    assert_eq!(shown["shape"].to_json().unwrap(), Json::String("2 rows × 3 cols".into()));
    let Value::Array(a) = &shown["table_data"] else { panic!("kept as array") };
    assert_eq!(a.cell_text(1, 2), "6");

    // 3-D array: first axis as rows, trailing axes flattened into columns.
    let t3 = Array::from_vec((0..24i64).collect(), vec![2, 3, 4]).unwrap();
    let (_, displays) = run("TableView", inputs(&[("table", Value::Array(Arc::new(t3)))]));
    let shown: std::collections::HashMap<_, _> = displays.into_iter().collect();
    assert_eq!(shown["shape"].to_json().unwrap(), Json::String("2 rows × 12 cols (shape 2×3×4)".into()));
    let Value::Array(a) = &shown["table_data"] else { panic!("kept as array") };
    assert_eq!((a.grid(), a.cell_text(1, 11).as_str()), ((2, 12), "23"));

    // Complex array.
    let c = Array::from_vec(vec![Complex64 { re: 1.0, im: 2.0 }, Complex64 { re: 0.0, im: -3.0 }], vec![2])
        .unwrap();
    let (_, displays) = run("TableView", inputs(&[("table", Value::Array(Arc::new(c)))]));
    let shown: std::collections::HashMap<_, _> = displays.into_iter().collect();
    let Value::Array(a) = &shown["table_data"] else { panic!("kept as array") };
    assert_eq!((a.cell_text(0, 0).as_str(), a.cell_text(1, 0).as_str()), ("(1+2j)", "-3j"));

    // Direct scalar number/bool input (what ArrayTable accepted via scalar->array cast).
    let (_, displays) = run("TableView", inputs(&[("table", Value::Float(2.5))]));
    let shown: std::collections::HashMap<_, _> = displays.into_iter().collect();
    assert_eq!(shown["shape"].to_json().unwrap(), Json::String("scalar (1 row × 1 col)".into()));
    let Value::Array(a) = &shown["table_data"] else { panic!("scalar shown as 0-d array") };
    assert_eq!(a.cell_text(0, 0), "2.5");

    // Text and bytes fail with a real error.
    let (res, _) = run("TableView", inputs(&[("table", Value::str("not a table"))]));
    assert_eq!(res.unwrap_err(), "Cannot show text as a table.");
    let (res, _) = run("TableView", inputs(&[("table", Value::Bytes(Arc::from(b"abc".as_slice())))]));
    assert_eq!(res.unwrap_err(), "Cannot show bytes as a table.");
}

#[test]
fn the_table_shows_flat_lists_single_value_dicts_and_ragged_lists() {
    let big = (1_i64 << 53) + 1;

    // Flat list of ints (including > 2^53) stays exact in one column.
    let (_, displays) = run(
        "TableView",
        inputs(&[("table", Value::list(vec![Value::Int(1), Value::Int(big), Value::None]))]),
    );
    let shown: std::collections::HashMap<_, _> = displays.into_iter().collect();
    assert_eq!(shown["shape"].to_json().unwrap(), Json::String("3 rows × 1 col".into()));
    let Value::Opaque(o) = &shown["table_data"] else { panic!("a frame") };
    let t = o.as_table().expect("a table");
    assert_eq!(t.columns(), vec!["column_1"]);
    assert_eq!(
        (0..3).map(|r| if t.is_null(r, 0) { None } else { Some(t.cell_text(r, 0)) }).collect::<Vec<_>>(),
        [Some("1".into()), Some("9007199254740993".into()), None]
    );

    // Mixed flat list keeps ints > 2^53 exact.
    let (_, displays) = run(
        "TableView",
        inputs(&[(
            "table",
            Value::list(vec![
                Value::Int(big),
                Value::Float(2.5),
                Value::Bool(true),
                Value::str("hi"),
                Value::None,
            ]),
        )]),
    );
    let shown: std::collections::HashMap<_, _> = displays.into_iter().collect();
    let Value::Opaque(o) = &shown["table_data"] else { panic!("a frame") };
    let t = o.as_table().expect("a table");
    assert_eq!(
        (0..5).map(|r| if t.is_null(r, 0) { None } else { Some(t.cell_text(r, 0)) }).collect::<Vec<_>>(),
        [Some("9007199254740993".into()), Some("2.5".into()), Some("True".into()), Some("hi".into()), None]
    );

    // Dictionary of single values becomes key/value columns.
    let mut single = indexmap::IndexMap::new();
    single.insert("a".to_string(), Value::Int(1));
    single.insert("b".to_string(), Value::str("x"));
    let (_, displays) = run("TableView", inputs(&[("table", Value::map(single))]));
    let shown: std::collections::HashMap<_, _> = displays.into_iter().collect();
    assert_eq!(shown["shape"].to_json().unwrap(), Json::String("2 rows × 2 cols".into()));
    let Value::Opaque(o) = &shown["table_data"] else { panic!("a frame") };
    let t = o.as_table().expect("a table");
    assert_eq!(t.columns(), vec!["key", "value"]);
    assert_eq!(
        [t.cell_text(0, 0), t.cell_text(0, 1), t.cell_text(1, 0), t.cell_text(1, 1)],
        ["a", "1", "b", "x"]
    );

    // Ragged list of lists pads shorter columns with empty cells.
    let (_, displays) = run(
        "TableView",
        inputs(&[(
            "table",
            Value::list(vec![
                Value::list(vec![Value::Int(1), Value::Int(2), Value::Int(3)]),
                Value::list(vec![Value::Int(10)]),
            ]),
        )]),
    );
    let shown: std::collections::HashMap<_, _> = displays.into_iter().collect();
    assert_eq!(shown["shape"].to_json().unwrap(), Json::String("3 rows × 2 cols".into()));
    let Value::Opaque(o) = &shown["table_data"] else { panic!("a frame") };
    let t = o.as_table().expect("a table");
    assert_eq!([t.is_null(0, 1), t.is_null(1, 1), t.is_null(2, 1)], [false, true, true]);
    assert_eq!(t.cell_text(0, 1), "10");

    // Ragged dictionary of lists pads shorter columns with empty cells.
    let mut ragged = indexmap::IndexMap::new();
    ragged.insert("a".to_string(), Value::list(vec![Value::Int(1), Value::Int(2)]));
    ragged.insert("b".to_string(), Value::list(vec![Value::str("only")]));
    let (_, displays) = run("TableView", inputs(&[("table", Value::map(ragged.clone()))]));
    let shown: std::collections::HashMap<_, _> = displays.into_iter().collect();
    assert_eq!(shown["shape"].to_json().unwrap(), Json::String("2 rows × 2 cols".into()));
    let Value::Opaque(o) = &shown["table_data"] else { panic!("a frame") };
    let t = o.as_table().expect("a table");
    assert_eq!([t.is_null(0, 1), t.is_null(1, 1)], [false, true]);
    assert_eq!(t.cell_text(0, 1), "only");

    // Writers keep using `as_frame`, which still refuses ragged dicts and flat lists.
    assert!(weave_nodes_table::as_frame(&Value::map(ragged)).is_none());
    assert!(weave_nodes_table::as_frame(&Value::list(vec![Value::Int(1), Value::Int(2)])).is_none());
}

#[test]
fn excel_keeps_blank_header_columns_of_zeros_and_drops_all_missing() {
    use calamine::{Data, Range};
    let mut range: Range<Data> = Range::new((0, 0), (2, 3));
    // Row 0: headers (col 1 blank with ints 0, col 2 blank with floats 0.0, col 3 blank all empty)
    range.set_value((0, 0), Data::String("id".into()));
    range.set_value((1, 0), Data::Int(1));
    range.set_value((2, 0), Data::Int(2));
    range.set_value((1, 1), Data::Int(0));
    range.set_value((2, 1), Data::Int(0));
    range.set_value((1, 2), Data::Float(0.0));
    range.set_value((2, 2), Data::Float(0.0));

    let t = weave_nodes_table::excel::frame_of(&range, true).unwrap();
    assert_eq!(t.names(), ["id", "column_2", "column_3"]);
    assert_eq!(t.height(), 2);
    assert_eq!(t.columns()[1].value(0), Value::Int(0));
    assert_eq!(t.columns()[2].value(1), Value::Int(0));
}
