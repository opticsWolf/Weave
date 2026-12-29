// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Thorough tests for the `Logic` nodes (`Compare`, `BooleanLogic`, `Not`,
//! `IfElse`, `Switch`, `IsEmpty`, `DefaultValue`), including engine-level
//! behavior (missing inputs, pass-through of arrays/tables/opaque values,
//! error propagation, and dynamic Switch port resizing).

use std::any::Any;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use serde_json::json;
use weave_array::Array;
use weave_core::engine::Engine;
use weave_core::node::{Context, KernelOutput};
use weave_core::value::{Opaque, Table, Value, ValueMap};

#[derive(Debug)]
struct FakeTable {
    rows: usize,
}

impl Table for FakeTable {
    fn rows(&self) -> usize {
        self.rows
    }
    fn columns(&self) -> Vec<String> {
        vec!["x".into()]
    }
    fn dtypes(&self) -> Vec<String> {
        vec!["Int64".into()]
    }
    fn cell_text(&self, row: usize, _col: usize) -> String {
        row.to_string()
    }
}

impl Opaque for FakeTable {
    fn type_name(&self) -> String {
        "FakeTable".into()
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_table(&self) -> Option<&dyn Table> {
        Some(self)
    }
}

#[derive(Debug)]
struct UnknownOpaque(u32);

impl Opaque for UnknownOpaque {
    fn type_name(&self) -> String {
        "CustomThing".into()
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

fn try_run(
    kind: &str,
    inputs: &[(&str, Value)],
) -> Result<(ValueMap, ValueMap), weave_core::node::KernelError> {
    let entry = weave_stdlib::catalog().get(kind).unwrap().clone();
    let mut kernel = (entry.make)();
    let mut ctx = Context::new(
        Arc::new(AtomicBool::new(false)),
        entry.spec.outputs.iter().map(|p| p.name.clone()).collect(),
    );
    let inputs: ValueMap = inputs.iter().map(|(k, v)| (k.to_string(), v.clone())).collect();
    let out = match kernel.compute(&inputs, &mut ctx)? {
        KernelOutput::Map(m) => m,
        other => panic!("{kind}: unexpected output {other:?}"),
    };
    Ok((out, ctx.displays().iter().cloned().collect()))
}

fn run(kind: &str, inputs: &[(&str, Value)]) -> (ValueMap, ValueMap) {
    try_run(kind, inputs).unwrap_or_else(|e| panic!("{kind} failed: {e}"))
}

fn run_err(kind: &str, inputs: &[(&str, Value)]) -> String {
    let entry = weave_stdlib::catalog().get(kind).unwrap().clone();
    let mut kernel = (entry.make)();
    let mut ctx = Context::new(
        Arc::new(AtomicBool::new(false)),
        entry.spec.outputs.iter().map(|p| p.name.clone()).collect(),
    );
    let inputs: ValueMap = inputs.iter().map(|(k, v)| (k.to_string(), v.clone())).collect();
    let err = kernel.compute(&inputs, &mut ctx).unwrap_err();
    assert!(
        ctx.displays().iter().all(|(k, _)| k != "status"),
        "{kind} should not write an error status display: {:?}",
        ctx.displays()
    );
    err.message
}

fn map_of(pairs: Vec<(&str, Value)>) -> Value {
    Value::map(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

#[test]
fn compare_exact_numbers_and_tolerance() {
    let big = 9_007_199_254_740_993_i64;
    let below = 9_007_199_254_740_992.0_f64;

    let (o, _) =
        run("Compare", &[("a", Value::Int(big)), ("b", Value::Float(below)), ("op", "equal".into())]);
    assert_eq!(o["result"], Value::Bool(false));
    let (o, _) =
        run("Compare", &[("a", Value::Int(big)), ("b", Value::Float(below)), ("op", "not_equal".into())]);
    assert_eq!(o["result"], Value::Bool(true));
    let (o, _) =
        run("Compare", &[("a", Value::Int(big)), ("b", Value::Float(below)), ("op", "greater".into())]);
    assert_eq!(o["result"], Value::Bool(true));
    let (o, _) = run("Compare", &[("a", Value::Float(below)), ("b", Value::Int(big)), ("op", "less".into())]);
    assert_eq!(o["result"], Value::Bool(true));

    // Exact equal integer and float.
    let (o, _) = run("Compare", &[("a", Value::Int(42)), ("b", Value::Float(42.0)), ("op", "equal".into())]);
    assert_eq!(o["result"], Value::Bool(true));
    let (o, _) = run("Compare", &[("a", Value::Int(0)), ("b", Value::Float(-0.0)), ("op", "equal".into())]);
    assert_eq!(o["result"], Value::Bool(true));

    // NaN equals nothing and orders against nothing.
    for op in ["equal", "less", "less_equal", "greater", "greater_equal"] {
        let (o, _) = run(
            "Compare",
            &[("a", Value::Float(f64::NAN)), ("b", Value::Float(f64::NAN)), ("op", op.into())],
        );
        assert_eq!(o["result"], Value::Bool(false), "NaN {op} NaN");
    }
    let (o, _) = run(
        "Compare",
        &[("a", Value::Float(f64::NAN)), ("b", Value::Float(1.0)), ("op", "not_equal".into())],
    );
    assert_eq!(o["result"], Value::Bool(true));
    let (o, _) = run(
        "Compare",
        &[
            ("a", Value::Float(f64::NAN)),
            ("b", Value::Float(f64::NAN)),
            ("op", "not_equal".into()),
            ("tolerance", Value::Float(1.0)),
        ],
    );
    assert_eq!(o["result"], Value::Bool(true));

    // Tolerance applies to equal and not_equal.
    let (o, _) = run(
        "Compare",
        &[
            ("a", Value::Float(1.0)),
            ("b", Value::Float(1.05)),
            ("op", "equal".into()),
            ("tolerance", Value::Float(0.1)),
        ],
    );
    assert_eq!(o["result"], Value::Bool(true));
    let (o, _) = run(
        "Compare",
        &[
            ("a", Value::Float(1.0)),
            ("b", Value::Float(1.05)),
            ("op", "not_equal".into()),
            ("tolerance", Value::Float(0.1)),
        ],
    );
    assert_eq!(o["result"], Value::Bool(false));
    let (o, _) = run(
        "Compare",
        &[
            ("a", Value::Int(big)),
            ("b", Value::Float(below)),
            ("op", "equal".into()),
            ("tolerance", Value::Float(1.0)),
        ],
    );
    assert_eq!(o["result"], Value::Bool(true));

    // Tolerance error.
    let msg =
        run_err("Compare", &[("a", Value::Int(1)), ("b", Value::Int(1)), ("tolerance", Value::Float(-0.1))]);
    assert!(msg.contains("non-negative"), "{msg}");
}

#[test]
fn compare_text_containers_kinds_and_arrays() {
    // Text stays text and uses Unicode order; match_case defaults on.
    let (o, _) = run("Compare", &[("a", "10".into()), ("b", "2".into()), ("op", "less".into())]);
    assert_eq!(o["result"], Value::Bool(true));
    let (o, _) = run("Compare", &[("a", "Z".into()), ("b", "a".into()), ("op", "less".into())]);
    assert_eq!(o["result"], Value::Bool(true));
    let (o, _) = run(
        "Compare",
        &[
            ("a", "Hello".into()),
            ("b", "hello".into()),
            ("op", "equal".into()),
            ("match_case", Value::Bool(false)),
        ],
    );
    assert_eq!(o["result"], Value::Bool(true));
    let (o, _) = run(
        "Compare",
        &[
            ("a", "Hello".into()),
            ("b", "hello".into()),
            ("op", "equal".into()),
            ("match_case", Value::Bool(true)),
        ],
    );
    assert_eq!(o["result"], Value::Bool(false));

    // Lists and dicts compare by content (and respect exact numbers & NaN & key order).
    let (o, _) = run(
        "Compare",
        &[
            ("a", Value::list(vec![Value::Int(1), "x".into()])),
            ("b", Value::list(vec![Value::Float(1.0), "x".into()])),
            ("op", "equal".into()),
        ],
    );
    assert_eq!(o["result"], Value::Bool(true));
    let (o, _) = run(
        "Compare",
        &[
            ("a", Value::list(vec![Value::Int(9_007_199_254_740_993)])),
            ("b", Value::list(vec![Value::Float(9_007_199_254_740_992.0)])),
            ("op", "equal".into()),
        ],
    );
    assert_eq!(o["result"], Value::Bool(false));
    let (o, _) = run(
        "Compare",
        &[
            ("a", map_of(vec![("x", Value::Int(1)), ("y", "hi".into())])),
            ("b", map_of(vec![("y", "hi".into()), ("x", Value::Float(1.0))])),
            ("op", "equal".into()),
        ],
    );
    assert_eq!(o["result"], Value::Bool(true));

    // Different kinds are not equal; ordering names both kinds.
    let (o, _) = run("Compare", &[("a", "10".into()), ("b", Value::Int(10)), ("op", "equal".into())]);
    assert_eq!(o["result"], Value::Bool(false));
    let (o, _) = run("Compare", &[("a", Value::Bool(true)), ("b", Value::Int(1)), ("op", "equal".into())]);
    assert_eq!(o["result"], Value::Bool(false));
    assert_eq!(
        run_err("Compare", &[("a", "10".into()), ("b", Value::Int(2)), ("op", "less".into())]),
        "Cannot order text and a number."
    );
    assert_eq!(
        run_err("Compare", &[("a", Value::Bool(true)), ("b", Value::Int(1)), ("op", "greater".into())]),
        "Cannot order a boolean and a number."
    );

    // Arrays point to Array Logic.
    let arr = Value::from(Array::from_vec(vec![1_i64, 2], vec![2]).unwrap());
    let msg = run_err("Compare", &[("a", arr.clone()), ("b", arr), ("op", "equal".into())]);
    assert!(msg.contains("Array Logic"), "{msg}");

    // Missing inputs wait.
    let (o, d) = run("Compare", &[]);
    assert_eq!(o["result"], Value::None);
    assert_eq!(d["status"], Value::str("Waiting for a and b"));
    let (o, d) = run("Compare", &[("a", Value::Int(1))]);
    assert_eq!(o["result"], Value::None);
    assert_eq!(d["status"], Value::str("Waiting for b"));
}

#[test]
fn boolean_logic_and_not() {
    let cases = [
        ("and", true, true, true),
        ("and", true, false, false),
        ("or", false, true, true),
        ("or", false, false, false),
        ("xor", true, false, true),
        ("xor", true, true, false),
        ("nand", true, true, false),
        ("nand", true, false, true),
        ("nor", false, false, true),
        ("nor", true, false, false),
    ];
    for (op, a, b, want) in cases {
        let (o, _) = run("BooleanLogic", &[("a", Value::Bool(a)), ("b", Value::Bool(b)), ("op", op.into())]);
        assert_eq!(o["result"], Value::Bool(want), "{a} {op} {b}");
    }
    // Non-bool values follow py::truthy.
    let (o, _) = run("BooleanLogic", &[("a", Value::Int(2)), ("b", "".into()), ("op", "and".into())]);
    assert_eq!(o["result"], Value::Bool(false));
    let (o, _) = run("BooleanLogic", &[("a", Value::Int(2)), ("b", "ok".into()), ("op", "and".into())]);
    assert_eq!(o["result"], Value::Bool(true));

    // Missing inputs wait.
    let (o, d) = run("BooleanLogic", &[("a", Value::Bool(true))]);
    assert_eq!(o["result"], Value::None);
    assert_eq!(d["status"], Value::str("Waiting for b"));

    // Not.
    assert_eq!(run("Not", &[("value", Value::Bool(true))]).0["result"], Value::Bool(false));
    assert_eq!(run("Not", &[("value", Value::Int(0))]).0["result"], Value::Bool(true));
    assert_eq!(run("Not", &[("value", Value::str("hi"))]).0["result"], Value::Bool(false));
    let (o, d) = run("Not", &[]);
    assert_eq!(o["result"], Value::None);
    assert_eq!(d["status"], Value::str("Waiting for value"));

    // Arrays point to Array Logic.
    let arr = Value::from(Array::from_vec(vec![true, false], vec![2]).unwrap());
    assert!(run_err("BooleanLogic", &[("a", arr.clone()), ("b", Value::Bool(true))]).contains("Array Logic"));
    assert!(run_err("Not", &[("value", arr)]).contains("Array Logic"));
}

#[test]
fn if_else_handles_missing_branches_and_opaque_values() {
    let arr = Value::from(Array::from_vec(vec![1.0_f64, 2.0], vec![2]).unwrap());
    let tbl: Value = Value::Opaque(Arc::new(FakeTable { rows: 3 }));
    let unk: Value = Value::Opaque(Arc::new(UnknownOpaque(99)));

    // Unchosen branch may be missing.
    let (o, d) = run("IfElse", &[("condition", Value::Bool(true)), ("if_true", arr.clone())]);
    assert_eq!(o["result"], arr);
    assert_eq!(d["status"], Value::str("Chose if_true"));

    // Chosen branch missing gives None with waiting status.
    let (o, d) = run("IfElse", &[("condition", Value::Bool(false)), ("if_true", "ok".into())]);
    assert_eq!(o["result"], Value::None);
    assert_eq!(d["status"], Value::str("Waiting for if_false"));

    // Tables and unknown opaque values pass through untouched.
    let (o, _) = run("IfElse", &[("condition", Value::Bool(true)), ("if_true", tbl.clone())]);
    let Value::Opaque(out_tbl) = &o["result"] else { panic!("expected opaque table") };
    assert_eq!(out_tbl.as_table().unwrap().rows(), 3);

    let (o, _) = run("IfElse", &[("condition", Value::Bool(false)), ("if_false", unk.clone())]);
    let Value::Opaque(out_unk) = &o["result"] else { panic!("expected opaque value") };
    assert_eq!(out_unk.as_any().downcast_ref::<UnknownOpaque>().unwrap().0, 99);

    // Waiting for condition.
    let (o, d) = run("IfElse", &[("if_true", "a".into()), ("if_false", "b".into())]);
    assert_eq!(o["result"], Value::None);
    assert_eq!(d["status"], Value::str("Waiting for condition"));

    // Array condition is an error.
    let bool_arr = Value::from(Array::from_vec(vec![true, false], vec![2]).unwrap());
    assert!(run_err("IfElse", &[("condition", bool_arr)]).contains("array"));
}

#[test]
fn switch_selects_by_position_name_default_and_resizes_ports() {
    let entry = weave_stdlib::catalog().get("Switch").unwrap().clone();
    let hooks = (entry.make)().hooks().unwrap();
    let vals: ValueMap = [("count".into(), Value::Int(4))].into_iter().collect();
    let facts = hooks.facts(&vals).unwrap();
    assert_eq!(facts.to_json(), Some(json!({"count": 4})));
    let shape = hooks.shape(&facts).unwrap();
    let inputs: Vec<&str> = shape.inputs.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(inputs, vec!["select", "default", "value_0", "value_1", "value_2", "value_3"]);

    // Clamping to 2..=16.
    assert_eq!(
        hooks.facts(&[("count".into(), Value::Int(1))].into_iter().collect()).unwrap().to_json(),
        Some(json!({"count": 2}))
    );
    assert_eq!(
        hooks.facts(&[("count".into(), Value::Int(99))].into_iter().collect()).unwrap().to_json(),
        Some(json!({"count": 16}))
    );

    // By 0-based position.
    let (o, _) = run(
        "Switch",
        &[
            ("count", Value::Int(3)),
            ("select", Value::Int(2)),
            ("value_0", "a".into()),
            ("value_2", "c".into()),
        ],
    );
    assert_eq!(o["result"], Value::str("c"));

    // Out-of-range uses default when connected, errors otherwise.
    let (o, _) =
        run("Switch", &[("count", Value::Int(3)), ("select", Value::Int(-1)), ("default", "fb".into())]);
    assert_eq!(o["result"], Value::str("fb"));
    assert_eq!(
        run_err("Switch", &[("count", Value::Int(3)), ("select", Value::Int(3))]),
        "Position 3 is out of range. Allowed range: 0 to 2."
    );

    // By case name.
    let (o, _) = run(
        "Switch",
        &[
            ("count", Value::Int(3)),
            ("case_names", "low, medium, high".into()),
            ("select", "medium".into()),
            ("value_1", Value::Int(50)),
        ],
    );
    assert_eq!(o["result"], Value::Int(50));
    let (o, _) = run(
        "Switch",
        &[
            ("count", Value::Int(2)),
            ("case_names", "a, b".into()),
            ("select", "c".into()),
            ("default", "other".into()),
        ],
    );
    assert_eq!(o["result"], Value::str("other"));
    let msg =
        run_err("Switch", &[("count", Value::Int(2)), ("case_names", "a, b".into()), ("select", "c".into())]);
    assert!(msg.contains("a, b"), "{msg}");

    // Bad case names config.
    assert!(
        run_err("Switch", &[("count", Value::Int(2)), ("case_names", "a, a".into()), ("select", "a".into())])
            .contains("Duplicate")
    );
    assert!(
        run_err(
            "Switch",
            &[("count", Value::Int(2)), ("case_names", "only_one".into()), ("select", "only_one".into())]
        )
        .contains("Expected 2")
    );

    // Passes unknown opaque values through unchanged.
    let unk: Value = Value::Opaque(Arc::new(UnknownOpaque(7)));
    let (o, _) = run("Switch", &[("select", Value::Int(0)), ("value_0", unk)]);
    let Value::Opaque(out_unk) = &o["result"] else { panic!("expected opaque") };
    assert_eq!(out_unk.as_any().downcast_ref::<UnknownOpaque>().unwrap().0, 7);

    // Missing select or chosen input waits.
    let (o, d) = run("Switch", &[("value_0", "a".into())]);
    assert_eq!(o["result"], Value::None);
    assert_eq!(d["status"], Value::str("Waiting for select"));
    let (o, d) = run("Switch", &[("select", Value::Int(1)), ("value_0", "a".into())]);
    assert_eq!(o["result"], Value::None);
    assert_eq!(d["status"], Value::str("Waiting for value_1"));
}

#[test]
fn is_empty_and_default_value() {
    let empty_arr = Value::from(Array::from_vec(Vec::<f64>::new(), vec![0]).unwrap());
    let full_arr = Value::from(Array::from_vec(vec![0.0_f64], vec![1]).unwrap());
    let empty_tbl: Value = Value::Opaque(Arc::new(FakeTable { rows: 0 }));
    let full_tbl: Value = Value::Opaque(Arc::new(FakeTable { rows: 2 }));

    for v in [
        Value::None,
        "".into(),
        " \t\r\n ".into(),
        Value::list(vec![]),
        map_of(vec![]),
        empty_arr.clone(),
        empty_tbl,
    ] {
        assert_eq!(run("IsEmpty", &[("value", v.clone())]).0["result"], Value::Bool(true), "{v:?}");
    }
    for v in [
        Value::Int(0),
        Value::Float(0.0),
        Value::Bool(false),
        "x".into(),
        Value::list(vec![Value::None]),
        full_arr.clone(),
        full_tbl,
    ] {
        assert_eq!(run("IsEmpty", &[("value", v.clone())]).0["result"], Value::Bool(false), "{v:?}");
    }
    assert_eq!(
        run("IsEmpty", &[("value", " \n ".into()), ("blank_as_empty", Value::Bool(false))]).0["result"],
        Value::Bool(false)
    );

    // DefaultValue.
    assert_eq!(
        run("DefaultValue", &[("value", Value::None), ("default", "fb".into())]).0["result"],
        Value::str("fb")
    );
    assert_eq!(
        run("DefaultValue", &[("value", "".into()), ("default", "fb".into())]).0["result"],
        Value::str("")
    );
    assert_eq!(
        run(
            "DefaultValue",
            &[("value", "".into()), ("default", "fb".into()), ("also_replace_empty", Value::Bool(true))],
        )
        .0["result"],
        Value::str("fb")
    );
    assert_eq!(
        run(
            "DefaultValue",
            &[("value", empty_arr), ("default", "fb".into()), ("also_replace_empty", Value::Bool(true))],
        )
        .0["result"],
        Value::str("fb")
    );
    assert_eq!(
        run(
            "DefaultValue",
            &[
                ("value", full_arr.clone()),
                ("default", "fb".into()),
                ("also_replace_empty", Value::Bool(true))
            ],
        )
        .0["result"],
        full_arr
    );
    assert_eq!(
        run(
            "DefaultValue",
            &[
                ("value", Value::Bool(false)),
                ("default", "fb".into()),
                ("also_replace_empty", Value::Bool(true))
            ],
        )
        .0["result"],
        Value::Bool(false)
    );
    let (o, d) = run("DefaultValue", &[("value", Value::None)]);
    assert_eq!(o["result"], Value::None);
    assert_eq!(d["status"], Value::str("Waiting for default"));
}

#[test]
fn engine_does_not_run_default_value_behind_failed_node() {
    let catalog = weave_stdlib::catalog();
    let math_entry = catalog.for_class("ScalarMath").unwrap();
    let def_entry = catalog.for_class("DefaultValue").unwrap();
    let int_entry = catalog.for_class("IntegerInput").unwrap();

    let mut engine = Engine::new();
    let a = engine.add_node(&int_entry.spec, (int_entry.make)());
    let b = engine.add_node(&int_entry.spec, (int_entry.make)());
    let fallback = engine.add_node(&int_entry.spec, (int_entry.make)());
    let math = engine.add_node(&math_entry.spec, (math_entry.make)());
    let def = engine.add_node(&def_entry.spec, (def_entry.make)());

    engine.set_param(a, "internal_value", Value::Int(1)).unwrap();
    engine.set_param(b, "internal_value", Value::Int(0)).unwrap();
    engine.set_param(fallback, "internal_value", Value::Int(99)).unwrap();
    engine.set_param(math, "op", "true_divide".into()).unwrap();
    engine.connect(a, "value", math, "A", true).unwrap();
    engine.connect(b, "value", math, "B", true).unwrap();
    engine.connect(math, "result", def, "value", true).unwrap();
    engine.connect(fallback, "value", def, "default", true).unwrap();

    let _ = engine.request(def, "result").unwrap();
    assert!(engine.node(math).unwrap().last_error().is_some());
    assert!(engine.node(def).unwrap().last_error().is_some(), "DefaultValue must not hide upstream errors");
}
