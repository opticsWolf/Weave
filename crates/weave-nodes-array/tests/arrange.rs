// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `Split Array` and `Join Arrays`: parts, shapes, element types and errors.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use serde_json::json;
use weave_array::{Array, DType};
use weave_core::node::{Context, KernelOutput};
use weave_core::value::{Value, ValueMap};

fn floats(v: &[f64], shape: &[usize]) -> Value {
    Value::Array(Arc::new(Array::from_vec(v.to_vec(), shape.to_vec()).unwrap()))
}

fn ints(v: &[i64], shape: &[usize]) -> Value {
    Value::Array(Arc::new(Array::from_vec(v.to_vec(), shape.to_vec()).unwrap()))
}

fn run_with(kind: &str, inputs: &[(&str, Value)], cancel: bool) -> (Result<ValueMap, String>, String) {
    let catalog = weave_nodes_array::catalog();
    let mut kernel = (catalog.get(kind).unwrap().make)();
    let mut ctx = Context::new(Arc::new(AtomicBool::new(cancel)), Vec::new());
    let map: ValueMap = inputs.iter().map(|(k, v)| (k.to_string(), v.clone())).collect();
    let result = kernel.compute(&map, &mut ctx).map_err(|e| e.message).map(|out| match out {
        KernelOutput::Map(m) => m,
        other => panic!("{kind}: {other:?}"),
    });
    let status =
        ctx.displays().iter().rev().find(|(k, _)| k == "status").map(|(_, v)| weave_stdlib::py::str(v));
    (result, status.unwrap_or_default())
}

fn run(kind: &str, inputs: &[(&str, Value)]) -> (ValueMap, String) {
    let (result, status) = run_with(kind, inputs, false);
    (result.unwrap(), status)
}

fn error(kind: &str, inputs: &[(&str, Value)]) -> String {
    run_with(kind, inputs, false).0.unwrap_err()
}

fn text(s: &str) -> Value {
    Value::str(s)
}

#[test]
fn even_parts_give_the_first_ones_the_rest() {
    let a = ints(&(0..10).collect::<Vec<_>>(), &[10]);
    let (o, status) = run("SplitArray", &[("A", a), ("count", Value::Int(4))]);
    assert_eq!(o.len(), 4);
    assert_eq!(o["part_0"], ints(&[0, 1, 2], &[3]));
    assert_eq!(o["part_1"], ints(&[3, 4, 5], &[3]));
    assert_eq!(o["part_2"], ints(&[6, 7], &[2]));
    assert_eq!(o["part_3"], ints(&[8, 9], &[2]));
    assert_eq!(status, "4 parts along axis 0\nSizes: 3, 3, 2, 2");
}

#[test]
fn positions_cut_any_axis() {
    let a = ints(&(0..12).collect::<Vec<_>>(), &[2, 3, 2]);
    let cut = |axis: i64, at: &str| {
        let inputs = [
            ("A", a.clone()),
            ("mode", text("positions")),
            ("positions", text(at)),
            ("axis", Value::Int(axis)),
        ];
        run("SplitArray", &inputs).0
    };
    let middle = cut(1, "1");
    assert_eq!(middle["part_0"], ints(&[0, 1, 6, 7], &[2, 1, 2]));
    assert_eq!(middle["part_1"], ints(&[2, 3, 4, 5, 8, 9, 10, 11], &[2, 2, 2]));
    assert_eq!(cut(-2, "-2"), middle);
    assert_eq!(cut(1, "1; 2,").len(), 3);
}

#[test]
fn what_cannot_be_split_says_why() {
    let a = floats(&[1.0, 2.0, 3.0], &[3]);
    let at = |s: &str| {
        error("SplitArray", &[("A", a.clone()), ("mode", text("positions")), ("positions", text(s))])
    };
    assert!(at("").contains("Positions is empty"));
    assert!(at("1, x").contains("'x'"));
    assert!(at("1.5").contains("whole numbers"));
    assert!(at("0").contains("not inside"));
    assert!(at("3").contains("not inside"));
    assert!(at("-9223372036854775808").contains("not inside"));
    assert!(at("2, 1").contains("must go up"));
    assert!(at("1, 1").contains("must go up"));
    let axis = |n: i64| error("SplitArray", &[("A", a.clone()), ("axis", Value::Int(n))]);
    assert_eq!(axis(1), "There is no axis 1 here. Axis can be -1 to 0.");
    assert_eq!(axis(-2), "There is no axis -2 here. Axis can be -1 to 0.");
    assert!(error("SplitArray", &[("A", Value::Float(2.0))]).contains("single number"));
    let long = floats(&[0.0; 40], &[40]);
    let many = (1..=16).map(|i| i.to_string()).collect::<Vec<_>>().join(",");
    let e = error("SplitArray", &[("A", long), ("mode", text("positions")), ("positions", text(&many))]);
    assert_eq!(e, "Positions has 16 cuts, but at most 15 are possible.");
}

#[test]
fn joined_parts_are_the_array_again() {
    let a = floats(&(0..30).map(f64::from).collect::<Vec<_>>(), &[2, 5, 3]);
    for axis in -3..3 {
        let (mut parts, _) = run("SplitArray", &[("A", a.clone()), ("axis", Value::Int(axis))]);
        let inputs = [
            ("array_0", parts.swap_remove("part_0").unwrap()),
            ("array_1", parts.swap_remove("part_1").unwrap()),
            ("axis", Value::Int(axis)),
        ];
        assert_eq!(run("JoinArrays", &inputs).0["result"], a, "axis {axis}");
    }
}

#[test]
fn arrays_join_and_stack_with_a_common_type() {
    let (a, b) = (ints(&[1, 2], &[2]), floats(&[0.5, 1.5], &[2]));
    // A gap between connected inputs, and a single number.
    let inputs = [
        ("count", Value::Int(4)),
        ("array_0", a.clone()),
        ("array_2", Value::Float(9.5)),
        ("array_3", b.clone()),
    ];
    let (o, status) = run("JoinArrays", &inputs);
    assert_eq!(o["result"], floats(&[1.0, 2.0, 9.5, 0.5, 1.5], &[5]));
    assert_eq!(status, "Shape: (5)\nDtype: float64");
    let stack = |axis: i64| {
        let inputs = [
            ("array_0", a.clone()),
            ("array_1", b.clone()),
            ("mode", text("stack")),
            ("axis", Value::Int(axis)),
        ];
        run("JoinArrays", &inputs).0.swap_remove("result").unwrap()
    };
    assert_eq!(stack(0), floats(&[1.0, 2.0, 0.5, 1.5], &[2, 2]));
    assert_eq!(stack(1), floats(&[1.0, 0.5, 2.0, 1.5], &[2, 2]));
    assert_eq!(stack(-1), stack(1));
    let f32s = Value::Array(Arc::new(Array::from_vec(vec![1.0f32], vec![1]).unwrap()));
    let (o, _) = run("JoinArrays", &[("array_0", f32s.clone()), ("array_1", f32s)]);
    assert!(matches!(&o["result"], Value::Array(r) if r.dtype() == DType::F32));
}

#[test]
fn what_cannot_be_joined_says_why() {
    let (flat, wide) = (floats(&[1.0, 2.0], &[2]), floats(&[1.0, 2.0], &[1, 2]));
    let e = error("JoinArrays", &[("array_0", wide.clone()), ("array_1", flat.clone())]);
    assert!(e.starts_with("Array 1 has shape (2,), which does not fit array 0 with shape (1, 2)."), "{e}");
    let e = error("JoinArrays", &[("array_0", wide), ("array_1", flat.clone()), ("mode", text("stack"))]);
    assert_eq!(e, "Array 1 has shape (2,), but array 0 has (1, 2). Stacked arrays need the same shape.");
    let e =
        error("JoinArrays", &[("array_0", flat.clone()), ("array_1", flat.clone()), ("axis", Value::Int(1))]);
    assert_eq!(e, "There is no axis 1 here. Axis can be -1 to 0.");
    assert!(error("JoinArrays", &[("array_0", flat), ("array_1", text("no"))]).starts_with("Array 1: "));
}

#[test]
fn nothing_connected_waits_and_cancelling_stops() {
    let (o, status) = run("SplitArray", &[("count", Value::Int(3))]);
    assert_eq!((o.len(), &o["part_2"], status.as_str()), (3, &Value::None, "Waiting for A"));
    let (o, status) = run("JoinArrays", &[]);
    assert_eq!((&o["result"], status.as_str()), (&Value::None, "Waiting for arrays"));
    assert!(run_with("SplitArray", &[("A", floats(&[1.0, 2.0], &[2]))], true).0.unwrap().is_empty());
    assert!(run_with("JoinArrays", &[("array_0", floats(&[1.0], &[1]))], true).0.unwrap().is_empty());
}

#[test]
fn ports_follow_the_settings() {
    let catalog = weave_nodes_array::catalog();
    let facts = |kind: &str, values: &[(&str, Value)]| {
        let kernel = (catalog.get(kind).unwrap().make)();
        let map: ValueMap = values.iter().map(|(k, v)| (k.to_string(), v.clone())).collect();
        kernel.hooks().unwrap().facts(&map).unwrap().to_json().unwrap()
    };
    assert_eq!(facts("SplitArray", &[("count", Value::Int(5))]), json!({"parts": 5}));
    assert_eq!(facts("SplitArray", &[("count", Value::Int(99))]), json!({"parts": 16}));
    let at = |s: &str| {
        facts("SplitArray", &[("mode", text("positions")), ("positions", text(s)), ("count", Value::Int(9))])
    };
    assert_eq!(at("3, 7, -1"), json!({"parts": 4}));
    assert_eq!(at(""), json!({"parts": 2}));
    assert_eq!(facts("JoinArrays", &[("count", Value::Int(3))]), json!({"count": 3}));
    let outputs = weave_nodes_array::structure("SplitArray", &json!({"parts": 3}));
    assert_eq!(outputs["outputs"][2]["name"], "part_2");
}
