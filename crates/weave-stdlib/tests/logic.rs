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
use weave_core::value::{Opaque, TableSource, Value, ValueMap};

#[derive(Debug)]
struct FakeTable {
    rows: usize,
}

impl TableSource for FakeTable {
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
    fn is_null(&self, _row: usize, _col: usize) -> bool {
        false
    }
}

impl Opaque for FakeTable {
    fn type_name(&self) -> String {
        "FakeTable".into()
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_table(&self) -> Option<&dyn TableSource> {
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
        "Cannot order a true/false value and a number."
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
    // Non-bool values are rejected directly; wires convert numbers and "true"/"false" text.
    assert!(
        run_err("BooleanLogic", &[("a", Value::Int(2)), ("b", "".into()), ("op", "and".into())])
            .contains("true or false")
    );
    assert!(
        run_err("BooleanLogic", &[("a", Value::Int(2)), ("b", "ok".into()), ("op", "and".into())])
            .contains("true or false")
    );

    // Missing inputs wait.
    let (o, d) = run("BooleanLogic", &[("a", Value::Bool(true))]);
    assert_eq!(o["result"], Value::None);
    assert_eq!(d["status"], Value::str("Waiting for b"));

    // Not.
    assert_eq!(run("Not", &[("value", Value::Bool(true))]).0["result"], Value::Bool(false));
    assert_eq!(run("Not", &[("value", Value::Bool(false))]).0["result"], Value::Bool(true));
    assert!(run_err("Not", &[("value", Value::Int(0))]).contains("true or false"));
    assert!(run_err("Not", &[("value", Value::str("hi"))]).contains("true or false"));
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

    // Direct non-bool values are rejected (conversion happens at the wire).
    assert!(
        run_err("BooleanLogic", &[("a", Value::Int(1)), ("b", Value::Bool(true))]).contains("true or false")
    );
    assert!(run_err("Not", &[("value", Value::str("true"))]).contains("true or false"));
    assert!(
        run_err("IfElse", &[("condition", Value::Int(1)), ("if_true", "ok".into())])
            .contains("true or false")
    );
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

#[test]
fn logic_nodes_feed_typed_nodes_through_generic_wires() {
    use weave_core::node::NodeState;

    let catalog = weave_lint::bundled_catalog();

    // IfElse -> ScalarMath, and IfElse -> IfElse.condition (with Int/String conversion and List failure).
    let mut eng = Engine::new();
    let cond = catalog.for_class("BooleanInput").unwrap();
    let int_in = catalog.for_class("IntegerInput").unwrap();
    let if_e = catalog.for_class("IfElse").unwrap();
    let math_e = catalog.for_class("ScalarMath").unwrap();
    let sw_e = catalog.for_class("Switch").unwrap();
    let txt_in = catalog.for_class("TextInput").unwrap();
    let diff_e = catalog.for_class("CodeDiff").unwrap();
    let def_e = catalog.for_class("DefaultValue").unwrap();
    let arr_e = catalog.for_class("ArrayMath").unwrap();
    let tbl_e = catalog.for_class("TableView").unwrap();

    let c1 = eng.add_node(&cond.spec, (cond.make)());
    let i1 = eng.add_node(&int_in.spec, (int_in.make)());
    let i2 = eng.add_node(&int_in.spec, (int_in.make)());
    let if1 = eng.add_node(&if_e.spec, (if_e.make)());
    let math = eng.add_node(&math_e.spec, (math_e.make)());
    eng.set_param(c1, "internal_value", Value::str("true")).unwrap();
    eng.set_param(i1, "internal_value", Value::Int(10)).unwrap();
    eng.set_param(i2, "internal_value", Value::Int(20)).unwrap();
    eng.set_param(math, "op", "add".into()).unwrap();
    eng.set_param(math, "B", Value::Float(5.0)).unwrap();
    eng.connect(c1, "value", if1, "condition", true).unwrap();
    eng.connect(i1, "value", if1, "if_true", true).unwrap();
    eng.connect(i2, "value", if1, "if_false", true).unwrap();
    eng.connect(if1, "result", math, "A", true).unwrap();
    assert_eq!(eng.request(math, "result").unwrap(), Value::Int(15));

    // IfElse -> IfElse.condition (number 10 converts to true).
    let if2 = eng.add_node(&if_e.spec, (if_e.make)());
    eng.connect(if1, "result", if2, "condition", true).unwrap();
    eng.connect(i1, "value", if2, "if_true", true).unwrap();
    eng.connect(i2, "value", if2, "if_false", true).unwrap();
    assert_eq!(eng.request(if2, "result").unwrap(), Value::Int(10));

    // Switch -> CodeDiff.old (String input).
    let sel = eng.add_node(&int_in.spec, (int_in.make)());
    let t0 = eng.add_node(&txt_in.spec, (txt_in.make)());
    let t1 = eng.add_node(&txt_in.spec, (txt_in.make)());
    let sw = eng.add_node(&sw_e.spec, (sw_e.make)());
    let diff = eng.add_node(&diff_e.spec, (diff_e.make)());
    eng.set_param(sel, "internal_value", Value::Int(1)).unwrap();
    eng.set_param(t0, "internal_text", Value::str("zero\n")).unwrap();
    eng.set_param(t1, "internal_text", Value::str("one\n")).unwrap();
    eng.connect(sel, "value", sw, "select", true).unwrap();
    eng.connect(t0, "text", sw, "value_0", true).unwrap();
    eng.connect(t1, "text", sw, "value_1", true).unwrap();
    eng.connect(sw, "result", diff, "old", true).unwrap();
    eng.connect(t0, "text", diff, "new", true).unwrap();
    let d_out = eng.request(diff, "diff").unwrap();
    assert!(matches!(d_out, Value::Str(ref s) if s.contains("-one") && s.contains("+zero")), "{d_out:?}");

    // DefaultValue -> ArrayMath.A (array) and TableView.data (table).
    let arr_val = Value::from(Array::from_vec(vec![2.0_f64, 4.0], vec![2]).unwrap());
    let c_arr = eng.add_node(
        &catalog.for_class("Constant").unwrap().spec,
        (catalog.for_class("Constant").unwrap().make)(),
    );
    let def_arr = eng.add_node(&def_e.spec, (def_e.make)());
    let am = eng.add_node(&arr_e.spec, (arr_e.make)());
    eng.set_param(c_arr, "value", arr_val).unwrap();
    eng.set_param(am, "op", "add".into()).unwrap();
    eng.set_param(am, "B", Value::Float(1.0)).unwrap();
    eng.connect(c_arr, "out", def_arr, "value", true).unwrap();
    eng.connect(def_arr, "result", am, "A", true).unwrap();
    let got_arr = eng.request(am, "result").unwrap();
    assert!(eng.node(am).unwrap().last_error().is_none(), "{:?}", eng.node(am).unwrap().last_error());
    let Value::Array(res_arr) = got_arr else { panic!("expected array, got {got_arr:?}") };
    assert_eq!(res_arr.to_f64(), vec![3.0, 5.0]);

    let c_tbl = eng.add_node(
        &catalog.for_class("Constant").unwrap().spec,
        (catalog.for_class("Constant").unwrap().make)(),
    );
    let c_rows = eng.add_node(
        &catalog.for_class("Constant").unwrap().spec,
        (catalog.for_class("Constant").unwrap().make)(),
    );
    let def_tbl = eng.add_node(&def_e.spec, (def_e.make)());
    let def_rows = eng.add_node(&def_e.spec, (def_e.make)());
    let tv = eng.add_node(&tbl_e.spec, (tbl_e.make)());
    let df_sink_spec =
        weave_core::node::NodeSpec::new("DfSink").input("df", "DataFrame").output("out", "DataFrame");
    let df_sink = eng.add_node(
        &df_sink_spec,
        Box::new(weave_core::node::FnKernel(|i: &ValueMap, _: &mut Context| {
            Ok(KernelOutput::Map(ValueMap::from([("out".to_string(), i["df"].clone())])))
        })),
    );
    eng.set_param(c_tbl, "value", Value::Opaque(Arc::new(FakeTable { rows: 2 }))).unwrap();
    eng.set_param(c_rows, "value", Value::list(vec![map_of(vec![("x", Value::Int(1))])])).unwrap();
    eng.connect(c_tbl, "out", def_tbl, "value", true).unwrap();
    eng.connect(def_tbl, "result", df_sink, "df", true).unwrap();
    eng.connect(c_rows, "out", def_rows, "value", true).unwrap();
    eng.connect(def_rows, "result", tv, "table", true).unwrap();
    let got_df = eng.request(df_sink, "out").unwrap();
    let Value::Opaque(out_df) = got_df else { panic!("expected table") };
    assert_eq!(out_df.as_table().unwrap().rows(), 2);
    eng.evaluate(tv).unwrap();
    assert_eq!(eng.node(tv).unwrap().state(), NodeState::Normal, "{:?}", eng.node(tv).unwrap().last_error());

    // Failing Generic -> Bool wire blames the receiving node, not the source.
    let c_list = eng.add_node(
        &catalog.for_class("Constant").unwrap().spec,
        (catalog.for_class("Constant").unwrap().make)(),
    );
    let if_bad = eng.add_node(&if_e.spec, (if_e.make)());
    eng.set_param(c_list, "value", Value::list(vec![Value::Int(1)])).unwrap();
    eng.connect(c_list, "out", if_bad, "condition", true).unwrap();
    let _ = eng.request(if_bad, "result").unwrap();
    assert_eq!(eng.node(c_list).unwrap().state(), NodeState::Normal);
    let err = eng.node(if_bad).unwrap().last_error().expect("if_bad should fail");
    assert!(!err.upstream, "must be normal node error");
    assert!(err.message.contains("Condition needs true or false, got a list."), "{}", err.message);
    assert!(err.message.contains("Is Empty"), "{}", err.message);
}

#[test]
fn path_folder_list_and_permissions_survive_if_else() {
    let catalog = weave_lint::bundled_catalog();
    let mut eng = Engine::new();
    weave_stdlib::register_types(&mut eng.types);

    // FilePath -> IfElse -> TextFileReader.path and CsvReader.path.
    let fp = catalog.for_class("FilePath").unwrap();
    let if_e = catalog.for_class("IfElse").unwrap();
    let txt_r = catalog.for_class("TextFileReader").unwrap();
    let csv_r = catalog.for_class("CsvReader").unwrap();
    let cond = catalog.for_class("BooleanInput").unwrap();

    let dir = std::env::temp_dir().join(format!("weave-g2-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let txt_path = dir.join("note.txt");
    let csv_path = dir.join("data.csv");
    std::fs::write(&txt_path, "hello through if").unwrap();
    std::fs::write(&csv_path, "a,b\n1,2\n").unwrap();

    let c = eng.add_node(&cond.spec, (cond.make)());
    let f1 = eng.add_node(&fp.spec, (fp.make)());
    let f2 = eng.add_node(&fp.spec, (fp.make)());
    let if_txt = eng.add_node(&if_e.spec, (if_e.make)());
    let if_csv = eng.add_node(&if_e.spec, (if_e.make)());
    let tr = eng.add_node(&txt_r.spec, (txt_r.make)());
    let cr = eng.add_node(&csv_r.spec, (csv_r.make)());
    eng.set_param(c, "internal_value", Value::str("true")).unwrap();
    eng.set_param(f1, "internal_path", Value::str(txt_path.to_string_lossy())).unwrap();
    eng.set_param(f2, "internal_path", Value::str(csv_path.to_string_lossy())).unwrap();
    eng.connect(c, "value", if_txt, "condition", true).unwrap();
    eng.connect(f1, "path", if_txt, "if_true", true).unwrap();
    eng.connect(if_txt, "result", tr, "filepath", true).unwrap();
    eng.connect(c, "value", if_csv, "condition", true).unwrap();
    eng.connect(f2, "path", if_csv, "if_true", true).unwrap();
    eng.connect(if_csv, "result", cr, "path", true).unwrap();

    let text = eng.request(tr, "text").unwrap();
    assert!(eng.node(tr).unwrap().last_error().is_none(), "{:?}", eng.node(tr).unwrap().last_error());
    assert_eq!(text, Value::str("hello through if"));
    let table = eng.request(cr, "table").unwrap();
    assert!(eng.node(cr).unwrap().last_error().is_none(), "{:?}", eng.node(cr).unwrap().last_error());
    let Value::Opaque(df) = table else { panic!("expected table, got {table:?}") };
    assert_eq!(df.as_table().unwrap().rows(), 1);

    // FolderList (dirpath_list) -> IfElse -> FileTree.root_paths, and
    // FileTree.permissions (file_permissions) -> IfElse -> LimitPermissions.permissions.
    let fl = catalog.for_class("FolderList").unwrap();
    let ft = catalog.for_class("FileTree").unwrap();
    let lp = catalog.for_class("LimitPermissions").unwrap();
    let fl_n = eng.add_node(&fl.spec, (fl.make)());
    let if_dirs = eng.add_node(&if_e.spec, (if_e.make)());
    let ft_n = eng.add_node(&ft.spec, (ft.make)());
    let if_perm = eng.add_node(&if_e.spec, (if_e.make)());
    let lp_n = eng.add_node(&lp.spec, (lp.make)());
    eng.set_param(fl_n, "folder_paths", Value::list(vec![Value::str(dir.to_string_lossy())])).unwrap();
    eng.connect(c, "value", if_dirs, "condition", true).unwrap();
    eng.connect(fl_n, "folders", if_dirs, "if_true", true).unwrap();
    eng.connect(if_dirs, "result", ft_n, "root_paths", true).unwrap();
    eng.connect(c, "value", if_perm, "condition", true).unwrap();
    eng.connect(ft_n, "permissions", if_perm, "if_true", true).unwrap();
    eng.connect(if_perm, "result", lp_n, "permissions", true).unwrap();

    let got_perm = eng.request(lp_n, "permissions").unwrap();
    assert!(eng.node(ft_n).unwrap().last_error().is_none(), "{:?}", eng.node(ft_n).unwrap().last_error());
    assert!(eng.node(lp_n).unwrap().last_error().is_none(), "{:?}", eng.node(lp_n).unwrap().last_error());
    assert!(matches!(got_perm, Value::Map(_)), "{got_perm:?}");

    let _ = std::fs::remove_dir_all(&dir);
}
