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

/// `IntegerInput`: `int(internal_value)`.
#[derive(Default)]
pub struct IntInput;
impl Kernel for IntInput {
    fn compute(&mut self, inputs: &ValueMap, _: &mut Context) -> Result<KernelOutput, KernelError> {
        out([(
            "value",
            Value::Int(py::int_for("Value", &get_or(inputs, "internal_value", Value::Int(0))).map_err(err)?),
        )])
    }
}

/// `FloatInput`: `float(internal_value)`.
#[derive(Default)]
pub struct FloatInput;
impl Kernel for FloatInput {
    fn compute(&mut self, inputs: &ValueMap, _: &mut Context) -> Result<KernelOutput, KernelError> {
        let v = py::float_for("Value", &get_or(inputs, "internal_value", Value::Float(0.0))).map_err(err)?;
        out([("value", Value::Float(v))])
    }
}

/// `TextInput` and `TextBox`: `str(internal_text)`.
#[derive(Default)]
pub struct TextInput;
impl Kernel for TextInput {
    fn compute(&mut self, inputs: &ValueMap, _: &mut Context) -> Result<KernelOutput, KernelError> {
        out([("text", Value::str(py::str(&get_or(inputs, "internal_text", Value::str("")))))])
    }
}

/// `BooleanInput`: `bool(internal_value)`.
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

/// `TextList`: the non-blank lines of `raw_text`, stripped.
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

/// `FloatToInteger`: floor, ceil, round (half to even) or truncate.
/// Invalid input, non-finite numbers, values outside `i64`, and unknown
/// methods return `Err(KernelError)`.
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
            Value::Str(s) if matches!(&**s, "floor" | "ceil" | "round" | "trunc") => &**s,
            _ => return Err(format!("Unknown method: {}", py::str(&method))),
        };
        let x = match val {
            Value::Int(i) => return Ok(Some(*i)),
            Value::Bool(b) => return Ok(Some(i64::from(*b))),
            Value::Float(f) => *f,
            Value::Str(s) => {
                let t = s.trim();
                let digits = t.strip_prefix(['+', '-']).unwrap_or(t);
                if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
                    return t
                        .parse::<i64>()
                        .map(Some)
                        .map_err(|_| "The result does not fit into a 64-bit integer".into());
                }
                t.parse::<f64>().map_err(|_| format!("Not a number: '{s}'"))?
            }
            other => return Err(format!("Value must be a number, got {}.", py::type_with_article(other))),
        };
        if x.is_nan() {
            return Err("Cannot convert NaN to an integer".into());
        }
        if x.is_infinite() {
            return Err("Cannot convert infinity to an integer".into());
        }
        let res = match op {
            "floor" => x.floor(),
            "ceil" => x.ceil(),
            "round" => x.round_ties_even(),
            _ => x.trunc(),
        };
        const I64_BOUND: f64 = 9_223_372_036_854_775_808.0; // 2^63
        if !(-I64_BOUND..I64_BOUND).contains(&res) {
            return Err("The result does not fit into a 64-bit integer".into());
        }
        Ok(Some(res as i64))
    }
}
impl Kernel for FloatToInt {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return Err(KernelError::cancelled("Cancelled"));
        }
        match Self::convert(inputs) {
            Ok(None) => {
                ctx.display("status", "Waiting for input");
                out([("result", Value::None)])
            }
            Ok(Some(i)) => {
                ctx.display("status", format!("Converted: {i}"));
                out([("result", Value::Int(i))])
            }
            Err(e) => Err(KernelError::new(e)),
        }
    }
}

// --- range lists ----------------------------------------------------------

/// `IntegerRange`: integer sequence from `start` up to (not including) `stop`
/// stepping by `step`. A step of zero or a range exceeding the size limit
/// returns `Err(KernelError)`.
#[derive(Default)]
pub struct IntRange;
impl IntRange {
    fn range(inputs: &ValueMap) -> Result<Vec<Value>, String> {
        let start = py::int_for("Start", &get_or(inputs, "start", Value::Int(0)))?;
        let stop = py::int_for("Stop", &get_or(inputs, "stop", Value::Int(10)))?;
        let step = py::int_for("Step", &get_or(inputs, "step", Value::Int(1)))?;
        if step == 0 {
            return Err("Step cannot be zero".into());
        }
        let span = if step > 0 {
            i128::from(stop) - i128::from(start)
        } else {
            i128::from(start) - i128::from(stop)
        };
        let len = if span <= 0 { 0 } else { (span - 1) / i128::from(step.unsigned_abs()) + 1 };
        if len > 100_000_000 {
            return Err("Range is too long (maximum 100,000,000 items)".into());
        }
        Ok((0..len).map(|i| Value::Int((i128::from(start) + i * i128::from(step)) as i64)).collect())
    }
}
impl Kernel for IntRange {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return Err(KernelError::cancelled("Cancelled"));
        }
        let list = Self::range(inputs).map_err(err)?;
        out([("list", Value::list(list))])
    }
}

/// Float sequence from `start` up to (not including) `stop` stepping by `step`.
pub(crate) fn arange(start: f64, stop: f64, step: f64) -> Result<Vec<f64>, String> {
    if step == 0.0 {
        return Err("Step cannot be zero".into());
    }
    let len = ((stop - start) / step).ceil();
    if !len.is_finite() {
        return Err("Cannot compute range length".into());
    }
    if len > 100_000_000.0 {
        return Err("Range is too long (maximum 100,000,000 items)".into());
    }
    let len = if len > 0.0 { len as usize } else { 0 };
    let delta = (start + step) - start;
    Ok((0..len).map(|i| if i == 0 { start } else { start + i as f64 * delta }).collect())
}

/// `FloatRange`: float sequence from `start` up to (not including) `stop`
/// stepping by `step`. A step of zero, non-finite inputs, or a range
/// exceeding the size limit returns `Err(KernelError)`.
#[derive(Default)]
pub struct FloatRange;
impl FloatRange {
    fn range(inputs: &ValueMap) -> Result<Vec<Value>, String> {
        let start = py::float_for("Start", &get_or(inputs, "start", Value::Float(0.0)))?;
        let stop = py::float_for("Stop", &get_or(inputs, "stop", Value::Float(10.0)))?;
        let step = py::float_for("Step", &get_or(inputs, "step", Value::Float(1.0)))?;
        Ok(arange(start, stop, step)?.into_iter().map(Value::Float).collect())
    }
}
impl Kernel for FloatRange {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return Err(KernelError::cancelled("Cancelled"));
        }
        let list = Self::range(inputs).map_err(err)?;
        out([("list", Value::list(list))])
    }
}

// --- multi-output generators ---------------------------------------------

/// The four `Multi*OutputNode` classes: (class, stem, label, datatype).
const MULTI: [(&str, &str, &str, &str); 4] = [
    ("MultiFloat", "float", "Float", "float"),
    ("MultiInteger", "int", "Integer", "int"),
    ("MultiText", "text", "Text", "str"),
    ("MultiBoolean", "bool", "Bool", "bool"),
];
const MAX_OUTPUTS: i64 = 32;
const INITIAL_COUNT: i64 = 2;

pub(crate) fn is_multi(kind: &str) -> bool {
    MULTI.iter().any(|m| m.0 == kind)
}

/// `_MultiOutputBase.clamp`: `int(count)`, 2 when that fails, held to 1..32.
fn clamp(count: &Value) -> i64 {
    py::int_for("Count", count).unwrap_or(INITIAL_COUNT).clamp(1, MAX_OUTPUTS)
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
        let (_, stem, label, _) = MULTI[N];
        let mut result = ValueMap::new();
        for i in 0..clamp(get(inputs, "count")) {
            let default = match stem {
                "float" => Value::Float(1.0),
                "int" => Value::Int(1),
                "text" => Value::str(""),
                _ => Value::str("false"),
            };
            let v = get_or(inputs, &format!("internal_{stem}_{i}"), default);
            let field_label = format!("{label} {i}");
            let converted = match stem {
                "float" => Value::Float(py::float_for(&field_label, &v).map_err(err)?),
                "int" => Value::Int(py::int_for(&field_label, &v).map_err(err)?),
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
        entry::<IntInput>("IntegerInput"),
        entry::<FloatInput>("FloatInput"),
        entry::<TextInput>("TextInput"),
        entry::<TextInput>("TextBox"),
        entry::<BoolInput>("BooleanInput"),
        entry::<TextList>("TextList"),
        entry::<FloatToInt>("FloatToInteger"),
        entry::<IntRange>("IntegerRange"),
        entry::<FloatRange>("FloatRange"),
        dynamic_entry::<Multi<0>>("MultiFloat", initial()),
        dynamic_entry::<Multi<1>>("MultiInteger", initial()),
        dynamic_entry::<Multi<2>>("MultiText", initial()),
        dynamic_entry::<Multi<3>>("MultiBoolean", initial()),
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
