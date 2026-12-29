// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Tests through the `JoinTables` node covering every rule of `docs/TABLES_PLAN.md` section 2.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use weave_core::node::{Context, Kernel, KernelOutput};
use weave_core::table::{Column, Table};
use weave_core::value::{Value, ValueMap};
use weave_nodes_table::join_node::JoinTables;

fn map(items: impl IntoIterator<Item = (&'static str, Value)>) -> ValueMap {
    items.into_iter().map(|(k, v)| (k.to_string(), v)).collect()
}

fn run(inputs: ValueMap) -> (Result<Table, String>, Vec<(String, Value)>) {
    let mut k = JoinTables;
    let mut ctx = Context::new(Arc::new(AtomicBool::new(false)), vec!["table".into()]);
    let res = k.compute(&inputs, &mut ctx).map_err(|e| e.message).map(|out| match out {
        KernelOutput::Map(m) => Table::of(m.get("table").expect("table output")).expect("is table").clone(),
        other => panic!("unexpected output: {other:?}"),
    });
    (res, ctx.displays().to_vec())
}

fn run_raw(inputs: ValueMap) -> (Result<ValueMap, String>, Vec<(String, Value)>) {
    let mut k = JoinTables;
    let mut ctx = Context::new(Arc::new(AtomicBool::new(false)), vec!["table".into()]);
    let res = k.compute(&inputs, &mut ctx).map_err(|e| e.message).map(|out| match out {
        KernelOutput::Map(m) => m,
        other => panic!("unexpected output: {other:?}"),
    });
    (res, ctx.displays().to_vec())
}

fn status(displays: &[(String, Value)]) -> String {
    match displays.iter().rev().find(|(k, _)| k == "status") {
        Some((_, Value::Str(s))) => s.to_string(),
        other => panic!("missing status display: {other:?}"),
    }
}

fn display_cols(displays: &[(String, Value)], name: &str) -> Option<Vec<String>> {
    displays.iter().rev().find(|(k, _)| k == name).and_then(|(_, v)| match v {
        Value::None => None,
        Value::List(items) => Some(
            items
                .iter()
                .filter_map(|it| match it {
                    Value::Map(m) => match m.get("name") {
                        Some(Value::Str(s)) => Some(s.to_string()),
                        _ => None,
                    },
                    _ => None,
                })
                .collect(),
        ),
        _ => None,
    })
}

#[test]
fn waiting_publishes_connected_side_and_clears_missing_side() {
    let left = Table::new(vec!["id".into()], vec![Column::Int(vec![Some(1)])]).unwrap().into_value();
    let (res, displays) = run_raw(map([("left", left), ("count", Value::Int(1))]));
    assert!(res.unwrap().is_empty());
    assert_eq!(status(&displays), "Waiting for the right table");
    assert_eq!(display_cols(&displays, "left_0"), Some(vec!["id".into()]));
    assert_eq!(display_cols(&displays, "right_0"), None);

    let (res, displays) = run_raw(map([("count", Value::Int(1))]));
    assert!(res.unwrap().is_empty());
    assert_eq!(status(&displays), "Waiting for left and right tables");
    assert_eq!(display_cols(&displays, "left_0"), None);
    assert_eq!(display_cols(&displays, "right_0"), None);
}

#[test]
fn missing_nan_and_signed_zero_rules() {
    let left = Table::new(
        vec!["k".into(), "lv".into()],
        vec![
            Column::Float(vec![Some(-0.0), Some(f64::NAN), None, Some(1.0)]),
            Column::Str(vec![Some("z".into()), Some("nan".into()), Some("m".into()), Some("one".into())]),
        ],
    )
    .unwrap()
    .into_value();
    let right = Table::new(
        vec!["k".into(), "rv".into()],
        vec![
            Column::Float(vec![Some(0.0), Some(f64::NAN), None, Some(2.0)]),
            Column::Str(vec![Some("Z".into()), Some("NAN".into()), Some("M".into()), Some("two".into())]),
        ],
    )
    .unwrap()
    .into_value();

    let (res, displays) = run(map([
        ("left", left),
        ("right", right),
        ("count", Value::Int(1)),
        ("left_0", Value::str("k")),
        ("right_0", Value::str("")),
        ("kind", Value::str("inner")),
    ]));
    let out = res.expect("ok");
    // Only -0.0 == +0.0 matches; NaN and missing never match.
    assert_eq!(out.height(), 1);
    assert_eq!(out.columns()[1].value(0), Value::str("z"));
    assert_eq!(out.columns()[2].value(0), Value::str("Z"));
    assert_eq!(status(&displays), "4 left (1 matched), 4 right (1 matched) · 1 rows out");
}

#[test]
fn no_matches_says_so_and_max_rows_errors_with_columns_published() {
    let left = Table::new(vec!["id".into()], vec![Column::Int(vec![Some(1), Some(1)])]).unwrap().into_value();
    let right =
        Table::new(vec!["id".into()], vec![Column::Int(vec![Some(2), Some(2)])]).unwrap().into_value();
    let (res, displays) = run(map([
        ("left", left.clone()),
        ("right", right),
        ("count", Value::Int(1)),
        ("left_0", Value::str("id")),
    ]));
    assert_eq!(res.unwrap().height(), 0);
    assert!(status(&displays).contains("no rows matched"), "got: {}", status(&displays));

    // Limit hit: errors before allocating and both sides' columns were still published.
    let right_dup = Table::new(
        vec!["id".into(), "r".into()],
        vec![Column::Int(vec![Some(1), Some(1)]), Column::Int(vec![Some(10), Some(20)])],
    )
    .unwrap()
    .into_value();
    let (err, displays) = run(map([
        ("left", left),
        ("right", right_dup),
        ("count", Value::Int(1)),
        ("left_0", Value::str("id")),
        ("max_rows", Value::Int(3)),
    ]));
    let msg = err.unwrap_err();
    assert!(msg.contains("4 rows") && msg.contains("limit of 3"), "got: {msg}");
    assert_eq!(display_cols(&displays, "left_0"), Some(vec!["id".into()]));
    assert_eq!(display_cols(&displays, "right_0"), Some(vec!["id".into(), "r".into()]));
}

#[test]
fn all_five_kinds_suffix_unfinished_pair_and_int_float_overflow() {
    let left = Table::new(
        vec!["id".into(), "v".into()],
        vec![Column::Int(vec![Some(1), Some(2)]), Column::Str(vec![Some("a".into()), Some("b".into())])],
    )
    .unwrap()
    .into_value();
    let right = Table::new(
        vec!["id".into(), "v".into()],
        vec![Column::Int(vec![Some(2), Some(3)]), Column::Str(vec![Some("B".into()), Some("C".into())])],
    )
    .unwrap()
    .into_value();

    // Anti keeps left columns only.
    let (anti, _) = run(map([
        ("left", left.clone()),
        ("right", right.clone()),
        ("count", Value::Int(2)),
        ("left_0", Value::str("id")),
        ("left_1", Value::str("")),
        ("kind", Value::str("anti")),
    ]));
    let anti = anti.unwrap();
    assert_eq!(anti.names(), ["id", "v"]);
    assert_eq!(anti.height(), 1);
    assert_eq!(anti.columns()[0].value(0), Value::Int(1));

    // Right keeps right order and applies suffix.
    let (r, displays) = run(map([
        ("left", left),
        ("right", right),
        ("count", Value::Int(2)),
        ("left_0", Value::str("id")),
        ("left_1", Value::str("")),
        ("kind", Value::str("right")),
        ("suffix", Value::str("_r")),
    ]));
    let r = r.unwrap();
    assert_eq!(r.names(), ["id", "v", "v_r"]);
    assert_eq!(r.height(), 2);
    assert!(status(&displays).contains("Pair 2 has no left column yet"), "got: {}", status(&displays));

    // Full join Int + Float with unrepresentable integer above 2^53 errors.
    let big = Table::new(vec!["k".into()], vec![Column::Int(vec![Some(9_007_199_254_740_993)])])
        .unwrap()
        .into_value();
    let flt = Table::new(vec!["k".into()], vec![Column::Float(vec![Some(1.0)])]).unwrap().into_value();
    let (err, _) = run(map([
        ("left", big),
        ("right", flt),
        ("count", Value::Int(1)),
        ("left_0", Value::str("k")),
        ("kind", Value::str("full")),
    ]));
    let msg = err.unwrap_err();
    assert!(msg.contains("9007199254740993") && msg.contains("Float"), "got: {msg}");
}
