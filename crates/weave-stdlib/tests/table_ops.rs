// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Tests for `ItemCount` (Length), `IsEmpty`, and `GetItem` on `Table` values.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use indexmap::IndexMap;
use weave_core::node::{Context, Kernel, KernelOutput};
use weave_core::table::{Column, Table};
use weave_core::value::{Value, ValueMap};
use weave_stdlib::collections::{GetItem, ItemCount};
use weave_stdlib::logic::IsEmpty;

fn map(items: impl IntoIterator<Item = (&'static str, Value)>) -> ValueMap {
    items.into_iter().map(|(k, v)| (k.to_string(), v)).collect()
}

fn run(mut k: impl Kernel, inputs: ValueMap, out_port: &str) -> Result<Value, String> {
    let mut ctx = Context::new(Arc::new(AtomicBool::new(false)), vec![out_port.into()]);
    k.compute(&inputs, &mut ctx).map_err(|e| e.message).map(|o| match o {
        KernelOutput::Map(mut m) => m.shift_remove(out_port).unwrap_or(Value::None),
        other => panic!("unexpected: {other:?}"),
    })
}

#[test]
fn length_is_empty_and_get_item_work_on_tables() {
    let tbl = Table::new(
        vec!["name".into(), "price".into()],
        vec![
            Column::Str(vec![Some("Apple".into()), None, Some("Cherry".into())]),
            Column::Int(vec![Some(10), Some(20), None]),
        ],
    )
    .unwrap()
    .into_value();
    let empty_tbl = Table::new(vec!["name".into()], vec![Column::Str(vec![])]).unwrap().into_value();

    // Length returns row count.
    assert_eq!(run(ItemCount, map([("data", tbl.clone())]), "length").unwrap(), Value::Int(3));
    assert_eq!(run(ItemCount, map([("data", empty_tbl.clone())]), "length").unwrap(), Value::Int(0));

    // Is Empty checks row count == 0.
    assert_eq!(run(IsEmpty, map([("value", tbl.clone())]), "result").unwrap(), Value::Bool(false));
    assert_eq!(run(IsEmpty, map([("value", empty_tbl)]), "result").unwrap(), Value::Bool(true));

    // Get Item by column name returns list with None for missing cells.
    assert_eq!(
        run(GetItem, map([("data", tbl.clone()), ("key", Value::str("price"))]), "value").unwrap(),
        Value::list(vec![Value::Int(10), Value::Int(20), Value::None])
    );

    // Get Item by missing column name errors and lists available columns.
    let err = run(GetItem, map([("data", tbl.clone()), ("key", Value::str("cost"))]), "value").unwrap_err();
    assert!(err.contains("cost") && err.contains("name") && err.contains("price"), "got: {err}");

    // Get Item by integer row index (including negative) returns row as dictionary.
    let last_row = run(GetItem, map([("data", tbl.clone()), ("key", Value::Int(-1))]), "value").unwrap();
    let expected: IndexMap<String, Value> =
        [("name".into(), Value::str("Cherry")), ("price".into(), Value::None)].into_iter().collect();
    assert_eq!(last_row, Value::map(expected));

    let out_of_range = run(GetItem, map([("data", tbl), ("key", Value::Int(5))]), "value").unwrap_err();
    assert!(out_of_range.contains("5") || out_of_range.contains("out of range"), "got: {out_of_range}");
}
