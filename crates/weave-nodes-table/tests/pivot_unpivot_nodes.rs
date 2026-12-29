// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Node-level tests for Pivot, Unpivot and Transpose Table.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use weave_core::node::{Context, Kernel, KernelOutput};
use weave_core::table::{Column, Table};
use weave_core::value::{Value, ValueMap};
use weave_nodes_table::pivot::Pivot;
use weave_nodes_table::transpose_table::TransposeTable;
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

#[test]
fn transpose_swaps_rows_and_columns_and_back() {
    let mut node = TransposeTable;
    let (res, disp) = run_node(&mut node, map([]), false);
    assert!(res.unwrap().is_empty());
    assert_eq!(status_of(&disp), "Waiting for a table");

    let t = Table::new(
        vec!["month".into(), "sales".into(), "costs".into()],
        vec![
            Column::Str(vec![Some("Jan".into()), None, Some("Jan".into())]),
            Column::Int(vec![Some(1), Some(2), None]),
            Column::Float(vec![Some(0.5), Some(f64::NAN), Some(2.5)]),
        ],
    )
    .unwrap();
    let named = map([("table", t.clone().into_value()), ("names_from", Value::str("month"))]);
    let (res, disp) = run_node(&mut node, named, false);
    let turned = table_of(&res.unwrap());
    // A missing name reads "missing", an equal one gets a number.
    assert_eq!(turned.names(), ["name", "Jan", "missing", "Jan_1"]);
    assert_eq!(*turned.columns()[0].as_ref(), Column::Str(vec![Some("sales".into()), Some("costs".into())]));
    assert_eq!(*turned.columns()[1].as_ref(), Column::Float(vec![Some(1.0), Some(0.5)]));
    assert_eq!(turned.columns()[3].value(0), Value::None);
    assert_eq!(status_of(&disp), "2 rows · 4 columns");
    // The other way: the first column names them again.
    let back = map([
        ("table", turned.into_value()),
        ("names_from", Value::str("name")),
        ("name_column", Value::str("month")),
    ]);
    let back = table_of(&run_node(&mut node, back, false).0.unwrap());
    assert_eq!(back.names(), ["month", "sales", "costs"]);
    assert_eq!(*back.columns()[1].as_ref(), Column::Float(vec![Some(1.0), Some(2.0), None]));

    // Without a name column: numbered, and text beside numbers is text.
    let (res, disp) = run_node(&mut node, map([("table", t.clone().into_value())]), false);
    let numbered = table_of(&res.unwrap());
    assert_eq!(numbered.names(), ["name", "row_1", "row_2", "row_3"]);
    assert_eq!(
        *numbered.columns()[1].as_ref(),
        Column::Str(vec![Some("Jan".into()), Some("1".into()), Some("0.5".into())])
    );
    assert_eq!(status_of(&disp), "3 rows · 4 columns · mixed types became text");
}

#[test]
fn transpose_refuses_what_it_should_and_takes_empty_tables() {
    let mut node = TransposeTable;
    let t = Table::new(
        vec!["a".into(), "b".into()],
        vec![Column::Str(vec![Some("x".into()), None]), Column::Int(vec![Some(1), Some(2)])],
    )
    .unwrap();
    let mut fails = |extra: (&'static str, Value)| {
        run_node(&mut node, map([("table", t.clone().into_value()), extra]), false).0.unwrap_err()
    };
    assert!(fails(("mixed", Value::str("error"))).contains("is Text and column \"b\" is Integer"));
    assert!(fails(("max_columns", Value::Int(1))).contains("would make 2 columns"));
    assert!(fails(("names_from", Value::str("gone"))).contains("gone"));
    let (res, _) = run_node(&mut node, map([("table", t.clone().into_value())]), true);
    assert!(res.unwrap().is_empty());

    // An integer Float cannot hold: text, not a changed number.
    let big = (1_i64 << 53) + 1;
    let wide = Table::new(
        vec!["i".into(), "f".into()],
        vec![Column::Int(vec![Some(big)]), Column::Float(vec![Some(0.5)])],
    );
    let (res, _) = run_node(&mut node, map([("table", wide.unwrap().into_value())]), false);
    assert_eq!(table_of(&res.unwrap()).columns()[1].text(0), Some(big.to_string()));

    // No rows: the names alone. Only the name column: no rows of data.
    let none =
        Table::new(vec!["a".into(), "b".into()], vec![Column::Int(vec![]), Column::Int(vec![])]).unwrap();
    let (res, _) = run_node(&mut node, map([("table", none.into_value())]), false);
    let names = table_of(&res.unwrap());
    assert_eq!((names.height(), names.names()), (2, &["name".to_string()][..]));
    let one = Table::new(vec!["a".into()], vec![Column::Str(vec![Some("x".into())])]).unwrap();
    let (res, _) =
        run_node(&mut node, map([("table", one.into_value()), ("names_from", Value::str("a"))]), false);
    let empty = table_of(&res.unwrap());
    assert_eq!((empty.height(), empty.width()), (0, 2));
}
