// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Tests that failing inputs return real node errors (never made-up values or
//! error status texts), that a failing array node leaves downstream nodes
//! without a value, and that Variance and Product compute accurately when
//! `ignore_nan` is off (checked against NumPy 2.5.3 reference values).

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use weave_array::{Array, DType};
use weave_core::engine::Engine;
use weave_core::node::{Context, KernelOutput, NodeState};
use weave_core::value::{Value, ValueMap};
use weave_nodes_array::nd::Nd;

fn inputs(items: &[(&str, Value)]) -> ValueMap {
    items.iter().map(|(k, v)| (k.to_string(), v.clone())).collect()
}

fn f64_1d(vals: &[f64]) -> Value {
    Value::from(Array::from_vec(vals.to_vec(), vec![vals.len()]).unwrap())
}

fn f64_2d(rows: usize, cols: usize, vals: &[f64]) -> Value {
    Value::from(Array::from_vec(vals.to_vec(), vec![rows, cols]).unwrap())
}

fn bool_1d(vals: &[bool]) -> Value {
    Value::from(Array::from_vec(vals.to_vec(), vec![vals.len()]).unwrap())
}

fn complex_1d(vals: &[(f64, f64)]) -> Value {
    use weave_array::array::Complex64;
    let v: Vec<Complex64> = vals.iter().map(|&(re, im)| Complex64 { re, im }).collect();
    Value::from(Array::from_vec(v, vec![vals.len()]).unwrap())
}

fn run_expect_err(kind: &str, given: &[(&str, Value)]) -> String {
    let catalog = weave_nodes_array::catalog();
    let entry = catalog.get(kind).unwrap_or_else(|| panic!("{kind} missing"));
    let mut kernel = (entry.make)();
    let outs = entry.spec.outputs.iter().map(|p| p.name.clone()).collect();
    let mut ctx = Context::new(Arc::new(AtomicBool::new(false)), outs);
    let err = match kernel.compute(&inputs(given), &mut ctx) {
        Err(e) => e,
        Ok(other) => panic!("{kind} expected Err, got Ok({other:?})"),
    };
    assert!(
        ctx.displays().iter().all(|(k, _)| k != "status"),
        "{kind} should not write an error to status display: {:?}",
        ctx.displays()
    );
    assert!(!err.message.trim().is_empty(), "{kind} returned an empty error message");
    err.message
}

fn run_ok(kind: &str, given: &[(&str, Value)]) -> ValueMap {
    let catalog = weave_nodes_array::catalog();
    let entry = catalog.get(kind).unwrap_or_else(|| panic!("{kind} missing"));
    let mut kernel = (entry.make)();
    let outs = entry.spec.outputs.iter().map(|p| p.name.clone()).collect();
    let mut ctx = Context::new(Arc::new(AtomicBool::new(false)), outs);
    match kernel.compute(&inputs(given), &mut ctx).unwrap_or_else(|e| panic!("{kind} failed: {e}")) {
        KernelOutput::Map(m) => m,
        other => panic!("{kind} returned {other:?}"),
    }
}

#[test]
fn every_array_node_returns_real_error_on_failing_input() {
    let bad_str = Value::str("not an array");
    let a23 = f64_2d(2, 3, &[1.0, 2.0, 3.0, 4.0, 5.0, 6.0]);
    let a2 = f64_1d(&[1.0, 2.0]);
    let a3 = f64_1d(&[1.0, 2.0, 3.0]);
    let scalar = Nd::scalar(1.0).to_value();
    let empty = Nd::empty(DType::F64).to_value();
    let b3 = bool_1d(&[true, false, true]);
    let c2 = complex_1d(&[(1.0, 2.0), (3.0, 4.0)]);

    let cases: Vec<(&str, Vec<(&str, Value)>)> = vec![
        ("ArrayMath", vec![("A", b3.clone()), ("B", b3.clone()), ("op", Value::str("subtract"))]),
        ("ArrayFunction", vec![("A", c2.clone()), ("op", Value::str("cube_root"))]),
        ("ArrayLogic", vec![("A", a2.clone()), ("B", a2.clone()), ("op", Value::str("bitwise_and"))]),
        ("ArrayOperations", vec![("A", scalar.clone()), ("op", Value::str("sort"))]),
        ("ArrayReduce", vec![("A", a23.clone()), ("op", Value::str("trace"))]),
        ("LinearAlgebra", vec![("A", a23.clone()), ("B", a2.clone()), ("op", Value::str("dot"))]),
        ("BasicStatistics", vec![("A", empty.clone()), ("op", Value::str("max"))]),
        ("AxisStatistics", vec![("A", a2.clone()), ("axis", Value::Int(5)), ("op", Value::str("mean"))]),
        (
            "Histogram",
            vec![("A", a3.clone()), ("bin_mode", Value::str("auto_rule")), ("bin_rule", Value::str("nope"))],
        ),
        ("UniqueValues", vec![("A", bad_str.clone())]),
        ("ZScoreFilter", vec![("A", bad_str.clone())]),
        ("IqrFilter", vec![("A", bad_str.clone())]),
        ("CleanNaN", vec![("A", bad_str.clone())]),
        ("MovingAverage", vec![("A", a2.clone()), ("window", Value::Int(5)), ("axis", Value::Int(0))]),
        ("RollingWindow", vec![("A", a2.clone()), ("op", Value::str("nope"))]),
        ("ArrayCreate", vec![("dtype", Value::str("no_such_dtype"))]),
        ("MathConstant", vec![("constant", Value::str("nope"))]),
        ("ScientificConstant", vec![("constant", Value::str("nope"))]),
        ("ArrayRange1D", vec![("dtype", Value::str("no_such_dtype"))]),
        ("ArrayRange2D", vec![("dtype", Value::str("no_such_dtype"))]),
        ("ArrayRangeND", vec![("dtype", Value::str("no_such_dtype"))]),
        ("ListToArray", vec![("list", Value::str("text")), ("dtype", Value::str("auto"))]),
        ("ComplexArray", vec![("real", f64_2d(2, 4, &[0.0; 8])), ("imag", f64_2d(2, 3, &[0.0; 6]))]),
        ("SignalGenerator1D", vec![("signal_type", Value::str("nope"))]),
        ("SignalGenerator2D", vec![("signal_type", Value::str("nope"))]),
        ("ArraySlice", vec![("A", a23.clone()), ("mode_0", Value::str("index")), ("idx_0", Value::Int(5))]),
        ("ArrayTable", vec![("A", bad_str.clone())]),
        ("Correlation", vec![("A", a3.clone()), ("B", a2.clone()), ("op", Value::str("pearson"))]),
        ("CovarianceMatrix", vec![("A", f64_2d(2, 2, &[1.0; 4])), ("B", f64_2d(2, 3, &[1.0; 6]))]),
        ("CrossCorrelation", vec![("A", a3.clone()), ("B", a2.clone()), ("mode", Value::str("bogus"))]),
        ("TTest", vec![("A", a3.clone()), ("B", a2.clone()), ("op", Value::str("paired_two_sample"))]),
        ("NormalityTest", vec![("A", a2.clone()), ("op", Value::str("shapiro_wilk"))]),
        ("OneWayAnova", vec![("A", bad_str.clone()), ("B", a3.clone())]),
    ];

    for (kind, given) in cases {
        let msg = run_expect_err(kind, &given);
        assert!(
            !msg.contains("numpy") && !msg.contains("ufunc") && !msg.contains("gufunc"),
            "{kind} leaked internal wording: {msg:?}"
        );
    }
}

#[test]
fn failing_array_node_leaves_downstream_node_without_value() {
    use weave_core::node::{Kernel, KernelError, NodeSpec};

    struct ConstArray(Value);
    impl Kernel for ConstArray {
        fn compute(&mut self, _inputs: &ValueMap, _ctx: &mut Context) -> Result<KernelOutput, KernelError> {
            Ok(KernelOutput::Map([("value".to_string(), self.0.clone())].into_iter().collect()))
        }
    }

    let catalog = weave_nodes_array::catalog();
    let math_entry = catalog.get("ArrayMath").unwrap();
    let stats_entry = catalog.get("BasicStatistics").unwrap();

    let src_spec = NodeSpec::new("ConstBoolArray").output("value", "array");

    let mut engine = Engine::new();
    let src = engine.add_node(&src_spec, Box::new(ConstArray(bool_1d(&[true, false]))));
    let upstream = engine.add_node(&math_entry.spec, (math_entry.make)());
    let downstream = engine.add_node(&stats_entry.spec, (stats_entry.make)());
    engine.connect(src, "value", upstream, "A", false).unwrap();
    engine.connect(src, "value", upstream, "B", false).unwrap();
    engine.connect(upstream, "result", downstream, "A", false).unwrap();
    engine.set_param(upstream, "op", Value::str("subtract")).unwrap();

    engine.evaluate(upstream).unwrap();
    let up_ref = engine.node(upstream).unwrap();
    assert_eq!(up_ref.state(), NodeState::Error);
    assert!(up_ref.last_error().is_some());
    assert!(
        up_ref.cache_entry("result").is_none_or(|e| !e.valid),
        "failed node must not expose a valid result"
    );

    let down_ref = engine.node(downstream).unwrap();
    assert!(down_ref.cache_entry("result").is_none_or(|e| !e.valid), "downstream node must have no value");
    assert!(
        down_ref.displays().get("status").is_none(),
        "downstream node must not have computed a result status: {:?}",
        down_ref.displays()
    );
}

fn assert_close_vec(got: &Value, want_shape: &[usize], want: &[f64], label: &str) {
    let Value::Array(arr) = got else { panic!("{label}: expected array, got {got:?}") };
    assert_eq!(arr.shape(), want_shape, "{label}: shape mismatch");
    let nd = Nd::from_array(arr);
    let g = nd.to_f64();
    assert_eq!(g.len(), want.len(), "{label}: length mismatch");
    for (i, (a, b)) in g.iter().zip(want).enumerate() {
        if b.is_nan() {
            assert!(a.is_nan(), "{label}[{i}]: expected NaN, got {a}");
        } else {
            let tol = 1e-12 * b.abs().max(1.0);
            assert!((a - b).abs() <= tol, "{label}[{i}]: expected {b}, got {a}");
        }
    }
}

#[test]
fn variance_and_product_match_numpy_with_and_without_nan() {
    // Reference values verified against NumPy 2.5.3.
    let a1 = f64_1d(&[1.0, 2.0, 3.0, 4.0]);
    let a1n = f64_1d(&[1.0, f64::NAN, 3.0, 4.0]);
    let a2 = f64_2d(2, 3, &[1.0, 2.0, 3.0, 4.0, 5.0, 6.0]);
    let a2n = f64_2d(2, 3, &[1.0, f64::NAN, 3.0, 4.0, 5.0, 6.0]);

    type StatCase<'a> = (&'a str, &'a Value, &'a str, i64, bool, Vec<usize>, Vec<f64>);
    let cases: Vec<StatCase<'_>> = vec![
        ("BasicStatistics", &a1, "variance", -1, false, vec![], vec![1.25]),
        ("BasicStatistics", &a1, "variance", -1, true, vec![], vec![1.25]),
        ("BasicStatistics", &a1, "prod", -1, false, vec![], vec![24.0]),
        ("BasicStatistics", &a1, "prod", -1, true, vec![], vec![24.0]),
        ("BasicStatistics", &a1n, "variance", -1, false, vec![], vec![f64::NAN]),
        ("BasicStatistics", &a1n, "variance", -1, true, vec![], vec![1.5555555555555554]),
        ("BasicStatistics", &a1n, "prod", -1, false, vec![], vec![f64::NAN]),
        ("BasicStatistics", &a1n, "prod", -1, true, vec![], vec![12.0]),
        ("AxisStatistics", &a2, "variance", -1, false, vec![], vec![2.9166666666666665]),
        ("AxisStatistics", &a2, "prod", -1, false, vec![], vec![720.0]),
        ("AxisStatistics", &a2, "variance", 0, false, vec![3], vec![2.25, 2.25, 2.25]),
        ("AxisStatistics", &a2, "prod", 0, false, vec![3], vec![4.0, 10.0, 18.0]),
        ("AxisStatistics", &a2, "variance", 1, false, vec![2], vec![0.6666666666666666, 0.6666666666666666]),
        ("AxisStatistics", &a2, "prod", 1, false, vec![2], vec![6.0, 120.0]),
        ("AxisStatistics", &a2n, "variance", -1, false, vec![], vec![f64::NAN]),
        ("AxisStatistics", &a2n, "variance", -1, true, vec![], vec![2.96]),
        ("AxisStatistics", &a2n, "prod", -1, false, vec![], vec![f64::NAN]),
        ("AxisStatistics", &a2n, "prod", -1, true, vec![], vec![360.0]),
        ("AxisStatistics", &a2n, "variance", 0, false, vec![3], vec![2.25, f64::NAN, 2.25]),
        ("AxisStatistics", &a2n, "variance", 0, true, vec![3], vec![2.25, 0.0, 2.25]),
        ("AxisStatistics", &a2n, "prod", 0, false, vec![3], vec![4.0, f64::NAN, 18.0]),
        ("AxisStatistics", &a2n, "prod", 0, true, vec![3], vec![4.0, 5.0, 18.0]),
        ("AxisStatistics", &a2n, "variance", 1, false, vec![2], vec![f64::NAN, 0.6666666666666666]),
        ("AxisStatistics", &a2n, "variance", 1, true, vec![2], vec![1.0, 0.6666666666666666]),
        ("AxisStatistics", &a2n, "prod", 1, false, vec![2], vec![f64::NAN, 120.0]),
        ("AxisStatistics", &a2n, "prod", 1, true, vec![2], vec![3.0, 120.0]),
    ];

    for (kind, data, op, axis, ign, shape, want) in cases {
        let mut given = vec![("A", data.clone()), ("op", Value::str(op)), ("ignore_nan", Value::Bool(ign))];
        if kind == "AxisStatistics" {
            given.push(("axis", Value::Int(axis)));
            given.push(("keepdims", Value::str("false")));
        }
        let out = run_ok(kind, &given);
        let label = format!("{kind} op={op} axis={axis} ignore_nan={ign} shape={shape:?}");
        assert_close_vec(&out["result"], &shape, &want, &label);
    }
}
