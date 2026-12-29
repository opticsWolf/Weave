// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Node-level tests for Rename Columns, Change Column Type, Missing Values,
//! Remove Duplicates, and Describe Table.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use weave_core::node::{Context, Kernel, KernelOutput};
use weave_core::table::{Column, Table};
use weave_core::value::{Value, ValueMap};
use weave_nodes_table::change_column_type::ChangeColumnType;
use weave_nodes_table::describe_table::DescribeTable;
use weave_nodes_table::missing_values::MissingValues;
use weave_nodes_table::remove_duplicates::RemoveDuplicates;
use weave_nodes_table::rename_columns::RenameColumns;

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
fn rename_columns_swap_unfinished_missing_col_duplicate_and_waiting() {
    let mut node = RenameColumns;

    // No table connected.
    let (res, disp) = run_node(&mut node, map([]), false);
    assert!(res.unwrap().is_empty());
    assert_eq!(status_of(&disp), "Waiting for a table");

    let t = Table::new(
        vec!["a".into(), "b".into()],
        vec![Column::Int(vec![Some(1), Some(2)]), Column::Int(vec![Some(3), Some(4)])],
    )
    .unwrap();

    // Swap two columns.
    let (res, disp) = run_node(
        &mut node,
        map([
            ("table", t.clone().into_value()),
            ("count", Value::Int(2)),
            ("col_0", Value::str("a")),
            ("new_0", Value::str("b")),
            ("col_1", Value::str("b")),
            ("new_1", Value::str("a")),
        ]),
        false,
    );
    let out = table_of(&res.unwrap());
    assert_eq!(out.names(), ["b", "a"]);
    assert_eq!(status_of(&disp), "2 columns renamed");

    // Empty new name is unfinished and skipped (not an error).
    let (res, disp) = run_node(
        &mut node,
        map([
            ("table", t.clone().into_value()),
            ("count", Value::Int(1)),
            ("col_0", Value::str("a")),
            ("new_0", Value::str("   ")),
        ]),
        false,
    );
    assert_eq!(table_of(&res.unwrap()).names(), ["a", "b"]);
    assert_eq!(status_of(&disp), "No columns renamed (1 unfinished pair ignored)");

    // Saved missing column errors even with empty new name.
    let (res, _) = run_node(
        &mut node,
        map([
            ("table", t.clone().into_value()),
            ("count", Value::Int(1)),
            ("col_0", Value::str("gone")),
            ("new_0", Value::str("")),
        ]),
        false,
    );
    let err = res.unwrap_err();
    assert!(err.contains("gone") && err.contains("a, b"), "{err}");

    // Duplicate target name errors.
    let (res, _) = run_node(
        &mut node,
        map([
            ("table", t.clone().into_value()),
            ("count", Value::Int(1)),
            ("col_0", Value::str("a")),
            ("new_0", Value::str("b")),
        ]),
        false,
    );
    assert!(res.unwrap_err().contains("already exists"));

    // Out-of-range count clamps safely.
    let (res, disp) = run_node(
        &mut node,
        map([
            ("table", t.into_value()),
            ("count", Value::Int(99)),
            ("col_0", Value::str("a")),
            ("new_0", Value::str("alpha")),
        ]),
        false,
    );
    assert_eq!(table_of(&res.unwrap()).names(), ["alpha", "b"]);
    assert!(status_of(&disp).contains("1 column renamed"), "{}", status_of(&disp));
}

#[test]
fn change_column_type_decimal_bool_words_missing_error_and_waiting() {
    let mut node = ChangeColumnType;
    let (res, disp) = run_node(&mut node, map([]), false);
    assert!(res.unwrap().is_empty());
    assert_eq!(status_of(&disp), "Waiting for a table");

    let t = Table::new(
        vec!["price".into(), "flag".into()],
        vec![
            Column::Str(vec![Some("1,5".into()), Some("2,25".into()), Some("bad".into())]),
            Column::Str(vec![Some("yes".into()), Some("NO".into()), Some("false".into())]),
        ],
    )
    .unwrap();

    // Decimal comma + make invalid cells missing.
    let (res, disp) = run_node(
        &mut node,
        map([
            ("table", t.clone().into_value()),
            ("column", Value::str("price")),
            ("target_type", Value::str("float")),
            ("decimal", Value::str("comma")),
            ("on_error", Value::str("missing")),
        ]),
        false,
    );
    let out = table_of(&res.unwrap());
    assert_eq!(out.columns()[0].as_ref(), &Column::Float(vec![Some(1.5), Some(2.25), None]));
    assert_eq!(status_of(&disp), "Changed \"price\" to Float (1 cell became missing)");

    // Custom boolean words.
    let (res, _) = run_node(
        &mut node,
        map([
            ("table", t.clone().into_value()),
            ("column", Value::str("flag")),
            ("target_type", Value::str("bool")),
            ("true_words", Value::str("yes, y")),
            ("false_words", Value::str("no, n")),
        ]),
        false,
    );
    assert_eq!(
        table_of(&res.unwrap()).columns()[1].as_ref(),
        &Column::Bool(vec![Some(true), Some(false), Some(false)])
    );

    // Invalid cell stops with error.
    let (res, _) = run_node(
        &mut node,
        map([
            ("table", t.clone().into_value()),
            ("column", Value::str("price")),
            ("target_type", Value::str("int")),
            ("on_error", Value::str("error")),
        ]),
        false,
    );
    assert!(res.unwrap_err().contains("row 1"));

    // Gone column errors and lists available columns.
    let (res, _) =
        run_node(&mut node, map([("table", t.into_value()), ("column", Value::str("missing_col"))]), false);
    let err = res.unwrap_err();
    assert!(err.contains("missing_col") && err.contains("price, flag"), "{err}");
}

#[test]
fn missing_values_all_actions_nan_and_skipped_summary() {
    let mut node = MissingValues;
    let (res, disp) = run_node(&mut node, map([]), false);
    assert!(res.unwrap().is_empty());
    assert_eq!(status_of(&disp), "Waiting for a table");

    // NaN is not missing; non-numeric columns with missing are skipped on FillMean with empty column list.
    let mut names = vec!["n".into()];
    let mut cols = vec![Column::Float(vec![Some(1.0), None, Some(f64::NAN), Some(3.0)])];
    for i in 0..7 {
        names.push(format!("s{i}"));
        cols.push(Column::Str(vec![Some("x".into()), None, Some("y".into()), Some("z".into())]));
    }
    let t = Table::new(names, cols).unwrap();

    let (res, disp) = run_node(
        &mut node,
        map([("table", t.clone().into_value()), ("action", Value::str("fill_mean"))]),
        false,
    );
    let out = table_of(&res.unwrap());
    let Column::Float(vals) = out.columns()[0].as_ref() else { panic!("expected float") };
    assert!(vals[2].unwrap().is_nan());
    let st = status_of(&disp);
    assert_eq!(st, "1 cell filled · skipped: s0, s1, s2, s3, s4, and 2 more");

    // Fill above, below, value, drop_any, drop_all.
    let small = Table::new(
        vec!["a".into(), "b".into()],
        vec![
            Column::Int(vec![Some(1), None, None, Some(4)]),
            Column::Int(vec![None, Some(2), None, Some(5)]),
        ],
    )
    .unwrap();
    let (res, disp) = run_node(
        &mut node,
        map([
            ("table", small.clone().into_value()),
            ("columns", Value::list(vec![Value::str("a")])),
            ("action", Value::str("fill_above")),
        ]),
        false,
    );
    assert_eq!(
        table_of(&res.unwrap()).columns()[0].as_ref(),
        &Column::Int(vec![Some(1), Some(1), Some(1), Some(4)])
    );
    assert_eq!(status_of(&disp), "2 cells filled");

    let (res, disp) = run_node(
        &mut node,
        map([
            ("table", small.clone().into_value()),
            ("columns", Value::list(vec![Value::str("b")])),
            ("action", Value::str("fill_below")),
        ]),
        false,
    );
    assert_eq!(
        table_of(&res.unwrap()).columns()[1].as_ref(),
        &Column::Int(vec![Some(2), Some(2), Some(5), Some(5)])
    );
    assert_eq!(status_of(&disp), "2 cells filled");

    let (res, disp) = run_node(
        &mut node,
        map([
            ("table", small.clone().into_value()),
            ("action", Value::str("fill_value")),
            ("value", Value::str("0")),
        ]),
        false,
    );
    assert_eq!(status_of(&disp), "4 cells filled");
    assert_eq!(
        table_of(&res.unwrap()).columns()[0].as_ref(),
        &Column::Int(vec![Some(1), Some(0), Some(0), Some(4)])
    );

    let (res, disp) = run_node(
        &mut node,
        map([("table", small.clone().into_value()), ("action", Value::str("drop_any"))]),
        false,
    );
    assert_eq!(table_of(&res.unwrap()).height(), 1);
    assert_eq!(status_of(&disp), "3 rows dropped (1 row kept)");

    let (res, disp) = run_node(
        &mut node,
        map([("table", small.clone().into_value()), ("action", Value::str("drop_all"))]),
        false,
    );
    assert_eq!(table_of(&res.unwrap()).height(), 3);
    assert_eq!(status_of(&disp), "1 row dropped (3 rows kept)");

    // Missing saved column errors.
    let (res, _) = run_node(
        &mut node,
        map([
            ("table", small.into_value()),
            ("columns", Value::list(vec![Value::str("nope")])),
            ("action", Value::str("fill_above")),
        ]),
        false,
    );
    let err = res.unwrap_err();
    assert!(err.contains("nope") && err.contains("a, b"), "{err}");
}

#[test]
fn remove_duplicates_key_rules_and_keep_modes() {
    let mut node = RemoveDuplicates;
    let (res, disp) = run_node(&mut node, map([]), false);
    assert!(res.unwrap().is_empty());
    assert_eq!(status_of(&disp), "Waiting for a table");

    let t = Table::new(
        vec!["k".into(), "v".into()],
        vec![
            Column::Float(vec![Some(-0.0), Some(0.0), Some(f64::NAN), Some(f64::NAN), None, None, Some(5.0)]),
            Column::Int(vec![Some(1), Some(2), Some(3), Some(4), Some(5), Some(6), Some(7)]),
        ],
    )
    .unwrap();

    // First: -0.0==+0.0, NaN==NaN, missing==missing -> 4 rows kept, 3 removed.
    let (res, disp) = run_node(
        &mut node,
        map([
            ("table", t.clone().into_value()),
            ("columns", Value::list(vec![Value::str("k")])),
            ("keep", Value::str("first")),
        ]),
        false,
    );
    assert_eq!(
        table_of(&res.unwrap()).columns()[1].as_ref(),
        &Column::Int(vec![Some(1), Some(3), Some(5), Some(7)])
    );
    assert_eq!(status_of(&disp), "3 rows removed (4 rows kept)");

    // Last.
    let (res, _) = run_node(
        &mut node,
        map([
            ("table", t.clone().into_value()),
            ("columns", Value::list(vec![Value::str("k")])),
            ("keep", Value::str("last")),
        ]),
        false,
    );
    assert_eq!(
        table_of(&res.unwrap()).columns()[1].as_ref(),
        &Column::Int(vec![Some(2), Some(4), Some(6), Some(7)])
    );

    // None: only unique row 7 survives.
    let (res, _) = run_node(
        &mut node,
        map([
            ("table", t.clone().into_value()),
            ("columns", Value::list(vec![Value::str("k")])),
            ("keep", Value::str("none")),
        ]),
        false,
    );
    assert_eq!(table_of(&res.unwrap()).columns()[1].as_ref(), &Column::Int(vec![Some(7)]));

    // Gone column errors.
    let (res, _) = run_node(
        &mut node,
        map([("table", t.into_value()), ("columns", Value::list(vec![Value::str("missing")]))]),
        false,
    );
    assert!(res.unwrap_err().contains("missing"));
}

#[test]
fn describe_table_normal_waiting_and_cancel() {
    let mut node = DescribeTable;
    let (res, disp) = run_node(&mut node, map([]), false);
    assert!(res.unwrap().is_empty());
    assert_eq!(status_of(&disp), "Waiting for a table");

    let t =
        Table::new(vec!["x".into()], vec![Column::Float(vec![Some(1.0), Some(f64::NAN), None, Some(-0.0)])])
            .unwrap();
    let (res, disp) = run_node(&mut node, map([("table", t.clone().into_value())]), false);
    let out = table_of(&res.unwrap());
    assert_eq!(out.height(), 1);
    assert_eq!(out.width(), 11);
    assert_eq!(status_of(&disp), "1 column · 4 rows");

    let (res, _) = run_node(&mut node, map([("table", t.into_value())]), true);
    assert!(res.unwrap().is_empty());
}
