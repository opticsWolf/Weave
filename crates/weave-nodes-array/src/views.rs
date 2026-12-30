// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The dynamic nodes' facts and structures (V6 `axis_facts.py` and the
//! `facts` / `structure` of `array.py`, `range_nd.py` and `slicer.py`),
//! and the view nodes: the array slicer and the table view.

use serde_json::{Value as Json, json};
use weave_core::kernels::Entry;
use weave_core::node::{Context, Hooks, Kernel, KernelError, KernelOutput};
use weave_core::value::{Value, ValueMap};

use crate::math::{input, shape_status};
use crate::nd::{Nd, strides};
use crate::{DynamicHooks, entry, get, out};

/// One row of [`AXIS`]: the class, the `axis` control's label, whether -1
/// (flat) is allowed, and the control and value the label is shown for.
type AxisFollows = (&'static str, &'static str, bool, Option<(&'static str, &'static str)>);

/// The classes whose `axis` control follows input `A`'s `ndim`
/// (`AxisFollowsInput`).
const AXIS: &[AxisFollows] = &[
    ("OneWayAnova", "Axis (-1 = flat)", true, None),
    ("AxisStatistics", "Axis (-1 = flat)", true, None),
    ("IqrFilter", "Axis (-1 = flat)", true, None),
    ("MovingAverage", "Axis (-1 = flat)", true, None),
    ("CleanNaN", "Compute Axis (-1 = flat)", true, None),
    ("NormalityTest", "Axis (-1 = flat)", true, Some(("op", "dagostino_k2"))),
    ("RollingWindow", "Axis (-1 = flat)", true, None),
    ("TTest", "Axis (-1 = flat)", true, None),
    ("UniqueValues", "Axis", false, Some(("axis_mode", "specific_axis"))),
    ("ZScoreFilter", "Axis (-1 = flat)", true, None),
];

/// The most dimensions the array and N-D range nodes build.
const MAX_DIMS: i64 = 8;

/// The most extra series inputs `LineChart` adds beyond `y`.
const MAX_EXTRA_SERIES: i64 = 7;

/// `clamp_dims`: `int(value)` held to `1..=8`, 1 when that fails.
pub fn clamp_dims(v: &Value) -> usize {
    weave_stdlib::py::int_for("Dims", v).map(|n| n.clamp(1, MAX_DIMS)).unwrap_or(1) as usize
}

/// Extra series count for `LineChart`, held to `0..=7`.
pub fn clamp_extra_series(v: &Value) -> usize {
    weave_stdlib::py::int_for("Extra series", v).map(|n| n.clamp(0, MAX_EXTRA_SERIES)).unwrap_or(0) as usize
}

/// `np.ndim(A)` held to at least 1, 1 when it cannot be read.
fn ndim_fact(v: &Value) -> usize {
    match v {
        Value::None => 1,
        v => Nd::from_value(v).map(|a| a.ndim().max(1)).unwrap_or(1),
    }
}

/// The facts of dynamic class *kind* for *values*.
pub fn facts(kind: &str, values: &ValueMap) -> Json {
    match kind {
        "ArrayCreate" | "ArrayRangeND" => json!({"dims": clamp_dims(get(values, "dims"))}),
        "LineChart" => json!({"extra_series": clamp_extra_series(get(values, "series_count"))}),
        "ArraySlice" => {
            let shape = match get(values, "A") {
                Value::None => Vec::new(),
                v => Nd::from_value(v).map(|a| a.shape).unwrap_or_default(),
            };
            json!({ "shape": shape })
        }
        "SplitArray" => crate::arrange::split_facts(values),
        "JoinArrays" => crate::arrange::join_facts(values),
        k if AXIS.iter().any(|a| a.0 == k) => json!({"ndim": ndim_fact(get(values, "A"))}),
        other => panic!("{other} is not a dynamic weave-nodes-array class"),
    }
}

fn show_when(c: &mut Json, when: Option<(&str, &str)>) {
    if let Some((control, value)) = when {
        c["show_when"] = json!({"control": control, "values": [value]});
    }
}

/// An `Int` control as V6 serializes it.
fn int_control(
    name: &str,
    label: &str,
    default: i64,
    min: i64,
    max: i64,
    when: Option<(&str, &str)>,
) -> Json {
    let mut c = json!({
        "datatype": "int", "debounce_ms": 0, "default": default, "description": "", "kind": "int",
        "label": label, "maximum": max, "minimum": min, "name": name, "persisted": true,
        "role": "INTERNAL", "step": 1, "suffix": "",
    });
    show_when(&mut c, when);
    c
}

/// A `Float` control (two decimals) as V6 serializes it.
fn float_control(name: &str, default: f64, min: f64, max: f64, when: Option<(&str, &str)>) -> Json {
    let mut c = json!({
        "datatype": "float", "debounce_ms": 0, "decimals": 2, "default": default, "description": "",
        "kind": "float", "label": name, "maximum": max, "minimum": min, "name": name, "persisted": true,
        "role": "INTERNAL", "step": 1.0, "suffix": "",
    });
    show_when(&mut c, when);
    c
}

/// The control for a range's step; a negative one counts down.
fn step_control(name: &str, when: Option<(&str, &str)>) -> Json {
    let mut c = float_control(name, 1.0, -1e9, 1e9, when);
    c["decimals"] = json!(4);
    c["step"] = json!(0.1);
    c
}

fn port(name: &str, datatype: &str) -> Json {
    json!({"type": datatype, "description": "", "name": name})
}

const SLICE_MODES: [(&str, &str); 3] = [("all", "All (:)"), ("index", "Index"), ("slice", "Slice")];

/// The V6 structure of dynamic class *kind* for *facts*.
pub fn structure(kind: &str, facts: &Json) -> Json {
    let dims = || facts.get("dims").and_then(Json::as_u64).unwrap_or(1).clamp(1, MAX_DIMS as u64);
    match kind {
        "LineChart" => {
            let n =
                facts.get("extra_series").and_then(Json::as_u64).unwrap_or(0).min(MAX_EXTRA_SERIES as u64);
            let inputs: Vec<Json> = (0..n)
                .map(|i| {
                    json!({
                        "type": "ndarray",
                        "required": false,
                        "description": format!("Extra Y series {}.", i + 2),
                        "name": format!("y{}", i + 2),
                    })
                })
                .collect();
            json!({"inputs": inputs, "outputs": [], "controls": []})
        }
        "ArrayCreate" => {
            let n = dims();
            json!({
                "inputs": (0..n).map(|d| port(&format!("dim_{d}"), "int")).collect::<Vec<_>>(),
                "outputs": [],
                "controls": (0..n).map(|d| int_control(&format!("dim_{d}"), &format!("Dim {d}"), 3, 1, 9999, None)).collect::<Vec<_>>(),
            })
        }
        "ArrayRangeND" => {
            let (mut inputs, mut controls) = (Vec::new(), Vec::new());
            for d in 0..dims() {
                let (start, stop, step, num) =
                    (format!("Start {d}"), format!("Stop {d}"), format!("Step {d}"), format!("Num {d}"));
                inputs.extend([
                    port(&start, "float"),
                    port(&stop, "float"),
                    port(&step, "float"),
                    port(&num, "int"),
                ]);
                controls.extend([
                    json!({"kind": "heading", "text": format!("Dimension {d}")}),
                    float_control(&start, 0.0, -1e9, 1e9, None),
                    float_control(&stop, 10.0, -1e9, 1e9, None),
                    step_control(&step, Some(("gen_mode", "arange"))),
                    int_control(&num, &num, 10, 2, 9999, Some(("gen_mode", "linspace"))),
                ]);
            }
            json!({"inputs": inputs, "outputs": [], "controls": controls})
        }
        "ArraySlice" => {
            let mut controls = Vec::new();
            let shape: Vec<i64> = facts
                .get("shape")
                .and_then(Json::as_array)
                .map(|s| s.iter().filter_map(Json::as_i64).collect())
                .unwrap_or_default();
            for (d, size) in shape.into_iter().enumerate() {
                let mode = format!("mode_{d}");
                let when = Some((mode.as_str(), "index"));
                let slice = Some((mode.as_str(), "slice"));
                controls.extend([
                    json!({"kind": "heading", "text": format!("Dimension {d}")}),
                    json!({
                        "datatype": "string", "debounce_ms": 0, "default": SLICE_MODES[0].0, "description": "",
                        "kind": "choice", "label": format!("Dim {d} Mode"), "name": mode,
                        "options": SLICE_MODES.iter().map(|(value, label)| json!({"label": label, "value": value})).collect::<Vec<_>>(),
                        "persisted": true, "role": "INTERNAL",
                    }),
                    int_control(&format!("idx_{d}"), &format!("Dim {d} Index"), 0, -size, (size - 1).max(0), when),
                    int_control(&format!("start_{d}"), &format!("Dim {d} Start"), 0, -size, size, slice),
                    // Exclusive stop needs -(size + 1) to reverse a full axis with a negative step.
                    int_control(&format!("stop_{d}"), &format!("Dim {d} Stop"), size, -(size + 1), size, slice),
                    int_control(&format!("step_{d}"), &format!("Dim {d} Step"), 1, -size, size, slice),
                ]);
            }
            json!({"inputs": [], "outputs": [], "controls": controls})
        }
        "SplitArray" => crate::arrange::split_structure(facts),
        "JoinArrays" => crate::arrange::join_structure(facts),
        k => {
            let (_, label, flat, when) = *AXIS
                .iter()
                .find(|a| a.0 == k)
                .unwrap_or_else(|| panic!("{k} is not a dynamic weave-nodes-array class"));
            let ndim = facts.get("ndim").and_then(Json::as_i64).unwrap_or(1);
            let low = if flat { -1 } else { 0 };
            json!({"inputs": [], "outputs": [], "controls": [int_control("axis", label, low, low, (ndim - 1).max(0), when)]})
        }
    }
}

// --- slicer -----------------------------------------------------------------

/// One index of a NumPy basic index: an integer or a slice.
enum Ix {
    At(i64),
    Range(i64, i64, i64),
}

/// Python's `slice(start, stop, step).indices(n)` as the positions taken.
fn slice_positions(start: i64, stop: i64, step: i64, n: i64) -> Vec<usize> {
    let clamp = |v: i64, lo: i64, hi: i64| {
        let v = if v < 0 { v + n } else { v };
        v.clamp(lo, hi)
    };
    let mut out = Vec::new();
    if step > 0 {
        let (mut i, stop) = (clamp(start, 0, n), clamp(stop, 0, n));
        while i < stop {
            out.push(i as usize);
            i = i.saturating_add(step);
        }
    } else {
        let (mut i, stop) = (clamp(start, -1, n - 1), clamp(stop, -1, n - 1));
        while i > stop {
            out.push(i as usize);
            i = i.saturating_add(step);
        }
    }
    out
}

/// `a[index]` for a basic index of one entry per axis.
fn index(a: &Nd, ix: &[Ix]) -> Result<Nd, String> {
    let mut per_axis: Vec<Vec<usize>> = Vec::new();
    let mut shape = Vec::new();
    for (axis, (i, n)) in ix.iter().zip(&a.shape).enumerate() {
        let n = *n as i64;
        match i {
            Ix::At(k) => {
                let p = if *k < 0 { k + n } else { *k };
                if !(0..n).contains(&p) {
                    return Err(format!("Index {k} is out of bounds for axis {axis} of length {n}."));
                }
                per_axis.push(vec![p as usize]);
            }
            Ix::Range(start, stop, step) => {
                let pos = slice_positions(*start, *stop, *step, n);
                shape.push(pos.len());
                per_axis.push(pos);
            }
        }
    }
    let st = strides(&a.shape);
    let mut flat = vec![0usize];
    for (axis, pos) in per_axis.iter().enumerate() {
        let s = st[axis];
        flat = flat.iter().flat_map(|base| pos.iter().map(move |p| base + p * s)).collect();
    }
    Ok(a.take(&flat, shape))
}

/// `int(v or default)` with the control's visible *label* in any error message.
fn int_or(label: &str, v: &Value, default: i64) -> Result<i64, String> {
    if weave_stdlib::py::truthy(v) { weave_stdlib::py::int_for(label, v) } else { Ok(default) }
}

/// `ArraySlice`: an index or a slice per dimension.
#[derive(Default)]
pub struct Slicer;
impl Kernel for Slicer {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        use weave_core::value::Value as V;
        if ctx.is_cancelled() {
            return Ok(KernelOutput::Map(ValueMap::new()));
        }
        let result = (|| -> Result<Option<Nd>, String> {
            let Some(a) = input(inputs, "A")? else { return Ok(None) };
            let mut ix = Vec::new();
            for (d, size) in a.shape.iter().enumerate() {
                let mode = crate::get_str(inputs, &format!("mode_{d}"), "all");
                ix.push(match mode.as_str() {
                    "index" => {
                        Ix::At(int_or(&format!("Dim {d} Index"), get(inputs, &format!("idx_{d}")), 0)?)
                    }
                    "slice" => {
                        let start = int_or(&format!("Dim {d} Start"), get(inputs, &format!("start_{d}")), 0)?;
                        let stop = match get(inputs, &format!("stop_{d}")) {
                            V::None => *size as i64,
                            v => weave_stdlib::py::int_for(&format!("Dim {d} Stop"), v)?,
                        };
                        let step = match get(inputs, &format!("step_{d}")) {
                            V::None => 1,
                            v => weave_stdlib::py::int_for(&format!("Dim {d} Step"), v)?,
                        };
                        if step == 0 {
                            return Err(format!("Dim {d} Step cannot be zero."));
                        }
                        Ix::Range(start, stop, step)
                    }
                    _ => Ix::Range(0, *size as i64, 1),
                });
            }
            index(&a, &ix).map(Some)
        })();
        match result {
            Ok(None) => {
                ctx.display("status", "Waiting for input...");
                out([("result", V::None)])
            }
            Ok(Some(r)) => {
                ctx.display("status", shape_status(&r, false));
                // `A[()]` of a 0-d array is a NumPy scalar.
                out([("result", crate::math::scalar_value(&r, r.ndim() == 0))])
            }
            Err(e) => Err(KernelError::new(e)),
        }
    }
    fn hooks(&self) -> Option<std::sync::Arc<dyn Hooks>> {
        Some(std::sync::Arc::new(DynamicHooks("ArraySlice")))
    }
}

pub fn entries() -> Vec<Entry> {
    vec![entry::<Slicer>("ArraySlice")]
}
