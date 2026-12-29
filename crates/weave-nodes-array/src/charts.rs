// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The six built-in Display / Chart nodes: `LineChart`, `ScatterChart`,
//! `BarChart`, `HistogramChart`, `HeatmapChart` and `BoxChart`.
//!
//! Each node validates its inputs strictly (accepting ints, floats and bools;
//! rejecting complex numbers and text with a plain-English message that names
//! the port's visible label), reduces very large datasets deterministically
//! with a status note that says how many points or cells were kept, validates
//! the result with [`ChartData::parse`], outputs the chart dictionary on port
//! `chart`, and displays the same dictionary in its `chart_view` display control.

use std::sync::Arc;

use lace_viz::d3::decimate::{grid_bin_2d_indices, lttb_indices};
use lace_viz::px::BoxStats;
use weave_core::chart::{
    BarSeriesData, BarStackMode, BoxGroup, COLOR_SCALES, ChartData, ChartMeta, ChartScale, LineSeries,
};
use weave_core::kernels::Entry;
use weave_core::node::{Context, Hooks, Kernel, KernelError, KernelOutput};
use weave_core::value::{Value, ValueMap};

use crate::analysis::{Sample, histogram_capped};
use crate::nd::{Data, Nd};
use crate::{DynamicHooks, entry, get_i64, get_str, out};

/// Maximum points emitted per line chart (sum across series) or scatter plot.
const MAX_POINTS: usize = 4_000;
/// Maximum series drawn by a single Line Chart or Bar Chart.
const MAX_SERIES: usize = 32;
/// Maximum bars (categories) allowed in a Bar Chart.
const MAX_BARS: usize = 500;
/// Maximum bins drawn by a Histogram Chart.
const MAX_HIST_BINS: usize = 1_000;
/// Threshold above which a heatmap is block-averaged.
const MAX_HEATMAP_CELLS: usize = 10_000;
/// Maximum width or height (in cells) after heatmap block averaging.
const MAX_HEATMAP_SIDE: usize = 100;
/// Maximum groups drawn by a Box Plot.
const MAX_BOX_GROUPS: usize = 200;
/// Maximum outliers kept per group in a Box Plot (always the outermost ones).
const MAX_OUTLIERS_PER_GROUP: usize = 500;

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

fn plural(n: usize, one: &str, many: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{} {many}", format_count(n)) }
}

fn read_opt_str(inputs: &ValueMap, name: &str) -> Option<String> {
    let s = get_str(inputs, name, "").trim().to_string();
    (!s.is_empty()).then_some(s)
}

fn parse_series_names(inputs: &ValueMap) -> Vec<String> {
    get_str(inputs, "series_names", "").split(',').map(|s| s.trim().to_string()).collect()
}

fn apply_series_names(series: &mut [(String, Vec<f64>)], names: &[String]) {
    for (i, (default_name, _)) in series.iter_mut().enumerate() {
        if let Some(custom) = names.get(i)
            && !custom.is_empty()
        {
            *default_name = custom.clone();
        }
    }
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
        Err(format!("Colour scale '{s}' is not supported."))
    }
}

fn read_meta(inputs: &ValueMap, has_x_scale: bool, has_y_scale: bool) -> Result<ChartMeta, String> {
    Ok(ChartMeta {
        title: read_opt_str(inputs, "title"),
        x_label: read_opt_str(inputs, "x_label"),
        y_label: read_opt_str(inputs, "y_label"),
        x_scale: if has_x_scale { read_scale(inputs, "x_scale", "X scale")? } else { ChartScale::Linear },
        y_scale: if has_y_scale { read_scale(inputs, "y_scale", "Y scale")? } else { ChartScale::Linear },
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
        _ => Err(format!("{label} must contain numbers, got {}.", short_val(v))),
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

fn columns_to_series(rows: usize, cols: usize, flat: &[f64], max_series: usize) -> Vec<(String, Vec<f64>)> {
    let keep = cols.min(max_series);
    let mut out = Vec::with_capacity(keep);
    for c in 0..keep {
        let mut col = Vec::with_capacity(rows);
        for r in 0..rows {
            col.push(flat[r * cols + c]);
        }
        out.push((format!("Col {}", c + 1), col));
    }
    out
}

/// Named series list plus the original count before capping.
type SeriesList = (Vec<(String, Vec<f64>)>, usize);

/// Reads 1 or more named series from `y`: a 1-D array/list gives one series,
/// a 2-D array or list of lists gives one series per column (`Col 1`, ...).
/// Returns `(series, original_series_count)`.
fn read_y_series(v: &Value, label: &str, max_series: usize) -> Result<SeriesList, String> {
    match v {
        Value::Array(arr) => {
            let nd = Nd::from_array(arr);
            if matches!(nd.data, Data::Complex(_)) {
                return Err(format!("{label} cannot contain complex numbers."));
            }
            match nd.ndim() {
                0 | 1 => Ok((vec![(label.to_string(), nd.to_f64())], 1)),
                2 => {
                    let (rows, cols) = (nd.shape[0], nd.shape[1]);
                    if cols == 0 {
                        return Err(format!("{label} has no columns to plot."));
                    }
                    let flat = nd.to_f64();
                    Ok((columns_to_series(rows, cols, &flat, max_series), cols))
                }
                n => Err(format!("{label} must be 1-D or 2-D, got {n}-D.")),
            }
        }
        Value::List(items)
            if !items.is_empty() && items.iter().all(|x| matches!(x, Value::List(_) | Value::Array(_))) =>
        {
            let mut width = None;
            let mut flat = Vec::new();
            for (r, row_v) in items.iter().enumerate() {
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
            let cols = width.unwrap_or(0);
            if cols == 0 {
                return Err(format!("{label} has no columns to plot."));
            }
            Ok((columns_to_series(items.len(), cols, &flat, max_series), cols))
        }
        Value::List(_) | Value::Bool(_) | Value::Int(_) | Value::Float(_) => {
            Ok((vec![(label.to_string(), read_real_1d(v, label)?)], 1))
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

/// Replaces non-positive finite values with `NaN` for log scales.
/// Returns the count of newly omitted non-positive values.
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

struct DecimatedLine {
    x: Vec<f64>,
    y: Vec<f64>,
    /// True when fragmented runs fell back to block min/max reduction (short gaps hidden).
    block_reduced: bool,
}

/// Block-reduces a fragmented line series keeping each block's lowest and
/// highest finite point in original index order, inserting one gap marker for
/// any run of one or more empty blocks so long gaps are never bridged.
/// Guarantees `out.len() <= budget`.
fn decimate_line_by_blocks(x: &[f64], y: &[f64], budget: usize, ctx: &Context) -> Option<DecimatedLine> {
    let n_blocks = (budget / 2).max(1);
    let len = y.len();
    let mut blocks: Vec<Option<[(usize, f64); 2]>> = Vec::with_capacity(n_blocks);
    for b in 0..n_blocks {
        if b % 64 == 0 && ctx.is_cancelled() {
            return None;
        }
        let i0 = b * len / n_blocks;
        let i1 = ((b + 1) * len / n_blocks).max(i0 + 1).min(len);
        if i0 >= len {
            break;
        }
        let mut lo: Option<(usize, f64)> = None;
        let mut hi: Option<(usize, f64)> = None;
        for i in i0..i1 {
            if x[i].is_finite() && y[i].is_finite() {
                let v = y[i];
                if lo.is_none_or(|(_, lv)| v < lv) {
                    lo = Some((i, v));
                }
                if hi.is_none_or(|(_, hv)| v > hv) {
                    hi = Some((i, v));
                }
            }
        }
        let entry = match (lo, hi) {
            (Some(a), Some(b)) if a.0 <= b.0 => Some([a, b]),
            (Some(a), Some(b)) => Some([b, a]),
            _ => None,
        };
        blocks.push(entry);
    }
    // Count how many gap markers separate runs of non-empty blocks.
    let mut has_data = false;
    let mut in_gap = false;
    let mut gap_count = 0usize;
    let mut data_blocks = 0usize;
    for blk in &blocks {
        match blk {
            Some(_) => {
                if has_data && in_gap {
                    gap_count += 1;
                }
                has_data = true;
                in_gap = false;
                data_blocks += 1;
            }
            None => {
                if has_data {
                    in_gap = true;
                }
            }
        }
    }
    if data_blocks == 0 {
        return Some(DecimatedLine { x: vec![x[0]], y: vec![f64::NAN], block_reduced: true });
    }
    // Emit both extrema per block while budget allows; fall back to one point per block if tight.
    let two_per_block = data_blocks * 2 + gap_count <= budget;
    let mut out_x = Vec::with_capacity(budget.min(len));
    let mut out_y = Vec::with_capacity(budget.min(len));
    has_data = false;
    in_gap = false;
    for blk in blocks {
        match blk {
            Some([p0, p1]) => {
                if has_data && in_gap {
                    if out_x.len() >= budget {
                        break;
                    }
                    out_x.push(f64::NAN);
                    out_y.push(f64::NAN);
                }
                if out_x.len() < budget {
                    out_x.push(x[p0.0]);
                    out_y.push(y[p0.0]);
                }
                if two_per_block && p1.0 != p0.0 && out_x.len() < budget {
                    out_x.push(x[p1.0]);
                    out_y.push(y[p1.0]);
                }
                has_data = true;
                in_gap = false;
            }
            None => {
                if has_data {
                    in_gap = true;
                }
            }
        }
    }
    Some(DecimatedLine { x: out_x, y: out_y, block_reduced: true })
}

/// Reduces a line series to at most `budget` emitted entries (including gap
/// markers) while keeping `NaN` gaps intact when the number of runs fits.
/// When there are more runs than the budget allows, reduces by blocks keeping
/// each block's lowest and highest finite point.
fn decimate_line_with_gaps(x: &[f64], y: &[f64], budget: usize, ctx: &Context) -> Option<DecimatedLine> {
    if y.len() <= budget {
        return Some(DecimatedLine { x: x.to_vec(), y: y.to_vec(), block_reduced: false });
    }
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
        return Some(DecimatedLine { x: vec![x[0]], y: vec![f64::NAN], block_reduced: false });
    }
    // If every other point is missing (many tiny runs), collapse via min/max blocks.
    let gap_slots = runs.len().saturating_sub(1);
    if runs.len() > budget / 3 || gap_slots >= budget {
        return decimate_line_by_blocks(x, y, budget, ctx);
    }
    let data_budget = budget.saturating_sub(gap_slots);
    if finite_total <= data_budget {
        // Only redundant NaNs inflated `y.len()`; emit every finite point with single gap markers.
        let mut out_x = Vec::with_capacity(finite_total + gap_slots);
        let mut out_y = Vec::with_capacity(finite_total + gap_slots);
        for (ri, &(a, b)) in runs.iter().enumerate() {
            if ri > 0 {
                out_x.push(f64::NAN);
                out_y.push(f64::NAN);
            }
            out_x.extend_from_slice(&x[a..b]);
            out_y.extend_from_slice(&y[a..b]);
        }
        return Some(DecimatedLine { x: out_x, y: out_y, block_reduced: false });
    }
    // Strictly distribute `data_budget` across runs so total emitted <= budget.
    let mut alloc: Vec<usize> = runs
        .iter()
        .map(|&(a, b)| {
            let len = b - a;
            let share = ((len as f64 / finite_total as f64) * data_budget as f64).floor() as usize;
            share.max(len.min(1))
        })
        .collect();
    let mut used: usize = alloc.iter().sum();
    // Trim excess if minimums pushed us over `data_budget`.
    while used > data_budget {
        if let Some(slot) = alloc.iter_mut().max().filter(|v| **v > 1) {
            *slot -= 1;
            used -= 1;
        } else {
            return decimate_line_by_blocks(x, y, budget, ctx);
        }
    }
    // Give leftover slots to the largest runs that still have room.
    let mut remaining = data_budget - used;
    while remaining > 0 {
        let mut gave = false;
        for (i, &(a, b)) in runs.iter().enumerate() {
            if remaining == 0 {
                break;
            }
            if alloc[i] < b - a {
                alloc[i] += 1;
                remaining -= 1;
                gave = true;
            }
        }
        if !gave {
            break;
        }
    }
    let mut out_x = Vec::with_capacity(budget);
    let mut out_y = Vec::with_capacity(budget);
    for (ri, (&(a, b), run_budget)) in runs.iter().zip(alloc).enumerate() {
        if ctx.is_cancelled() {
            return None;
        }
        if ri > 0 {
            out_x.push(f64::NAN);
            out_y.push(f64::NAN);
        }
        let len = b - a;
        if len <= run_budget {
            out_x.extend_from_slice(&x[a..b]);
            out_y.extend_from_slice(&y[a..b]);
        } else if run_budget <= 2 {
            out_x.push(x[a]);
            out_y.push(y[a]);
            if run_budget == 2 {
                out_x.push(x[b - 1]);
                out_y.push(y[b - 1]);
            }
        } else {
            let idx = lttb_indices(&x[a..b], &y[a..b], run_budget);
            for k in idx {
                out_x.push(x[a + k]);
                out_y.push(y[a + k]);
            }
        }
    }
    Some(DecimatedLine { x: out_x, y: out_y, block_reduced: false })
}

fn emit_chart(ctx: &mut Context, chart: &ChartData, status: &str) -> Result<KernelOutput, KernelError> {
    let json = chart.to_json();
    // Every node verifies its own output against the strict reader.
    ChartData::parse(&json).map_err(|e| KernelError::new(format!("Generated invalid chart: {e}")))?;
    let val = Value::from_json(&json);
    if !matches!(val, Value::Map(_)) {
        return Err(KernelError::new("Generated chart must be a dictionary."));
    }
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
        let extra_count = get_i64(inputs, "series_count", "Extra series", 0)
            .map_err(KernelError::new)?
            .clamp(0, 7) as usize;
        let custom_names = parse_series_names(inputs);

        let mut x_missing = 0usize;
        let mut x_log_dropped = 0usize;
        let x_opt = match inputs.get("x") {
            Some(v) if !matches!(v, Value::None) => {
                let mut xs = read_real_1d(v, "X").map_err(KernelError::new)?;
                if xs.is_empty() {
                    return Err(KernelError::new("X is empty."));
                }
                x_missing = xs.iter().filter(|v| !v.is_finite()).count();
                x_log_dropped = filter_log_in_place(&mut xs, meta.x_scale);
                if all_nan(&xs) {
                    let reason = if x_log_dropped > 0 {
                        format!(
                            "No positive X values left for log scale ({} omitted).",
                            plural(x_log_dropped, "point", "points")
                        )
                    } else {
                        "X contains no valid numeric values.".into()
                    };
                    return Err(KernelError::new(reason));
                }
                Some(xs)
            }
            _ => None,
        };

        let (mut raw_series, mut total_series_in) =
            read_y_series(y_val, "Y", MAX_SERIES).map_err(KernelError::new)?;
        for i in 0..extra_count {
            let port = format!("y{}", i + 2);
            let label = format!("Y{}", i + 2);
            if let Some(ev) = inputs.get(&port)
                && !matches!(ev, Value::None)
            {
                let ys = read_real_1d(ev, &label).map_err(KernelError::new)?;
                total_series_in += 1;
                if raw_series.len() < MAX_SERIES {
                    raw_series.push((label, ys));
                }
            }
        }
        apply_series_names(&mut raw_series, &custom_names);

        let series_truncated = total_series_in > raw_series.len();
        let mut out_series = Vec::with_capacity(raw_series.len());
        let mut total_finite_in = 0usize;
        let mut total_shown = 0usize;
        let mut missing_values = x_missing;
        let mut log_dropped = x_log_dropped;
        let mut skipped_series = 0usize;
        let mut any_block_reduced = false;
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
            missing_values += ys.iter().filter(|v| !v.is_finite()).count();
            log_dropped += filter_log_in_place(&mut ys, meta.y_scale);
            let xs = x_opt.clone().unwrap_or_else(|| (0..ys.len()).map(|i| i as f64).collect());
            let valid_here = xs.iter().zip(&ys).filter(|(a, b)| a.is_finite() && b.is_finite()).count();
            if valid_here == 0 {
                skipped_series += 1;
                continue;
            }
            total_finite_in += valid_here;
            let Some(DecimatedLine { x: dx, y: dy, block_reduced }) =
                decimate_line_with_gaps(&xs, &ys, per_series_budget, ctx)
            else {
                return cancelled();
            };
            any_block_reduced |= block_reduced;
            let kept_here = dx.iter().zip(&dy).filter(|(a, b)| a.is_finite() && b.is_finite()).count();
            total_shown += kept_here;
            let x_out = (x_opt.is_some() || dy.len() != ys.len()).then_some(dx);
            out_series.push(LineSeries { name: Some(name), x: x_out, y: dy });
        }

        if out_series.is_empty() || total_shown == 0 {
            let reason = if log_dropped > 0 {
                format!(
                    "No positive points left for log scale ({} omitted).",
                    plural(log_dropped, "point", "points")
                )
            } else {
                "No valid numeric points to plot.".into()
            };
            return Err(KernelError::new(reason));
        }

        let mut parts = Vec::new();
        if total_shown < total_finite_in {
            parts.push(format!(
                "Showing {} of {} {}",
                format_count(total_shown),
                format_count(total_finite_in),
                if total_finite_in == 1 { "point" } else { "points" }
            ));
        } else {
            parts.push(plural(total_shown, "point", "points"));
        }
        if series_truncated {
            parts.push(format!(
                "showing {} of {} series",
                format_count(out_series.len() + skipped_series),
                format_count(total_series_in)
            ));
        } else if out_series.len() > 1 {
            parts.push(format!("{} series", out_series.len()));
        }
        if skipped_series > 0 {
            parts.push(format!("{} skipped (no valid values)", plural(skipped_series, "series", "series")));
        }
        if any_block_reduced {
            parts.push("short gaps hidden".to_string());
        }
        if missing_values > 0 {
            parts.push(format!("{} missing", plural(missing_values, "value", "values")));
        }
        if log_dropped > 0 {
            parts.push(format!(
                "{} omitted for log scale",
                plural(log_dropped, "non-positive point", "non-positive points")
            ));
        }
        let chart = ChartData::Line { meta, series: out_series, show_points };
        emit_chart(ctx, &chart, &parts.join(" · "))
    }

    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(DynamicHooks("LineChart")))
    }
}

// --- ScatterChart -----------------------------------------------------------

/// Grid-decimate points first (using log coordinates on log axes) so rare
/// points and outliers stay visible, then fill the remaining budget up to
/// `max_points` with an evenly spaced deterministic rule.
fn decimate_scatter(
    xs: &[f64],
    ys: &[f64],
    x_scale: ChartScale,
    y_scale: ChartScale,
    max_points: usize,
) -> Vec<usize> {
    let n = xs.len();
    if n <= max_points {
        return (0..n).collect();
    }
    let gx: Vec<f64> =
        if x_scale == ChartScale::Log { xs.iter().map(|v| v.log10()).collect() } else { xs.to_vec() };
    let gy: Vec<f64> =
        if y_scale == ChartScale::Log { ys.iter().map(|v| v.log10()).collect() } else { ys.to_vec() };
    let mut keep = grid_bin_2d_indices(&gx, &gy, None, None, max_points);
    if keep.len() < max_points {
        let mut chosen = vec![false; n];
        for &idx in &keep {
            chosen[idx] = true;
        }
        let remaining: Vec<usize> = (0..n).filter(|&i| !chosen[i]).collect();
        let need = (max_points - keep.len()).min(remaining.len());
        let rem_len = remaining.len() as u128;
        let need_u = need as u128;
        for k in 0..need {
            let pos = (k as u128 * rem_len / need_u) as usize;
            keep.push(remaining[pos]);
        }
    }
    keep.sort_unstable();
    keep.truncate(max_points);
    keep
}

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
        let color_raw = match inputs.get("colour") {
            Some(v) if !matches!(v, Value::None) => {
                let c = read_real_1d(v, "Colour").map_err(KernelError::new)?;
                if c.len() != xs_raw.len() {
                    return Err(KernelError::new(format!(
                        "Colour has length {} but X has length {}.",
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
        let mut missing = 0usize;
        let mut log_dropped = 0usize;
        for i in 0..total_in {
            if i % 32_768 == 0 && ctx.is_cancelled() {
                return cancelled();
            }
            let (dx, dy) = (xs_raw[i], ys_raw[i]);
            if !dx.is_finite() || !dy.is_finite() {
                missing += 1;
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
                format!(
                    "No positive points left for log scale ({} omitted).",
                    plural(log_dropped, "point", "points")
                )
            } else {
                "No valid numeric points to plot.".into()
            };
            return Err(KernelError::new(reason));
        }
        let valid_count = xs.len();
        let (out_x, out_y, out_c) = if valid_count > MAX_POINTS {
            let keep = decimate_scatter(&xs, &ys, meta.x_scale, meta.y_scale, MAX_POINTS);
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
        if shown < valid_count {
            parts.push(format!(
                "Showing {} of {} {}",
                format_count(shown),
                format_count(valid_count),
                if valid_count == 1 { "point" } else { "points" }
            ));
        } else {
            parts.push(plural(shown, "point", "points"));
        }
        if missing > 0 {
            parts.push(format!("{} missing", plural(missing, "value", "values")));
        }
        if log_dropped > 0 {
            parts.push(format!(
                "{} omitted for log scale",
                plural(log_dropped, "non-positive point", "non-positive points")
            ));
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
                    "Bar mode must be 'grouped' or 'stacked', got '{other}'."
                )));
            }
        };
        if mode == BarStackMode::Stacked && meta.y_scale == ChartScale::Log {
            return Err(KernelError::new(
                "Stacked bars cannot use a logarithmic Y scale because stacked parts do not add up on a log axis. Choose linear Y scale or side by side mode.",
            ));
        }
        let custom_names = parse_series_names(inputs);
        let (mut raw_series, total_series_in) =
            read_y_series(vv, "Values", MAX_SERIES).map_err(KernelError::new)?;
        apply_series_names(&mut raw_series, &custom_names);
        let n_cats = raw_series[0].1.len();
        if n_cats == 0 {
            return Err(KernelError::new("Values is empty."));
        }
        if n_cats > MAX_BARS {
            return Err(KernelError::new(format!(
                "Bar Chart supports at most {} bars, got {}. Use Line Chart or Histogram Chart for large data.",
                format_count(MAX_BARS),
                format_count(n_cats)
            )));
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

        let mut missing_values = 0usize;
        let mut log_dropped = 0usize;
        let mut finite_kept = 0usize;
        let mut series = Vec::with_capacity(raw_series.len());
        for (name, mut values) in raw_series.drain(..) {
            missing_values += values.iter().filter(|v| !v.is_finite()).count();
            log_dropped += filter_log_in_place(&mut values, meta.y_scale);
            finite_kept += values.iter().filter(|v| v.is_finite()).count();
            series.push(BarSeriesData { name: Some(name), values });
        }
        if finite_kept == 0 {
            let reason = if log_dropped > 0 {
                format!(
                    "No positive values left for log scale ({} omitted).",
                    plural(log_dropped, "value", "values")
                )
            } else {
                "No valid numeric values to plot.".into()
            };
            return Err(KernelError::new(reason));
        }
        let mut parts = vec![plural(n_cats, "bar", "bars")];
        if total_series_in > series.len() {
            parts.push(format!("showing {} of {} series", series.len(), format_count(total_series_in)));
        } else if series.len() > 1 {
            parts.push(format!("{} series", series.len()));
        }
        if missing_values > 0 {
            parts.push(format!("{} missing", plural(missing_values, "value", "values")));
        }
        if log_dropped > 0 {
            parts.push(format!(
                "{} omitted for log scale",
                plural(log_dropped, "non-positive value", "non-positive values")
            ));
        }
        let chart = ChartData::Bar { meta, labels, series, mode };
        emit_chart(ctx, &chart, &parts.join(" · "))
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
        let (counts, edges, capped_from) =
            histogram_capped(&sample, bins, None, MAX_HIST_BINS, true).map_err(KernelError::new)?;
        let bins_text = match capped_from {
            Some(req) => {
                format!(
                    "{}, the most a chart can show ({} asked for)",
                    plural(counts.len(), "bin", "bins"),
                    format_count(req)
                )
            }
            None => plural(counts.len(), "bin", "bins"),
        };
        let mut parts = vec![bins_text, plural(raw.len() - dropped, "value", "values")];
        if dropped > 0 {
            parts.push(format!("{} ignored", plural(dropped, "non-finite value", "non-finite values")));
        }
        let chart = ChartData::Histogram {
            meta,
            name: None,
            edges,
            counts: counts.into_iter().map(|c| c as f64).collect(),
        };
        emit_chart(ctx, &chart, &parts.join(" · "))
    }
}

// --- HeatmapChart -----------------------------------------------------------

struct DownsampledHeatmap {
    rows: usize,
    cols: usize,
    grid: Vec<Vec<f64>>,
    x_centers: Option<Vec<f64>>,
    y_centers: Option<Vec<f64>>,
}

fn downsample_heatmap(rows: usize, cols: usize, flat: &[f64], ctx: &Context) -> Option<DownsampledHeatmap> {
    let (tr, tc) = if rows * cols <= MAX_HEATMAP_CELLS {
        (rows, cols)
    } else {
        // Never average away a side that is already within the limit.
        (rows.min(MAX_HEATMAP_SIDE), cols.min(MAX_HEATMAP_SIDE))
    };
    if tr == rows && tc == cols {
        let mut out = Vec::with_capacity(rows);
        for r in 0..rows {
            if r % 64 == 0 && ctx.is_cancelled() {
                return None;
            }
            out.push(flat[r * cols..(r + 1) * cols].to_vec());
        }
        return Some(DownsampledHeatmap { rows, cols, grid: out, x_centers: None, y_centers: None });
    }
    let mut out = Vec::with_capacity(tr);
    let mut y_centers = Vec::with_capacity(tr);
    let mut x_centers = Vec::with_capacity(tc);
    for bc in 0..tc {
        let c0 = bc * cols / tc;
        let c1 = ((bc + 1) * cols / tc).max(c0 + 1).min(cols);
        x_centers.push(0.5 * (c0 as f64 + (c1 - 1) as f64));
    }
    for br in 0..tr {
        if ctx.is_cancelled() {
            return None;
        }
        let r0 = br * rows / tr;
        let r1 = ((br + 1) * rows / tr).max(r0 + 1).min(rows);
        y_centers.push(0.5 * (r0 as f64 + (r1 - 1) as f64));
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
    Some(DownsampledHeatmap {
        rows: tr,
        cols: tc,
        grid: out,
        x_centers: Some(x_centers),
        y_centers: Some(y_centers),
    })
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
        let Some(DownsampledHeatmap { rows: sr, cols: sc, grid, x_centers, y_centers }) =
            downsample_heatmap(rows, cols, &flat, ctx)
        else {
            return cancelled();
        };
        let status = if sr < rows || sc < cols {
            format!("Showing {sr}×{sc} of {rows}×{cols} cells")
        } else {
            let cell_word = if rows * cols == 1 { "cell" } else { "cells" };
            format!("{rows}×{cols} {cell_word}")
        };
        let chart = ChartData::Heatmap { meta, values: grid, x: x_centers, y: y_centers, color_scale: cs };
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
        let (raw_groups, total_groups_in): (Vec<(String, Vec<f64>)>, usize) = match vv {
            Value::List(items)
                if !items.is_empty()
                    && items.iter().all(|x| matches!(x, Value::List(_) | Value::Array(_))) =>
            {
                let total = items.len();
                let keep = total.min(MAX_BOX_GROUPS);
                let mut gs = Vec::with_capacity(keep);
                for (i, item) in items.iter().take(keep).enumerate() {
                    let vals =
                        read_real_1d(item, &format!("Values group {}", i + 1)).map_err(KernelError::new)?;
                    gs.push((format!("Group {}", i + 1), vals));
                }
                (gs, total)
            }
            _ => read_y_series(vv, "Values", MAX_BOX_GROUPS).map_err(KernelError::new)?,
        };
        if raw_groups.is_empty() {
            return Err(KernelError::new("Values is empty."));
        }
        let mut groups = Vec::with_capacity(raw_groups.len());
        let mut dropped = 0usize;
        let mut outliers_omitted = 0usize;
        let mut skipped_groups = 0usize;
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
                skipped_groups += 1;
                continue;
            }
            let Some(stats) = BoxStats::from_unsorted(groups.len() as f64, &mut finite) else {
                skipped_groups += 1;
                continue;
            };
            let mut outliers: Vec<f64> = stats.outliers_low;
            outliers.extend(stats.outliers_high);
            if outliers.len() > MAX_OUTLIERS_PER_GROUP {
                let (wlo, whi) = (stats.whisker_low, stats.whisker_high);
                outliers.sort_by(|a, b| {
                    let da = (wlo - a).max(a - whi).max(0.0);
                    let db = (wlo - b).max(b - whi).max(0.0);
                    db.total_cmp(&da)
                });
                outliers_omitted += outliers.len() - MAX_OUTLIERS_PER_GROUP;
                outliers.truncate(MAX_OUTLIERS_PER_GROUP);
                outliers.sort_by(|a, b| a.total_cmp(b));
            }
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
        let mut parts = if total_groups_in > MAX_BOX_GROUPS {
            vec![format!(
                "Showing {} of {} groups",
                format_count(groups.len()),
                format_count(total_groups_in)
            )]
        } else {
            vec![plural(groups.len(), "group", "groups")]
        };
        if skipped_groups > 0 {
            parts.push(format!("{} without values", plural(skipped_groups, "group", "groups")));
        }
        if outliers_omitted > 0 {
            parts.push(format!("{} omitted", plural(outliers_omitted, "outlier", "outliers")));
        }
        if dropped > 0 {
            parts.push(format!("{} ignored", plural(dropped, "non-finite value", "non-finite values")));
        }
        let chart = ChartData::Box { meta, groups };
        emit_chart(ctx, &chart, &parts.join(" · "))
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
