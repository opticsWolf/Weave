// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Tests for the six Display / Chart nodes: strict JSON round-trip validation,
//! edge cases, caps, log-scale omissions, missing values, type checks,
//! large-data reduction & timing, and cancellation.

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

/// Asserts output port and display hold the exact same JSON value and that
/// the strict reader `ChartData::parse` accepts it.
fn assert_valid_chart(out: &ValueMap, displays: &[(String, Value)]) -> J {
    let port = out.get("chart").expect("chart output port").to_json().expect("json");
    let disp = displays
        .iter()
        .find(|(k, _)| k == "chart_view")
        .expect("chart display")
        .1
        .to_json()
        .expect("display json");
    assert_eq!(port, disp, "output port and display must hold the same JSON value");
    ChartData::parse(&port).unwrap_or_else(|e| panic!("strict reader rejected chart JSON: {e}\n{port}"));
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

fn run_via_engine(
    kind: &str,
    given: &[(&str, Value)],
    params: &[(&str, Value)],
) -> Result<(ValueMap, Vec<(String, Value)>), String> {
    use weave_core::engine::Engine;
    use weave_core::node::{FnKernel, KernelOutput, NodeSpec};

    let catalog = weave_nodes_array::catalog();
    let mut eng = Engine::new();
    let entry = catalog.get(kind).unwrap_or_else(|| panic!("{kind} missing"));
    let dst = eng.add_node(&entry.spec, (entry.make)());
    for &(name, ref value) in given {
        let src_spec = NodeSpec::new("Src").output("out", "Generic");
        let v = value.clone();
        let src = eng.add_node(
            &src_spec,
            Box::new(FnKernel(move |_: &ValueMap, _: &mut Context| {
                Ok(KernelOutput::Map(ValueMap::from([("out".to_string(), v.clone())])))
            })),
        );
        eng.connect(src, "out", dst, name, true).expect("wire connects");
    }
    for &(name, ref value) in params {
        let _ = eng.set_param(dst, name, value.clone());
    }
    let chart = eng.request(dst, "chart").map_err(|e| e.to_string())?;
    if let Some(e) = eng.node(dst).unwrap().last_error() {
        return Err(e.message.clone());
    }
    let disp =
        eng.node(dst).unwrap().displays().iter().map(|(k, v)| (k.clone(), v.clone())).collect::<Vec<_>>();
    Ok((ValueMap::from([("chart".to_string(), chart)]), disp))
}

#[test]
fn accepts_bools_ints_floats_and_rejects_complex_and_text_in_plain_english() {
    let (out, disp) = run("LineChart", &[("y", bool_1d(&[false, true, false]))], false).unwrap();
    assert_valid_chart(&out, &disp);

    // Mixed bool/int/float lists convert to Float arrays across wires.
    let (out, disp) = run_via_engine(
        "ScatterChart",
        &[
            ("x", Value::list(vec![Value::Bool(true), Value::Int(2), Value::Float(3.5)])),
            ("y", Value::list(vec![Value::Int(1), Value::Bool(false), Value::Float(2.0)])),
        ],
        &[],
    )
    .unwrap();
    assert_valid_chart(&out, &disp);

    // Complex rejected with port label.
    for (kind, port) in [
        ("LineChart", "y"),
        ("ScatterChart", "x"),
        ("BarChart", "values"),
        ("HistogramChart", "values"),
        ("HeatmapChart", "values"),
        ("BoxChart", "values"),
    ] {
        if kind == "ScatterChart" {
            let err =
                run(kind, &[("x", complex_1d(&[(1.0, 2.0)])), ("y", f64_1d(&[1.0]))], false).unwrap_err();
            assert!(err.contains("X") && err.to_lowercase().contains("complex"), "{kind}: {err}");
        } else {
            let err = run(kind, &[(port, complex_1d(&[(1.0, 2.0)]))], false).unwrap_err();
            assert!(err.to_lowercase().contains("complex"), "{kind}: {err}");
        }
    }

    // Plain-English wire conversion error names the input port without "List -> Array:".
    let err =
        run_via_engine("LineChart", &[("y", Value::list(vec![Value::Str("a".into())]))], &[]).unwrap_err();
    assert_eq!(err, "Y: cannot make an array from a list containing text.");
    let err = run_via_engine("BarChart", &[("values", Value::list(vec![Value::Str("bad".into())]))], &[])
        .unwrap_err();
    assert_eq!(err, "Values: cannot make an array from a list containing text.");
    // Direct non-array passed to BoxChart (Any) still reports a plain-English error.
    let err = run("BoxChart", &[("values", Value::list(vec![Value::Str("a".into())]))], false).unwrap_err();
    assert_eq!(err, "Values must contain numbers, got 'a'.");
}

#[test]
fn line_and_bar_accept_list_of_lists_and_series_names() {
    // Lists of lists convert to 2-D arrays across wires in LineChart and BarChart.
    let rows = Value::list(vec![
        Value::list(vec![Value::Int(1), Value::Int(10)]),
        Value::list(vec![Value::Int(2), Value::Int(20)]),
        Value::list(vec![Value::Int(3), Value::Int(30)]),
    ]);
    let (out, disp) = run_via_engine(
        "LineChart",
        &[("y", rows.clone())],
        &[("series_names", Value::Str("Raw, Filtered".into()))],
    )
    .unwrap();
    let j = assert_valid_chart(&out, &disp);
    assert_eq!(j["series"].as_array().unwrap().len(), 2);
    assert_eq!(j["series"][0]["name"], "Raw");
    assert_eq!(j["series"][1]["name"], "Filtered");

    let (out, disp) = run_via_engine(
        "BarChart",
        &[("values", rows)],
        &[("series_names", Value::Str("Plan, Actual".into()))],
    )
    .unwrap();
    let j = assert_valid_chart(&out, &disp);
    assert_eq!(j["series"].as_array().unwrap().len(), 2);
    assert_eq!(j["series"][0]["name"], "Plan");
    assert_eq!(j["series"][1]["name"], "Actual");
}

#[test]
fn line_chart_multi_series_nan_gaps_singular_and_log_x_counted_once() {
    // 2-D array gives one line per column.
    let (out, disp) =
        run("LineChart", &[("y", f64_2d(3, 2, &[1.0, 10.0, 2.0, 20.0, 3.0, 30.0]))], false).unwrap();
    let j = assert_valid_chart(&out, &disp);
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
    let j = assert_valid_chart(&out, &disp);
    assert_eq!(j["series"].as_array().unwrap().len(), 2);
    assert_eq!(j["series"][1]["name"], "Y2");

    // Length mismatch names both.
    let err =
        run("LineChart", &[("x", f64_1d(&[0.0, 1.0])), ("y", f64_1d(&[1.0, 2.0, 3.0]))], false).unwrap_err();
    assert!(err.contains("X") && err.contains("Y") && err.contains('2') && err.contains('3'), "{err}");

    // Single point uses singular "1 point" (Item 25).
    assert!(run("LineChart", &[("y", f64_1d(&[]))], false).is_err());
    let (out, disp) = run("LineChart", &[("y", f64_1d(&[4.0]))], false).unwrap();
    assert_valid_chart(&out, &disp);
    assert_eq!(status_of(&disp), "1 point");

    // All-NaN column reports skipped series & missing values, NOT "Showing 3 of 6 points" (Item 10).
    let (out, disp) =
        run("LineChart", &[("y", f64_2d(3, 2, &[1.0, f64::NAN, 2.0, f64::NAN, 3.0, f64::NAN]))], false)
            .unwrap();
    assert_valid_chart(&out, &disp);
    let st = status_of(&disp);
    assert!(!st.contains("Showing"), "missing series must not say Showing: {st}");
    assert!(st.contains("1 series skipped") && st.contains("3 values missing"), "{st}");

    // Log scale on shared X counts non-positive X once, not once per series (Item 12).
    let (out, disp) = run(
        "LineChart",
        &[
            ("x", f64_1d(&[-1.0, 1.0, 2.0])),
            ("y", f64_2d(3, 2, &[1.0, 2.0, 3.0, 4.0, 5.0, 6.0])),
            ("x_scale", Value::Str("log".into())),
        ],
        false,
    )
    .unwrap();
    assert_valid_chart(&out, &disp);
    let st = status_of(&disp);
    assert!(st.contains("1 non-positive point omitted for log scale"), "{st}");

    // Log Y scale leaves gaps and errors when none left.
    let (out, disp) = run(
        "LineChart",
        &[("y", f64_1d(&[-1.0, 0.0, 1.0, 10.0])), ("y_scale", Value::Str("log".into()))],
        false,
    )
    .unwrap();
    let j = assert_valid_chart(&out, &disp);
    assert!(j["series"][0]["y"][0].is_null() && j["series"][0]["y"][1].is_null());
    assert!(status_of(&disp).contains("2 non-positive points omitted"), "{}", status_of(&disp));
    assert!(
        run("LineChart", &[("y", f64_1d(&[-2.0, 0.0])), ("y_scale", Value::Str("log".into()))], false)
            .is_err()
    );
}

#[test]
fn line_alternating_nan_and_many_columns_stay_within_limits() {
    // Item 3: every second value missing in 1M points must stay <= 4,000 points out.
    let n = 1_000_000usize;
    let y: Vec<f64> = (0..n).map(|i| if i % 2 == 0 { (i as f64 * 0.001).sin() } else { f64::NAN }).collect();
    let (out, disp) = run("LineChart", &[("y", f64_1d(&y))], false).unwrap();
    let j = assert_valid_chart(&out, &disp);
    let out_y = j["series"][0]["y"].as_array().unwrap();
    assert!(out_y.len() <= 4_000, "got {}", out_y.len());
    let finite_out = out_y.iter().filter(|v| !v.is_null()).count();
    let st = status_of(&disp);
    assert!(st.contains(&format!("Showing {}", format_commas(finite_out))), "{st}");
    assert!(st.contains("short gaps hidden"), "{st}");

    // Round 2 Item 3: 1,000,000 points, every second missing, plus 300,000 in a row missing in the middle.
    let mut y_gap: Vec<f64> =
        (0..n).map(|i| if i % 2 == 0 { (i as f64 * 0.001).sin() } else { f64::NAN }).collect();
    for v in &mut y_gap[350_000..650_000] {
        *v = f64::NAN;
    }
    let (out, disp) = run("LineChart", &[("y", f64_1d(&y_gap))], false).unwrap();
    let j = assert_valid_chart(&out, &disp);
    let xs = j["series"][0]["x"].as_array().unwrap();
    let ys = j["series"][0]["y"].as_array().unwrap();
    assert!(ys.len() <= 4_000, "got {}", ys.len());
    let mut crossed_middle = false;
    let mut saw_gap_marker = false;
    for i in 1..ys.len() {
        if ys[i].is_null() {
            saw_gap_marker = true;
            continue;
        }
        if ys[i - 1].is_null() {
            continue;
        }
        let x0 = xs[i - 1].as_f64().unwrap();
        let x1 = xs[i].as_f64().unwrap();
        if x0 < 350_000.0 && x1 >= 650_000.0 {
            crossed_middle = true;
        }
    }
    assert!(saw_gap_marker && !crossed_middle, "long middle gap must not be bridged");
    assert!(status_of(&disp).contains("short gaps hidden"), "{}", status_of(&disp));

    // Item 4: 100 rows x 2,000 columns capped at 32 series.
    let grid: Vec<f64> = (0..100 * 2_000).map(|i| (i % 97) as f64).collect();
    let (out, disp) = run("LineChart", &[("y", f64_2d(100, 2_000, &grid))], false).unwrap();
    let j = assert_valid_chart(&out, &disp);
    assert_eq!(j["series"].as_array().unwrap().len(), 32);
    let st = status_of(&disp);
    assert!(st.contains("32 of 2,000 series"), "{st}");
}

fn format_commas(n: usize) -> String {
    let s = n.to_string();
    let bytes = s.as_bytes();
    let mut out = String::new();
    for (i, &b) in bytes.iter().enumerate() {
        if i > 0 && (bytes.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(b as char);
    }
    out
}

#[test]
fn histogram_caps_auto_rule_and_handles_close_values() {
    // Item 1: 1e6 outlier among 1M values in [-1, 1] caps HistogramChart to 1,000 bins.
    let mut data: Vec<f64> = (0..1_000_000).map(|i| -1.0 + 2.0 * (i as f64 / 999_999.0)).collect();
    data[0] = 1e6;
    let t0 = Instant::now();
    let (out, disp) = run("HistogramChart", &[("values", f64_1d(&data))], false).unwrap();
    let ms = t0.elapsed().as_millis();
    let j = assert_valid_chart(&out, &disp);
    assert_eq!(j["counts"].as_array().unwrap().len(), 1_000);
    let st = status_of(&disp);
    assert!(st.contains("1,000 bins, the most a chart can show ("), "{st}");
    eprintln!("HistogramChart 1M with 1e6 outlier: {ms} ms ({st})");

    // Round 2 Item 4: Fixed count above 1,000 must not blame "the rule".
    let (out, disp) = run(
        "HistogramChart",
        &[
            ("values", f64_1d(&(0..2_000).map(|i| i as f64).collect::<Vec<_>>())),
            ("bin_mode", Value::Str("fixed_count".into())),
            ("bin_count", Value::Int(5_000)),
        ],
        false,
    )
    .unwrap();
    assert_valid_chart(&out, &disp);
    let st = status_of(&disp);
    assert!(st.contains("1,000 bins, the most a chart can show (5,000 asked for)"), "{st}");
    assert!(!st.contains("the rule"), "{st}");

    // Existing Histogram node errors above 1,000,000 bins saying what to do.
    let err = run("Histogram", &[("A", f64_1d(&data))], false).unwrap_err();
    assert!(err.contains("1,000,000") && err.to_lowercase().contains("fixed bin count"), "{err}");

    // Item 2: very close values around 1e9 produce strictly increasing edges.
    let close = f64_1d(&[1e9, 1e9 + 1e-7, 1e9 + 2e-7]);
    let (out, disp) = run(
        "HistogramChart",
        &[("values", close), ("bin_mode", Value::Str("fixed_count".into())), ("bin_count", Value::Int(1000))],
        false,
    )
    .unwrap();
    let j = assert_valid_chart(&out, &disp);
    let edges: Vec<f64> = j["edges"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
    assert!(edges.windows(2).all(|w| w[1] > w[0]), "edges must strictly increase");
}

#[test]
fn scatter_bar_heatmap_box_caps_and_edge_cases() {
    // Scatter: colour length mismatch names Colour and X (Item 24).
    let err = run(
        "ScatterChart",
        &[("x", f64_1d(&[1.0, 2.0])), ("y", f64_1d(&[1.0, 2.0])), ("colour", f64_1d(&[1.0]))],
        false,
    )
    .unwrap_err();
    assert!(err.contains("Colour") && err.contains("X"), "{err}");

    // Item 7: far outlier must still fill budget (~4,000) and respect log axes.
    let mut xs: Vec<f64> = (0..100_000).map(|i| 1.0 + (i % 100) as f64).collect();
    let mut ys: Vec<f64> = (0..100_000).map(|i| 1.0 + (i / 100) as f64).collect();
    xs[0] = 1e9;
    ys[0] = 1e9;
    let (out, disp) = run("ScatterChart", &[("x", f64_1d(&xs)), ("y", f64_1d(&ys))], false).unwrap();
    let j = assert_valid_chart(&out, &disp);
    assert_eq!(j["x"].as_array().unwrap().len(), 4_000);
    assert!(j["x"].as_array().unwrap().iter().any(|v| v.as_f64() == Some(1e9)));

    let (out, disp) = run(
        "ScatterChart",
        &[
            ("x", f64_1d(&xs)),
            ("y", f64_1d(&ys)),
            ("x_scale", Value::Str("log".into())),
            ("y_scale", Value::Str("log".into())),
        ],
        false,
    )
    .unwrap();
    let j = assert_valid_chart(&out, &disp);
    assert_eq!(j["x"].as_array().unwrap().len(), 4_000);

    // Item 5: Bar Chart refuses > 500 bars naming a better chart.
    let many_bars = f64_1d(&vec![1.0; 1_000]);
    let err = run("BarChart", &[("values", many_bars)], false).unwrap_err();
    assert!(err.contains("500") && err.contains("Line Chart"), "{err}");

    // Item 11: Stacked bars with log scale error clearly.
    let err = run(
        "BarChart",
        &[
            ("values", f64_2d(2, 2, &[1.0, 2.0, 3.0, 4.0])),
            ("mode", Value::Str("stacked".into())),
            ("y_scale", Value::Str("log".into())),
        ],
        false,
    )
    .unwrap_err();
    assert!(err.to_lowercase().contains("stacked") && err.to_lowercase().contains("log"), "{err}");

    // Item 10 + 25: singular "1 bar" and missing value reported.
    let (out, disp) = run("BarChart", &[("values", f64_1d(&[3.0]))], false).unwrap();
    assert_valid_chart(&out, &disp);
    assert_eq!(status_of(&disp), "1 bar");
    let (out, disp) = run("BarChart", &[("values", f64_1d(&[3.0, f64::NAN]))], false).unwrap();
    assert_valid_chart(&out, &disp);
    assert!(status_of(&disp).contains("1 value missing"), "{}", status_of(&disp));

    // Item 4: Box Plot caps at 200 groups.
    let wide_box: Vec<f64> = (0..5 * 250).map(|i| (i % 7) as f64).collect();
    let (out, disp) = run("BoxChart", &[("values", f64_2d(5, 250, &wide_box))], false).unwrap();
    let j = assert_valid_chart(&out, &disp);
    assert_eq!(j["groups"].as_array().unwrap().len(), 200);
    assert!(status_of(&disp).contains("Showing 200 of 250 groups"), "{}", status_of(&disp));

    // Round 2 Item 6: Box Plot reports groups that had no valid values.
    let (out, disp) = run(
        "BoxChart",
        &[(
            "values",
            f64_2d(
                3,
                3,
                &[
                    1.0,
                    f64::NAN,
                    f64::NAN, //
                    2.0,
                    f64::NAN,
                    f64::INFINITY, //
                    3.0,
                    f64::NAN,
                    f64::NAN,
                ],
            ),
        )],
        false,
    )
    .unwrap();
    let j = assert_valid_chart(&out, &disp);
    assert_eq!(j["groups"].as_array().unwrap().len(), 1);
    assert!(status_of(&disp).contains("2 groups without values"), "{}", status_of(&disp));

    // Item 6: Box Plot caps outliers at 500 outermost per group.
    let mut heavy: Vec<f64> = vec![0.0; 10_000];
    for (i, v) in heavy.iter_mut().enumerate().skip(9_000) {
        *v = (i as f64) * 10.0;
    }
    heavy[9_999] = 1e9;
    let (out, disp) = run("BoxChart", &[("values", f64_1d(&heavy))], false).unwrap();
    let j = assert_valid_chart(&out, &disp);
    let outs = j["groups"][0]["outliers"].as_array().unwrap();
    assert_eq!(outs.len(), 500);
    assert!(outs.iter().any(|v| v.as_f64() == Some(1e9)), "must keep outermost outlier");
    assert!(status_of(&disp).contains("500 outliers omitted"), "{}", status_of(&disp));

    // Item 8: Heatmap 2 x 500,000 keeps row count 2 and sends block centres as x/y.
    let strip = vec![1.0; 2 * 500_000];
    let (out, disp) = run("HeatmapChart", &[("values", f64_2d(2, 500_000, &strip))], false).unwrap();
    let j = assert_valid_chart(&out, &disp);
    assert_eq!(j["values"].as_array().unwrap().len(), 2, "must not average away short side");
    assert_eq!(j["values"][0].as_array().unwrap().len(), 100);
    assert_eq!(j["x"].as_array().unwrap().len(), 100);
    assert_eq!(j["y"].as_array().unwrap().len(), 2);
    assert!(j["x"][99].as_f64().unwrap() > 490_000.0);
    assert!(status_of(&disp).contains("2×100 of 2×500000"), "{}", status_of(&disp));
}

#[test]
fn large_data_decimates_deterministically_and_quickly() {
    let n = 1_000_000usize;
    let mut y: Vec<f64> = (0..n).map(|i| (i as f64 * 0.001).sin()).collect();
    y[500_123] = 250.0;
    let t0 = Instant::now();
    let (out, disp) = run("LineChart", &[("y", f64_1d(&y))], false).unwrap();
    let line_ms = t0.elapsed().as_millis();
    let j = assert_valid_chart(&out, &disp);
    let shown_y: Vec<f64> =
        j["series"][0]["y"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
    assert!(shown_y.len() <= 4_000, "got {}", shown_y.len());
    assert!(shown_y.contains(&250.0), "LTTB must preserve the spike");
    let st = status_of(&disp);
    assert!(st.contains("Showing") && st.contains("1,000,000"), "{st}");
    eprintln!("LineChart 1M: {line_ms} ms ({st})");

    let x: Vec<f64> = (0..n).map(|i| (i % 1000) as f64).collect();
    let ys: Vec<f64> = (0..n).map(|i| (i / 1000) as f64).collect();
    let t1 = Instant::now();
    let (o1, d1) = run("ScatterChart", &[("x", f64_1d(&x)), ("y", f64_1d(&ys))], false).unwrap();
    let scatter_ms = t1.elapsed().as_millis();
    let (o2, d2) = run("ScatterChart", &[("x", f64_1d(&x)), ("y", f64_1d(&ys))], false).unwrap();
    let j1 = assert_valid_chart(&o1, &d1);
    let j2 = assert_valid_chart(&o2, &d2);
    assert_eq!(j1, j2, "scatter decimation must be deterministic");
    assert_eq!(j1["x"].as_array().unwrap().len(), 4_000);
    let st = status_of(&d1);
    assert!(st.contains("Showing") && st.contains("1,000,000"), "{st}");
    eprintln!("ScatterChart 1M: {scatter_ms} ms ({st})");

    let grid: Vec<f64> = (0..1_000_000).map(|i| (i % 1000) as f64).collect();
    let t2 = Instant::now();
    let (oh, dh) = run("HeatmapChart", &[("values", f64_2d(1000, 1000, &grid))], false).unwrap();
    let heat_ms = t2.elapsed().as_millis();
    let jh = assert_valid_chart(&oh, &dh);
    assert_eq!(jh["values"].as_array().unwrap().len(), 100);
    assert_eq!(jh["values"][0].as_array().unwrap().len(), 100);
    assert_eq!(jh["x"][0].as_f64().unwrap(), 4.5);
    assert_eq!(jh["y"][99].as_f64().unwrap(), 994.5);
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

#[test]
fn chart_output_is_a_dict_and_port_types_and_xy_order_match() {
    let data = f64_1d(&[1.0, 2.0, 3.0]);
    for (kind, given) in [
        ("LineChart", vec![("y", data.clone())]),
        ("ScatterChart", vec![("x", data.clone()), ("y", data.clone())]),
        ("BarChart", vec![("values", data.clone())]),
        ("HistogramChart", vec![("values", data.clone())]),
        ("HeatmapChart", vec![("values", f64_2d(2, 2, &[1.0, 2.0, 3.0, 4.0]))]),
        ("BoxChart", vec![("values", data)]),
    ] {
        let (out, _) = run(kind, &given, false).unwrap();
        assert!(matches!(out.get("chart"), Some(Value::Map(_))), "{kind} output chart must be a dict");
        let (empty, _) = run(kind, &[], false).unwrap();
        assert!(matches!(empty.get("chart"), Some(Value::None)), "{kind} empty output must be None");

        let decl = weave_nodes_array::declaration(kind);
        let chart_out = decl.outputs.iter().find(|p| p.name == "chart").unwrap();
        assert_eq!(chart_out.datatype, "dict", "{kind}.chart");
        assert!(
            !chart_out.description.contains("Plain-JSON") && !chart_out.description.contains("Generic"),
            "{kind}.chart description: {}",
            chart_out.description
        );
        let section = decl.controls.iter().find(|c| c.kind == "x-weave.section").expect("settings section");
        assert_eq!(section.name.as_deref(), Some("settings"));
        assert_eq!(section.view.as_ref().unwrap()["ui"]["settings"], serde_json::json!(false));
        assert_eq!(section.view.as_ref().unwrap()["root"]["section"]["title"], "Chart settings");
    }

    let in_info = |kind: &str| {
        weave_nodes_array::declaration(kind)
            .inputs
            .iter()
            .map(|p| (p.name.clone(), p.datatype.clone(), p.required.unwrap_or(false)))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        in_info("LineChart"),
        vec![("x".into(), "ndarray".into(), false), ("y".into(), "ndarray".into(), true)]
    );
    let extra = weave_nodes_array::structure("LineChart", &serde_json::json!({"extra_series": 2}));
    for p in extra["inputs"].as_array().unwrap() {
        assert_eq!(p["type"], "ndarray");
    }
    assert_eq!(
        in_info("ScatterChart"),
        vec![
            ("x".into(), "ndarray".into(), true),
            ("y".into(), "ndarray".into(), true),
            ("colour".into(), "ndarray".into(), false),
        ]
    );
    assert_eq!(
        in_info("BarChart"),
        vec![("values".into(), "ndarray".into(), true), ("labels".into(), "list".into(), false)]
    );
    assert_eq!(in_info("HistogramChart"), vec![("values".into(), "ndarray".into(), true)]);
    assert_eq!(in_info("HeatmapChart"), vec![("values".into(), "ndarray".into(), true)]);
    assert_eq!(in_info("BoxChart"), vec![("values".into(), "any".into(), true)]);
    let box_desc = &weave_nodes_array::declaration("BoxChart").inputs[0].description;
    assert!(box_desc.contains("different lengths"), "BoxChart values description: {box_desc}");

    for kind in ["CurveFit", "Integrate", "Differentiate"] {
        assert_eq!(
            in_info(kind),
            vec![("x".into(), "ndarray".into(), false), ("y".into(), "ndarray".into(), true)],
            "{kind} must put x before y with unchanged required flags"
        );
    }
}

#[test]
fn line_chart_receives_list_with_null_as_gap_through_engine_wire() {
    use weave_core::engine::Engine;
    use weave_core::node::{FnKernel, KernelOutput, NodeSpec};

    let catalog = weave_nodes_array::catalog();
    let mut eng = Engine::new();
    let src_spec = NodeSpec::new("ListSrc").output("out", "Generic");
    let list = Value::list(vec![Value::Int(1), Value::None, Value::Int(3)]);
    let src = eng.add_node(
        &src_spec,
        Box::new(FnKernel(move |_: &ValueMap, _: &mut Context| {
            Ok(KernelOutput::Map(ValueMap::from([("out".to_string(), list.clone())])))
        })),
    );
    let line_entry = catalog.get("LineChart").unwrap();
    let line = eng.add_node(&line_entry.spec, (line_entry.make)());
    eng.connect(src, "out", line, "y", true).expect("wire connects");

    let out = eng.request(line, "chart").expect("line chart computes");
    assert!(eng.node(line).unwrap().last_error().is_none(), "{:?}", eng.node(line).unwrap().last_error());
    assert!(matches!(out, Value::Map(_)), "chart output must be a dictionary");
    let j = out.to_json().expect("json");
    ChartData::parse(&j).expect("strict chart reader accepts output");
    let ys = j["series"][0]["y"].as_array().unwrap();
    assert_eq!(ys.len(), 3);
    assert_eq!(ys[0].as_f64(), Some(1.0));
    assert!(ys[1].is_null(), "missing list entry must produce a gap in the line: {ys:?}");
    assert_eq!(ys[2].as_f64(), Some(3.0));
}
