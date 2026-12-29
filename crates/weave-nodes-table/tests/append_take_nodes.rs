// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Node-level tests for Append Tables and Take Rows.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use weave_core::node::{Context, Kernel, KernelOutput};
use weave_core::table::{Column, Table};
use weave_core::value::{Value, ValueMap};
use weave_nodes_table::append_tables::AppendTables;
use weave_nodes_table::take_rows::TakeRows;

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
fn append_tables_preserves_visible_numbers_modes_and_waiting() {
    let mut node = AppendTables;

    let (res, disp) = run_node(&mut node, map([]), false);
    assert!(res.unwrap().is_empty());
    assert_eq!(status_of(&disp), "Waiting for a table");

    let t1 = Table::new(
        vec!["id".into(), "x".into()],
        vec![Column::Int(vec![Some(1)]), Column::Str(vec![Some("a".into())])],
    )
    .unwrap();
    let t3_diff_type = Table::new(
        vec!["id".into(), "x".into()],
        vec![Column::Int(vec![Some(3)]), Column::Int(vec![Some(9)])],
    )
    .unwrap();
    let t3_ok = Table::new(
        vec!["id".into(), "y".into()],
        vec![Column::Int(vec![Some(3)]), Column::Float(vec![Some(f64::NAN)])],
    )
    .unwrap();

    // Unconnected middle input (table_1): error message must cite table 1 and table 3.
    let (res, _) = run_node(
        &mut node,
        map([
            ("count", Value::Int(3)),
            ("table_0", t1.clone().into_value()),
            ("table_2", t3_diff_type.into_value()),
        ]),
        false,
    );
    assert_eq!(res.unwrap_err(), "Column \"x\" is Text in table 1 and Integer in table 3.");

    // Source column number uses visible port numbers [1, 3].
    let (res, disp) = run_node(
        &mut node,
        map([
            ("count", Value::Int(3)),
            ("table_0", t1.clone().into_value()),
            ("table_2", t3_ok.clone().into_value()),
            ("missing_columns", Value::str("fill")),
            ("source_mode", Value::str("number")),
            ("source_column", Value::str("src")),
        ]),
        false,
    );
    let out = table_of(&res.unwrap());
    assert_eq!(out.names(), ["id", "x", "y", "src"]);
    assert_eq!(out.columns()[3].as_ref(), &Column::Int(vec![Some(1), Some(3)]));
    let Column::Float(y) = out.columns()[2].as_ref() else { panic!("expected float") };
    assert!(y[0].is_none() && y[1].unwrap().is_nan());
    assert_eq!(status_of(&disp), "Appended 2 tables · 2 rows");

    // Source column name uses typed names and defaults blank to table_N.
    let (res, _) = run_node(
        &mut node,
        map([
            ("count", Value::Int(3)),
            ("table_0", t1.clone().into_value()),
            ("table_2", t3_ok.clone().into_value()),
            ("source_mode", Value::str("name")),
            ("name_0", Value::str("first")),
        ]),
        false,
    );
    let out = table_of(&res.unwrap());
    assert_eq!(
        out.columns()[3].as_ref(),
        &Column::Str(vec![Some(Arc::from("first")), Some(Arc::from("table_3"))])
    );

    // CommonOnly keeps only "id".
    let (res, _) = run_node(
        &mut node,
        map([
            ("count", Value::Int(3)),
            ("table_0", t1.clone().into_value()),
            ("table_2", t3_ok.clone().into_value()),
            ("missing_columns", Value::str("common")),
        ]),
        false,
    );
    assert_eq!(table_of(&res.unwrap()).names(), ["id"]);

    // Error mode refuses mismatched columns citing table 3 vs table 1.
    let (res, _) = run_node(
        &mut node,
        map([
            ("count", Value::Int(3)),
            ("table_0", t1.into_value()),
            ("table_2", t3_ok.into_value()),
            ("missing_columns", Value::str("error")),
        ]),
        false,
    );
    assert_eq!(res.unwrap_err(), "Table 3 does not have the same columns as table 1.");
}

#[test]
fn take_rows_all_modes_zero_rows_bad_types_and_random_seed() {
    let mut node = TakeRows;

    let (res, disp) = run_node(&mut node, map([]), false);
    assert!(res.unwrap().is_empty());
    assert_eq!(status_of(&disp), "Waiting for a table");

    let t = Table::new(vec!["n".into()], vec![Column::Int((1..=10).map(Some).collect())]).unwrap();

    // First 0 rows -> empty table with same columns.
    let (res, disp) = run_node(
        &mut node,
        map([("table", t.clone().into_value()), ("mode", Value::str("first")), ("count", Value::Int(0))]),
        false,
    );
    let out = table_of(&res.unwrap());
    assert_eq!(out.names(), ["n"]);
    assert_eq!(out.height(), 0);
    assert_eq!(status_of(&disp), "10 rows in · 0 rows out");

    // Last 1 row (singular wording).
    let (res, disp) = run_node(
        &mut node,
        map([("table", t.clone().into_value()), ("mode", Value::str("last")), ("count", Value::Int(1))]),
        false,
    );
    assert_eq!(table_of(&res.unwrap()).columns()[0].as_ref(), &Column::Int(vec![Some(10)]));
    assert_eq!(status_of(&disp), "10 rows in · 1 row out");

    // Range 2..=4 (1-based inclusive).
    let (res, _) = run_node(
        &mut node,
        map([
            ("table", t.clone().into_value()),
            ("mode", Value::str("range")),
            ("start", Value::Int(2)),
            ("end", Value::Int(4)),
        ]),
        false,
    );
    assert_eq!(table_of(&res.unwrap()).columns()[0].as_ref(), &Column::Int(vec![Some(2), Some(3), Some(4)]));

    // Every 3rd row.
    let (res, _) = run_node(
        &mut node,
        map([("table", t.clone().into_value()), ("mode", Value::str("every_nth")), ("step", Value::Int(3))]),
        false,
    );
    assert_eq!(
        table_of(&res.unwrap()).columns()[0].as_ref(),
        &Column::Int(vec![Some(1), Some(4), Some(7), Some(10)])
    );

    // Random with same seed matches exactly.
    let (r1, _) = run_node(
        &mut node,
        map([
            ("table", t.clone().into_value()),
            ("mode", Value::str("random")),
            ("count", Value::Int(4)),
            ("seed", Value::Int(42)),
        ]),
        false,
    );
    let (r2, _) = run_node(
        &mut node,
        map([
            ("table", t.clone().into_value()),
            ("mode", Value::str("random")),
            ("count", Value::Int(4)),
            ("seed", Value::Int(42)),
        ]),
        false,
    );
    assert_eq!(table_of(&r1.unwrap()), table_of(&r2.unwrap()));

    // Out-of-range negative count clamps to 0 without panicking; wrong type errors cleanly.
    let (res, _) = run_node(
        &mut node,
        map([("table", t.clone().into_value()), ("mode", Value::str("first")), ("count", Value::Int(-5))]),
        false,
    );
    assert_eq!(table_of(&res.unwrap()).height(), 0);

    let (res, _) = run_node(
        &mut node,
        map([("table", t.into_value()), ("mode", Value::str("first")), ("count", Value::str("abc"))]),
        false,
    );
    assert!(res.unwrap_err().contains("whole number"));
}
