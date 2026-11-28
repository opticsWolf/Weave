// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The native Polars suite against V6: saved state (the state manifest),
//! the Excel Reader against what polars' `read_excel` reads from a
//! workbook xlsxwriter wrote (`fixture.xlsx` / `fixture.json`, written by
//! `make_fixture.py`), the Excel Writer by reading back what it saved, and
//! the Polars Table by its display.

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use serde_json::Value as Json;
use weave_core::node::{Context, KernelOutput, Ui};
use weave_core::value::{Value, ValueMap};
use weave_lint::{check_manifest, Options, Severity};
use weave_polars::frame::{Column, Frame};

const MANIFEST: &str = include_str!("../../../../weave_lint/node_state_manifest.json");
const FIXTURE: &str = include_str!("fixture.json");

fn fixture_book() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests").join("fixture.xlsx")
}

fn run(kind: &str, inputs: ValueMap) -> (Result<ValueMap, String>, Vec<(String, Value)>) {
    let entry = weave_polars::entries().into_iter().find(|e| e.kind == kind).unwrap();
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
    use weave_core::value::Table;
    let cells: Vec<Json> = (0..f.height())
        .map(|r| {
            Json::Array(
                f.columns()
                    .iter()
                    .map(|c| c.text(r).map_or(Json::Null, Json::String))
                    .collect(),
            )
        })
        .collect();
    serde_json::json!({"columns": f.names(), "dtypes": Table::dtypes(f), "cells": cells})
}

#[test]
fn saved_state_matches_the_v6_manifest() {
    let manifest: Json = serde_json::from_str(MANIFEST).unwrap();
    let kinds = weave_polars::kinds();
    assert_eq!(kinds, ["PolarsExcelReaderNode", "PolarsExcelWriterNode", "PolarsTableViewNode"]);
    let decls: Vec<_> = kinds.iter().map(|k| (*weave_polars::declaration(k)).clone()).collect();
    for d in &decls {
        let recorded = manifest["classes"][&d.kind]["declaration_signature"].as_str();
        assert_eq!(recorded, Some(d.signature().as_str()), "{}: declaration signature", d.kind);
        assert_eq!(d.state.signature, d.signature(), "{}: the exported signature is V6's", d.kind);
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
            "PolarsExcelReaderNode",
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
                "fixture.xlsx [{shown}]: {} rows x {} columns. Sheets: Data, Second.",
                df.height(),
                df.width()
            )
        );
        assert_eq!(out["sheets"].to_json().unwrap(), serde_json::json!(["Data", "Second"]));
    }
}

#[test]
fn the_reader_reports_as_v6_does() {
    let (result, displays) = run("PolarsExcelReaderNode", inputs(&[("path", Value::str("  "))]));
    let out = result.unwrap();
    assert!(matches!(out["table"], Value::None) && matches!(out["sheets"], Value::None));
    assert_eq!(status(&displays), "Pick a workbook.");

    let (result, displays) = run("PolarsExcelReaderNode", inputs(&[("path", Value::str("nowhere.xlsx"))]));
    assert_eq!(result.unwrap_err(), "No file at nowhere.xlsx.");
    assert_eq!(status(&displays), "Failed: No file at nowhere.xlsx.");

    let path = Value::str(fixture_book().to_string_lossy());
    let (result, _) = run("PolarsExcelReaderNode", inputs(&[("path", path), ("sheet", Value::str("Nope"))]));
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
    let dir = std::env::temp_dir().join(format!("weave-polars-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir.join(name)
}

#[test]
fn the_writer_saves_what_the_reader_reads_back() {
    let target = scratch("saved");
    let (result, displays) = run(
        "PolarsExcelWriterNode",
        inputs(&[
            ("table", sample().into_value()),
            ("target", Value::str(target.to_string_lossy())),
            ("sheet", Value::str("Results")),
            ("writer", Value::str("auto")),
            ("autofit", Value::Bool(true)),
        ]),
    );
    let out = result.unwrap();
    let saved = target.with_extension("xlsx");
    assert_eq!(out["path"].to_json().unwrap(), Json::String(saved.to_string_lossy().into_owned()));
    assert_eq!(status(&displays), "Saved 3 rows x 6 columns to saved.xlsx [Results] with rust_xlsxwriter.");
    assert!(!saved.with_file_name(".saved.partial.xlsx").exists(), "the partial file is gone");
    let back = weave_polars::excel::read_excel(&saved, "Results", true).unwrap();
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
        (inputs(&[]), "Nothing to save: wire a DataFrame into table."),
        (inputs(&[("table", Value::Int(3))]), "table is a int, not a DataFrame."),
        (inputs(&[("table", sample().into_value())]), "Pick where to save the workbook."),
        (
            inputs(&[("table", sample().into_value()), ("target", target.clone()), ("sheet", Value::str("a/b"))]),
            "Sheet 'a/b': a sheet name cannot contain /.",
        ),
        (
            inputs(&[("table", sample().into_value()), ("target", Value::str("out.csv"))]),
            "out.csv: Excel files are written as .xlsx.",
        ),
        (
            inputs(&[("table", sample().into_value()), ("target", target), ("writer", Value::str("pandas"))]),
            "Unknown Excel writer 'pandas'; one of ('auto', 'rustpy-xlsxwriter', 'xlsxwriter').",
        ),
    ];
    for (given, why) in cases {
        let (result, displays) = run("PolarsExcelWriterNode", given);
        assert_eq!(result.unwrap_err(), why);
        assert_eq!(status(&displays), format!("Failed: {why}"));
    }
}

#[test]
fn save_runs_the_writer() {
    let entry = weave_polars::entries().into_iter().find(|e| e.kind == "PolarsExcelWriterNode").unwrap();
    assert!(entry.spec.manual, "the writer runs on Save only");
    let hooks = (entry.make)().hooks().expect("the writer has hooks");
    let mut ui = Ui::new(ValueMap::new(), ValueMap::new());
    hooks.on_action("btn_save", &mut ui).unwrap();
    assert!(!ui.effects().is_empty(), "Save executes the node");
}

#[test]
fn the_table_shows_a_frame_and_its_size() {
    let (result, displays) = run("PolarsTableViewNode", inputs(&[("table", sample().into_value())]));
    assert!(result.unwrap().is_empty());
    let shown: std::collections::HashMap<_, _> = displays.into_iter().collect();
    assert_eq!(shown["shape"].to_json().unwrap(), Json::String("3 rows × 6 cols".into()));
    let Value::Opaque(o) = &shown["table_data"] else { panic!("a frame") };
    let t = o.as_table().expect("a table");
    assert_eq!(
        (0..6).map(|c| t.cell_text(2, c)).collect::<Vec<_>>(),
        ["3", "-2.25", "null", "True", "2024-01-02 03:04:05.250000", "null"]
    );

    let (_, displays) = run("PolarsTableViewNode", inputs(&[]));
    let shown: std::collections::HashMap<_, _> = displays.into_iter().collect();
    assert_eq!(shown["shape"].to_json().unwrap(), Json::String("empty".into()));
    assert!(matches!(shown["table_data"], Value::None));

    // A dict of lists converts, as V6's wire converts it.
    let mut m = indexmap::IndexMap::new();
    m.insert("a".to_string(), Value::list(vec![Value::Int(1), Value::Float(2.5)]));
    let (_, displays) = run("PolarsTableViewNode", inputs(&[("table", Value::map(m))]));
    let shown: std::collections::HashMap<_, _> = displays.into_iter().collect();
    assert_eq!(shown["shape"].to_json().unwrap(), Json::String("2 rows × 1 cols".into()));
}
