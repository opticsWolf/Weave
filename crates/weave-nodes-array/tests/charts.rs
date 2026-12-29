// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Tests for the six Display / Chart nodes: JSON validity, edge cases,
//! log-scale omissions, type checks, large-data decimation & timing, and
//! cancellation.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use serde_json::Value as J;
use weave_array::Array;
use weave_array::array::Complex64;
use weave_core::chart::ChartData;
use weave_core::node::{Context, KernelOutput};
use weave_core::value::{Value, ValueMap};

fn inputs(items: &[(&str, Value)]) -> ValueMap {
    items.iter().map(|(k, v)| (k.to_string(), v.clone())).collect()
}

fn run(
    kind: &str,
    given: &[(&str, Value)],
    cancel: bool,
) -> Result<(ValueMap, Vec<(String, Value)>), String> {
    let catalog = weave_nodes_array::catalog();
    let entry = catalog.get(kind).unwrap_or_else(|| panic!("{kind} missing"));
    let mut kernel = (entry.make)();
    let outs = entry.spec.outputs.iter().map(|p| p.name.clone()).collect();
    let mut ctx = Context::new(Arc::new(AtomicBool::new(cancel)), outs);
    match kernel.compute(&inputs(given), &mut ctx) {
        Ok(KernelOutput::Map(m)) => Ok((m, ctx.displays().to_vec())),
        Ok(other) => panic!("unexpected output {other:?}"),
        Err(e) => Err(e.message),
    }
}

fn status_of(displays: &[(String, Value)]) -> String {
    displays
        .iter()
        .find(|(k, _)| k == "status")
        .and_then(|(_, v)| match v {
            Value::Str(s) => Some(s.to_string()),
            _ => None,
        })
        .unwrap_or_default()
}

fn chart_json(out: &ValueMap, displays: &[(String, Value)]) -> J {
    let port = out.get("chart").expect("chart output port").to_json().expect("json");
    let disp = displays
        .iter()
        .find(|(k, _)| k == "chart_view")
        .expect("chart display")
        .1
        .to_json()
        .expect("display json");
    assert_eq!(port, disp, "output port and display must hold the same JSON value");
    port
}

fn f64_1d(vals: &[f64]) -> Value {
    Value::from(Array::from_vec(vals.to_vec(), vec![vals.len()]).unwrap())
}

fn f64_2d(rows: usize, cols: usize, vals: &[f64]) -> Value {
    Value::from(Array::from_vec(vals.to_vec(), vec![rows, cols]).unwrap())
}

fn complex_1d(vals: &[(f64, f64)]) -> Value {
    let v: Vec<Complex64> = vals.iter().map(|&(re, im)| Complex64 { re, im }).collect();
    Value::from(Array::from_vec(v, vec![vals.len()]).unwrap())
}

fn bool_1d(vals: &[bool]) -> Value {
    Value::from(Array::from_vec(vals.to_vec(), vec![vals.len()]).unwrap())
}

#[test]
fn missing_inputs_wait_with_none() {
    for (kind, expected) in [
        ("LineChart", "Waiting for Y"),
        ("ScatterChart", "Waiting for X and Y"),
        ("BarChart", "Waiting for Values"),
        ("HistogramChart", "Waiting for Values"),
        ("HeatmapChart", "Waiting for Values"),
        ("BoxChart", "Waiting for Values"),
    ] {
        let (out, disp) = run(kind, &[], false).unwrap();
        assert!(matches!(out.get("chart"), Some(Value::None)), "{kind}");
        assert_eq!(status_of(&disp), expected, "{kind}");
    }
    let (_, disp) = run("ScatterChart", &[("x", f64_1d(&[1.0, 2.0]))], false).unwrap();
    assert_eq!(status_of(&disp), "Waiting for Y");
}

#[test]
fn accepts_bools_ints_floats_and_rejects_complex_and_text() {
    // Booleans and ints accepted.
    let (out, disp) = run("LineChart", &[("y", bool_1d(&[false, true, false]))], false).unwrap();
    let j = chart_json(&out, &disp);
    ChartData::parse(&j).unwrap();

    let (out, disp) = run(
        "ScatterChart",
        &[
            ("x", Value::list(vec![Value::Bool(true), Value::Int(2), Value::Float(3.5)])),
            ("y", Value::list(vec![Value::Int(1), Value::Bool(false), Value::Float(2.0)])),
        ],
        false,
    )
    .unwrap();
    ChartData::parse(&chart_json(&out, &disp)).unwrap();

    // Complex rejected with port label.
    for (kind, port) in [
        ("LineChart", "y"),
        ("ScatterChart", "x"),
        ("BarChart", "values"),
        ("HistogramChart", "values"),
        ("HeatmapChart", "values"),
        ("BoxChart", "values"),
    ] {
        let err = run(kind, &[(port, complex_1d(&[(1.0, 2.0)]))], false);
        if kind == "ScatterChart" {
            let err =
                run(kind, &[("x", complex_1d(&[(1.0, 2.0)])), ("y", f64_1d(&[1.0]))], false).unwrap_err();
            assert!(err.contains("X") && err.to_lowercase().contains("complex"), "{kind}: {err}");
        } else {
            let err = err.unwrap_err();
            assert!(err.to_lowercase().contains("complex"), "{kind}: {err}");
        }
    }

    // Text rejected with port label.
    let err = run("LineChart", &[("y", Value::Str("abc".into()))], false).unwrap_err();
    assert!(err.contains("Y"), "{err}");
    let err = run("BarChart", &[("values", Value::list(vec![Value::Str("bad".into())]))], false).unwrap_err();
    assert!(err.contains("Values"), "{err}");
}

#[test]
fn line_chart_multi_series_nan_gaps_and_edge_cases() {
    // 2-D array gives one line per column.
    let (out, disp) =
        run("LineChart", &[("y", f64_2d(3, 2, &[1.0, 10.0, 2.0, 20.0, 3.0, 30.0]))], false).unwrap();
    let j = chart_json(&out, &disp);
    assert_eq!(j["series"].as_array().unwrap().len(), 2);
    assert_eq!(j["series"][0]["name"], "Col 1");
    assert_eq!(j["series"][1]["name"], "Col 2");

    // Extra series via series_count.
    let (out, disp) = run(
        "LineChart",
        &[("series_count", Value::Int(1)), ("y", f64_1d(&[1.0, 2.0])), ("y2", f64_1d(&[3.0, 4.0]))],
        false,
    )
    .unwrap();
    let j = chart_json(&out, &disp);
    assert_eq!(j["series"].as_array().unwrap().len(), 2);
    assert_eq!(j["series"][1]["name"], "Y2");

    // Length mismatch names both.
    let err =
        run("LineChart", &[("x", f64_1d(&[0.0, 1.0])), ("y", f64_1d(&[1.0, 2.0, 3.0]))], false).unwrap_err();
    assert!(err.contains("X") && err.contains("Y") && err.contains('2') && err.contains('3'), "{err}");

    // Empty, single point, equal values, only NaN.
    assert!(run("LineChart", &[("y", f64_1d(&[]))], false).is_err());
    let (out, disp) = run("LineChart", &[("y", f64_1d(&[4.0]))], false).unwrap();
    ChartData::parse(&chart_json(&out, &disp)).unwrap();
    let (out, disp) = run("LineChart", &[("y", f64_1d(&[5.0, 5.0, 5.0]))], false).unwrap();
    ChartData::parse(&chart_json(&out, &disp)).unwrap();
    assert!(run("LineChart", &[("y", f64_1d(&[f64::NAN, f64::NAN]))], false).is_err());

    // Log scale leaves gaps and reports omitted count; errors when none left.
    let (out, disp) = run(
        "LineChart",
        &[("y", f64_1d(&[-1.0, 0.0, 1.0, 10.0])), ("y_scale", Value::Str("log".into()))],
        false,
    )
    .unwrap();
    let j = chart_json(&out, &disp);
    assert!(j["series"][0]["y"][0].is_null() && j["series"][0]["y"][1].is_null());
    assert!(status_of(&disp).contains("2 non-positive omitted"), "{}", status_of(&disp));
    assert!(
        run("LineChart", &[("y", f64_1d(&[-2.0, 0.0])), ("y_scale", Value::Str("log".into()))], false)
            .is_err()
    );
}

#[test]
fn scatter_bar_hist_heatmap_box_edge_cases() {
    // Scatter: log scale drops non-positive and reports count.
    let (out, disp) = run(
        "ScatterChart",
        &[
            ("x", f64_1d(&[-1.0, 1.0, 2.0])),
            ("y", f64_1d(&[1.0, 2.0, 3.0])),
            ("x_scale", Value::Str("log".into())),
        ],
        false,
    )
    .unwrap();
    ChartData::parse(&chart_json(&out, &disp)).unwrap();
    assert!(status_of(&disp).contains("1 non-positive omitted"), "{}", status_of(&disp));

    // Scatter: color length mismatch names both.
    let err = run(
        "ScatterChart",
        &[("x", f64_1d(&[1.0, 2.0])), ("y", f64_1d(&[1.0, 2.0])), ("color", f64_1d(&[1.0]))],
        false,
    )
    .unwrap_err();
    assert!(err.contains("Color") && err.contains("X"), "{err}");

    // Bar: 2-D stacked with labels.
    let (out, disp) = run(
        "BarChart",
        &[
            ("values", f64_2d(2, 2, &[1.0, 2.0, 3.0, 4.0])),
            ("labels", Value::list(vec![Value::Str("Q1".into()), Value::Str("Q2".into())])),
            ("mode", Value::Str("stacked".into())),
        ],
        false,
    )
    .unwrap();
    let j = chart_json(&out, &disp);
    assert_eq!(j["mode"], "stacked");
    assert_eq!(j["series"].as_array().unwrap().len(), 2);

    // HistogramChart matches Histogram node's bin counts.
    let data = f64_1d(&[1.0, 2.0, 2.0, 3.0, 4.0, 4.0, 4.0, 5.0]);
    let (h_out, _) = run(
        "Histogram",
        &[("A", data.clone()), ("bin_mode", Value::Str("fixed_count".into())), ("bin_count", Value::Int(4))],
        false,
    )
    .unwrap();
    let (c_out, c_disp) = run(
        "HistogramChart",
        &[("values", data), ("bin_mode", Value::Str("fixed_count".into())), ("bin_count", Value::Int(4))],
        false,
    )
    .unwrap();
    let j = chart_json(&c_out, &c_disp);
    let expected_counts: Vec<f64> = match h_out.get("counts").unwrap() {
        Value::Array(a) => weave_nodes_array::nd::Nd::from_array(a).to_f64(),
        _ => panic!("expected array"),
    };
    let got_counts: Vec<f64> = j["counts"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
    assert_eq!(got_counts, expected_counts);

    // Heatmap: rejects 1-D, handles NaN cells.
    assert!(run("HeatmapChart", &[("values", f64_1d(&[1.0, 2.0]))], false).is_err());
    let (out, disp) =
        run("HeatmapChart", &[("values", f64_2d(2, 2, &[1.0, f64::NAN, 3.0, 4.0]))], false).unwrap();
    let j = chart_json(&out, &disp);
    assert!(j["values"][0][1].is_null());
    ChartData::parse(&j).unwrap();

    // BoxPlot: 2-D array gives one group per column, handles single point & all equal.
    let (out, disp) =
        run("BoxChart", &[("values", f64_2d(4, 2, &[1.0, 10.0, 2.0, 10.0, 3.0, 10.0, 100.0, 10.0]))], false)
            .unwrap();
    let j = chart_json(&out, &disp);
    assert_eq!(j["groups"].as_array().unwrap().len(), 2);
    assert!(!j["groups"][0]["outliers"].as_array().unwrap().is_empty());
    let (out, disp) = run("BoxChart", &[("values", f64_1d(&[7.0]))], false).unwrap();
    ChartData::parse(&chart_json(&out, &disp)).unwrap();
}

#[test]
fn large_data_decimates_deterministically_and_quickly() {
    let n = 1_000_000usize;
    let mut y: Vec<f64> = (0..n).map(|i| (i as f64 * 0.001).sin()).collect();
    y[500_123] = 250.0; // sharp spike that uniform stride would likely miss
    let t0 = Instant::now();
    let (out, disp) = run("LineChart", &[("y", f64_1d(&y))], false).unwrap();
    let line_ms = t0.elapsed().as_millis();
    let j = chart_json(&out, &disp);
    let shown_y: Vec<f64> =
        j["series"][0]["y"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
    assert!(shown_y.len() <= 4_000, "got {}", shown_y.len());
    assert!(shown_y.contains(&250.0), "LTTB must preserve the spike");
    let st = status_of(&disp);
    assert!(st.contains("Showing") && st.contains("1,000,000"), "{st}");
    eprintln!("LineChart 1M: {line_ms} ms ({st})");

    // Scatter: deterministic across two runs.
    let x: Vec<f64> = (0..n).map(|i| (i % 1000) as f64).collect();
    let ys: Vec<f64> = (0..n).map(|i| (i / 1000) as f64).collect();
    let t1 = Instant::now();
    let (o1, d1) = run("ScatterChart", &[("x", f64_1d(&x)), ("y", f64_1d(&ys))], false).unwrap();
    let scatter_ms = t1.elapsed().as_millis();
    let (o2, d2) = run("ScatterChart", &[("x", f64_1d(&x)), ("y", f64_1d(&ys))], false).unwrap();
    let j1 = chart_json(&o1, &d1);
    let j2 = chart_json(&o2, &d2);
    assert_eq!(j1, j2, "scatter decimation must be deterministic");
    assert!(j1["x"].as_array().unwrap().len() <= 4_000);
    let st = status_of(&d1);
    assert!(st.contains("Showing") && st.contains("1,000,000"), "{st}");
    eprintln!("ScatterChart 1M: {scatter_ms} ms ({st})");

    // Heatmap: 1000x1000 averaged down to 100x100.
    let grid: Vec<f64> = (0..1_000_000).map(|i| (i % 1000) as f64).collect();
    let t2 = Instant::now();
    let (oh, dh) = run("HeatmapChart", &[("values", f64_2d(1000, 1000, &grid))], false).unwrap();
    let heat_ms = t2.elapsed().as_millis();
    let jh = chart_json(&oh, &dh);
    assert_eq!(jh["values"].as_array().unwrap().len(), 100);
    assert_eq!(jh["values"][0].as_array().unwrap().len(), 100);
    let st = status_of(&dh);
    assert!(st.contains("100×100 of 1000×1000"), "{st}");
    eprintln!("HeatmapChart 1000x1000: {heat_ms} ms ({st})");
}

#[test]
fn cancelled_runs_return_empty_map() {
    let data = f64_1d(&[1.0, 2.0, 3.0]);
    for (kind, given) in [
        ("LineChart", vec![("y", data.clone())]),
        ("ScatterChart", vec![("x", data.clone()), ("y", data.clone())]),
        ("BarChart", vec![("values", data.clone())]),
        ("HistogramChart", vec![("values", data.clone())]),
        ("HeatmapChart", vec![("values", f64_2d(2, 2, &[1.0, 2.0, 3.0, 4.0]))]),
        ("BoxChart", vec![("values", data)]),
    ] {
        let (out, _) = run(kind, &given, true).unwrap();
        assert!(out.is_empty(), "{kind} should stop when cancelled");
    }
}
