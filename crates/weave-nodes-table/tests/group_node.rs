// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Tests through the `Group` node covering every rule of `docs/TABLES_PLAN.md` section 2.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use weave_core::node::{Context, Kernel, KernelOutput};
use weave_core::table::{Column, Table};
use weave_core::value::{Value, ValueMap};
use weave_nodes_table::group_node::Group;

fn map(items: impl IntoIterator<Item = (&'static str, Value)>) -> ValueMap {
    items.into_iter().map(|(k, v)| (k.to_string(), v)).collect()
}

fn run(inputs: ValueMap) -> (Result<Table, String>, Vec<(String, Value)>) {
    let mut k = Group;
    let mut ctx = Context::new(Arc::new(AtomicBool::new(false)), vec!["table".into()]);
    let res = k.compute(&inputs, &mut ctx).map_err(|e| e.message).map(|out| match out {
        KernelOutput::Map(m) => Table::of(m.get("table").expect("table output")).expect("is table").clone(),
        other => panic!("unexpected output: {other:?}"),
    });
    (res, ctx.displays().to_vec())
}

fn run_raw(inputs: ValueMap) -> (Result<ValueMap, String>, Vec<(String, Value)>) {
    let mut k = Group;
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
fn waiting_without_table_clears_columns() {
    let (res, displays) = run_raw(map([("count", Value::Int(1))]));
    let out = res.expect("no error");
    assert!(out.is_empty());
    assert_eq!(status(&displays), "Waiting for a table");
    assert_eq!(display_cols(&displays, "group_by"), None);
    assert_eq!(display_cols(&displays, "col_0"), None);
}

#[test]
fn missing_nan_and_signed_zero_keys_and_only_missing_group() {
    let t = Table::new(
        vec!["k".into(), "x".into(), "s".into()],
        vec![
            Column::Float(vec![Some(-0.0), Some(0.0), Some(f64::NAN), Some(f64::NAN), None, None]),
            Column::Float(vec![Some(1.0), Some(2.0), Some(10.0), Some(20.0), None, None]),
            Column::Str(vec![Some("a".into()), Some("b".into()), Some("c".into()), None, None, None]),
        ],
    )
    .unwrap()
    .into_value();

    let (res, displays) = run(map([
        ("table", t),
        ("group_by", Value::list(vec![Value::str("k")])),
        ("count", Value::Int(8)),
        ("agg_0", Value::str("count")),
        ("col_0", Value::str("x")),
        ("agg_1", Value::str("count_distinct")),
        ("col_1", Value::str("x")),
        ("agg_2", Value::str("sum")),
        ("col_2", Value::str("x")),
        ("agg_3", Value::str("mean")),
        ("col_3", Value::str("x")),
        ("agg_4", Value::str("median")),
        ("col_4", Value::str("x")),
        ("agg_5", Value::str("std")),
        ("col_5", Value::str("x")),
        ("agg_6", Value::str("join_text")),
        ("col_6", Value::str("s")),
        ("sep_6", Value::str("|")),
        ("agg_7", Value::str("first")),
        ("col_7", Value::str("s")),
    ]));

    let out = res.expect("ok");
    // 3 groups: 0.0 (merging -0.0 and +0.0), NaN (merged), None (merged).
    assert_eq!(out.height(), 3);
    assert_eq!(status(&displays), "6 rows in · 3 groups");

    let count = out.columns()[1].as_ref();
    let cdist = out.columns()[2].as_ref();
    let sum = out.columns()[3].as_ref();
    let mean = out.columns()[4].as_ref();
    let med = out.columns()[5].as_ref();
    let std = out.columns()[6].as_ref();
    let joined = out.columns()[7].as_ref();
    let first = out.columns()[8].as_ref();

    // Group 0: -0.0 and +0.0 merged -> x=[1, 2], s=["a", "b"]
    assert_eq!(count.value(0), Value::Int(2));
    assert_eq!(cdist.value(0), Value::Int(2));
    assert_eq!(sum.value(0), Value::Float(3.0));
    assert_eq!(mean.value(0), Value::Float(1.5));
    assert_eq!(med.value(0), Value::Float(1.5));
    assert!(matches!(std.value(0), Value::Float(v) if (v - (0.5_f64).sqrt()).abs() < 1e-12));
    assert_eq!(joined.value(0), Value::str("a|b"));
    assert_eq!(first.value(0), Value::str("a"));

    // Group 2: all missing -> Count & CountDistinct are 0, everything else missing.
    assert_eq!(count.value(2), Value::Int(0));
    assert_eq!(cdist.value(2), Value::Int(0));
    assert_eq!(sum.value(2), Value::None);
    assert_eq!(mean.value(2), Value::None);
    assert_eq!(med.value(2), Value::None);
    assert_eq!(std.value(2), Value::None);
    assert_eq!(joined.value(2), Value::None);
    assert_eq!(first.value(2), Value::None);
}

#[test]
fn nan_in_calculations_first_last_missing_and_int_overflow() {
    let t = Table::new(
        vec!["g".into(), "x".into(), "big".into()],
        vec![
            Column::Str(vec![Some("a".into()), Some("a".into()), Some("a".into())]),
            Column::Float(vec![None, Some(f64::NAN), None]),
            Column::Int(vec![Some(i64::MAX), Some(1), None]),
        ],
    )
    .unwrap()
    .into_value();

    let (res, _) = run(map([
        ("table", t.clone()),
        ("group_by", Value::list(vec![Value::str("g")])),
        ("count", Value::Int(5)),
        ("agg_0", Value::str("sum")),
        ("col_0", Value::str("x")),
        ("agg_1", Value::str("max")),
        ("col_1", Value::str("x")),
        ("agg_2", Value::str("first")),
        ("col_2", Value::str("x")),
        ("agg_3", Value::str("last")),
        ("col_3", Value::str("x")),
        ("agg_4", Value::str("std")),
        ("col_4", Value::str("x")),
    ]));
    let out = res.expect("ok");
    assert!(matches!(out.columns()[1].value(0), Value::Float(v) if v.is_nan()));
    assert!(matches!(out.columns()[2].value(0), Value::Float(v) if v.is_nan()));
    assert_eq!(out.columns()[3].value(0), Value::None);
    assert_eq!(out.columns()[4].value(0), Value::None);
    assert_eq!(out.columns()[5].value(0), Value::None);

    // Integer overflow errors and still publishes columns.
    let (err, displays) = run(map([
        ("table", t),
        ("group_by", Value::list(vec![Value::str("g")])),
        ("count", Value::Int(1)),
        ("agg_0", Value::str("sum")),
        ("col_0", Value::str("big")),
    ]));
    let msg = err.unwrap_err();
    assert!(msg.contains("big") && msg.contains("overflow"), "got: {msg}");
    assert_eq!(display_cols(&displays, "group_by"), Some(vec!["g".into(), "x".into(), "big".into()]));
}

#[test]
fn empty_group_by_unfinished_results_and_duplicate_names() {
    let t = Table::new(vec!["price".into()], vec![Column::Int(vec![Some(4), Some(6)])]).unwrap().into_value();

    // Unfinished result without column (sum) -> left out, 0 columns out (0-column Table has height 0).
    let (res, displays) = run(map([
        ("table", t.clone()),
        ("group_by", Value::list(vec![])),
        ("count", Value::Int(1)),
        ("agg_0", Value::str("sum")),
        ("col_0", Value::str("")),
    ]));
    let out = res.expect("ok");
    assert_eq!(out.width(), 0);
    assert_eq!(out.height(), 0);
    assert_eq!(
        status(&displays),
        "2 rows in · 1 group (no column to group by; no complete results; Result 1 has no column yet)"
    );

    // Non-empty group_by with no complete result -> groups alone come out.
    let (res, displays) = run(map([
        ("table", t.clone()),
        ("group_by", Value::list(vec![Value::str("price")])),
        ("count", Value::Int(1)),
        ("agg_0", Value::str("sum")),
        ("col_0", Value::str("")),
    ]));
    let out = res.expect("ok");
    assert_eq!(out.names(), ["price"]);
    assert_eq!(out.height(), 2);
    assert_eq!(status(&displays), "2 rows in · 2 groups (no complete results; Result 1 has no column yet)");

    // Count without column counts rows; duplicate explicit names follow naming rule.
    let (res, displays) = run(map([
        ("table", t),
        ("group_by", Value::list(vec![])),
        ("count", Value::Int(3)),
        ("agg_0", Value::str("count")),
        ("col_0", Value::str("")),
        ("agg_1", Value::str("sum")),
        ("col_1", Value::str("price")),
        ("name_1", Value::str("total")),
        ("agg_2", Value::str("mean")),
        ("col_2", Value::str("price")),
        ("name_2", Value::str("total")),
    ]));
    let out = res.expect("ok");
    assert_eq!(out.names(), ["count of rows", "total", "total_1"]);
    assert_eq!(out.columns()[0].value(0), Value::Int(2));
    assert_eq!(out.columns()[1].value(0), Value::Int(10));
    assert_eq!(out.columns()[2].value(0), Value::Float(5.0));
    assert_eq!(status(&displays), "2 rows in · 1 group (no column to group by)");
}
