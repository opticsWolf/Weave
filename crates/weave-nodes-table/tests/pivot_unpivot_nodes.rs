// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Node-level tests for Pivot and Unpivot.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use weave_core::node::{Context, Kernel, KernelOutput};
use weave_core::table::{Column, Table};
use weave_core::value::{Value, ValueMap};
use weave_nodes_table::pivot::Pivot;
use weave_nodes_table::unpivot::Unpivot;

fn run_node(
    kernel: &mut dyn Kernel,
    inputs: ValueMap,
    cancelled: bool,
) -> (Result<ValueMap, String>, Vec<(String, Value)>) {
    let flag = Arc::new(AtomicBool::new(cancelled));
    let mut ctx = Context::new(flag, vec![]);
    let res = kernel.compute(&inputs, &mut ctx).map(|out| match out {
        KernelOutput::Map(m) => m,
        other => panic!("expected map output, got {other:?}"),
    });
    (res.map_err(|e| e.message), ctx.displays().to_vec())
}

fn map(items: impl IntoIterator<Item = (&'static str, Value)>) -> ValueMap {
    items.into_iter().map(|(k, v)| (k.to_string(), v)).collect()
}

fn status_of(displays: &[(String, Value)]) -> String {
    displays.iter().rev().find(|(k, _)| k == "status").and_then(|(_, v)| v.as_str()).unwrap_or("").to_string()
}

fn table_of(outputs: &ValueMap) -> Table {
    Table::of(outputs.get("table").unwrap()).unwrap().clone()
}

#[test]
fn pivot_normal_none_error_special_names_limits_unfinished_and_waiting() {
    let mut node = Pivot;

    let (res, disp) = run_node(&mut node, map([]), false);
    assert!(res.unwrap().is_empty());
    assert_eq!(status_of(&disp), "Waiting for a table");

    let t = Table::new(
        vec!["item".into(), "kind".into(), "qty".into()],
        vec![
            Column::Str(vec![Some("apple".into()), Some("apple".into()), Some("pear".into())]),
            Column::Float(vec![Some(-0.0), Some(f64::NAN), None]),
            Column::Int(vec![Some(2), Some(3), Some(5)]),
        ],
    )
    .unwrap();

    // Unfinished: missing column_names / values -> calm status, no error.
    let (res, disp) = run_node(&mut node, map([("table", t.clone().into_value())]), false);
    assert!(res.unwrap().is_empty());
    assert_eq!(status_of(&disp), "Choose new columns and values");

    // Special column names: -0.0, NaN, missing.
    let (res, disp) = run_node(
        &mut node,
        map([
            ("table", t.clone().into_value()),
            ("stay_columns", Value::list(vec![Value::str("item")])),
            ("column_names", Value::str("kind")),
            ("values", Value::str("qty")),
            ("calculation", Value::str("sum")),
        ]),
        false,
    );
    let out = table_of(&res.unwrap());
    assert_eq!(out.names(), ["item", "0.0", "NaN", "missing"]);
    assert_eq!(status_of(&disp), "2 rows · 4 columns");

    // JoinText uses separator.
    let (res, _) = run_node(
        &mut node,
        map([
            ("table", t.clone().into_value()),
            ("stay_columns", Value::list(vec![Value::str("item")])),
            ("column_names", Value::str("kind")),
            ("values", Value::str("qty")),
            ("calculation", Value::str("join_text")),
            ("separator", Value::str(" | ")),
        ]),
        false,
    );
    assert_eq!(table_of(&res.unwrap()).width(), 4);

    // Default calculation "none" rejects duplicate cell.
    let dup = Table::new(
        vec!["item".into(), "kind".into(), "qty".into()],
        vec![
            Column::Str(vec![Some("apple".into()), Some("apple".into())]),
            Column::Str(vec![Some("a".into()), Some("a".into())]),
            Column::Int(vec![Some(2), Some(3)]),
        ],
    )
    .unwrap();
    let (res, _) = run_node(
        &mut node,
        map([
            ("table", dup.into_value()),
            ("stay_columns", Value::list(vec![Value::str("item")])),
            ("column_names", Value::str("kind")),
            ("values", Value::str("qty")),
            ("calculation", Value::str("none")),
        ]),
        false,
    );
    assert!(res.unwrap_err().contains("choose a calculation"));

    // Limit enforcement (max_new_cols).
    let (res, _) = run_node(
        &mut node,
        map([
            ("table", t.clone().into_value()),
            ("stay_columns", Value::list(vec![Value::str("item")])),
            ("column_names", Value::str("kind")),
            ("values", Value::str("qty")),
            ("calculation", Value::str("sum")),
            ("max_new_cols", Value::Int(1)),
        ]),
        false,
    );
    assert!(res.unwrap_err().contains("more than 1 new columns"));

    // Wrong type for max_cells errors cleanly.
    let (res, _) = run_node(
        &mut node,
        map([
            ("table", t.clone().into_value()),
            ("column_names", Value::str("kind")),
            ("values", Value::str("qty")),
            ("max_cells", Value::str("lots")),
        ]),
        false,
    );
    assert!(res.unwrap_err().contains("whole number"));

    // Gone column errors.
    let (res, _) = run_node(
        &mut node,
        map([("table", t.into_value()), ("column_names", Value::str("nope")), ("values", Value::str("qty"))]),
        false,
    );
    let err = res.unwrap_err();
    assert!(err.contains("nope") && err.contains("item, kind, qty"), "{err}");
}

#[test]
fn unpivot_normal_defaults_type_error_limit_and_waiting() {
    let mut node = Unpivot;

    let (res, disp) = run_node(&mut node, map([]), false);
    assert!(res.unwrap().is_empty());
    assert_eq!(status_of(&disp), "Waiting for a table");

    let t = Table::new(
        vec!["id".into(), "q1".into(), "q2".into()],
        vec![
            Column::Int(vec![Some(1), Some(2)]),
            Column::Int(vec![Some(10), None]),
            Column::Float(vec![Some(f64::NAN), Some(-0.0)]),
        ],
    )
    .unwrap();

    // Empty value_columns melts all other columns; blank names fall back to "name"/"value".
    let (res, disp) = run_node(
        &mut node,
        map([
            ("table", t.clone().into_value()),
            ("stay_columns", Value::list(vec![Value::str("id")])),
            ("name_column", Value::str("")),
            ("value_column", Value::str(" ")),
        ]),
        false,
    );
    let out = table_of(&res.unwrap());
    assert_eq!(out.names(), ["id", "name", "value"]);
    assert_eq!(out.height(), 4);
    assert_eq!(status_of(&disp), "4 rows (from 2)");

    // Row limit enforced.
    let (res, _) = run_node(
        &mut node,
        map([
            ("table", t.clone().into_value()),
            ("stay_columns", Value::list(vec![Value::str("id")])),
            ("max_rows", Value::Int(2)),
        ]),
        false,
    );
    assert!(res.unwrap_err().contains("exceeds the limit of 2 rows"));

    // Incompatible value column types error.
    let bad = Table::new(
        vec!["a".into(), "b".into()],
        vec![Column::Str(vec![Some("x".into())]), Column::Int(vec![Some(1)])],
    )
    .unwrap();
    let (res, _) = run_node(
        &mut node,
        map([
            ("table", bad.into_value()),
            ("value_columns", Value::list(vec![Value::str("a"), Value::str("b")])),
        ]),
        false,
    );
    assert_eq!(
        res.unwrap_err(),
        "Column \"a\" is Text and column \"b\" is Integer. Use Change Column Type first."
    );

    // Gone stay column errors.
    let (res, _) = run_node(
        &mut node,
        map([("table", t.into_value()), ("stay_columns", Value::list(vec![Value::str("missing")]))]),
        false,
    );
    assert!(res.unwrap_err().contains("missing"));
}
