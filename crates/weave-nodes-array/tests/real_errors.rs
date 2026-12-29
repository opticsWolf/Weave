// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Tests that failing inputs return real node errors (never made-up values or
//! error status texts), that a failing array node leaves downstream nodes
//! without a value, that waiting and cancelled runs produce no made-up values,
//! that error messages use plain-English type names, and that Variance,
//! Product, and Trace match NumPy 2.5.3 reference values.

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
        ("ArrayReduce", vec![("A", a2.clone()), ("op", Value::str("trace"))]),
        ("LinearAlgebra", vec![("A", a23.clone()), ("B", a2.clone()), ("op", Value::str("dot"))]),
        ("BasicStatistics", vec![("A", empty.clone()), ("op", Value::str("max"))]),
        ("AxisStatistics", vec![("A", empty.clone()), ("op", Value::str("max"))]),
        (
            "Histogram",
            vec![("A", a3.clone()), ("bin_mode", Value::str("auto_rule")), ("bin_rule", Value::str("nope"))],
        ),
        ("UniqueValues", vec![("A", bad_str.clone())]),
        ("ZScoreFilter", vec![("A", bad_str.clone())]),
        ("IqrFilter", vec![("A", bad_str.clone())]),
        ("CleanNaN", vec![("A", bad_str.clone())]),
        ("MovingAverage", vec![("A", scalar.clone()), ("axis", Value::Int(0))]),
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
        down_ref.displays().get("status").is_none_or(|v| v == &Value::str("--")),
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

#[test]
fn trace_matches_numpy() {
    // Reference values verified against NumPy 2.5.3.
    let a2 = f64_2d(2, 3, &[1.0, -2.5, 3.0, 4.0, -6.5, 6.0]);
    let out2 = run_ok("ArrayReduce", &[("A", a2), ("op", Value::str("trace"))]);
    assert_close_vec(&out2["result"], &[1, 1], &[-5.5], "trace 2-D");

    let vals3: Vec<f64> = (0..24).map(|i| i as f64).collect();
    let a3 = Value::from(Array::from_vec(vals3, vec![2, 3, 4]).unwrap());
    let out3 = run_ok("ArrayReduce", &[("A", a3), ("op", Value::str("trace"))]);
    assert_close_vec(&out3["result"], &[1, 1, 4], &[16.0, 18.0, 20.0, 22.0], "trace 3-D");

    let ab = Value::from(Array::from_vec(vec![true, false, true, false, true, false], vec![2, 3]).unwrap());
    let outb = run_ok("ArrayReduce", &[("A", ab), ("op", Value::str("trace"))]);
    let Value::Array(arrb) = &outb["result"] else { panic!("trace bool: expected array") };
    assert_eq!(arrb.dtype(), DType::I64, "trace bool should widen to int64 like numpy.trace");
    assert_eq!(arrb.shape(), &[1, 1]);
    assert_eq!(Nd::from_array(arrb).to_f64(), vec![2.0]);

    let empty2d = Value::from(Array::from_vec(Vec::<f64>::new(), vec![0, 3]).unwrap());
    let oute = run_ok("ArrayReduce", &[("A", empty2d), ("op", Value::str("trace"))]);
    let Value::Array(arre) = &oute["result"] else { panic!("trace empty 2-D: expected array") };
    assert_eq!(arre.dtype(), DType::F64);
    assert_close_vec(&oute["result"], &[1, 1], &[0.0], "trace empty 2-D");

    let msg1 = run_expect_err("ArrayReduce", &[("A", f64_1d(&[1.0, 2.0])), ("op", Value::str("trace"))]);
    assert!(msg1.contains("1-D") && msg1.contains("2-D"), "unexpected 1-D trace error: {msg1}");

    let msg0 =
        run_expect_err("ArrayReduce", &[("A", Nd::scalar(5.0).to_value()), ("op", Value::str("trace"))]);
    assert!(msg0.contains("0-D") && msg0.contains("2-D"), "unexpected 0-D trace error: {msg0}");
}

#[test]
fn waiting_chain_gives_no_value_until_connected() {
    use weave_core::node::{Kernel, KernelError, NodeSpec};

    struct ConstArray(Value);
    impl Kernel for ConstArray {
        fn compute(&mut self, _inputs: &ValueMap, _ctx: &mut Context) -> Result<KernelOutput, KernelError> {
            Ok(KernelOutput::Map([("value".to_string(), self.0.clone())].into_iter().collect()))
        }
    }

    let catalog = weave_nodes_array::catalog();
    let fn_entry = catalog.get("ArrayFunction").unwrap();
    let op_entry = catalog.get("ArrayOperations").unwrap();
    let stat_entry = catalog.get("BasicStatistics").unwrap();

    let mut engine = Engine::new();
    let n1 = engine.add_node(&fn_entry.spec, (fn_entry.make)());
    let n2 = engine.add_node(&op_entry.spec, (op_entry.make)());
    let n3 = engine.add_node(&stat_entry.spec, (stat_entry.make)());
    engine.set_param(n1, "op", Value::str("abs")).unwrap();
    engine.set_param(n2, "op", Value::str("sort")).unwrap();
    engine.set_param(n3, "op", Value::str("max")).unwrap();
    engine.connect(n1, "result", n2, "A", false).unwrap();
    engine.connect(n2, "result", n3, "A", false).unwrap();

    engine.evaluate(n3).unwrap();
    for (label, id) in [("n1", n1), ("n2", n2), ("n3", n3)] {
        let nr = engine.node(id).unwrap();
        assert_ne!(nr.state(), NodeState::Error, "{label} must not error while waiting");
        assert!(nr.last_error().is_none(), "{label} must have no error while waiting");
        let cached = nr.cache_entry("result");
        assert!(
            cached.is_none_or(|e| !e.valid || matches!(e.value, Value::None)),
            "{label} must have no value while waiting, got {cached:?}"
        );
    }

    let src_spec = NodeSpec::new("ConstFloatArray").output("value", "array");
    let src = engine.add_node(&src_spec, Box::new(ConstArray(f64_1d(&[1.0, -4.0, 2.0]))));
    engine.connect(src, "value", n1, "A", false).unwrap();
    engine.evaluate(n3).unwrap();

    for (label, id) in [("n1", n1), ("n2", n2), ("n3", n3)] {
        let nr = engine.node(id).unwrap();
        assert_eq!(nr.state(), NodeState::Normal, "{label} should be normal after connecting");
        assert!(nr.last_error().is_none(), "{label} should have no error after connecting");
        let cached = nr.cache_entry("result").expect("result cache entry");
        assert!(cached.valid, "{label} should have a valid result");
        assert!(!matches!(cached.value, Value::None), "{label} should have a computed value");
    }
    assert_close_vec(
        &engine.node(n3).unwrap().cache_entry("result").unwrap().value,
        &[],
        &[4.0],
        "chain max",
    );
}

#[test]
fn waiting_empty_list_and_cancelled_runs() {
    // ListToArray: unconnected returns None; connected empty list stays an empty array.
    let list_waiting = run_ok("ListToArray", &[("dtype", Value::str("auto"))]);
    assert_eq!(list_waiting["array"], Value::None);

    let list_empty =
        run_ok("ListToArray", &[("list", Value::List(Arc::new(vec![]))), ("dtype", Value::str("auto"))]);
    let Value::Array(arr) = &list_empty["array"] else { panic!("expected empty array for []") };
    assert_eq!(arr.shape(), &[0]);
    assert_eq!(arr.dtype(), DType::F64);

    // Waiting / unusable-input nodes return None on every output.
    let a3 = f64_1d(&[1.0, 2.0, 3.0]);
    let hist = run_ok("Histogram", &[("A", f64_1d(&[f64::NAN, f64::NAN]))]);
    assert_eq!(hist["counts"], Value::None);
    assert_eq!(hist["bin_edges"], Value::None);

    let anova = run_ok("OneWayAnova", &[("A", a3.clone())]);
    assert_eq!(anova["statistic"], Value::None);
    assert_eq!(anova["p_value"], Value::None);

    let corr = run_ok("Correlation", &[("A", a3.clone()), ("op", Value::str("pearson"))]);
    assert_eq!(corr["statistic"], Value::None);
    assert_eq!(corr["p_value"], Value::None);

    let ttest = run_ok("TTest", &[("A", a3), ("op", Value::str("independent_two_sample"))]);
    assert_eq!(ttest["statistic"], Value::None);
    assert_eq!(ttest["p_value"], Value::None);

    let slice = run_ok("ArraySlice", &[]);
    assert_eq!(slice["result"], Value::None);

    // Cancelled runs return an empty output map (no fabricated arrays).
    let catalog = weave_nodes_array::catalog();
    for kind in [
        "ArrayMath",
        "BasicStatistics",
        "ListToArray",
        "ArraySlice",
        "Correlation",
        "TTest",
        "SignalGenerator1D",
    ] {
        let entry = catalog.get(kind).unwrap_or_else(|| panic!("{kind} missing"));
        let mut kernel = (entry.make)();
        let outs = entry.spec.outputs.iter().map(|p| p.name.clone()).collect();
        let mut ctx = Context::new(Arc::new(AtomicBool::new(true)), outs);
        let got = kernel.compute(&ValueMap::new(), &mut ctx).unwrap();
        match got {
            KernelOutput::Map(m) => assert!(m.is_empty(), "{kind} cancelled run returned {m:?}"),
            other => panic!("{kind} cancelled run returned {other:?}"),
        }
    }
}

#[test]
fn array_errors_use_plain_type_names() {
    let cases = [
        (Value::str("hello"), "text", &["str", "string"][..]),
        (Value::Int(7), "number", &["int", "i64"][..]),
        (Value::Bool(true), "true/false value", &["bool"][..]),
        (Value::Map(Arc::new(ValueMap::new())), "dictionary", &["dict", "map"][..]),
    ];
    for (val, expected, forbidden) in cases {
        let msg = run_expect_err("ListToArray", &[("list", val.clone()), ("dtype", Value::str("auto"))]);
        assert!(msg.contains(expected), "ListToArray for {val:?} expected '{expected}', got: {msg}");
        for bad in forbidden {
            assert!(
                !msg.to_lowercase().split(|c: char| !c.is_alphanumeric()).any(|w| w == *bad),
                "ListToArray leaked '{bad}': {msg}"
            );
        }
    }
    assert_eq!(Nd::from_value(&Value::str("x")).unwrap_err(), "The input is text, not an array.");
    assert_eq!(
        Nd::from_value(&Value::Map(Arc::new(ValueMap::new()))).unwrap_err(),
        "Cannot read dictionary as an array."
    );
    assert_eq!(
        Nd::from_value(&Value::Bytes(vec![1, 2].into())).unwrap_err(),
        "Cannot read bytes as an array."
    );
    assert_eq!(
        run_expect_err("ArrayRange1D", &[("start", Value::list(vec![Value::Int(1)]))]),
        "Start must be a number, got a list."
    );
    assert_eq!(
        run_expect_err("SignalGenerator1D", &[("sample_rate", Value::list(vec![Value::Int(1)]))]),
        "Sample Rate must be a number, got a list."
    );

    // Every error message label matches the control's visible declared label.
    let bad = Value::list(vec![Value::Int(1)]);
    let array_decl = weave_nodes_array::declaration("ArrayCreate");
    let array_shape = weave_nodes_array::structure("ArrayCreate", &serde_json::json!({"dims": 2}));
    let dim0_label =
        array_shape["controls"].as_array().unwrap().iter().find(|c| c["name"] == "dim_0").unwrap()["label"]
            .as_str()
            .unwrap();
    assert_eq!(
        run_expect_err("ArrayCreate", &[("dims", Value::Int(2)), ("dim_0", bad.clone())]),
        format!("{dim0_label} must be a 64-bit integer, got a list.")
    );
    assert!(array_decl.controls.iter().any(|c| c.name.as_deref() == Some("fill_value")));

    let mat = f64_2d(2, 3, &[1.0; 6]);
    let slice_shape = weave_nodes_array::structure("ArraySlice", &serde_json::json!({"shape": [2, 3]}));
    let label_of = |name: &str| {
        slice_shape["controls"].as_array().unwrap().iter().find(|c| c["name"] == name).unwrap()["label"]
            .as_str()
            .unwrap()
            .to_string()
    };
    assert_eq!(
        run_expect_err(
            "ArraySlice",
            &[("A", mat.clone()), ("mode_0", Value::str("index")), ("idx_0", bad.clone())]
        ),
        format!("{} must be a 64-bit integer, got a list.", label_of("idx_0"))
    );
    for (param, extra) in [("start_0", "slice"), ("stop_0", "slice"), ("step_0", "slice")] {
        assert_eq!(
            run_expect_err(
                "ArraySlice",
                &[("A", mat.clone()), ("mode_0", Value::str(extra)), (param, bad.clone())]
            ),
            format!("{} must be a 64-bit integer, got a list.", label_of(param))
        );
    }

    let sig_decl = weave_nodes_array::declaration("SignalGenerator1D");
    let sig_label = |name: &str| {
        sig_decl.controls.iter().find(|c| c.name.as_deref() == Some(name)).unwrap().label.as_deref().unwrap()
    };
    assert_eq!(
        run_expect_err("SignalGenerator1D", &[("sample_rate", bad.clone())]),
        format!("{} must be a number, got a list.", sig_label("sample_rate"))
    );
    assert_eq!(
        run_expect_err("SignalGenerator1D", &[("frequency", bad)]),
        format!("{} must be a number, got a list.", sig_label("frequency"))
    );
}
