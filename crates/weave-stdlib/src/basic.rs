// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The `Basic` nodes: value inputs (`weave.library.basic`), the float to
//! int converter (`basic_converter`), range lists (`list_generators`) and
//! the multi-output generators (`multi_output`).

use std::sync::Arc;

use serde_json::{Value as Json, json};
use weave_core::kernels::Entry;
use weave_core::node::{Context, Hooks, Kernel, KernelError, KernelOutput, Shape, Ui};
use weave_core::value::{Value, ValueMap};

use crate::{declaration, dynamic_entry, entry, get, get_or, out, py, shape};

fn err(message: String) -> KernelError {
    KernelError::new(message)
}

/// A bool choice's saved token (`"true"` / `"false"`), or a plain bool.
fn bool_token(v: &Value) -> bool {
    match v {
        Value::Str(s) if &**s == "true" => true,
        Value::Str(s) if &**s == "false" => false,
        other => py::truthy(other),
    }
}

// --- value inputs ---------------------------------------------------------

/// `IntInputNode`: `int(internal_value)`.
#[derive(Default)]
pub struct IntInput;
impl Kernel for IntInput {
    fn compute(&mut self, inputs: &ValueMap, _: &mut Context) -> Result<KernelOutput, KernelError> {
        out([("value", Value::Int(py::int(&get_or(inputs, "internal_value", Value::Int(0))).map_err(err)?))])
    }
}

/// `FloatInputNode`: `float(internal_value)`.
#[derive(Default)]
pub struct FloatInput;
impl Kernel for FloatInput {
    fn compute(&mut self, inputs: &ValueMap, _: &mut Context) -> Result<KernelOutput, KernelError> {
        let v = py::float(&get_or(inputs, "internal_value", Value::Float(0.0))).map_err(err)?;
        out([("value", Value::Float(v))])
    }
}

/// `StringInputNode` and `TextBoxInputNode`: `str(internal_text)`.
#[derive(Default)]
pub struct TextInput;
impl Kernel for TextInput {
    fn compute(&mut self, inputs: &ValueMap, _: &mut Context) -> Result<KernelOutput, KernelError> {
        out([("text", Value::str(py::str(&get_or(inputs, "internal_text", Value::str("")))))])
    }
}

/// `BoolInputNode`: `bool(internal_value)`.
#[derive(Default)]
pub struct BoolInput;
impl Kernel for BoolInput {
    fn compute(&mut self, inputs: &ValueMap, _: &mut Context) -> Result<KernelOutput, KernelError> {
        let v = get_or(inputs, "internal_value", Value::str("false"));
        out([("value", Value::Bool(bool_token(&v)))])
    }
}

/// Python's `str.splitlines()`.
pub(crate) fn splitlines(text: &str) -> Vec<&str> {
    let is_break = |c: char| {
        matches!(
            c,
            '\n' | '\r' | '\x0b' | '\x0c' | '\x1c' | '\x1d' | '\x1e' | '\u{85}' | '\u{2028}' | '\u{2029}'
        )
    };
    let mut lines = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if is_break(c) {
            lines.push(&text[start..i]);
            let mut end = i + c.len_utf8();
            if c == '\r' && matches!(chars.peek(), Some((_, '\n'))) {
                chars.next();
                end += 1;
            }
            start = end;
        }
    }
    if start < text.len() {
        lines.push(&text[start..]);
    }
    lines
}

/// `TextListNode`: the non-blank lines of `raw_text`, stripped.
#[derive(Default)]
pub struct TextList;
impl Kernel for TextList {
    fn compute(&mut self, inputs: &ValueMap, _: &mut Context) -> Result<KernelOutput, KernelError> {
        let raw = py::str(&get_or(inputs, "raw_text", Value::str("")));
        let lines =
            splitlines(&raw).into_iter().map(str::trim).filter(|l| !l.is_empty()).map(Value::str).collect();
        out([("list", Value::list(lines))])
    }
}

// --- converter ------------------------------------------------------------

/// `FloatToIntConverterNode`: floor, ceil, round (half to even, as
/// Python's `round`) or truncate, with the result in `status`.
#[derive(Default)]
pub struct FloatToInt;
impl FloatToInt {
    fn convert(inputs: &ValueMap) -> Result<Option<i64>, String> {
        let val = get(inputs, "val");
        if val.is_none() {
            return Ok(None);
        }
        let method = get_or(inputs, "method", Value::str("floor"));
        let op = match &method {
            Value::Str(s) => s,
            _ => return Err(format!("Unknown method: {}", py::str(&method))),
        };
        let x = py::float(val)?;
        let res = match &**op {
            "floor" => x.floor(),
            "ceil" => x.ceil(),
            "round" => x.round_ties_even(),
            "trunc" => x.trunc(),
            _ => return Err(format!("Unknown method: {}", py::str(&method))),
        };
        // math.floor/ceil/trunc and round already return an int in Python,
        // so a non-finite x fails here with int()'s message.
        py::float_to_int(res).map(Some)
    }
}
impl Kernel for FloatToInt {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return out([("result", Value::Int(0))]);
        }
        let (status, result) = match Self::convert(inputs) {
            Ok(None) => ("Waiting for input".to_string(), 0),
            Ok(Some(i)) => (format!("Converted: {i}"), i),
            Err(e) => (format!("Error: {e}"), 0),
        };
        ctx.display("status", status);
        out([("result", Value::Int(result))])
    }
}

// --- range lists ----------------------------------------------------------

/// `IntRangeListNode`: `list(range(start, stop, step or 1))`; an error
/// gives `[]`.
#[derive(Default)]
pub struct IntRange;
impl IntRange {
    fn range(inputs: &ValueMap) -> Result<Vec<Value>, String> {
        let start = py::int(&get_or(inputs, "start", Value::Int(0)))?;
        let stop = py::int(&get_or(inputs, "stop", Value::Int(10)))?;
        let step = match py::int(&get_or(inputs, "step", Value::Int(1)))? {
            0 => 1,
            s => s,
        };
        let span = if step > 0 {
            i128::from(stop) - i128::from(start)
        } else {
            i128::from(start) - i128::from(stop)
        };
        let len = if span <= 0 { 0 } else { (span - 1) / i128::from(step.unsigned_abs()) + 1 };
        if len > 100_000_000 {
            return Err("range too long".into());
        }
        Ok((0..len).map(|i| Value::Int((i128::from(start) + i * i128::from(step)) as i64)).collect())
    }
}
impl Kernel for IntRange {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        let list = if ctx.is_cancelled() { Vec::new() } else { Self::range(inputs).unwrap_or_default() };
        out([("list", Value::list(list))])
    }
}

/// `numpy.arange(start, stop, step)` for floats.
pub(crate) fn arange(start: f64, stop: f64, step: f64) -> Result<Vec<f64>, String> {
    let len = ((stop - start) / step).ceil();
    if !len.is_finite() {
        return Err("arange: cannot compute length".into());
    }
    if len > 100_000_000.0 {
        return Err("Maximum allowed size exceeded".into());
    }
    let len = if len > 0.0 { len as usize } else { 0 };
    // numpy steps by (start + step) - start, not step.
    let delta = (start + step) - start;
    Ok((0..len).map(|i| if i == 0 { start } else { start + i as f64 * delta }).collect())
}

/// `FloatRangeListNode`: `np.arange(start, stop, step or 1.0).tolist()`;
/// an error gives `[]`.
#[derive(Default)]
pub struct FloatRange;
impl FloatRange {
    fn range(inputs: &ValueMap) -> Result<Vec<Value>, String> {
        let start = py::float(&get_or(inputs, "start", Value::Float(0.0)))?;
        let stop = py::float(&get_or(inputs, "stop", Value::Float(10.0)))?;
        let step = match py::float(&get_or(inputs, "step", Value::Float(1.0)))? {
            0.0 => 1.0,
            s => s,
        };
        Ok(arange(start, stop, step)?.into_iter().map(Value::Float).collect())
    }
}
impl Kernel for FloatRange {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        let list = if ctx.is_cancelled() { Vec::new() } else { Self::range(inputs).unwrap_or_default() };
        out([("list", Value::list(list))])
    }
}

// --- multi-output generators ---------------------------------------------

/// The four `Multi*OutputNode` classes: (class, stem, label, datatype).
const MULTI: [(&str, &str, &str, &str); 4] = [
    ("MultiFloatOutputNode", "float", "Float", "float"),
    ("MultiIntOutputNode", "int", "Int", "int"),
    ("MultiTextOutputNode", "text", "Text", "str"),
    ("MultiBoolOutputNode", "bool", "Bool", "bool"),
];
const MAX_OUTPUTS: i64 = 32;
const INITIAL_COUNT: i64 = 2;

pub(crate) fn is_multi(kind: &str) -> bool {
    MULTI.iter().any(|m| m.0 == kind)
}

/// `_MultiOutputBase.clamp`: `int(count)`, 2 when that fails, held to 1..32.
fn clamp(count: &Value) -> i64 {
    py::int(count).unwrap_or(INITIAL_COUNT).clamp(1, MAX_OUTPUTS)
}

/// The value control V6 builds for output *i* of the multi node with
/// *stem*, as `control_schema` serializes it.
fn multi_control(stem: &str, label: &str, i: i64) -> Json {
    let name = format!("internal_{stem}_{i}");
    let label = format!("{label} {i}");
    match stem {
        "float" => json!({
            "datatype": "float", "debounce_ms": 0, "decimals": 4, "default": 1.0, "description": "",
            "kind": "float", "label": label, "maximum": 1e9, "minimum": -1e9, "name": name,
            "persisted": true, "role": "INTERNAL", "step": 1.0, "suffix": "",
        }),
        "int" => json!({
            "datatype": "int", "debounce_ms": 0, "default": 1, "description": "",
            "kind": "int", "label": label, "maximum": 1_000_000_000, "minimum": -1_000_000_000, "name": name,
            "persisted": true, "role": "INTERNAL", "step": 1, "suffix": "",
        }),
        "text" => json!({
            "datatype": "string", "debounce_ms": 300, "default": "", "description": "",
            "kind": "text", "label": label, "name": name, "persisted": true,
            "placeholder": format!("Text {i}"), "role": "INTERNAL",
        }),
        _ => json!({
            "datatype": "string", "debounce_ms": 0, "default": "false", "description": "",
            "kind": "choice", "label": label, "name": name,
            "options": [{"label": "True", "value": "true"}, {"label": "False", "value": "false"}],
            "persisted": true, "role": "INTERNAL",
        }),
    }
}

/// `_MultiOutputBase.structure(facts)` of multi class *kind*.
pub(crate) fn multi_structure(kind: &str, facts: &Json) -> Json {
    let (_, stem, label, datatype) = *MULTI.iter().find(|m| m.0 == kind).expect("a multi-output class");
    let n = facts.get("count").and_then(Json::as_i64).unwrap_or(INITIAL_COUNT).clamp(1, MAX_OUTPUTS);
    json!({
        "inputs": [],
        "outputs": (0..n).map(|i| json!({"type": datatype, "description": "", "name": format!("{stem}_{i}")})).collect::<Vec<_>>(),
        "controls": (0..n).map(|i| multi_control(stem, label, i)).collect::<Vec<_>>(),
    })
}

struct MultiHooks(&'static str);
impl Hooks for MultiHooks {
    fn on_action(&self, _: &str, _: &mut Ui) -> Result<(), KernelError> {
        Ok(())
    }
    fn facts(&self, values: &ValueMap) -> Result<Value, KernelError> {
        Ok(Value::from_json(&json!({"count": clamp(get(values, "count"))})))
    }
    fn shape(&self, facts: &Value) -> Result<Shape, KernelError> {
        shape(&declaration(self.0), &multi_structure(self.0, &facts.to_json().unwrap_or(Json::Null)))
    }
}

/// `Multi<N>`: the multi-output class `MULTI[N]`.
#[derive(Default)]
pub struct Multi<const N: usize>;
impl<const N: usize> Kernel for Multi<N> {
    fn compute(&mut self, inputs: &ValueMap, _: &mut Context) -> Result<KernelOutput, KernelError> {
        let (_, stem, _, _) = MULTI[N];
        let mut result = ValueMap::new();
        for i in 0..clamp(get(inputs, "count")) {
            let default = match stem {
                "float" => Value::Float(1.0),
                "int" => Value::Int(1),
                "text" => Value::str(""),
                _ => Value::str("false"),
            };
            let v = get_or(inputs, &format!("internal_{stem}_{i}"), default);
            let converted = match stem {
                "float" => Value::Float(py::float(&v).map_err(err)?),
                "int" => Value::Int(py::int(&v).map_err(err)?),
                "text" => Value::str(py::str(&v)),
                _ => Value::Bool(bool_token(&v)),
            };
            result.insert(format!("{stem}_{i}"), converted);
        }
        Ok(KernelOutput::Map(result))
    }
    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(MultiHooks(MULTI[N].0)))
    }
}

pub(crate) fn entries() -> Vec<Entry> {
    let initial = || json!({"count": INITIAL_COUNT});
    vec![
        entry::<IntInput>("IntInputNode"),
        entry::<FloatInput>("FloatInputNode"),
        entry::<TextInput>("StringInputNode"),
        entry::<TextInput>("TextBoxInputNode"),
        entry::<BoolInput>("BoolInputNode"),
        entry::<TextList>("TextListNode"),
        entry::<FloatToInt>("FloatToIntConverterNode"),
        entry::<IntRange>("IntRangeListNode"),
        entry::<FloatRange>("FloatRangeListNode"),
        dynamic_entry::<Multi<0>>("MultiFloatOutputNode", initial()),
        dynamic_entry::<Multi<1>>("MultiIntOutputNode", initial()),
        dynamic_entry::<Multi<2>>("MultiTextOutputNode", initial()),
        dynamic_entry::<Multi<3>>("MultiBoolOutputNode", initial()),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splitlines_follows_python() {
        assert_eq!(splitlines("a\r\nb\rc\n\nd\u{2028}e\n"), vec!["a", "b", "c", "", "d", "e"]);
        assert!(splitlines("").is_empty());
    }

    #[test]
    fn arange_follows_numpy() {
        assert_eq!(arange(0.0, 1.0, 0.25).unwrap(), vec![0.0, 0.25, 0.5, 0.75]);
        assert_eq!(arange(0.0, 1.0, 0.1).unwrap().len(), 10);
        assert!(arange(1.0, 0.0, 1.0).unwrap().is_empty());
        assert!(arange(f64::NAN, 1.0, 1.0).is_err());
    }
}
