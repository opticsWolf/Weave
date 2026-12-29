// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The six built-in Display / Chart nodes: `LineChart`, `ScatterChart`,
//! `BarChart`, `HistogramChart`, `HeatmapChart` and `BoxChart`.
//!
//! Each node validates its inputs strictly (accepting ints, floats and bools;
//! rejecting complex numbers and text with a plain-English message that names
//! the port's visible label), reduces very large datasets deterministically
//! with a status note that says how many points or cells were kept, outputs
//! the validated plain-JSON chart on port `chart`, and displays the same JSON
//! in its `chart` display control.

use std::sync::Arc;

use lace_viz::d3::decimate::{grid_bin_2d_indices, lttb_indices};
use lace_viz::px::BoxStats;
use weave_core::chart::{
    BarSeriesData, BarStackMode, BoxGroup, COLOR_SCALES, ChartData, ChartMeta, ChartScale, LineSeries,
};
use weave_core::kernels::Entry;
use weave_core::node::{Context, Hooks, Kernel, KernelError, KernelOutput};
use weave_core::value::{Value, ValueMap};

use crate::analysis::{Sample, histogram};
use crate::nd::{Data, Nd};
use crate::{DynamicHooks, entry, get_i64, get_str, out};

/// Maximum points emitted per line series or scatter plot.
const MAX_POINTS: usize = 4_000;
/// Threshold above which a heatmap is block-averaged.
const MAX_HEATMAP_CELLS: usize = 10_000;
/// Maximum width or height (in cells) after heatmap block averaging.
const MAX_HEATMAP_SIDE: usize = 100;

fn cancelled() -> Result<KernelOutput, KernelError> {
    Ok(KernelOutput::Map(ValueMap::new()))
}

fn waiting(ctx: &mut Context, text: &str) -> Result<KernelOutput, KernelError> {
    ctx.display("status", text);
    ctx.display("chart_view", Value::None);
    out([("chart", Value::None)])
}

fn format_count(n: usize) -> String {
    let s = n.to_string();
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, &b) in bytes.iter().enumerate() {
        if i > 0 && (bytes.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(b as char);
    }
    out
}

fn read_opt_str(inputs: &ValueMap, name: &str) -> Option<String> {
    let s = get_str(inputs, name, "").trim().to_string();
    (!s.is_empty()).then_some(s)
}

fn read_scale(inputs: &ValueMap, name: &str, label: &str) -> Result<ChartScale, String> {
    match get_str(inputs, name, "linear").to_ascii_lowercase().as_str() {
        "linear" => Ok(ChartScale::Linear),
        "log" => Ok(ChartScale::Log),
        other => Err(format!("{label} must be 'linear' or 'log', got '{other}'.")),
    }
}

fn read_color_scale(inputs: &ValueMap) -> Result<String, String> {
    let s = get_str(inputs, "color_scale", "viridis").to_ascii_lowercase();
    if COLOR_SCALES.contains(&s.as_str()) {
        Ok(s)
    } else {
        Err(format!("Color Scale '{s}' is not supported."))
    }
}

fn read_meta(inputs: &ValueMap, has_x_scale: bool, has_y_scale: bool) -> Result<ChartMeta, String> {
    Ok(ChartMeta {
        title: read_opt_str(inputs, "title"),
        x_label: read_opt_str(inputs, "x_label"),
        y_label: read_opt_str(inputs, "y_label"),
        x_scale: if has_x_scale { read_scale(inputs, "x_scale", "X Scale")? } else { ChartScale::Linear },
        y_scale: if has_y_scale { read_scale(inputs, "y_scale", "Y Scale")? } else { ChartScale::Linear },
    })
}

fn short_val(v: &Value) -> String {
    weave_stdlib::py::short_repr(&weave_stdlib::py::str(v))
}

/// Converts a scalar value to `f64`, accepting bool/int/float and rejecting
/// complex numbers and text with a plain-English message naming `label`.
fn scalar_to_f64(v: &Value, label: &str) -> Result<f64, String> {
    match v {
        Value::Bool(b) => Ok(if *b { 1.0 } else { 0.0 }),
        Value::Int(i) => Ok(*i as f64),
        Value::Float(f) => Ok(*f),
        Value::None => Ok(f64::NAN),
        _ => Err(format!("{label} must contain real numbers (int, float or bool), got {}.", short_val(v))),
    }
}

/// Reads a 1-D vector of real numbers from an array, list, or scalar.
fn read_real_1d(v: &Value, label: &str) -> Result<Vec<f64>, String> {
    match v {
        Value::Array(arr) => {
            let nd = Nd::from_array(arr);
            if matches!(nd.data, Data::Complex(_)) {
                return Err(format!("{label} cannot contain complex numbers."));
            }
            if nd.ndim() > 1 {
                return Err(format!("{label} must be 1-D, got shape ({}).", nd.shape_str()));
            }
            Ok(nd.to_f64())
        }
        Value::List(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items.iter() {
                out.push(scalar_to_f64(item, label)?);
            }
            Ok(out)
        }
        Value::Bool(_) | Value::Int(_) | Value::Float(_) => Ok(vec![scalar_to_f64(v, label)?]),
        _ => Err(format!("{label} must be an array or list of numbers, got {}.", short_val(v))),
    }
}

/// Reads 1 or more named series from `y`: a 1-D array/list gives one series,
/// a 2-D array gives one series per column (`Col 1`, `Col 2`, ...).
fn read_y_series(v: &Value, label: &str) -> Result<Vec<(String, Vec<f64>)>, String> {
    match v {
        Value::Array(arr) => {
            let nd = Nd::from_array(arr);
            if matches!(nd.data, Data::Complex(_)) {
                return Err(format!("{label} cannot contain complex numbers."));
            }
            match nd.ndim() {
                0 | 1 => Ok(vec![(label.to_string(), nd.to_f64())]),
                2 => {
                    let (rows, cols) = (nd.shape[0], nd.shape[1]);
                    if cols == 0 {
                        return Err(format!("{label} has no columns to plot."));
                    }
                    let flat = nd.to_f64();
                    let mut out = Vec::with_capacity(cols);
                    for c in 0..cols {
                        let mut col = Vec::with_capacity(rows);
                        for r in 0..rows {
                            col.push(flat[r * cols + c]);
                        }
                        out.push((format!("Col {}", c + 1), col));
                    }
                    Ok(out)
                }
                n => Err(format!("{label} must be 1-D or 2-D, got {n}-D.")),
            }
        }
        Value::List(_) | Value::Bool(_) | Value::Int(_) | Value::Float(_) => {
            Ok(vec![(label.to_string(), read_real_1d(v, label)?)])
        }
        _ => Err(format!("{label} must be an array or list of numbers, got {}.", short_val(v))),
    }
}

/// Reads a 2-D matrix of real numbers (rejecting complex, text, and non-2-D).
fn read_real_2d(v: &Value, label: &str) -> Result<(usize, usize, Vec<f64>), String> {
    match v {
        Value::Array(arr) => {
            let nd = Nd::from_array(arr);
            if matches!(nd.data, Data::Complex(_)) {
                return Err(format!("{label} cannot contain complex numbers."));
            }
            if nd.ndim() != 2 {
                return Err(format!("{label} must be a 2-D array, got {}-D.", nd.ndim()));
            }
            Ok((nd.shape[0], nd.shape[1], nd.to_f64()))
        }
        Value::List(rows) => {
            if rows.is_empty() {
                return Ok((0, 0, Vec::new()));
            }
            let mut width = None;
            let mut flat = Vec::new();
            for (r, row_v) in rows.iter().enumerate() {
                let row = read_real_1d(row_v, label)?;
                match width {
                    None => width = Some(row.len()),
                    Some(w) if row.len() != w => {
                        return Err(format!(
                            "{label} row {r} has length {} but row 0 has length {w}.",
                            row.len()
                        ));
                    }
                    Some(_) => {}
                }
                flat.extend(row);
            }
            Ok((rows.len(), width.unwrap_or(0), flat))
        }
        _ => Err(format!("{label} must be a 2-D array of numbers, got {}.", short_val(v))),
    }
}

/// Applies log-scale filtering to a single coordinate vector, replacing
/// non-positive finite values with `NaN` so line charts leave gaps.
fn filter_log_in_place(vals: &mut [f64], scale: ChartScale) -> usize {
    if scale != ChartScale::Log {
        return 0;
    }
    let mut dropped = 0usize;
    for v in vals {
        if v.is_finite() && *v <= 0.0 {
            *v = f64::NAN;
            dropped += 1;
        }
    }
    dropped
}

/// Reduces a line series to at most `budget` points using Lace's LTTB while
/// keeping `NaN` gap markers intact across finite segments.
fn decimate_line_with_gaps(
    x: &[f64],
    y: &[f64],
    budget: usize,
    ctx: &Context,
) -> Option<(Vec<f64>, Vec<f64>)> {
    if y.len() <= budget {
        return Some((x.to_vec(), y.to_vec()));
    }
    // Split into contiguous finite runs and gap positions.
    let mut runs: Vec<(usize, usize)> = Vec::new();
    let mut start: Option<usize> = None;
    for i in 0..y.len() {
        if i % 16_384 == 0 && ctx.is_cancelled() {
            return None;
        }
        let finite = x[i].is_finite() && y[i].is_finite();
        match (start, finite) {
            (None, true) => start = Some(i),
            (Some(s), false) => {
                runs.push((s, i));
                start = None;
            }
            _ => {}
        }
    }
    if let Some(s) = start {
        runs.push((s, y.len()));
    }
    let finite_total: usize = runs.iter().map(|(a, b)| b - a).sum();
    if finite_total == 0 {
        return Some((vec![x[0]], vec![f64::NAN]));
    }
    let gap_slots = runs.len().saturating_sub(1);
    let data_budget = budget.saturating_sub(gap_slots).max(runs.len().max(2));
    let mut out_x = Vec::with_capacity(budget.min(y.len()));
    let mut out_y = Vec::with_capacity(budget.min(y.len()));
    for (ri, &(a, b)) in runs.iter().enumerate() {
        if ctx.is_cancelled() {
            return None;
        }
        if ri > 0 {
            out_x.push(f64::NAN);
            out_y.push(f64::NAN);
        }
        let len = b - a;
        let run_budget = ((len as f64 / finite_total as f64) * data_budget as f64).round() as usize;
        let run_budget = run_budget.max(len.min(2));
        if len <= run_budget {
            out_x.extend_from_slice(&x[a..b]);
            out_y.extend_from_slice(&y[a..b]);
        } else {
            let idx = lttb_indices(&x[a..b], &y[a..b], run_budget);
            for k in idx {
                out_x.push(x[a + k]);
                out_y.push(y[a + k]);
            }
        }
    }
    Some((out_x, out_y))
}

fn emit_chart(ctx: &mut Context, chart: &ChartData, status: &str) -> Result<KernelOutput, KernelError> {
    let json = chart.to_json();
    let val = Value::from_json(&json);
    ctx.display("status", status);
    ctx.display("chart_view", val.clone());
    out([("chart", val)])
}

/// Checks if every value in `xs` is non-finite.
fn all_nan(xs: &[f64]) -> bool {
    xs.iter().all(|v| !v.is_finite())
}

// --- LineChart --------------------------------------------------------------

#[derive(Default)]
pub struct LineChart;

impl Kernel for LineChart {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return cancelled();
        }
        let y_val = inputs.get("y").unwrap_or(&Value::None);
        if matches!(y_val, Value::None) {
            return waiting(ctx, "Waiting for Y");
        }
        let meta = read_meta(inputs, true, true).map_err(KernelError::new)?;
        let show_points = weave_stdlib::py::truthy(inputs.get("show_points").unwrap_or(&Value::Bool(false)));
        let extra_count = get_i64(inputs, "series_count", "Extra Series", 0)
            .map_err(KernelError::new)?
            .clamp(0, 7) as usize;
        let x_opt = match inputs.get("x") {
            Some(v) if !matches!(v, Value::None) => {
                let xs = read_real_1d(v, "X").map_err(KernelError::new)?;
                if xs.is_empty() {
                    return Err(KernelError::new("X is empty."));
                }
                Some(xs)
            }
            _ => None,
        };

        let mut raw_series = read_y_series(y_val, "Y").map_err(KernelError::new)?;
        for i in 0..extra_count {
            let port = format!("y{}", i + 2);
            let label = format!("Y{}", i + 2);
            if let Some(ev) = inputs.get(&port)
                && !matches!(ev, Value::None)
            {
                let ys = read_real_1d(ev, &label).map_err(KernelError::new)?;
                raw_series.push((label, ys));
            }
        }

        let mut out_series = Vec::with_capacity(raw_series.len());
        let mut total_in = 0usize;
        let mut total_shown = 0usize;
        let mut log_dropped = 0usize;
        let mut finite_kept = 0usize;
        let per_series_budget = (MAX_POINTS / raw_series.len().max(1)).max(16);

        for (name, mut ys) in raw_series {
            if ctx.is_cancelled() {
                return cancelled();
            }
            if ys.is_empty() {
                return Err(KernelError::new(format!("{name} is empty.")));
            }
            if let Some(ref xs) = x_opt
                && xs.len() != ys.len()
            {
                return Err(KernelError::new(format!(
                    "X has length {} but {name} has length {}.",
                    xs.len(),
                    ys.len()
                )));
            }
            total_in += ys.len();
            let mut xs = x_opt.clone().unwrap_or_else(|| (0..ys.len()).map(|i| i as f64).collect());
            log_dropped += filter_log_in_place(&mut xs, meta.x_scale);
            log_dropped += filter_log_in_place(&mut ys, meta.y_scale);
            if all_nan(&ys) || all_nan(&xs) {
                continue;
            }
            let Some((dx, dy)) = decimate_line_with_gaps(&xs, &ys, per_series_budget, ctx) else {
                return cancelled();
            };
            finite_kept += dx.iter().zip(&dy).filter(|(a, b)| a.is_finite() && b.is_finite()).count();
            total_shown += dy.len();
            let x_out = (x_opt.is_some() || dy.len() < ys.len()).then_some(dx);
            out_series.push(LineSeries { name: Some(name), x: x_out, y: dy });
        }

        if out_series.is_empty() || finite_kept == 0 {
            let reason = if log_dropped > 0 {
                format!("No positive points left for log scale ({log_dropped} omitted).")
            } else {
                "No valid numeric points to plot.".into()
            };
            return Err(KernelError::new(reason));
        }

        let mut parts = Vec::new();
        if total_shown < total_in {
            parts.push(format!("Showing {} of {} points", format_count(total_shown), format_count(total_in)));
        } else {
            parts.push(format!("{} points", format_count(total_in)));
        }
        if out_series.len() > 1 {
            parts.push(format!("{} series", out_series.len()));
        }
        if log_dropped > 0 {
            parts.push(format!("{log_dropped} non-positive omitted for log scale"));
        }
        let chart = ChartData::Line { meta, series: out_series, show_points };
        emit_chart(ctx, &chart, &parts.join(" · "))
    }

    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(DynamicHooks("LineChart")))
    }
}

// --- ScatterChart -----------------------------------------------------------

#[derive(Default)]
pub struct ScatterChart;

impl Kernel for ScatterChart {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return cancelled();
        }
        let xv = inputs.get("x").unwrap_or(&Value::None);
        let yv = inputs.get("y").unwrap_or(&Value::None);
        match (matches!(xv, Value::None), matches!(yv, Value::None)) {
            (true, true) => return waiting(ctx, "Waiting for X and Y"),
            (true, false) => return waiting(ctx, "Waiting for X"),
            (false, true) => return waiting(ctx, "Waiting for Y"),
            (false, false) => {}
        }
        let meta = read_meta(inputs, true, true).map_err(KernelError::new)?;
        let cs = read_color_scale(inputs).map_err(KernelError::new)?;
        let xs_raw = read_real_1d(xv, "X").map_err(KernelError::new)?;
        let ys_raw = read_real_1d(yv, "Y").map_err(KernelError::new)?;
        if xs_raw.is_empty() {
            return Err(KernelError::new("X is empty."));
        }
        if ys_raw.is_empty() {
            return Err(KernelError::new("Y is empty."));
        }
        if xs_raw.len() != ys_raw.len() {
            return Err(KernelError::new(format!(
                "X has length {} but Y has length {}.",
                xs_raw.len(),
                ys_raw.len()
            )));
        }
        let color_raw = match inputs.get("color") {
            Some(v) if !matches!(v, Value::None) => {
                let c = read_real_1d(v, "Color").map_err(KernelError::new)?;
                if c.len() != xs_raw.len() {
                    return Err(KernelError::new(format!(
                        "Color has length {} but X has length {}.",
                        c.len(),
                        xs_raw.len()
                    )));
                }
                Some(c)
            }
            _ => None,
        };

        let total_in = xs_raw.len();
        let mut xs = Vec::with_capacity(total_in.min(MAX_POINTS));
        let mut ys = Vec::with_capacity(total_in.min(MAX_POINTS));
        let mut colors = color_raw.as_ref().map(|_| Vec::with_capacity(total_in.min(MAX_POINTS)));
        let mut log_dropped = 0usize;
        for i in 0..total_in {
            if i % 32_768 == 0 && ctx.is_cancelled() {
                return cancelled();
            }
            let (dx, dy) = (xs_raw[i], ys_raw[i]);
            if !dx.is_finite() || !dy.is_finite() {
                continue;
            }
            if (meta.x_scale == ChartScale::Log && dx <= 0.0)
                || (meta.y_scale == ChartScale::Log && dy <= 0.0)
            {
                log_dropped += 1;
                continue;
            }
            xs.push(dx);
            ys.push(dy);
            if let (Some(out_c), Some(in_c)) = (&mut colors, &color_raw) {
                out_c.push(in_c[i]);
            }
        }
        if xs.is_empty() {
            let reason = if log_dropped > 0 {
                format!("No positive points left for log scale ({log_dropped} omitted).")
            } else {
                "No valid numeric points to plot.".into()
            };
            return Err(KernelError::new(reason));
        }
        let valid_count = xs.len();
        let (out_x, out_y, out_c) = if valid_count > MAX_POINTS {
            let keep = grid_bin_2d_indices(&xs, &ys, None, None, MAX_POINTS);
            if ctx.is_cancelled() {
                return cancelled();
            }
            let ox = keep.iter().map(|&i| xs[i]).collect();
            let oy = keep.iter().map(|&i| ys[i]).collect();
            let oc = colors.as_ref().map(|c| keep.iter().map(|&i| c[i]).collect());
            (ox, oy, oc)
        } else {
            (xs, ys, colors)
        };
        let shown = out_x.len();
        let mut parts = Vec::new();
        if shown < total_in {
            parts.push(format!("Showing {} of {} points", format_count(shown), format_count(total_in)));
        } else {
            parts.push(format!("{} points", format_count(shown)));
        }
        if log_dropped > 0 {
            parts.push(format!("{log_dropped} non-positive omitted for log scale"));
        }
        let chart =
            ChartData::Scatter { meta, name: None, x: out_x, y: out_y, color: out_c, color_scale: cs };
        emit_chart(ctx, &chart, &parts.join(" · "))
    }
}

// --- BarChart ---------------------------------------------------------------

#[derive(Default)]
pub struct BarChart;

impl Kernel for BarChart {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return cancelled();
        }
        let vv = inputs.get("values").unwrap_or(&Value::None);
        if matches!(vv, Value::None) {
            return waiting(ctx, "Waiting for Values");
        }
        let meta = read_meta(inputs, false, true).map_err(KernelError::new)?;
        let mode = match get_str(inputs, "mode", "grouped").to_ascii_lowercase().as_str() {
            "grouped" => BarStackMode::Grouped,
            "stacked" => BarStackMode::Stacked,
            other => {
                return Err(KernelError::new(format!(
                    "Bar Mode must be 'grouped' or 'stacked', got '{other}'."
                )));
            }
        };
        let mut raw_series = read_y_series(vv, "Values").map_err(KernelError::new)?;
        let n_cats = raw_series[0].1.len();
        if n_cats == 0 {
            return Err(KernelError::new("Values is empty."));
        }
        let labels = match inputs.get("labels") {
            Some(v) if !matches!(v, Value::None) => {
                let ls = match v {
                    Value::List(items) => items.iter().map(weave_stdlib::py::str).collect::<Vec<_>>(),
                    _ => return Err(KernelError::new("Labels must be a list of texts.")),
                };
                if ls.len() != n_cats {
                    return Err(KernelError::new(format!(
                        "Labels has length {} but Values has length {n_cats}.",
                        ls.len()
                    )));
                }
                ls
            }
            _ => (0..n_cats).map(|i| (i + 1).to_string()).collect(),
        };

        let mut log_dropped = 0usize;
        let mut finite_kept = 0usize;
        let mut series = Vec::with_capacity(raw_series.len());
        for (name, mut values) in raw_series.drain(..) {
            log_dropped += filter_log_in_place(&mut values, meta.y_scale);
            finite_kept += values.iter().filter(|v| v.is_finite()).count();
            series.push(BarSeriesData { name: Some(name), values });
        }
        if finite_kept == 0 {
            let reason = if log_dropped > 0 {
                format!("No positive values left for log scale ({log_dropped} omitted).")
            } else {
                "No valid numeric values to plot.".into()
            };
            return Err(KernelError::new(reason));
        }
        let mut status = format!("{n_cats} bars");
        if series.len() > 1 {
            status.push_str(&format!(" · {} series", series.len()));
        }
        if log_dropped > 0 {
            status.push_str(&format!(" · {log_dropped} non-positive omitted for log scale"));
        }
        let chart = ChartData::Bar { meta, labels, series, mode };
        emit_chart(ctx, &chart, &status)
    }
}

// --- HistogramChart ---------------------------------------------------------

#[derive(Default)]
pub struct HistogramChart;

impl Kernel for HistogramChart {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return cancelled();
        }
        let vv = inputs.get("values").unwrap_or(&Value::None);
        if matches!(vv, Value::None) {
            return waiting(ctx, "Waiting for Values");
        }
        let meta = read_meta(inputs, false, false).map_err(KernelError::new)?;
        let raw = match vv {
            Value::Array(arr) => {
                let nd = Nd::from_array(arr);
                if matches!(nd.data, Data::Complex(_)) {
                    return Err(KernelError::new("Values cannot contain complex numbers."));
                }
                nd.to_f64()
            }
            _ => read_real_1d(vv, "Values").map_err(KernelError::new)?,
        };
        if raw.is_empty() {
            return Err(KernelError::new("Values is empty."));
        }
        let finite: Vec<f64> = raw.iter().copied().filter(|v| v.is_finite()).collect();
        let dropped = raw.len() - finite.len();
        if finite.is_empty() {
            return Err(KernelError::new("Values contains only NaN or infinite values."));
        }
        let sample = Sample::new(Nd::floats(vec![finite.len()], finite));
        let rule = get_str(inputs, "bin_rule", "auto").split(' ').next().unwrap_or("auto").to_string();
        let bins = if get_str(inputs, "bin_mode", "auto_rule") == "auto_rule" {
            Ok(rule.as_str())
        } else {
            Err(get_i64(inputs, "bin_count", "Bins", 10).map_err(KernelError::new)?.max(1) as usize)
        };
        let (counts, edges) = histogram(&sample, bins, None).map_err(KernelError::new)?;
        let mut status = format!("{} bins · {} values", counts.len(), format_count(raw.len() - dropped));
        if dropped > 0 {
            status.push_str(&format!(" · {dropped} non-finite ignored"));
        }
        let chart = ChartData::Histogram {
            meta,
            name: None,
            edges,
            counts: counts.into_iter().map(|c| c as f64).collect(),
        };
        emit_chart(ctx, &chart, &status)
    }
}

// --- HeatmapChart -----------------------------------------------------------

fn downsample_heatmap(
    rows: usize,
    cols: usize,
    flat: &[f64],
    ctx: &Context,
) -> Option<(usize, usize, Vec<Vec<f64>>)> {
    let (tr, tc) = if rows * cols <= MAX_HEATMAP_CELLS {
        (rows, cols)
    } else {
        let scale = ((rows * cols) as f64 / MAX_HEATMAP_CELLS as f64).sqrt();
        let r = ((rows as f64 / scale).floor() as usize).clamp(1, MAX_HEATMAP_SIDE.min(rows));
        let c = ((cols as f64 / scale).floor() as usize).clamp(1, MAX_HEATMAP_SIDE.min(cols));
        (r, c)
    };
    if tr == rows && tc == cols {
        let mut out = Vec::with_capacity(rows);
        for r in 0..rows {
            if r % 64 == 0 && ctx.is_cancelled() {
                return None;
            }
            out.push(flat[r * cols..(r + 1) * cols].to_vec());
        }
        return Some((rows, cols, out));
    }
    let mut out = Vec::with_capacity(tr);
    for br in 0..tr {
        if ctx.is_cancelled() {
            return None;
        }
        let r0 = br * rows / tr;
        let r1 = ((br + 1) * rows / tr).max(r0 + 1).min(rows);
        let mut row = Vec::with_capacity(tc);
        for bc in 0..tc {
            let c0 = bc * cols / tc;
            let c1 = ((bc + 1) * cols / tc).max(c0 + 1).min(cols);
            let mut sum = 0.0;
            let mut n = 0usize;
            for r in r0..r1 {
                let base = r * cols;
                for c in c0..c1 {
                    let v = flat[base + c];
                    if v.is_finite() {
                        sum += v;
                        n += 1;
                    }
                }
            }
            row.push(if n > 0 { sum / n as f64 } else { f64::NAN });
        }
        out.push(row);
    }
    Some((tr, tc, out))
}

#[derive(Default)]
pub struct HeatmapChart;

impl Kernel for HeatmapChart {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return cancelled();
        }
        let vv = inputs.get("values").unwrap_or(&Value::None);
        if matches!(vv, Value::None) {
            return waiting(ctx, "Waiting for Values");
        }
        let meta = read_meta(inputs, false, false).map_err(KernelError::new)?;
        let cs = read_color_scale(inputs).map_err(KernelError::new)?;
        let (rows, cols, flat) = read_real_2d(vv, "Values").map_err(KernelError::new)?;
        if rows == 0 || cols == 0 {
            return Err(KernelError::new("Values is empty."));
        }
        if all_nan(&flat) {
            return Err(KernelError::new("Values contains only NaN or infinite values."));
        }
        let Some((sr, sc, grid)) = downsample_heatmap(rows, cols, &flat, ctx) else {
            return cancelled();
        };
        let status = if sr < rows || sc < cols {
            format!("Showing {sr}×{sc} of {rows}×{cols} cells")
        } else {
            format!("{rows}×{cols} cells")
        };
        let chart = ChartData::Heatmap { meta, values: grid, x: None, y: None, color_scale: cs };
        emit_chart(ctx, &chart, &status)
    }
}

// --- BoxChart ---------------------------------------------------------------

#[derive(Default)]
pub struct BoxChart;

impl Kernel for BoxChart {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return cancelled();
        }
        let vv = inputs.get("values").unwrap_or(&Value::None);
        if matches!(vv, Value::None) {
            return waiting(ctx, "Waiting for Values");
        }
        let meta = read_meta(inputs, false, false).map_err(KernelError::new)?;
        let raw_groups: Vec<(String, Vec<f64>)> = match vv {
            Value::List(items)
                if !items.is_empty()
                    && items.iter().all(|x| matches!(x, Value::List(_) | Value::Array(_))) =>
            {
                let mut gs = Vec::with_capacity(items.len());
                for (i, item) in items.iter().enumerate() {
                    let vals =
                        read_real_1d(item, &format!("Values group {}", i + 1)).map_err(KernelError::new)?;
                    gs.push((format!("Group {}", i + 1), vals));
                }
                gs
            }
            _ => read_y_series(vv, "Values").map_err(KernelError::new)?,
        };
        if raw_groups.is_empty() {
            return Err(KernelError::new("Values is empty."));
        }
        let mut groups = Vec::with_capacity(raw_groups.len());
        let mut dropped = 0usize;
        for (name, vals) in raw_groups {
            if ctx.is_cancelled() {
                return cancelled();
            }
            if vals.is_empty() {
                return Err(KernelError::new(format!("{name} is empty.")));
            }
            let mut finite: Vec<f64> = vals.iter().copied().filter(|v| v.is_finite()).collect();
            dropped += vals.len() - finite.len();
            if finite.is_empty() {
                continue;
            }
            let Some(stats) = BoxStats::from_unsorted(groups.len() as f64, &mut finite) else {
                continue;
            };
            let mut outliers = stats.outliers_low;
            outliers.extend(stats.outliers_high);
            groups.push(BoxGroup {
                name,
                min: stats.whisker_low,
                q1: stats.q1,
                median: stats.q2,
                q3: stats.q3,
                max: stats.whisker_high,
                outliers,
            });
        }
        if groups.is_empty() {
            return Err(KernelError::new("Values contains only NaN or infinite values."));
        }
        let mut status =
            if groups.len() == 1 { "1 group".into() } else { format!("{} groups", groups.len()) };
        if dropped > 0 {
            status.push_str(&format!(" · {dropped} non-finite ignored"));
        }
        let chart = ChartData::Box { meta, groups };
        emit_chart(ctx, &chart, &status)
    }
}

pub fn entries() -> Vec<Entry> {
    vec![
        entry::<LineChart>("LineChart"),
        entry::<ScatterChart>("ScatterChart"),
        entry::<BarChart>("BarChart"),
        entry::<HistogramChart>("HistogramChart"),
        entry::<HeatmapChart>("HeatmapChart"),
        entry::<BoxChart>("BoxChart"),
    ]
}
