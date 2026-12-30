// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! A range's step, and the size of what the array makers are asked for. An
//! allocation that fails ends the program, so each of these has to be an
//! error before anything is allocated.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use serde_json::Value as J;
use weave_core::node::{Context, KernelOutput};
use weave_core::value::{Value, ValueMap};
use weave_nodes_array::nd::Nd;

fn run(kind: &str, given: &[(&str, Value)]) -> Result<Nd, String> {
    let catalog = weave_nodes_array::catalog();
    let entry = catalog.get(kind).unwrap();
    let outs: Vec<String> = entry.spec.outputs.iter().map(|p| p.name.clone()).collect();
    let mut ctx = Context::new(Arc::new(AtomicBool::new(false)), outs.clone());
    let given: ValueMap = given.iter().map(|(k, v)| (k.to_string(), v.clone())).collect();
    match (entry.make)().compute(&given, &mut ctx) {
        Ok(KernelOutput::Map(m)) => Ok(Nd::from_value(m.get(outs[0].as_str()).unwrap()).unwrap()),
        Ok(other) => panic!("{kind}: {other:?}"),
        Err(e) => Err(e.message),
    }
}

fn f(v: f64) -> Value {
    Value::Float(v)
}

fn s(v: &str) -> Value {
    Value::str(v)
}

#[test]
fn a_step_of_zero_is_an_error_in_every_range() {
    for (kind, step) in [("ArrayRange1D", "step"), ("ArrayRange2D", "step_1"), ("ArrayRangeND", "Step 0")] {
        for zero in [0.0, -0.0] {
            let e = run(kind, &[(step, f(zero))]).unwrap_err();
            assert!(e.contains("Step cannot be zero."), "{kind}: {e}");
        }
    }
    // Evenly spaced values have no step.
    assert_eq!(run("ArrayRange1D", &[("mode", s("linspace")), ("step", f(0.0))]).unwrap().size(), 50);

    let a = Value::list((0..4).map(Value::Int).collect());
    let a = run("ListToArray", &[("list", a)]).unwrap().to_value();
    let slice =
        |step: Value| run("ArraySlice", &[("A", a.clone()), ("mode_0", s("slice")), ("step_0", step)]);
    assert_eq!(slice(Value::Int(0)).unwrap_err(), "Dim 0 Step cannot be zero.");
    assert_eq!(slice(Value::None).unwrap().size(), 4);
    assert_eq!(slice(Value::Int(i64::MAX)).unwrap().size(), 1);
}

#[test]
fn a_step_the_dtype_rounds_to_nothing_is_an_error() {
    let ints = |step| run("ArrayRange1D", &[("step", f(step)), ("dtype", s("int64"))]);
    assert!(ints(0.5).unwrap_err().contains("too small for int64"));
    assert_eq!(ints(2.0).unwrap().to_f64(), [0.0, 2.0, 4.0, 6.0, 8.0]);
    let far = [("start", f(1e9)), ("stop", f(1e9 + 100.0)), ("dtype", s("float32"))];
    assert!(run("ArrayRange1D", &far).unwrap_err().contains("too small for float32"));
}

#[test]
fn a_negative_step_counts_down() {
    let given = |names: [&'static str; 3]| [(names[0], f(3.0)), (names[1], f(0.0)), (names[2], f(-1.0))];
    assert_eq!(run("ArrayRange1D", &given(["start", "stop", "step"])).unwrap().to_f64(), [3.0, 2.0, 1.0]);
    let nd = given(["Start 0", "Stop 0", "Step 0"]);
    assert_eq!(run("ArrayRangeND", &nd).unwrap().shape, [3]);
    let values: Vec<_> = nd.into_iter().chain([("result_mode", s("outer"))]).collect();
    assert_eq!(run("ArrayRangeND", &values).unwrap().to_f64(), [3.0, 2.0, 1.0]);
}

#[test]
fn a_request_for_too_many_elements_is_an_error() {
    let big = Value::Int(20_000);
    let grid = |mode: &str| {
        run(
            "ArrayRangeND",
            &[
                ("dims", Value::Int(2)),
                ("gen_mode", s("linspace")),
                ("result_mode", s(mode)),
                ("Num 0", big.clone()),
                ("Num 1", big.clone()),
            ],
        )
    };
    let too_big = [
        run("ArrayRange1D", &[("step", f(1e-9))]),
        run("ArrayRange1D", &[("stop", f(f64::INFINITY))]),
        run("ArrayRange1D", &[("mode", s("linspace")), ("num", Value::Int(i64::MAX))]),
        run("ArrayRange2D", &[("step_0", f(1e-4)), ("step_1", f(1e-4))]),
        run("ArrayRangeND", &[("Step 0", f(1e-9))]),
        grid("shape_fill"),
        grid("outer"),
        grid("meshgrid_stack"),
        run("ArrayCreate", &[("dims", Value::Int(2)), ("dim_0", big.clone()), ("dim_1", big.clone())]),
        run(
            "ArrayCreate",
            &[("dims", Value::Int(2)), ("dim_0", Value::Int(i64::MAX)), ("dim_1", big.clone())],
        ),
        run("SignalGenerator1D", &[("n_samples", Value::Int(i64::MAX))]),
        run("SignalGenerator2D", &[("n_signals", big.clone()), ("n_samples", big.clone())]),
    ];
    for (i, r) in too_big.into_iter().enumerate() {
        let e = r.map(|a| a.shape).unwrap_err();
        assert!(e.contains("more than 100,000,000 elements"), "request {i}: {e}");
    }
    assert_eq!(grid("column_stack").unwrap().shape, [20_000, 2], "only the result counts");
}

/// A spin box rounds its range to the decimals it shows, so a lowest value
/// that shows as 0 is 0.
#[test]
fn no_number_field_turns_its_lowest_value_into_zero() {
    fn check(v: &J, seen: &mut usize) {
        if let (Some(min), Some(decimals)) = (v["minimum"].as_f64(), v["decimals"].as_u64()) {
            *seen += 1;
            let shown = (min * 10f64.powi(decimals as i32)).round();
            assert!(min == 0.0 || shown != 0.0, "{}: {min} shows as 0", v["name"]);
        }
        match v {
            J::Array(a) => a.iter().for_each(|v| check(v, seen)),
            J::Object(o) => o.values().for_each(|v| check(v, seen)),
            _ => {}
        }
    }
    let mut seen = 0;
    for file in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/declarations")).unwrap() {
        let text = std::fs::read_to_string(file.unwrap().path()).unwrap();
        check(&serde_json::from_str(&text).unwrap(), &mut seen);
    }
    check(&weave_nodes_array::structure("ArrayRangeND", &serde_json::json!({"dims": 8})), &mut seen);
    assert!(seen > 30);
}
