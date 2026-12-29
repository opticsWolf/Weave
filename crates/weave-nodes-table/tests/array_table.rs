// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Tests for `TableToArray` and `ArrayToTable`.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use weave_core::array::Array;
use weave_core::node::{Context, Kernel, KernelOutput};
use weave_core::table::{Column, Table};
use weave_core::value::{Value, ValueMap};
use weave_nodes_table::array_table::{ArrayToTable, TableToArray};

fn map(items: impl IntoIterator<Item = (&'static str, Value)>) -> ValueMap {
    items.into_iter().map(|(k, v)| (k.to_string(), v)).collect()
}

type Displays = Vec<(String, Value)>;

fn run_to_arr(inputs: ValueMap) -> (Result<Arc<Array>, String>, Displays) {
    let mut k = TableToArray;
    let mut ctx = Context::new(Arc::new(AtomicBool::new(false)), vec!["array".into()]);
    let res = k.compute(&inputs, &mut ctx).map_err(|e| e.message).map(|out| match out {
        KernelOutput::Map(m) => match m.get("array").expect("array output") {
            Value::Array(a) => a.clone(),
            other => panic!("expected array, got {other:?}"),
        },
        other => panic!("unexpected output: {other:?}"),
    });
    (res, ctx.displays().to_vec())
}

fn run_to_tbl(inputs: ValueMap) -> (Result<Table, String>, Vec<(String, Value)>) {
    let mut k = ArrayToTable;
    let mut ctx = Context::new(Arc::new(AtomicBool::new(false)), vec!["table".into()]);
    let res = k.compute(&inputs, &mut ctx).map_err(|e| e.message).map(|out| match out {
        KernelOutput::Map(m) => Table::of(m.get("table").expect("table output")).expect("is table").clone(),
        other => panic!("unexpected output: {other:?}"),
    });
    (res, ctx.displays().to_vec())
}

fn status(displays: &[(String, Value)]) -> String {
    match displays.iter().rev().find(|(k, _)| k == "status") {
        Some((_, Value::Str(s))) => s.to_string(),
        other => panic!("missing status: {other:?}"),
    }
}

#[test]
fn table_to_array_types_missing_and_exact_int_checks() {
    // 1 column int stays 1-D i64, preserving > 2^53 exactly.
    let big = 9_007_199_254_740_993_i64;
    let t = Table::new(
        vec!["i".into(), "f".into(), "b".into(), "s".into()],
        vec![
            Column::Int(vec![Some(big), Some(2)]),
            Column::Float(vec![Some(1.5), Some(2.5)]),
            Column::Bool(vec![Some(true), Some(false)]),
            Column::Str(vec![Some("x".into()), Some("y".into())]),
        ],
    )
    .unwrap()
    .into_value();

    let (arr, _) = run_to_arr(map([("table", t.clone()), ("columns", Value::list(vec![Value::str("i")]))]));
    let arr = arr.unwrap();
    assert_eq!(arr.shape(), &[2]);
    assert_eq!(arr.as_slice::<i64>().unwrap(), &[big, 2]);

    // Bool alone stays bool.
    let (arr, _) = run_to_arr(map([("table", t.clone()), ("columns", Value::list(vec![Value::str("b")]))]));
    assert_eq!(arr.unwrap().as_slice::<bool>().unwrap(), &[true, false]);

    // Bool mixed with int errors.
    let (err, _) = run_to_arr(map([
        ("table", t.clone()),
        ("columns", Value::list(vec![Value::str("b"), Value::str("i")])),
    ]));
    assert!(err.unwrap_err().contains("Cannot mix True/False"));

    // Empty columns includes text -> error naming the column.
    let (err, _) = run_to_arr(map([("table", t.clone()), ("columns", Value::list(vec![]))]));
    let msg = err.unwrap_err();
    assert!(msg.contains("\"s\"") && msg.contains("Text"), "got: {msg}");

    // Mixing int (> 2^53) with float errors naming column and 1-based row.
    let (err, _) =
        run_to_arr(map([("table", t), ("columns", Value::list(vec![Value::str("i"), Value::str("f")]))]));
    let msg = err.unwrap_err();
    assert!(msg.contains("\"i\"") && msg.contains("row 1") && msg.contains("Float"), "got: {msg}");

    // Missing cell: error by default (1-based row 2), NaN promotes Int -> Float, replacement int keeps Int.
    let tm =
        Table::new(vec!["i".into()], vec![Column::Int(vec![Some(1), None, Some(3)])]).unwrap().into_value();
    assert!(run_to_arr(map([("table", tm.clone())])).0.unwrap_err().contains("row 2"));

    let (arr_nan, displays) = run_to_arr(map([("table", tm.clone()), ("missing", Value::str("nan"))]));
    let s = arr_nan.unwrap().as_slice::<f64>().unwrap().to_vec();
    assert_eq!(s[0], 1.0);
    assert!(s[1].is_nan());
    assert_eq!(s[2], 3.0);
    assert_eq!(status(&displays), "Float array [3]");

    // True/False with Replace with NaN succeeds when there are no missing cells, errors when one exists.
    let bool_ok =
        Table::new(vec!["b".into()], vec![Column::Bool(vec![Some(true), Some(false)])]).unwrap().into_value();
    let (arr_b, disp_b) = run_to_arr(map([("table", bool_ok), ("missing", Value::str("nan"))]));
    assert_eq!(arr_b.unwrap().as_slice::<bool>().unwrap(), &[true, false]);
    assert_eq!(status(&disp_b), "True/False array [2]");
    let bool_miss =
        Table::new(vec!["b".into()], vec![Column::Bool(vec![Some(true), None])]).unwrap().into_value();
    let err_b = run_to_arr(map([("table", bool_miss), ("missing", Value::str("nan"))])).0.unwrap_err();
    assert!(err_b.contains("row 2") && err_b.contains("NaN"), "got: {err_b}");

    let (arr_val, _) =
        run_to_arr(map([("table", tm), ("missing", Value::str("value")), ("fill_value", Value::str("99"))]));
    assert_eq!(arr_val.unwrap().as_slice::<i64>().unwrap(), &[1, 99, 3]);
}

#[test]
fn array_to_table_shapes_and_column_naming() {
    // 2-D array with fewer names fills up remaining as column_3 and deduplicates.
    let a = Value::Array(Arc::new(Array::from_vec(vec![1_i64, 2, 3, 4, 5, 6], vec![2, 3]).unwrap()));
    let (tbl, displays) = run_to_tbl(map([
        ("array", a.clone()),
        ("names", Value::list(vec![Value::str("x"), Value::str("x")])),
    ]));
    let tbl = tbl.unwrap();
    assert_eq!(tbl.names(), ["x", "x_1", "column_3"]);
    assert_eq!(tbl.columns()[0].value(0), Value::Int(1));
    assert_eq!(tbl.columns()[0].value(1), Value::Int(4));
    assert_eq!(status(&displays), "2 rows × 3 columns");

    // Too many names errors.
    let (err, _) = run_to_tbl(map([
        ("array", a),
        ("names", Value::list(vec![Value::str("a"), Value::str("b"), Value::str("c"), Value::str("d")])),
    ]));
    assert!(err.unwrap_err().contains("Too many column names"));

    // 3-D array errors and names the shape.
    let a3 = Value::Array(Arc::new(Array::from_vec(vec![0.0_f64; 8], vec![2, 2, 2]).unwrap()));
    let (err, _) = run_to_tbl(map([("array", a3)]));
    let msg = err.unwrap_err();
    assert!(msg.contains("3-D") && msg.contains("[2, 2, 2]"), "got: {msg}");
}
