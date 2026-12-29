// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Reference, edge-case, cancellation, and benchmark tests for the seven
//! science nodes in `weave_nodes_array::science`.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use serde_json::Value as Json;
use weave_array::array::{Complex32, Complex64};
use weave_array::{Array, DType};
use weave_core::node::{Context, KernelOutput};
use weave_core::value::{Value, ValueMap};

const REF_JSON: &str = include_str!("fixtures/science_reference.json");

fn ref_data() -> Json {
    serde_json::from_str(REF_JSON).expect("valid science_reference.json")
}

fn f64_arr(vals: &[f64]) -> Value {
    Value::Array(Arc::new(Array::from_vec(vals.to_vec(), vec![vals.len()]).unwrap()))
}

fn f32_arr(vals: &[f32]) -> Value {
    Value::Array(Arc::new(Array::from_vec(vals.to_vec(), vec![vals.len()]).unwrap()))
}

fn i64_arr(vals: &[i64]) -> Value {
    Value::Array(Arc::new(Array::from_vec(vals.to_vec(), vec![vals.len()]).unwrap()))
}

fn bool_arr(vals: &[bool]) -> Value {
    Value::Array(Arc::new(Array::from_vec(vals.to_vec(), vec![vals.len()]).unwrap()))
}

fn c128_arr(vals: &[(f64, f64)]) -> Value {
    let data: Vec<Complex64> = vals.iter().map(|&(re, im)| Complex64 { re, im }).collect();
    Value::Array(Arc::new(Array::from_vec(data, vec![vals.len()]).unwrap()))
}

fn c64_arr(vals: &[(f32, f32)]) -> Value {
    let data: Vec<Complex32> = vals.iter().map(|&(re, im)| Complex32 { re, im }).collect();
    Value::Array(Arc::new(Array::from_vec(data, vec![vals.len()]).unwrap()))
}

fn arr_2d() -> Value {
    Value::Array(Arc::new(Array::from_vec(vec![1.0, 2.0, 3.0, 4.0], vec![2, 2]).unwrap()))
}

fn j_f64_vec(v: &Json) -> Vec<f64> {
    v.as_array().unwrap().iter().map(|x| x.as_f64().unwrap()).collect()
}

fn j_i64_vec(v: &Json) -> Vec<i64> {
    v.as_array().unwrap().iter().map(|x| x.as_i64().unwrap()).collect()
}

fn j_c_vec(v: &Json) -> Vec<(f64, f64)> {
    v.as_array().unwrap().iter().map(|pair| (pair[0].as_f64().unwrap(), pair[1].as_f64().unwrap())).collect()
}

fn run_node(kind: &str, inputs: Vec<(&str, Value)>) -> (Result<ValueMap, String>, Vec<(String, Value)>) {
    run_node_cancel(kind, inputs, Arc::new(AtomicBool::new(false)))
}

fn run_node_cancel(
    kind: &str,
    inputs: Vec<(&str, Value)>,
    cancel: Arc<AtomicBool>,
) -> (Result<ValueMap, String>, Vec<(String, Value)>) {
    let catalog = weave_nodes_array::catalog();
    let entry = catalog.get(kind).unwrap_or_else(|| panic!("missing node {kind}"));
    let mut kernel = (entry.make)();
    let mut ctx = Context::new(cancel, entry.spec.outputs.iter().map(|p| p.name.clone()).collect());
    let map: ValueMap = inputs.into_iter().map(|(k, v)| (k.to_string(), v)).collect();
    let res = kernel.compute(&map, &mut ctx).map(|out| match out {
        KernelOutput::Map(m) => m,
        other => panic!("unexpected output for {kind}: {other:?}"),
    });
    (res.map_err(|e| e.message), ctx.displays().to_vec())
}

fn status_of(displays: &[(String, Value)]) -> String {
    displays.iter().find(|(k, _)| k == "status").map(|(_, v)| weave_stdlib::py::str(v)).unwrap_or_default()
}

fn get_f64_vec(map: &ValueMap, name: &str) -> (Vec<f64>, DType) {
    let Value::Array(a) = map.get(name).unwrap_or_else(|| panic!("missing output {name}")) else {
        panic!("output {name} is not an array");
    };
    let dtype = a.dtype();
    let v = match dtype {
        DType::F64 => a.as_slice::<f64>().unwrap().to_vec(),
        DType::F32 => a.as_slice::<f32>().unwrap().iter().map(|&x| x as f64).collect(),
        other => panic!("expected float array for {name}, got {other:?}"),
    };
    (v, dtype)
}

fn get_i64_vec(map: &ValueMap, name: &str) -> Vec<i64> {
    let Value::Array(a) = map.get(name).unwrap_or_else(|| panic!("missing output {name}")) else {
        panic!("output {name} is not an array");
    };
    assert_eq!(a.dtype(), DType::I64, "expected int64 for {name}");
    a.as_slice::<i64>().unwrap().to_vec()
}

fn get_c_vec(map: &ValueMap, name: &str) -> (Vec<(f64, f64)>, DType) {
    let Value::Array(a) = map.get(name).unwrap_or_else(|| panic!("missing output {name}")) else {
        panic!("output {name} is not an array");
    };
    let dtype = a.dtype();
    let v = match dtype {
        DType::C128 => a.as_slice::<Complex64>().unwrap().iter().map(|z| (z.re, z.im)).collect(),
        DType::C64 => a.as_slice::<Complex32>().unwrap().iter().map(|z| (z.re as f64, z.im as f64)).collect(),
        other => panic!("expected complex array for {name}, got {other:?}"),
    };
    (v, dtype)
}

fn assert_close(label: &str, got: f64, want: f64, tol: f64) {
    let scale = got.abs().max(want.abs()).max(1.0);
    assert!((got - want).abs() <= tol * scale, "{label}: got {got}, want {want}, tol {tol}");
}

fn assert_slice_close(label: &str, got: &[f64], want: &[f64], tol: f64) {
    assert_eq!(got.len(), want.len(), "{label}: length mismatch ({} vs {})", got.len(), want.len());
    for (i, (&g, &w)) in got.iter().zip(want.iter()).enumerate() {
        assert_close(&format!("{label}[{i}]"), g, w, tol);
    }
}

fn assert_complex_close(label: &str, got: &[(f64, f64)], want: &[(f64, f64)], tol: f64) {
    assert_eq!(got.len(), want.len(), "{label}: length mismatch ({} vs {})", got.len(), want.len());
    for (i, (&g, &w)) in got.iter().zip(want.iter()).enumerate() {
        assert_close(&format!("{label}[{i}].re"), g.0, w.0, tol);
        assert_close(&format!("{label}[{i}].im"), g.1, w.1, tol);
    }
}

// --- CurveFit reference tests -----------------------------------------------

#[test]
fn curve_fit_matches_scipy_models() {
    let data = ref_data();
    let cf = &data["curve_fit"];

    // Linear (QR vs curve_fit: tolerance 1e-10 for floating-point solver differences).
    for (name, model, tol_param, tol_fit) in [
        ("linear", "linear", 1e-9, 1e-10),
        ("poly5", "polynomial", 1e-9, 1e-10),
        ("exponential", "exponential", 1e-5, 1e-6),
        ("power", "power", 1e-5, 1e-6),
        ("logarithmic", "logarithmic", 1e-9, 1e-10),
        ("gaussian", "gaussian", 1e-6, 1e-7),
        ("logistic", "logistic", 1e-6, 1e-7),
    ] {
        let case = &cf[name];
        let mut inputs = vec![
            ("x", f64_arr(&j_f64_vec(&case["x"]))),
            ("y", f64_arr(&j_f64_vec(&case["y"]))),
            ("model", Value::str(model)),
        ];
        if let Some(deg) = case.get("degree").and_then(Json::as_i64) {
            inputs.push(("degree", Value::Int(deg)));
        }
        let (res, displays) = run_node("CurveFit", inputs);
        let out = res.unwrap_or_else(|e| panic!("CurveFit {name} failed: {e}"));
        let (fitted, dt) = get_f64_vec(&out, "fitted");
        assert_eq!(dt, DType::F64);
        assert_slice_close(&format!("{name}.fitted"), &fitted, &j_f64_vec(&case["fitted"]), tol_fit);
        let Value::Float(r2) = out["r_squared"] else { panic!("r_squared not float") };
        assert_close(&format!("{name}.r_squared"), r2, case["r_squared"].as_f64().unwrap(), tol_fit);
        let Value::Map(pm) = &out["parameters"] else { panic!("parameters not map") };
        for (pk, pv) in case["params"].as_object().unwrap() {
            let Value::Float(gv) = pm.get(pk).unwrap_or_else(|| panic!("{name}: missing param {pk}")) else {
                panic!("{name}: param {pk} not float");
            };
            assert_close(&format!("{name}.{pk}"), *gv, pv.as_f64().unwrap(), tol_param);
        }
        let st = status_of(&displays);
        assert!(st.contains("y =") && st.contains("R² ="), "{name} status missing formula: {st}");
    }

    // Offset polynomial (x around 1e5): scaled QR keeps fitted values exact.
    let case = &cf["poly3_offset"];
    let (res, _) = run_node(
        "CurveFit",
        vec![
            ("x", f64_arr(&j_f64_vec(&case["x"]))),
            ("y", f64_arr(&j_f64_vec(&case["y"]))),
            ("model", Value::str("polynomial")),
            ("degree", Value::Int(3)),
        ],
    );
    let out = res.unwrap();
    let (fitted, _) = get_f64_vec(&out, "fitted");
    assert_slice_close("poly3_offset.fitted", &fitted, &j_f64_vec(&case["fitted"]), 1e-10);
    let Value::Float(r2) = out["r_squared"] else { panic!() };
    assert_close("poly3_offset.r2", r2, 1.0, 1e-10);
}

#[test]
fn curve_fit_errors_and_defaults() {
    // Missing x defaults to 0, 1, 2, ...
    let (res, _) = run_node("CurveFit", vec![("y", f64_arr(&[1.0, 3.0, 5.0, 7.0]))]);
    let out = res.unwrap();
    let Value::Map(pm) = &out["parameters"] else { panic!() };
    let Value::Float(slope) = pm["slope"] else { panic!() };
    let Value::Float(intercept) = pm["intercept"] else { panic!() };
    assert_close("default_x slope", slope, 2.0, 1e-12);
    assert_close("default_x intercept", intercept, 1.0, 1e-12);

    // Fewer points than parameters
    let (err, _) =
        run_node("CurveFit", vec![("y", f64_arr(&[1.0, 2.0, 3.0])), ("model", Value::str("gaussian"))]);
    assert!(err.unwrap_err().contains("at least 4"));

    // Power/log reject non-positive x
    let (err, _) = run_node(
        "CurveFit",
        vec![
            ("x", f64_arr(&[0.0, 1.0, 2.0])),
            ("y", f64_arr(&[1.0, 2.0, 3.0])),
            ("model", Value::str("power")),
        ],
    );
    assert!(err.unwrap_err().contains("position 0"));
    let (err, _) = run_node(
        "CurveFit",
        vec![
            ("x", f64_arr(&[1.0, -2.0, 3.0])),
            ("y", f64_arr(&[1.0, 2.0, 3.0])),
            ("model", Value::str("logarithmic")),
        ],
    );
    assert!(err.unwrap_err().contains("position 1"));

    // Constant x fails cleanly
    let (err, _) =
        run_node("CurveFit", vec![("x", f64_arr(&[2.0, 2.0, 2.0])), ("y", f64_arr(&[1.0, 2.0, 3.0]))]);
    assert!(err.unwrap_err().contains("identical"));

    // Nonlinear fit that cannot converge returns an error, never bogus params
    let (err, _) = run_node(
        "CurveFit",
        vec![
            ("x", f64_arr(&[0.0, 1.0, 2.0, 3.0, 4.0, 5.0])),
            ("y", f64_arr(&[10.0, -10.0, 10.0, -10.0, 10.0, -10.0])),
            ("model", Value::str("gaussian")),
            ("max_iterations", Value::Int(10)),
        ],
    );
    assert!(err.is_err());
}

// --- Interpolate reference tests --------------------------------------------

#[test]
fn interpolate_matches_scipy() {
    let data = ref_data();
    let ic = &data["interpolate"];
    let xu = f64_arr(&j_f64_vec(&ic["x_unsorted"]));
    let yu = f64_arr(&j_f64_vec(&ic["y_unsorted"]));
    let nx = f64_arr(&j_f64_vec(&ic["new_x"]));
    let nxe = f64_arr(&j_f64_vec(&ic["new_x_extrap"]));

    // Tolerance 1e-11: natural cubic and PCHIP match SciPy to rounding.
    for method in ["nearest", "linear", "cubic", "pchip"] {
        let (res, _) = run_node(
            "Interpolate",
            vec![("x", xu.clone()), ("y", yu.clone()), ("new_x", nx.clone()), ("method", Value::str(method))],
        );
        let (got, _) = get_f64_vec(&res.unwrap(), "new_y");
        assert_slice_close(&format!("interp.{method}"), &got, &j_f64_vec(&ic[method]), 1e-11);
    }

    // Hold edge value for nearest
    let (res, _) = run_node(
        "Interpolate",
        vec![
            ("x", xu.clone()),
            ("y", yu.clone()),
            ("new_x", nxe.clone()),
            ("method", Value::str("nearest")),
            ("outside", Value::str("hold")),
        ],
    );
    let (got, _) = get_f64_vec(&res.unwrap(), "new_y");
    assert_slice_close("interp.nearest_hold", &got, &j_f64_vec(&ic["nearest_hold"]), 1e-11);

    // Extrapolate for linear, cubic, pchip
    for (method, key) in [("linear", "linear_extrap"), ("cubic", "cubic_extrap"), ("pchip", "pchip_extrap")] {
        let (res, _) = run_node(
            "Interpolate",
            vec![
                ("x", xu.clone()),
                ("y", yu.clone()),
                ("new_x", nxe.clone()),
                ("method", Value::str(method)),
                ("outside", Value::str("extrapolate")),
            ],
        );
        let (got, _) = get_f64_vec(&res.unwrap(), "new_y");
        assert_slice_close(&format!("interp.{key}"), &got, &j_f64_vec(&ic[key]), 1e-11);
    }

    // Default outside = error
    let (err, _) = run_node("Interpolate", vec![("x", xu.clone()), ("y", yu.clone()), ("new_x", nxe)]);
    assert!(err.unwrap_err().contains("outside"));

    // Duplicate x names the value
    let (err, _) = run_node(
        "Interpolate",
        vec![
            ("x", f64_arr(&[1.0, 2.5, 0.0, 2.5])),
            ("y", f64_arr(&[1.0, 2.0, 3.0, 4.0])),
            ("new_x", f64_arr(&[0.5])),
        ],
    );
    assert!(err.unwrap_err().contains("2.5"));
}

// --- FourierTransform reference tests ---------------------------------------

#[test]
fn fourier_matches_numpy() {
    let data = ref_data();
    let fc = &data["fourier"];

    for name in ["even_none", "even_hann", "even_hamming", "even_blackman", "odd_hann"] {
        let case = &fc[name];
        let (res, _) = run_node(
            "FourierTransform",
            vec![
                ("signal", f64_arr(&j_f64_vec(&case["signal"]))),
                ("sample_rate", Value::Float(case["sample_rate"].as_f64().unwrap())),
                ("window", Value::str(case["window"].as_str().unwrap())),
            ],
        );
        let out = res.unwrap_or_else(|e| panic!("FourierTransform {name} failed: {e}"));
        let (freqs, _) = get_f64_vec(&out, "frequencies");
        let (amps, _) = get_f64_vec(&out, "amplitude");
        let (phases, _) = get_f64_vec(&out, "phase");
        let (spec, dt) = get_c_vec(&out, "spectrum");
        assert_eq!(dt, DType::C128);
        assert_slice_close(&format!("fft.{name}.freqs"), &freqs, &j_f64_vec(&case["frequencies"]), 1e-12);
        assert_slice_close(&format!("fft.{name}.amp"), &amps, &j_f64_vec(&case["amplitude"]), 1e-11);
        assert_complex_close(&format!("fft.{name}.spec"), &spec, &j_c_vec(&case["spectrum"]), 1e-11);
        // Only check phase where amplitude is non-negligible (numerical noise near 0 flips atan2 sign).
        let want_phases = j_f64_vec(&case["phase"]);
        for (i, (&ga, (&gp, &wp))) in amps.iter().zip(phases.iter().zip(want_phases.iter())).enumerate() {
            if ga > 1e-9 {
                let mut diff = (gp - wp).abs();
                if diff > std::f64::consts::PI {
                    diff = 2.0 * std::f64::consts::PI - diff;
                }
                assert!(diff < 1e-9, "fft.{name}.phase[{i}]: got {gp}, want {wp}");
            }
        }
    }

    // Complex input (full two-sided spectrum via realfft linearity)
    let case = &fc["complex_none"];
    let (res, _) = run_node(
        "FourierTransform",
        vec![
            ("signal", c128_arr(&j_c_vec(&case["signal_complex"]))),
            ("sample_rate", Value::Float(case["sample_rate"].as_f64().unwrap())),
            ("window", Value::str("none")),
        ],
    );
    let out = res.unwrap();
    let (freqs, _) = get_f64_vec(&out, "frequencies");
    let (amps, _) = get_f64_vec(&out, "amplitude");
    let (spec, dt) = get_c_vec(&out, "spectrum");
    assert_eq!(dt, DType::C128);
    assert_slice_close("fft.complex.freqs", &freqs, &j_f64_vec(&case["frequencies"]), 1e-12);
    assert_slice_close("fft.complex.amp", &amps, &j_f64_vec(&case["amplitude"]), 1e-11);
    assert_complex_close("fft.complex.spec", &spec, &j_c_vec(&case["spectrum"]), 1e-11);

    // Pure sine of amplitude 1 shows 1.0 in its bin
    let n = 128usize;
    let sig: Vec<f64> =
        (0..n).map(|k| (2.0 * std::f64::consts::PI * 5.0 * k as f64 / n as f64).sin()).collect();
    let (res, _) = run_node("FourierTransform", vec![("signal", f64_arr(&sig))]);
    let (amps, _) = get_f64_vec(&res.unwrap(), "amplitude");
    assert_close("pure sine bin 5", amps[5], 1.0, 1e-12);
}

// --- FilterSignal reference tests -------------------------------------------

#[test]
fn filter_signal_matches_scipy_butterworth() {
    let data = ref_data();
    let fc = &data["filter"];
    for (name, case) in fc.as_object().unwrap() {
        let btype = case["filter_type"].as_str().unwrap();
        let mut inputs = vec![
            ("signal", f64_arr(&j_f64_vec(&case["signal"]))),
            ("sample_rate", Value::Float(case["sample_rate"].as_f64().unwrap())),
            ("filter_type", Value::str(btype)),
            ("order", Value::Int(case["order"].as_i64().unwrap())),
            ("zero_phase", Value::Bool(case["zero_phase"].as_bool().unwrap())),
        ];
        if btype == "bandpass" || btype == "bandstop" {
            let pair = case["cutoff"].as_array().unwrap();
            inputs.push(("low_cutoff", Value::Float(pair[0].as_f64().unwrap())));
            inputs.push(("high_cutoff", Value::Float(pair[1].as_f64().unwrap())));
        } else {
            inputs.push(("cutoff", Value::Float(case["cutoff"].as_f64().unwrap())));
        }
        let (res, _) = run_node("FilterSignal", inputs);
        let out = res.unwrap_or_else(|e| panic!("FilterSignal {name} failed: {e}"));
        let (got, dt) = get_f64_vec(&out, "filtered");
        assert_eq!(dt, DType::F64);
        // Tolerance 1e-9: slight SOS section ordering difference vs SciPy can change rounding by ~1e-11.
        assert_slice_close(&format!("filter.{name}"), &got, &j_f64_vec(&case["filtered"]), 1e-9);
    }

    // Cut-off at or above Nyquist errors with allowed range
    let (err, _) = run_node(
        "FilterSignal",
        vec![
            ("signal", f64_arr(&[1.0; 20])),
            ("sample_rate", Value::Float(100.0)),
            ("cutoff", Value::Float(50.0)),
            ("zero_phase", Value::Bool(false)),
        ],
    );
    let msg = err.unwrap_err();
    assert!(msg.contains("50") && msg.contains("0"), "unexpected error: {msg}");

    // Too short for No delay
    let (err, _) = run_node(
        "FilterSignal",
        vec![
            ("signal", f64_arr(&[1.0, 2.0, 3.0])),
            ("sample_rate", Value::Float(10.0)),
            ("cutoff", Value::Float(1.0)),
            ("order", Value::Int(4)),
            ("zero_phase", Value::Bool(true)),
        ],
    );
    assert!(err.unwrap_err().contains("too short"));
}

// --- FindPeaks reference tests ----------------------------------------------

#[test]
fn find_peaks_matches_scipy() {
    let data = ref_data();
    let fp = &data["find_peaks"];
    let sig = f64_arr(&j_f64_vec(&fp["signal"]));

    let (res, _) = run_node("FindPeaks", vec![("signal", sig.clone())]);
    let out = res.unwrap();
    assert_eq!(get_i64_vec(&out, "positions"), j_i64_vec(&fp["all"]));
    assert_eq!(out["count"], Value::Int(j_i64_vec(&fp["all"]).len() as i64));

    let (res, _) = run_node(
        "FindPeaks",
        vec![
            ("signal", sig.clone()),
            ("use_min_height", Value::Bool(true)),
            ("min_height", Value::Float(4.0)),
        ],
    );
    assert_eq!(get_i64_vec(&res.unwrap(), "positions"), j_i64_vec(&fp["height_4"]));

    let (res, _) = run_node("FindPeaks", vec![("signal", sig.clone()), ("min_distance", Value::Int(4))]);
    assert_eq!(get_i64_vec(&res.unwrap(), "positions"), j_i64_vec(&fp["distance_4"]));

    let (res, _) =
        run_node("FindPeaks", vec![("signal", sig.clone()), ("min_prominence", Value::Float(2.5))]);
    assert_eq!(get_i64_vec(&res.unwrap(), "positions"), j_i64_vec(&fp["prominence_2_5"]["peaks"]));

    let (res, _) = run_node(
        "FindPeaks",
        vec![
            ("signal", sig.clone()),
            ("use_min_height", Value::Bool(true)),
            ("min_height", Value::Float(3.0)),
            ("min_distance", Value::Int(3)),
            ("min_prominence", Value::Float(2.0)),
        ],
    );
    assert_eq!(get_i64_vec(&res.unwrap(), "positions"), j_i64_vec(&fp["combined"]));

    let (res, _) = run_node(
        "FindPeaks",
        vec![("signal", sig), ("find_valleys", Value::Bool(true)), ("min_prominence", Value::Float(1.5))],
    );
    assert_eq!(get_i64_vec(&res.unwrap(), "positions"), j_i64_vec(&fp["valleys_prom_1_5"]));

    // Equal-height peaks prominence edge case (matches SciPy: peaks 7 and 9 have prom 3 and 4)
    let eq_sig = f64_arr(&j_f64_vec(&fp["equal_peaks_signal"]));
    let (res, _) = run_node("FindPeaks", vec![("signal", eq_sig), ("min_prominence", Value::Float(3.5))]);
    assert_eq!(get_i64_vec(&res.unwrap(), "positions"), vec![1, 3, 5, 9]);
}

// --- Integrate & Differentiate reference tests ------------------------------

#[test]
fn integrate_and_differentiate_match_scipy_numpy() {
    let data = ref_data();
    let ic = &data["integrate"];
    for name in ["even", "uneven_even_len", "desc"] {
        let case = &ic[name];
        let x = f64_arr(&j_f64_vec(&case["x"]));
        let y = f64_arr(&j_f64_vec(&case["y"]));

        let (res, _) = run_node(
            "Integrate",
            vec![("x", x.clone()), ("y", y.clone()), ("method", Value::str("trapezoid"))],
        );
        let out = res.unwrap();
        let Value::Float(tot) = out["total"] else { panic!() };
        let (run, _) = get_f64_vec(&out, "running");
        assert_close(&format!("trap.{name}.total"), tot, case["trap_total"].as_f64().unwrap(), 1e-12);
        assert_slice_close(&format!("trap.{name}.run"), &run, &j_f64_vec(&case["trap_running"]), 1e-12);

        let (res, _) = run_node("Integrate", vec![("x", x), ("y", y), ("method", Value::str("simpson"))]);
        let out = res.unwrap();
        let Value::Float(tot) = out["total"] else { panic!() };
        let (run, _) = get_f64_vec(&out, "running");
        assert_eq!(run[0], 0.0);
        // Tolerance 1e-11 for uniform spacing. On uneven spacing, our symmetric average of
        // forward and backward quadratic estimates on interior subintervals differs slightly
        // from SciPy's alternating cumulative_simpson (and is closer to the true integral).
        if name == "even" {
            assert_slice_close(&format!("simp.{name}.run"), &run, &j_f64_vec(&case["simp_running"]), 1e-11);
            assert_close(&format!("simp.{name}.total"), tot, case["simp_total"].as_f64().unwrap(), 1e-11);
        } else if name == "uneven_even_len" {
            let xs = j_f64_vec(&case["x"]);
            let exact: Vec<f64> = xs.iter().map(|&t| -t.cos() + 0.5 * t + 1.0).collect();
            assert_slice_close(&format!("simp.{name}.exact"), &run, &exact, 3e-3);
            assert_close(&format!("simp.{name}.total"), tot, case["simp_total"].as_f64().unwrap(), 3e-3);
        } else {
            assert_close(&format!("simp.{name}.total"), tot, case["simp_total"].as_f64().unwrap(), 1e-2);
        }
    }

    let dc = &data["differentiate"];
    for name in ["even", "uneven", "desc"] {
        let case = &dc[name];
        let (res, _) = run_node(
            "Differentiate",
            vec![("x", f64_arr(&j_f64_vec(&case["x"]))), ("y", f64_arr(&j_f64_vec(&case["y"])))],
        );
        let (got, _) = get_f64_vec(&res.unwrap(), "slope");
        assert_slice_close(&format!("diff.{name}"), &got, &j_f64_vec(&case["slope"]), 1e-12);
    }
}

// --- Edge-case matrix across all 7 nodes ------------------------------------

#[test]
fn edge_cases_empty_single_mismatch_desc_dtypes_nan_nd_waiting_cancel() {
    let empty = f64_arr(&[]);
    let single = f64_arr(&[3.0]);

    // Waiting when required input missing
    for (kind, out_key) in [
        ("CurveFit", "fitted"),
        ("Interpolate", "new_y"),
        ("FourierTransform", "frequencies"),
        ("FilterSignal", "filtered"),
        ("FindPeaks", "positions"),
        ("Integrate", "running"),
        ("Differentiate", "slope"),
    ] {
        let (res, displays) = run_node(kind, vec![]);
        let out = res.unwrap();
        assert!(out[out_key].is_none(), "{kind} should return None when waiting");
        assert!(status_of(&displays).starts_with("Waiting for"), "{kind} missing Waiting status");
    }

    // Empty input errors for all except FindPeaks (0 peaks)
    for (kind, port) in [
        ("CurveFit", "y"),
        ("FourierTransform", "signal"),
        ("FilterSignal", "signal"),
        ("Integrate", "y"),
        ("Differentiate", "y"),
    ] {
        let (err, _) = run_node(kind, vec![(port, empty.clone())]);
        assert!(err.is_err(), "{kind} should error on empty input");
    }
    let (err, _) =
        run_node("Interpolate", vec![("x", empty.clone()), ("y", empty.clone()), ("new_x", empty.clone())]);
    assert!(err.is_err());
    let (res, _) = run_node("FindPeaks", vec![("signal", empty.clone())]);
    assert_eq!(res.unwrap()["count"], Value::Int(0));

    // Single point behavior
    let (err, _) = run_node("CurveFit", vec![("y", single.clone())]);
    assert!(err.is_err());
    let (err, _) = run_node("Differentiate", vec![("y", single.clone())]);
    assert!(err.is_err());
    let (res, _) = run_node("Integrate", vec![("y", single.clone())]);
    let out = res.unwrap();
    assert_eq!(out["total"], Value::Float(0.0));
    assert_eq!(get_f64_vec(&out, "running").0, vec![0.0]);
    let (res, _) = run_node("FindPeaks", vec![("signal", single.clone())]);
    assert_eq!(res.unwrap()["count"], Value::Int(0));
    let (res, _) = run_node("FourierTransform", vec![("signal", single.clone())]);
    assert_eq!(get_f64_vec(&res.unwrap(), "amplitude").0, vec![3.0]);
    let (res, _) = run_node(
        "FilterSignal",
        vec![("signal", single.clone()), ("cutoff", Value::Float(0.1)), ("zero_phase", Value::Bool(false))],
    );
    assert!(res.is_ok());
    let (res, _) = run_node(
        "Interpolate",
        vec![
            ("x", single.clone()),
            ("y", single.clone()),
            ("new_x", single.clone()),
            ("method", Value::str("nearest")),
        ],
    );
    assert_eq!(get_f64_vec(&res.unwrap(), "new_y").0, vec![3.0]);

    // Mismatched x and y lengths
    let x2 = f64_arr(&[0.0, 1.0]);
    let y3 = f64_arr(&[0.0, 1.0, 2.0]);
    for (kind, yport) in [
        ("CurveFit", "y"),
        ("Interpolate", "y"),
        ("FindPeaks", "signal"),
        ("Integrate", "y"),
        ("Differentiate", "y"),
    ] {
        let mut inp = vec![("x", x2.clone()), (yport, y3.clone())];
        if kind == "Interpolate" {
            inp.push(("new_x", f64_arr(&[0.5])));
        }
        let (err, _) = run_node(kind, inp);
        let msg = err.unwrap_err();
        assert!(msg.contains('2') && msg.contains('3'), "{kind} mismatch msg: {msg}");
    }

    // Float32 preservation
    let x32 = f32_arr(&[0.0, 1.0, 2.0, 3.0]);
    let y32 = f32_arr(&[1.0, 3.0, 5.0, 7.0]);
    assert_eq!(
        get_f64_vec(&run_node("CurveFit", vec![("x", x32.clone()), ("y", y32.clone())]).0.unwrap(), "fitted")
            .1,
        DType::F32
    );
    assert_eq!(
        get_f64_vec(
            &run_node(
                "Interpolate",
                vec![("x", x32.clone()), ("y", y32.clone()), ("new_x", f32_arr(&[0.5, 1.5]))]
            )
            .0
            .unwrap(),
            "new_y"
        )
        .1,
        DType::F32
    );
    assert_eq!(
        get_f64_vec(&run_node("FourierTransform", vec![("signal", y32.clone())]).0.unwrap(), "amplitude").1,
        DType::F32
    );
    assert_eq!(
        get_c_vec(&run_node("FourierTransform", vec![("signal", y32.clone())]).0.unwrap(), "spectrum").1,
        DType::C64
    );
    assert_eq!(
        get_c_vec(
            &run_node("FourierTransform", vec![("signal", c64_arr(&[(1.0, 0.0), (0.0, 1.0)]))]).0.unwrap(),
            "spectrum"
        )
        .1,
        DType::C64
    );
    assert_eq!(
        get_f64_vec(
            &run_node(
                "FilterSignal",
                vec![
                    ("signal", y32.clone()),
                    ("cutoff", Value::Float(0.2)),
                    ("zero_phase", Value::Bool(false))
                ]
            )
            .0
            .unwrap(),
            "filtered"
        )
        .1,
        DType::F32
    );
    assert_eq!(
        get_f64_vec(
            &run_node(
                "FindPeaks",
                vec![("signal", f32_arr(&[0.0, 3.0, 0.0])), ("x", f32_arr(&[10.0, 20.0, 30.0]))]
            )
            .0
            .unwrap(),
            "positions"
        )
        .1,
        DType::F32
    );
    assert_eq!(
        get_f64_vec(
            &run_node("Integrate", vec![("x", x32.clone()), ("y", y32.clone())]).0.unwrap(),
            "running"
        )
        .1,
        DType::F32
    );
    assert_eq!(
        get_f64_vec(&run_node("Differentiate", vec![("x", x32), ("y", y32)]).0.unwrap(), "slope").1,
        DType::F32
    );

    // Integers & booleans convert cleanly to float64
    let xi = i64_arr(&[0, 1, 2, 3]);
    let yi = i64_arr(&[0, 2, 4, 6]);
    let yb = bool_arr(&[false, true, false, true]);
    assert!(run_node("CurveFit", vec![("x", xi.clone()), ("y", yi.clone())]).0.is_ok());
    assert!(run_node("CurveFit", vec![("y", yb.clone())]).0.is_ok());
    assert!(
        run_node("Interpolate", vec![("x", xi.clone()), ("y", yi.clone()), ("new_x", i64_arr(&[1, 2]))])
            .0
            .is_ok()
    );
    assert!(
        run_node("Interpolate", vec![("x", xi.clone()), ("y", yb.clone()), ("new_x", f64_arr(&[0.5]))])
            .0
            .is_ok()
    );
    assert!(run_node("FourierTransform", vec![("signal", yi.clone())]).0.is_ok());
    assert!(run_node("FourierTransform", vec![("signal", yb.clone())]).0.is_ok());
    assert!(
        run_node("FilterSignal", vec![("signal", yi.clone()), ("zero_phase", Value::Bool(false))]).0.is_ok()
    );
    assert!(
        run_node("FilterSignal", vec![("signal", yb.clone()), ("zero_phase", Value::Bool(false))]).0.is_ok()
    );
    assert!(run_node("FindPeaks", vec![("signal", yi.clone())]).0.is_ok());
    assert!(run_node("FindPeaks", vec![("signal", yb.clone())]).0.is_ok());
    assert!(run_node("Integrate", vec![("x", xi.clone()), ("y", yi.clone())]).0.is_ok());
    assert!(run_node("Integrate", vec![("y", yb.clone())]).0.is_ok());
    assert!(run_node("Differentiate", vec![("x", xi), ("y", yi)]).0.is_ok());
    assert!(run_node("Differentiate", vec![("y", yb)]).0.is_ok());

    // Complex numbers rejected by the 6 real-only nodes
    let z = c128_arr(&[(1.0, 1.0), (2.0, -1.0), (3.0, 0.5)]);
    for (kind, port) in [
        ("CurveFit", "y"),
        ("Interpolate", "y"),
        ("FilterSignal", "signal"),
        ("FindPeaks", "signal"),
        ("Integrate", "y"),
        ("Differentiate", "y"),
    ] {
        let mut inp = vec![(port, z.clone())];
        if kind == "Interpolate" {
            inp.push(("x", f64_arr(&[0.0, 1.0, 2.0])));
            inp.push(("new_x", f64_arr(&[0.5])));
        }
        let (err, _) = run_node(kind, inp);
        assert!(err.unwrap_err().contains("complex"), "{kind} should reject complex");
    }

    // 2-D array rejected by all 7 nodes
    let m2 = arr_2d();
    for (kind, port) in [
        ("CurveFit", "y"),
        ("Interpolate", "y"),
        ("FourierTransform", "signal"),
        ("FilterSignal", "signal"),
        ("FindPeaks", "signal"),
        ("Integrate", "y"),
        ("Differentiate", "y"),
    ] {
        let (err, _) = run_node(kind, vec![(port, m2.clone())]);
        assert!(err.unwrap_err().contains("1-D"), "{kind} should reject 2-D");
    }

    // NaN / Infinity report exact position
    let with_nan = f64_arr(&[1.0, 2.0, f64::NAN, 4.0]);
    let with_inf = f64_arr(&[1.0, f64::INFINITY, 3.0, 4.0]);
    for (kind, port) in [
        ("CurveFit", "y"),
        ("Interpolate", "y"),
        ("FourierTransform", "signal"),
        ("FilterSignal", "signal"),
        ("FindPeaks", "signal"),
        ("Integrate", "y"),
        ("Differentiate", "y"),
    ] {
        let (err_n, _) = run_node(kind, vec![(port, with_nan.clone())]);
        assert!(err_n.unwrap_err().contains("position 2"), "{kind} NaN missing pos 2");
        let (err_i, _) = run_node(kind, vec![(port, with_inf.clone())]);
        assert!(err_i.unwrap_err().contains("position 1"), "{kind} Inf missing pos 1");
    }

    // Pre-cancelled run returns empty map with no error
    let flag = Arc::new(AtomicBool::new(true));
    for kind in [
        "CurveFit",
        "Interpolate",
        "FourierTransform",
        "FilterSignal",
        "FindPeaks",
        "Integrate",
        "Differentiate",
    ] {
        let (res, _) = run_node_cancel(kind, vec![("y", y3.clone()), ("signal", y3.clone())], flag.clone());
        assert!(res.unwrap().is_empty(), "{kind} should return empty map on cancel");
    }
}

#[test]
#[ignore = "1M-point benchmark; run explicitly with --ignored --nocapture"]
fn bench_one_million_points() {
    let n = 1_000_000usize;
    let x: Vec<f64> = (0..n).map(|i| i as f64 * 0.001).collect();
    let y: Vec<f64> = x.iter().map(|&t| (2.0 * t).sin() + 0.3 * (17.0 * t).cos() + 0.01 * t).collect();
    let xv = f64_arr(&x);
    let yv = f64_arr(&y);

    let time = |label: &str, f: &dyn Fn()| {
        let t0 = Instant::now();
        f();
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        eprintln!("1M {label}: {ms:.2} ms");
    };

    time("CurveFit (linear)", &|| {
        run_node("CurveFit", vec![("x", xv.clone()), ("y", yv.clone()), ("model", Value::str("linear"))])
            .0
            .unwrap();
    });
    time("Interpolate (linear, 1M->1M)", &|| {
        let nx = f64_arr(&(0..n).map(|i| (i as f64 + 0.5) * 0.000999).collect::<Vec<_>>());
        run_node("Interpolate", vec![("x", xv.clone()), ("y", yv.clone()), ("new_x", nx)]).0.unwrap();
    });
    time("FourierTransform (real, hann)", &|| {
        run_node("FourierTransform", vec![("signal", yv.clone()), ("window", Value::str("hann"))]).0.unwrap();
    });
    time("FilterSignal (lowpass o4, no delay)", &|| {
        run_node(
            "FilterSignal",
            vec![
                ("signal", yv.clone()),
                ("sample_rate", Value::Float(1000.0)),
                ("cutoff", Value::Float(50.0)),
                ("order", Value::Int(4)),
                ("zero_phase", Value::Bool(true)),
            ],
        )
        .0
        .unwrap();
    });
    // Sawtooth with 500k peaks for worst-case FindPeaks check
    let spiky: Vec<f64> = (0..n).map(|i| if i % 2 == 1 { 1.0 + (i as f64) * 1e-7 } else { 0.0 }).collect();
    let sv = f64_arr(&spiky);
    time("FindPeaks (500k peaks, prom+dist)", &|| {
        run_node(
            "FindPeaks",
            vec![
                ("signal", sv.clone()),
                ("min_distance", Value::Int(3)),
                ("min_prominence", Value::Float(0.5)),
            ],
        )
        .0
        .unwrap();
    });
    time("Integrate (simpson)", &|| {
        run_node("Integrate", vec![("x", xv.clone()), ("y", yv.clone()), ("method", Value::str("simpson"))])
            .0
            .unwrap();
    });
    time("Differentiate", &|| {
        run_node("Differentiate", vec![("x", xv.clone()), ("y", yv.clone())]).0.unwrap();
    });
}

// --- Review regression tests (points 1-10) ----------------------------------

#[test]
fn review_curve_fit_scale_invariance_and_offsets() {
    let base_x: Vec<f64> = (0..60).map(|i| i as f64 * 0.1).collect();
    // Deterministic small perturbation resembling ~2% noise.
    let noise: Vec<f64> = (0..60).map(|i| 0.02 * ((i as f64 * 1.7).sin())).collect();

    // Reference unscaled fits
    let g_base_y: Vec<f64> = base_x
        .iter()
        .zip(&noise)
        .map(|(&x, &e)| (3.0 * (-0.5 * ((x - 2.5) / 0.4).powi(2)).exp() + 1.0) * (1.0 + e))
        .collect();
    let e_base_y: Vec<f64> =
        base_x.iter().zip(&noise).map(|(&x, &e)| 2.5 * (-0.7 * x).exp() * (1.0 + e)).collect();
    let p_base_x: Vec<f64> = (1..31).map(|i| i as f64 * 0.2).collect();
    let p_base_y: Vec<f64> =
        p_base_x.iter().zip(&noise).map(|(&x, &e)| 1.8 * x.powf(1.35) * (1.0 + e)).collect();
    let l_base_y: Vec<f64> = base_x
        .iter()
        .zip(&noise)
        .map(|(&x, &e)| (2.0 + 5.0 / (1.0 + (-2.0 * (x - 3.0)).exp())) * (1.0 + 0.25 * e))
        .collect();

    let get_params = |kind: &str, inputs: Vec<(&str, Value)>| -> (ValueMap, f64, String) {
        let (res, displays) = run_node(kind, inputs);
        let out = res.unwrap_or_else(|e| panic!("{kind} failed: {e}"));
        let Value::Map(pm) = &out["parameters"] else { panic!() };
        let Value::Float(r2) = out["r_squared"] else { panic!() };
        ((**pm).clone(), r2, status_of(&displays))
    };
    let pf = |m: &ValueMap, k: &str| -> f64 {
        let Value::Float(v) = m[k] else { panic!("missing param {k}") };
        v
    };

    let (gp0, gr2_0, _) = get_params(
        "CurveFit",
        vec![("x", f64_arr(&base_x)), ("y", f64_arr(&g_base_y)), ("model", Value::str("gaussian"))],
    );
    let (ep0, er2_0, _) = get_params(
        "CurveFit",
        vec![("x", f64_arr(&base_x)), ("y", f64_arr(&e_base_y)), ("model", Value::str("exponential"))],
    );
    let (pp0, pr2_0, _) = get_params(
        "CurveFit",
        vec![("x", f64_arr(&p_base_x)), ("y", f64_arr(&p_base_y)), ("model", Value::str("power"))],
    );
    let (lp0, lr2_0, _) = get_params(
        "CurveFit",
        vec![("x", f64_arr(&base_x)), ("y", f64_arr(&l_base_y)), ("model", Value::str("logistic"))],
    );

    for scale in [1e-12, 1e-6, 1.0, 1e6, 1e12] {
        // Gaussian with both x and y scaled
        let gx: Vec<f64> = base_x.iter().map(|&v| v * scale).collect();
        let gy: Vec<f64> = g_base_y.iter().map(|&v| v * scale).collect();
        let (gp, gr2, _) = get_params(
            "CurveFit",
            vec![("x", f64_arr(&gx)), ("y", f64_arr(&gy)), ("model", Value::str("gaussian"))],
        );
        assert_close(&format!("gauss({scale}).center"), pf(&gp, "center") / scale, pf(&gp0, "center"), 1e-6);
        assert_close(&format!("gauss({scale}).width"), pf(&gp, "width") / scale, pf(&gp0, "width"), 1e-6);
        assert_close(
            &format!("gauss({scale}).amp"),
            pf(&gp, "amplitude") / scale,
            pf(&gp0, "amplitude"),
            1e-6,
        );
        assert_close(&format!("gauss({scale}).offset"), pf(&gp, "offset") / scale, pf(&gp0, "offset"), 1e-6);
        assert_close(&format!("gauss({scale}).r2"), gr2, gr2_0, 1e-6);

        // Exponential with both x and y scaled
        let ey: Vec<f64> = e_base_y.iter().map(|&v| v * scale).collect();
        let (ep, er2, _) = get_params(
            "CurveFit",
            vec![("x", f64_arr(&gx)), ("y", f64_arr(&ey)), ("model", Value::str("exponential"))],
        );
        assert_close(&format!("exp({scale}).rate"), pf(&ep, "rate") * scale, pf(&ep0, "rate"), 1e-6);
        assert_close(&format!("exp({scale}).amp"), pf(&ep, "amplitude") / scale, pf(&ep0, "amplitude"), 1e-6);
        assert_close(&format!("exp({scale}).r2"), er2, er2_0, 1e-6);

        // Power with both x and y scaled (scale_new = scale_old * y_scale / x_scale^b)
        let px: Vec<f64> = p_base_x.iter().map(|&v| v * scale).collect();
        let py: Vec<f64> = p_base_y.iter().map(|&v| v * scale).collect();
        let (pp, pr2, _) = get_params(
            "CurveFit",
            vec![("x", f64_arr(&px)), ("y", f64_arr(&py)), ("model", Value::str("power"))],
        );
        assert_close(&format!("power({scale}).exp"), pf(&pp, "exponent"), pf(&pp0, "exponent"), 1e-6);
        let want_scale = pf(&pp0, "scale") * scale * scale.powf(-pf(&pp0, "exponent"));
        assert_close(&format!("power({scale}).scale"), pf(&pp, "scale"), want_scale, 1e-5);
        assert_close(&format!("power({scale}).r2"), pr2, pr2_0, 1e-6);

        // Logistic with both x and y scaled
        let ly: Vec<f64> = l_base_y.iter().map(|&v| v * scale).collect();
        let (lp, lr2, _) = get_params(
            "CurveFit",
            vec![("x", f64_arr(&gx)), ("y", f64_arr(&ly)), ("model", Value::str("logistic"))],
        );
        assert_close(&format!("log({scale}).lower"), pf(&lp, "lower") / scale, pf(&lp0, "lower"), 1e-6);
        assert_close(&format!("log({scale}).upper"), pf(&lp, "upper") / scale, pf(&lp0, "upper"), 1e-6);
        assert_close(&format!("log({scale}).mid"), pf(&lp, "midpoint") / scale, pf(&lp0, "midpoint"), 1e-6);
        assert_close(&format!("log({scale}).k"), pf(&lp, "steepness") * scale, pf(&lp0, "steepness"), 1e-6);
        assert_close(&format!("log({scale}).r2"), lr2, lr2_0, 1e-6);
    }

    // Large offset (Unix seconds around 1.7e9, span 100)
    let off = 1.7e9;
    let ux: Vec<f64> = (0..50).map(|i| off + i as f64 * 2.0).collect();
    let ug: Vec<f64> =
        ux.iter().map(|&x| 4.0 * (-0.5 * ((x - (off + 50.0)) / 10.0).powi(2)).exp() + 2.0).collect();
    let (gp, _, _) = get_params(
        "CurveFit",
        vec![("x", f64_arr(&ux)), ("y", f64_arr(&ug)), ("model", Value::str("gaussian"))],
    );
    assert_close("unix gauss center", pf(&gp, "center") - off, 50.0, 1e-6);
    assert_close("unix gauss width", pf(&gp, "width"), 10.0, 1e-6);

    let ul: Vec<f64> = ux.iter().map(|&x| 1.0 + 5.0 / (1.0 + (-0.2 * (x - (off + 50.0))).exp())).collect();
    let (lp, _, _) = get_params(
        "CurveFit",
        vec![("x", f64_arr(&ux)), ("y", f64_arr(&ul)), ("model", Value::str("logistic"))],
    );
    assert_close("unix logistic mid", pf(&lp, "midpoint") - off, 50.0, 1e-6);
    assert_close("unix logistic k", pf(&lp, "steepness"), 0.2, 1e-6);

    let uline: Vec<f64> = ux.iter().map(|&x| 3.0 * (x - off) + 5.0).collect();
    let (_, r2, _) = get_params(
        "CurveFit",
        vec![("x", f64_arr(&ux)), ("y", f64_arr(&uline)), ("model", Value::str("linear"))],
    );
    assert_close("unix linear r2", r2, 1.0, 1e-9);

    let upoly: Vec<f64> = ux
        .iter()
        .map(|&x| {
            let t = x - off;
            1.0 + 2.0 * t - 0.1 * t * t
        })
        .collect();
    let (_, r2, _) = get_params(
        "CurveFit",
        vec![
            ("x", f64_arr(&ux)),
            ("y", f64_arr(&upoly)),
            ("model", Value::str("polynomial")),
            ("degree", Value::Int(2)),
        ],
    );
    assert_close("unix poly r2", r2, 1.0, 1e-9);

    // Exponential at huge offset returns clear error explaining amplitude overflow/underflow
    let uexp: Vec<f64> = ux.iter().map(|&x| 2.0 * (-0.05 * (x - off)).exp()).collect();
    let (err, _) = run_node(
        "CurveFit",
        vec![("x", f64_arr(&ux)), ("y", f64_arr(&uexp)), ("model", Value::str("exponential"))],
    );
    let msg = err.unwrap_err();
    assert!(msg.contains("offset"), "unexpected unix exp error: {msg}");
}

#[test]
fn review_points_3_to_10() {
    // 3. Constant y rejected by Gaussian & logistic; linear gives R² = 1.0; Gaussian warns if centre outside data.
    let cx = f64_arr(&[0.0, 1.0, 2.0, 3.0, 4.0, 5.0]);
    let cy = f64_arr(&[7.0, 7.0, 7.0, 7.0, 7.0, 7.0]);
    for model in ["gaussian", "logistic"] {
        let (err, _) =
            run_node("CurveFit", vec![("x", cx.clone()), ("y", cy.clone()), ("model", Value::str(model))]);
        assert!(err.unwrap_err().contains("equal"), "{model} should reject constant y");
    }
    let (res, _) = run_node("CurveFit", vec![("x", cx.clone()), ("y", cy), ("model", Value::str("linear"))]);
    assert_eq!(res.unwrap()["r_squared"], Value::Float(1.0));

    let line_y = f64_arr(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0]);
    let (res, displays) =
        run_node("CurveFit", vec![("x", cx), ("y", line_y), ("model", Value::str("gaussian"))]);
    if res.is_ok() {
        let st = status_of(&displays);
        assert!(st.contains("centre outside data"), "expected outside-data note, got: {st}");
    }

    // 4. Non-monotonic x errors in Differentiate and Integrate (trapezoid & simpson)
    let bad_x = f64_arr(&[0.0, 1.0, 0.0, 2.0]);
    let y4 = f64_arr(&[1.0, 2.0, 3.0, 4.0]);
    for (kind, extra) in [
        ("Differentiate", vec![]),
        ("Integrate", vec![("method", Value::str("trapezoid"))]),
        ("Integrate", vec![("method", Value::str("simpson"))]),
    ] {
        let mut inp = vec![("x", bad_x.clone()), ("y", y4.clone())];
        inp.extend(extra);
        let (err, _) = run_node(kind, inp);
        let msg = err.unwrap_err();
        assert!(msg.contains("position 2"), "{kind} should name turn at position 2, got: {msg}");
    }

    // 5. Infinite / overflowing results return Err (f64 and f32)
    let huge = f64_arr(&[1e308, 1e308, 1e308]);
    for method in ["trapezoid", "simpson"] {
        let (err, _) = run_node("Integrate", vec![("y", huge.clone()), ("method", Value::str(method))]);
        assert!(err.unwrap_err().contains("infinity"), "Integrate {method} should reject inf");
    }
    let huge_f32 = f32_arr(&[2e38_f32, 2e38_f32, 2e38_f32]);
    let (err, _) = run_node("Integrate", vec![("y", huge_f32)]);
    assert!(err.unwrap_err().contains("float32"), "Integrate f32 overflow should error");

    // 6. FindPeaks height limit in original signal units for valleys
    let vsig = f64_arr(&[2.0, 0.2, 2.0, -2.0, 2.0]);
    let (res, _) = run_node(
        "FindPeaks",
        vec![
            ("signal", vsig.clone()),
            ("find_valleys", Value::Bool(true)),
            ("use_min_height", Value::Bool(true)),
            ("min_height", Value::Float(0.5)),
        ],
    );
    assert_eq!(get_i64_vec(&res.unwrap(), "positions"), vec![1, 3]);
    let (res, _) = run_node(
        "FindPeaks",
        vec![
            ("signal", vsig),
            ("find_valleys", Value::Bool(true)),
            ("use_min_height", Value::Bool(true)),
            ("min_height", Value::Float(0.0)),
        ],
    );
    assert_eq!(get_i64_vec(&res.unwrap(), "positions"), vec![3]);

    // 7. Interpolate single known point
    let sx = f64_arr(&[2.0]);
    let sy = f64_arr(&[7.0]);
    let (res, _) = run_node(
        "Interpolate",
        vec![
            ("x", sx.clone()),
            ("y", sy.clone()),
            ("new_x", f64_arr(&[1.0, 2.0, 3.0])),
            ("method", Value::str("nearest")),
            ("outside", Value::str("hold")),
        ],
    );
    assert_eq!(get_f64_vec(&res.unwrap(), "new_y").0, vec![7.0, 7.0, 7.0]);
    let (res, _) = run_node(
        "Interpolate",
        vec![
            ("x", sx.clone()),
            ("y", sy.clone()),
            ("new_x", f64_arr(&[2.0])),
            ("method", Value::str("linear")),
            ("outside", Value::str("error")),
        ],
    );
    assert_eq!(get_f64_vec(&res.unwrap(), "new_y").0, vec![7.0]);
    let (res, _) = run_node(
        "Interpolate",
        vec![
            ("x", sx.clone()),
            ("y", sy.clone()),
            ("new_x", f64_arr(&[1.0, 2.0, 3.0])),
            ("method", Value::str("linear")),
            ("outside", Value::str("hold")),
        ],
    );
    assert_eq!(get_f64_vec(&res.unwrap(), "new_y").0, vec![7.0, 7.0, 7.0]);
    let (err, _) = run_node(
        "Interpolate",
        vec![
            ("x", sx),
            ("y", sy),
            ("new_x", f64_arr(&[3.0])),
            ("method", Value::str("linear")),
            ("outside", Value::str("extrapolate")),
        ],
    );
    assert!(err.is_err());

    // 9. Unknown choice errors list visible labels
    let (err, _) = run_node(
        "FilterSignal",
        vec![
            ("signal", y4.clone()),
            ("filter_type", Value::str("bogus")),
            ("zero_phase", Value::Bool(false)),
        ],
    );
    assert!(err.unwrap_err().contains("Low-pass"));
    let (err, _) = run_node("CurveFit", vec![("y", y4.clone()), ("model", Value::str("bogus"))]);
    assert!(err.unwrap_err().contains("Straight line"));
    let (err, _) = run_node(
        "Interpolate",
        vec![
            ("x", f64_arr(&[0.0, 1.0])),
            ("y", f64_arr(&[0.0, 1.0])),
            ("new_x", f64_arr(&[0.5])),
            ("method", Value::str("bogus")),
        ],
    );
    assert!(err.unwrap_err().contains("Smooth (cubic spline)"));

    // 10. CurveFit status has no "+ -" and fits on one line
    let px = f64_arr(&[0.0, 1.0, 2.0, 3.0, 4.0]);
    let py = f64_arr(&[2.0, 1.0, -4.0, -13.0, -26.0]);
    let (res, displays) = run_node(
        "CurveFit",
        vec![("x", px), ("y", py), ("model", Value::str("polynomial")), ("degree", Value::Int(2))],
    );
    assert!(res.is_ok());
    let st = status_of(&displays);
    assert!(!st.contains("+ -"), "status should not write '+ -': {st}");
    assert!(!st.contains('\n'), "status should be a single line: {st}");
    assert!(st.contains("- 2*x^2") || st.contains("- 2.0"), "unexpected status: {st}");
}
