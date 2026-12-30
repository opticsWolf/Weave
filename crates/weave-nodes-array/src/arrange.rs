// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Taking an array apart along an axis, and putting arrays together.
//!
//! [`SplitArray`] cuts one array into 2 to 16 parts, evenly or at given
//! positions. [`JoinArrays`] puts 2 to 16 arrays end to end along an axis,
//! or stacks them along a new one.

use std::ops::Range;
use std::sync::Arc;

use serde_json::{Value as Json, json};
use weave_core::kernels::Entry;
use weave_core::node::{Context, Hooks, Kernel, KernelError, KernelOutput};
use weave_core::value::{Value, ValueMap};
use weave_stdlib::py;

use crate::math::{input, shape_status};
use crate::nd::{Nd, append_range, concatenate, shape_repr};
use crate::science::{cancelled, check_cancelled, finish};
use crate::{DynamicHooks, entry, get, get_i64, get_str, out};

/// The fewest and the most parts or arrays either node has.
const MIN_PARTS: usize = 2;
const MAX_PARTS: usize = 16;

/// How many parts or arrays the `count` control asks for.
fn clamp_count(values: &ValueMap) -> usize {
    match get(values, "count") {
        Value::None => MIN_PARTS,
        v => py::int_for("Count", v)
            .map_or(MIN_PARTS, |n| n.clamp(MIN_PARTS as i64, MAX_PARTS as i64) as usize),
    }
}

/// The facts of `SplitArray`: how many parts it has outputs for.
pub(crate) fn split_facts(values: &ValueMap) -> Json {
    let parts = if get_str(values, "mode", "equal") == "positions" {
        let cuts = position_entries(&get_str(values, "positions", "")).count();
        (cuts + 1).clamp(MIN_PARTS, MAX_PARTS)
    } else {
        clamp_count(values)
    };
    json!({ "parts": parts })
}

/// The facts of `JoinArrays`: how many inputs it has.
pub(crate) fn join_facts(values: &ValueMap) -> Json {
    json!({ "count": clamp_count(values) })
}

fn fact(facts: &Json, name: &str) -> usize {
    let n = facts.get(name).and_then(Json::as_u64).unwrap_or(MIN_PARTS as u64);
    n.clamp(MIN_PARTS as u64, MAX_PARTS as u64) as usize
}

/// `SplitArray`'s outputs `part_0` to `part_{parts - 1}`.
pub(crate) fn split_structure(facts: &Json) -> Json {
    let outputs: Vec<Json> = (0..fact(facts, "parts"))
        .map(|i| json!({"name": format!("part_{i}"), "type": "ndarray", "description": format!("Part {i} of the array.")}))
        .collect();
    json!({"inputs": [], "outputs": outputs, "controls": []})
}

/// `JoinArrays`' inputs `array_0` to `array_{count - 1}`.
pub(crate) fn join_structure(facts: &Json) -> Json {
    let inputs: Vec<Json> = (0..fact(facts, "count"))
        .map(|i| {
            json!({
                "name": format!("array_{i}"), "type": "ndarray", "required": false,
                "description": format!("Array {i} to put into the result."),
            })
        })
        .collect();
    json!({"inputs": inputs, "outputs": [], "controls": []})
}

/// The `Axis` control as a position in *ndim* axes; a negative one counts
/// from the last.
fn axis_of(inputs: &ValueMap, ndim: usize) -> Result<usize, String> {
    let axis = get_i64(inputs, "axis", "Axis", 0)?;
    let n = ndim as i64;
    let at = if axis < 0 { axis.saturating_add(n) } else { axis };
    if (0..n).contains(&at) {
        return Ok(at as usize);
    }
    Err(format!("There is no axis {axis} here. Axis can be {} to {}.", -n, n - 1))
}

// --- Split Array ------------------------------------------------------------

/// The entries of the `Positions` text, without empty ones.
fn position_entries(text: &str) -> impl Iterator<Item = &str> {
    text.split([',', ';', ' ']).map(str::trim).filter(|s| !s.is_empty())
}

/// Where to cut an axis of *len* entries, from the `Positions` text.
fn cuts_at(text: &str, len: usize) -> Result<Vec<usize>, String> {
    let mut cuts: Vec<usize> = Vec::new();
    for entry in position_entries(text) {
        let shown = py::shorten_text(entry, py::MAX_QUOTED_CHARS);
        let n: i64 = entry
            .parse()
            .map_err(|_| format!("Positions must be whole numbers such as 3, 7, but one is '{shown}'."))?;
        let at = if n < 0 { n.saturating_add(len as i64) } else { n };
        if at <= 0 || at >= len as i64 {
            return Err(format!(
                "Position {n} is not inside the axis, which has {len} entries. A cut needs entries on both sides."
            ));
        }
        if cuts.last().is_some_and(|last| at as usize <= *last) {
            return Err(format!("Positions must go up, but {n} does not come after the one before it."));
        }
        cuts.push(at as usize);
    }
    match cuts.len() {
        0 => Err("Positions is empty. Type where to cut, such as 3, 7.".into()),
        n if n >= MAX_PARTS => {
            Err(format!("Positions has {n} cuts, but at most {} are possible.", MAX_PARTS - 1))
        }
        _ => Ok(cuts),
    }
}

/// The stretches of an axis of *len* entries that the parts take. Even parts
/// differ by one entry at most, the longer ones first (`np.array_split`).
fn stretches(inputs: &ValueMap, len: usize) -> Result<Vec<Range<usize>>, String> {
    let cuts = match get_str(inputs, "mode", "equal").as_str() {
        "equal" => {
            let parts = clamp_count(inputs);
            if len < parts {
                return Err(format!("The axis has {len} entries, too few for {parts} parts."));
            }
            let (each, longer) = (len / parts, len % parts);
            (1..parts).map(|i| i * each + i.min(longer)).collect()
        }
        "positions" => cuts_at(&get_str(inputs, "positions", ""), len)?,
        other => return Err(format!("Unknown way to split: {other}")),
    };
    let ends = cuts.iter().copied().chain([len]);
    Ok([0].into_iter().chain(cuts.iter().copied()).zip(ends).map(|(from, to)| from..to).collect())
}

/// The entries *at* of *axis* of *a*.
fn stretch(a: &Nd, axis: usize, at: &Range<usize>) -> Nd {
    let outer: usize = a.shape[..axis].iter().product();
    let inner: usize = a.shape[axis + 1..].iter().product();
    let whole = a.shape[axis] * inner;
    let mut data = Nd::empty(a.dtype).data;
    for o in 0..outer {
        append_range(&mut data, &a.data, o * whole + at.start * inner..o * whole + at.end * inner);
    }
    let mut shape = a.shape.clone();
    shape[axis] = at.len();
    Nd { dtype: a.dtype, shape, data }
}

/// `SplitArray` ("Split Array"): one array as 2 to 16 parts.
#[derive(Default)]
pub struct SplitArray;
impl Kernel for SplitArray {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return cancelled();
        }
        let result = (|| {
            let Some(a) = input(inputs, "A")? else {
                ctx.display("status", "Waiting for A");
                let parts = fact(&split_facts(inputs), "parts");
                return Ok((0..parts).map(|i| (format!("part_{i}"), Value::None)).collect());
            };
            if a.ndim() == 0 {
                return Err("A is a single number. Connect an array with at least one axis.".into());
            }
            let axis = axis_of(inputs, a.ndim())?;
            let mut parts = ValueMap::new();
            let mut sizes = Vec::new();
            for (i, at) in stretches(inputs, a.shape[axis])?.iter().enumerate() {
                check_cancelled(ctx)?;
                parts.insert(format!("part_{i}"), stretch(&a, axis, at).to_value());
                sizes.push(at.len().to_string());
            }
            ctx.display(
                "status",
                format!("{} parts along axis {axis}\nSizes: {}", sizes.len(), sizes.join(", ")),
            );
            Ok(parts)
        })();
        finish(result.map(KernelOutput::Map), ctx)
    }
    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(DynamicHooks("SplitArray")))
    }
}

// --- Join Arrays ------------------------------------------------------------

/// The connected arrays put end to end along an axis; a single number counts
/// as an array of one.
fn join(inputs: &ValueMap, arrays: Vec<(usize, Nd)>) -> Result<Nd, String> {
    let arrays: Vec<(usize, Nd)> =
        arrays.into_iter().map(|(i, a)| (i, if a.ndim() == 0 { a.reshaped(vec![1]) } else { a })).collect();
    let (first, model) = (arrays[0].0, arrays[0].1.shape.clone());
    let axis = axis_of(inputs, model.len())?;
    for (i, a) in &arrays {
        let fits = a.ndim() == model.len()
            && a.shape.iter().zip(&model).enumerate().all(|(d, (x, y))| d == axis || x == y);
        if !fits {
            return Err(format!(
                "Array {i} has shape {}, which does not fit array {first} with shape {}. Only the size along axis {axis} may differ.",
                shape_repr(&a.shape),
                shape_repr(&model)
            ));
        }
    }
    let parts: Vec<Nd> = arrays.into_iter().map(|(_, a)| a).collect();
    Ok(concatenate(&parts, axis))
}

/// The connected arrays, all of one shape, side by side along a new axis.
fn stack(inputs: &ValueMap, arrays: Vec<(usize, Nd)>) -> Result<Nd, String> {
    let (first, model) = (arrays[0].0, arrays[0].1.shape.clone());
    if let Some((i, a)) = arrays.iter().find(|(_, a)| a.shape != model) {
        return Err(format!(
            "Array {i} has shape {}, but array {first} has {}. Stacked arrays need the same shape.",
            shape_repr(&a.shape),
            shape_repr(&model)
        ));
    }
    let axis = axis_of(inputs, model.len() + 1)?;
    let mut shape = model;
    shape.insert(axis, 1);
    let parts: Vec<Nd> = arrays.into_iter().map(|(_, a)| a.reshaped(shape.clone())).collect();
    Ok(concatenate(&parts, axis))
}

/// `JoinArrays` ("Join Arrays"): 2 to 16 arrays as one.
#[derive(Default)]
pub struct JoinArrays;
impl Kernel for JoinArrays {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return cancelled();
        }
        let result = (|| {
            let mut arrays = Vec::new();
            let mut elements = 0usize;
            for i in 0..clamp_count(inputs) {
                check_cancelled(ctx)?;
                if let Some(a) =
                    input(inputs, &format!("array_{i}")).map_err(|e| format!("Array {i}: {e}"))?
                {
                    elements = elements.saturating_add(a.size());
                    arrays.push((i, a));
                }
            }
            if arrays.is_empty() {
                ctx.display("status", "Waiting for arrays");
                return Ok(Value::None);
            }
            crate::create::check_elements(elements)?;
            let joined = match get_str(inputs, "mode", "join").as_str() {
                "join" => join(inputs, arrays)?,
                "stack" => stack(inputs, arrays)?,
                other => return Err(format!("Unknown way to join: {other}")),
            };
            ctx.display("status", shape_status(&joined, false));
            Ok(joined.to_value())
        })();
        match result {
            Ok(v) => out([("result", v)]),
            Err(e) => finish(Err(e), ctx),
        }
    }
    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(DynamicHooks("JoinArrays")))
    }
}

/// Catalog entries of this module.
pub fn entries() -> Vec<Entry> {
    vec![entry::<SplitArray>("SplitArray"), entry::<JoinArrays>("JoinArrays")]
}
