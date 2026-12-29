// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The `Logic` nodes: comparison, boolean gates, conditional selection,
//! switching by position or name, emptiness check, and fallback defaults.
//!
//! - [`Compare`] compares scalars, text, lists, and dictionaries. Integers
//!   and floats compare by exact mathematical value without widening large
//!   integers to `f64`. `NaN` equals nothing. Arrays are rejected with a
//!   pointer to `ArrayLogic`.
//! - [`BooleanLogic`] and [`Not`] accept real booleans (numbers and
//!   `"true"`/`"false"` text convert at the wire) and reject arrays with a
//!   pointer to `ArrayLogic` or non-booleans with a plain-English error.
//! - [`IfElse`] and [`Switch`] pass the chosen value through unchanged
//!   (including arrays, tables, and opaque host values). Both inputs of
//!   [`IfElse`] and all connected inputs of [`Switch`] are still computed by
//!   the engine, which does not skip branches.
//! - [`IsEmpty`] checks for `None`, empty text (optionally blank text), and
//!   empty lists, dictionaries, bytes, arrays, or tables. `0` and `false` are
//!   not empty.
//! - [`DefaultValue`] passes `value` through unchanged, or `default` when
//!   `value` is missing (or empty when `also_replace_empty` is enabled). It
//!   does not catch errors because the engine never runs a node behind a
//!   failed one.

use std::cmp::Ordering;
use std::sync::Arc;

use serde_json::{Value as Json, json};
use weave_core::kernels::Entry;
use weave_core::node::{Context, Hooks, Kernel, KernelError, KernelOutput, Shape, Ui};
use weave_core::value::{Value, ValueMap};

use crate::{declaration, dynamic_entry, entry, get, get_or, out, py, shape};

/// `2^63`: exact in `f64`, and the exclusive upper bound of `i64`.
const TWO_POW_63: f64 = 9_223_372_036_854_775_808.0;

const SWITCH_MIN: i64 = 2;
const SWITCH_MAX: i64 = 16;
const SWITCH_INITIAL: i64 = 2;

fn err(message: impl Into<String>) -> KernelError {
    KernelError::new(message)
}

/// Whether an input port is absent or holds `Value::None`.
fn is_missing(inputs: &ValueMap, name: &str) -> bool {
    inputs.get(name).is_none_or(Value::is_none)
}

/// A boolean setting from a `bool` value or `"true"` / `"false"` token.
fn bool_setting(inputs: &ValueMap, name: &str, default: bool) -> Result<bool, KernelError> {
    match inputs.get(name) {
        None | Some(Value::None) => Ok(default),
        Some(Value::Bool(b)) => Ok(*b),
        Some(Value::Str(s)) if s.trim().eq_ignore_ascii_case("true") => Ok(true),
        Some(Value::Str(s)) if s.trim().eq_ignore_ascii_case("false") => Ok(false),
        Some(other) => {
            Err(err(format!("{name} must be true or false, got {}.", py::type_with_article(other))))
        }
    }
}

/// Unwrap an opaque value that has a native representation when checking type
/// names, keeping the original value if it stays opaque.
fn value_type_phrase(v: &Value) -> String {
    match v {
        Value::Opaque(o) if o.as_table().is_some() => "a table".into(),
        Value::Opaque(o) => match o.to_native() {
            Some(native) if !matches!(native, Value::Opaque(_)) => py::type_with_article(&native),
            _ => py::type_with_article(v),
        },
        other => py::type_with_article(other),
    }
}

/// Require a real `Value::Bool` for boolean gate/condition inputs.
fn require_bool(node: &str, label: &str, v: &Value) -> Result<bool, KernelError> {
    match v {
        Value::Bool(b) => Ok(*b),
        Value::Array(_) => {
            Err(err(format!("{node} does not handle arrays. Use the Array Logic node instead.")))
        }
        other => Err(err(format!("{label} must be true or false, got {}.", value_type_phrase(other)))),
    }
}

/// `Value` unwrapped to its native form when it is an opaque wrapper around a
/// native value; otherwise a clone.
fn unwrap_native(v: &Value) -> Value {
    match v {
        Value::Opaque(o) => match o.to_native() {
            Some(native) if !matches!(native, Value::Opaque(_)) => native,
            _ => v.clone(),
        },
        other => other.clone(),
    }
}

/// Wait status for one or two missing required inputs.
fn wait_for(missing: &[&str]) -> String {
    match missing {
        [] => "Waiting for input".into(),
        [only] => format!("Waiting for {only}"),
        [first, second] => format!("Waiting for {first} and {second}"),
        many => format!("Waiting for {}", many.join(", ")),
    }
}

// --- Compare --------------------------------------------------------------

/// Exact mathematical ordering of an `i64` and an `f64` without converting
/// large integers to `f64`. Returns `None` only when `f` is `NaN`.
fn cmp_int_float(i: i64, f: f64) -> Option<Ordering> {
    if f.is_nan() {
        return None;
    }
    if f < -TWO_POW_63 {
        return Some(Ordering::Greater);
    }
    if f >= TWO_POW_63 {
        return Some(Ordering::Less);
    }
    // In [-2^63, 2^63), `f.trunc()` is an exact integer representable as i64.
    let t = f.trunc();
    let fi = t as i64;
    match i.cmp(&fi) {
        Ordering::Equal => {
            let frac = f - t;
            if frac > 0.0 {
                Some(Ordering::Less)
            } else if frac < 0.0 {
                Some(Ordering::Greater)
            } else {
                Some(Ordering::Equal)
            }
        }
        ord => Some(ord),
    }
}

/// Exact distance `|i - f|` as `f64`, avoiding precision loss when `i` and `f`
/// are near each other around or beyond `2^53`.
fn int_float_abs_diff(i: i64, f: f64) -> f64 {
    if f >= TWO_POW_63 {
        (f - TWO_POW_63) + (i128::from(i64::MAX) - i128::from(i) + 1) as f64
    } else if f < -TWO_POW_63 {
        (-TWO_POW_63 - f) + (i128::from(i) - i128::from(i64::MIN)) as f64
    } else {
        let t = f.trunc();
        let fi = t as i64;
        let frac = f - t;
        let int_diff = i128::from(fi) - i128::from(i);
        (int_diff as f64 + frac).abs()
    }
}

#[derive(Clone, Copy)]
enum Num {
    Int(i64),
    Float(f64),
}

fn as_num(v: &Value) -> Option<Num> {
    match v {
        Value::Int(i) => Some(Num::Int(*i)),
        Value::Float(f) => Some(Num::Float(*f)),
        _ => None,
    }
}

fn cmp_num(a: Num, b: Num) -> Option<Ordering> {
    match (a, b) {
        (Num::Int(x), Num::Int(y)) => Some(x.cmp(&y)),
        (Num::Float(x), Num::Float(y)) => x.partial_cmp(&y),
        (Num::Int(i), Num::Float(f)) => cmp_int_float(i, f),
        (Num::Float(f), Num::Int(i)) => cmp_int_float(i, f).map(Ordering::reverse),
    }
}

fn num_eq(a: Num, b: Num, tolerance: f64) -> bool {
    if let (Num::Float(x), Num::Float(y)) = (a, b)
        && (x.is_nan() || y.is_nan())
    {
        return false;
    }
    if cmp_num(a, b) == Some(Ordering::Equal) {
        return true;
    }
    if tolerance <= 0.0 {
        return false;
    }
    let diff = match (a, b) {
        (Num::Int(x), Num::Int(y)) => x.abs_diff(y) as f64,
        (Num::Float(x), Num::Float(y)) => {
            if !x.is_finite() || !y.is_finite() {
                return false;
            }
            (x - y).abs()
        }
        (Num::Int(i), Num::Float(f)) | (Num::Float(f), Num::Int(i)) => {
            if !f.is_finite() {
                return false;
            }
            int_float_abs_diff(i, f)
        }
    };
    diff <= tolerance
}

fn contains_array(v: &Value) -> bool {
    match v {
        Value::Array(_) => true,
        Value::Opaque(o) => matches!(o.to_native(), Some(Value::Array(_))),
        _ => false,
    }
}

fn values_equal(a: &Value, b: &Value, tolerance: f64, match_case: bool) -> Result<bool, String> {
    let a = unwrap_native(a);
    let b = unwrap_native(b);
    if matches!(a, Value::Array(_)) || matches!(b, Value::Array(_)) {
        return Err("Compare does not handle arrays. Use the Array Logic node instead.".into());
    }
    if let (Some(x), Some(y)) = (as_num(&a), as_num(&b)) {
        return Ok(num_eq(x, y, tolerance));
    }
    match (&a, &b) {
        (Value::None, Value::None) => Ok(true),
        (Value::Bool(x), Value::Bool(y)) => Ok(x == y),
        (Value::Str(x), Value::Str(y)) => {
            Ok(if match_case { x == y } else { x.to_lowercase() == y.to_lowercase() })
        }
        (Value::Bytes(x), Value::Bytes(y)) => Ok(x == y),
        (Value::List(x), Value::List(y)) => {
            if x.len() != y.len() {
                return Ok(false);
            }
            for (li, ri) in x.iter().zip(y.iter()) {
                if !values_equal(li, ri, tolerance, match_case)? {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        (Value::Map(x), Value::Map(y)) => {
            if x.len() != y.len() {
                return Ok(false);
            }
            for (k, lv) in x.iter() {
                let Some(rv) = y.get(k) else {
                    return Ok(false);
                };
                if !values_equal(lv, rv, tolerance, match_case)? {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        (Value::Opaque(x), Value::Opaque(y)) => Ok(Arc::ptr_eq(x, y)),
        _ => Ok(false),
    }
}

fn values_order(a: &Value, b: &Value, match_case: bool) -> Result<Option<Ordering>, String> {
    let a = unwrap_native(a);
    let b = unwrap_native(b);
    if matches!(a, Value::Array(_)) || matches!(b, Value::Array(_)) {
        return Err("Compare does not handle arrays. Use the Array Logic node instead.".into());
    }
    if let (Some(x), Some(y)) = (as_num(&a), as_num(&b)) {
        return Ok(cmp_num(x, y));
    }
    match (&a, &b) {
        (Value::Str(x), Value::Str(y)) => {
            Ok(Some(if match_case { x.cmp(y) } else { x.to_lowercase().cmp(&y.to_lowercase()) }))
        }
        _ => Err(format!("Cannot order {} and {}.", value_type_phrase(&a), value_type_phrase(&b))),
    }
}

/// `Compare`: equality and ordering for scalars, text, lists, and dictionaries.
#[derive(Default)]
pub struct Compare;
impl Kernel for Compare {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        let mut missing = Vec::new();
        if is_missing(inputs, "a") {
            missing.push("a");
        }
        if is_missing(inputs, "b") {
            missing.push("b");
        }
        if !missing.is_empty() {
            ctx.display("status", wait_for(&missing));
            return out([("result", Value::None)]);
        }
        let a = get(inputs, "a");
        let b = get(inputs, "b");
        let op = match inputs.get("op") {
            None => "equal".to_string(),
            Some(Value::Str(s)) => s.to_string(),
            Some(other) => return Err(err(format!("Unknown comparison: {}.", py::str(other)))),
        };
        let tolerance = match inputs.get("tolerance") {
            None | Some(Value::None) => 0.0,
            Some(v) => match v.as_f64() {
                Some(t) if !t.is_nan() && t >= 0.0 => t,
                _ => return Err(err("Tolerance must be a non-negative number.")),
            },
        };
        let match_case = bool_setting(inputs, "match_case", true)?;
        let res = match op.as_str() {
            "equal" => values_equal(a, b, tolerance, match_case).map_err(err)?,
            "not_equal" => !values_equal(a, b, tolerance, match_case).map_err(err)?,
            "less" => matches!(values_order(a, b, match_case).map_err(err)?, Some(Ordering::Less)),
            "less_equal" => {
                matches!(values_order(a, b, match_case).map_err(err)?, Some(Ordering::Less | Ordering::Equal))
            }
            "greater" => matches!(values_order(a, b, match_case).map_err(err)?, Some(Ordering::Greater)),
            "greater_equal" => matches!(
                values_order(a, b, match_case).map_err(err)?,
                Some(Ordering::Greater | Ordering::Equal)
            ),
            other => return Err(err(format!("Unknown comparison: {other}."))),
        };
        ctx.display("status", format!("Result: {res}"));
        out([("result", Value::Bool(res))])
    }
}

// --- BooleanLogic & Not ---------------------------------------------------

/// `BooleanLogic` ("And / Or"): and, or, exclusive or, not and, not or.
#[derive(Default)]
pub struct BooleanLogic;
impl Kernel for BooleanLogic {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        let mut missing = Vec::new();
        if is_missing(inputs, "a") {
            missing.push("a");
        }
        if is_missing(inputs, "b") {
            missing.push("b");
        }
        if !missing.is_empty() {
            ctx.display("status", wait_for(&missing));
            return out([("result", Value::None)]);
        }
        let raw_a = get(inputs, "a");
        let raw_b = get(inputs, "b");
        let a = require_bool("And / Or", "a", raw_a)?;
        let b = require_bool("And / Or", "b", raw_b)?;
        let op = match inputs.get("op") {
            None => "and".to_string(),
            Some(Value::Str(s)) => s.to_string(),
            Some(other) => return Err(err(format!("Unknown operation: {}.", py::str(other)))),
        };
        let res = match op.as_str() {
            "and" => a && b,
            "or" => a || b,
            "xor" => a ^ b,
            "nand" => !(a && b),
            "nor" => !(a || b),
            other => return Err(err(format!("Unknown operation: {other}."))),
        };
        ctx.display("status", format!("Result: {res}"));
        out([("result", Value::Bool(res))])
    }
}

/// `Not`: logical negation using the crate's existing truthiness rule.
#[derive(Default)]
pub struct Not;
impl Kernel for Not {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if is_missing(inputs, "value") {
            ctx.display("status", "Waiting for value");
            return out([("result", Value::None)]);
        }
        let raw = get(inputs, "value");
        let res = !require_bool("Not", "value", raw)?;
        ctx.display("status", format!("Result: {res}"));
        out([("result", Value::Bool(res))])
    }
}

// --- IfElse ---------------------------------------------------------------

/// `IfElse` ("If"): passes one of two values through unchanged.
#[derive(Default)]
pub struct IfElse;
impl Kernel for IfElse {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if is_missing(inputs, "condition") {
            ctx.display("status", "Waiting for condition");
            return out([("result", Value::None)]);
        }
        let raw_cond = get(inputs, "condition");
        if contains_array(raw_cond) {
            return Err(err("If cannot use an array as a condition. Use a single true/false value."));
        }
        let cond = require_bool("If", "condition", raw_cond)?;
        let branch = if cond { "if_true" } else { "if_false" };
        if is_missing(inputs, branch) {
            ctx.display("status", format!("Waiting for {branch}"));
            return out([("result", Value::None)]);
        }
        ctx.display("status", format!("Chose {branch}"));
        out([("result", get(inputs, branch).clone())])
    }
}

// --- Switch ---------------------------------------------------------------

/// Clamp `Switch.count` to `2..=16`, defaulting to `2`.
fn clamp_switch_count(count: &Value) -> i64 {
    match count {
        Value::Int(i) => (*i).clamp(SWITCH_MIN, SWITCH_MAX),
        Value::Float(f) if f.is_finite() => (*f as i64).clamp(SWITCH_MIN, SWITCH_MAX),
        Value::Str(s) => s.trim().parse::<i64>().unwrap_or(SWITCH_INITIAL).clamp(SWITCH_MIN, SWITCH_MAX),
        _ => SWITCH_INITIAL,
    }
}

/// Dynamic structure JSON for `Switch`: `value_0` to `value_{count - 1}` inputs.
pub(crate) fn switch_structure(facts: &Json) -> Json {
    let n = facts.get("count").and_then(Json::as_i64).unwrap_or(SWITCH_INITIAL).clamp(SWITCH_MIN, SWITCH_MAX);
    let inputs: Vec<Json> = (0..n)
        .map(|i| {
            json!({
                "name": format!("value_{i}"),
                "type": "any",
                "description": format!("Value returned when select matches position {i} (or its configured name).")
            })
        })
        .collect();
    json!({
        "inputs": inputs,
        "outputs": [],
        "controls": [],
    })
}

struct SwitchHooks;
impl Hooks for SwitchHooks {
    fn on_action(&self, _: &str, _: &mut Ui) -> Result<(), KernelError> {
        Ok(())
    }
    fn facts(&self, values: &ValueMap) -> Result<Value, KernelError> {
        Ok(Value::from_json(&json!({"count": clamp_switch_count(get(values, "count"))})))
    }
    fn shape(&self, facts: &Value) -> Result<Shape, KernelError> {
        shape(&declaration("Switch"), &switch_structure(&facts.to_json().unwrap_or(Json::Null)))
    }
}

fn parse_case_names(raw: &Value, count: i64) -> Result<Option<Vec<String>>, String> {
    let text = match raw {
        Value::None => return Ok(None),
        Value::Str(s) => s.trim(),
        other => return Err(format!("Case names must be text, got {}.", value_type_phrase(other))),
    };
    if text.is_empty() {
        return Ok(None);
    }
    let mut names = Vec::new();
    for piece in text.split(',') {
        let name = piece.trim();
        if name.is_empty() {
            return Err("Case names cannot contain empty entries.".into());
        }
        if names.iter().any(|existing: &String| existing == name) {
            return Err(format!("Duplicate case name: '{name}'."));
        }
        names.push(name.to_string());
    }
    if names.len() != count as usize {
        return Err(format!("Expected {count} case names (one per input), got {}.", names.len()));
    }
    Ok(Some(names))
}

fn parse_switch_index(v: &Value) -> Result<i64, String> {
    let v = unwrap_native(v);
    match v {
        Value::Int(i) => Ok(i),
        Value::Float(f) => {
            if !f.is_finite() || f.fract() != 0.0 {
                return Err("Switch position must be a whole number.".into());
            }
            if !(-TWO_POW_63..TWO_POW_63).contains(&f) {
                return Err("Switch position is out of range.".into());
            }
            Ok(f as i64)
        }
        other => Err(format!(
            "Switch expects a whole number position (or set Case names to select by text), got {}.",
            value_type_phrase(&other)
        )),
    }
}

/// `Switch`: selects one of `value_0`..`value_n` by 0-based position or case name.
#[derive(Default)]
pub struct Switch;
impl Kernel for Switch {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        let count = clamp_switch_count(get(inputs, "count"));
        let names = parse_case_names(get(inputs, "case_names"), count).map_err(err)?;
        if is_missing(inputs, "select") {
            ctx.display("status", "Waiting for select");
            return out([("result", Value::None)]);
        }
        let select = get(inputs, "select");
        let chosen: Option<(i64, Option<String>)> = match &names {
            None => {
                let idx = parse_switch_index(select).map_err(err)?;
                if (0..count).contains(&idx) { Some((idx, None)) } else { None }
            }
            Some(list) => {
                let raw = unwrap_native(select);
                let Value::Str(label) = raw else {
                    return Err(err(format!(
                        "Switch expects text when Case names are set, got {}.",
                        value_type_phrase(&raw)
                    )));
                };
                list.iter().position(|n| n == &*label).map(|idx| (idx as i64, Some(label.to_string())))
            }
        };
        if let Some((idx, label)) = chosen {
            let port = format!("value_{idx}");
            let status_name = match &label {
                Some(name) => format!("{port} ({name})"),
                None => port.clone(),
            };
            if is_missing(inputs, &port) {
                ctx.display("status", format!("Waiting for {status_name}"));
                return out([("result", Value::None)]);
            }
            ctx.display("status", format!("Selected {status_name}"));
            return out([("result", get(inputs, &port).clone())]);
        }
        if !is_missing(inputs, "default") {
            ctx.display("status", "Selected default");
            return out([("result", get(inputs, "default").clone())]);
        }
        match &names {
            None => {
                let idx = parse_switch_index(select).map_err(err)?;
                Err(err(format!("Position {idx} is out of range. Allowed range: 0 to {}.", count - 1)))
            }
            Some(list) => {
                let raw = unwrap_native(select);
                let text = raw.as_str().unwrap_or("");
                Err(err(format!("Unknown case '{text}'. Expected one of: {}.", list.join(", "))))
            }
        }
    }
    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(SwitchHooks))
    }
}

// --- IsEmpty & DefaultValue -----------------------------------------------

/// Whether *v* counts as empty. `0` and `false` are never empty.
fn is_empty_value(v: &Value, blank_as_empty: bool) -> bool {
    match v {
        Value::None => true,
        Value::Bool(_) | Value::Int(_) | Value::Float(_) => false,
        Value::Str(s) => {
            if blank_as_empty {
                s.trim().is_empty()
            } else {
                s.is_empty()
            }
        }
        Value::List(l) => l.is_empty(),
        Value::Map(m) => m.is_empty(),
        Value::Bytes(b) => b.is_empty(),
        Value::Array(a) => a.is_empty(),
        Value::Opaque(o) => {
            if let Some(table) = o.as_table() {
                return table.rows() == 0;
            }
            match o.to_native() {
                Some(native) if !matches!(native, Value::Opaque(_)) => {
                    is_empty_value(&native, blank_as_empty)
                }
                _ => false,
            }
        }
    }
}

/// `IsEmpty` ("Is Empty"): checks whether a value is missing or empty.
#[derive(Default)]
pub struct IsEmpty;
impl Kernel for IsEmpty {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        let blank_as_empty = bool_setting(inputs, "blank_as_empty", true)?;
        let empty = is_empty_value(get(inputs, "value"), blank_as_empty);
        ctx.display("status", if empty { "Empty" } else { "Not empty" });
        out([("result", Value::Bool(empty))])
    }
}

/// `DefaultValue` ("Default Value"): passes `value` through, or `default` when
/// `value` is missing (or empty if `also_replace_empty` is enabled).
#[derive(Default)]
pub struct DefaultValue;
impl Kernel for DefaultValue {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        let also_empty = bool_setting(inputs, "also_replace_empty", false)?;
        let blank_as_empty = bool_setting(inputs, "blank_as_empty", true)?;
        let value = get(inputs, "value");
        let replace = if also_empty { is_empty_value(value, blank_as_empty) } else { value.is_none() };
        if replace {
            if is_missing(inputs, "default") {
                ctx.display("status", "Waiting for default");
                return out([("result", Value::None)]);
            }
            ctx.display("status", "Used default");
            return out([("result", get_or(inputs, "default", Value::None))]);
        }
        ctx.display("status", "Passed value through");
        out([("result", value.clone())])
    }
}

pub(crate) fn entries() -> Vec<Entry> {
    let switch_initial = json!({"count": SWITCH_INITIAL});
    vec![
        entry::<Compare>("Compare"),
        entry::<BooleanLogic>("BooleanLogic"),
        entry::<Not>("Not"),
        entry::<IfElse>("IfElse"),
        dynamic_entry::<Switch>("Switch", switch_initial),
        entry::<IsEmpty>("IsEmpty"),
        entry::<DefaultValue>("DefaultValue"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_int_float_compare_and_diff() {
        let big: i64 = 9_007_199_254_740_993; // 2^53 + 1
        let below: f64 = 9_007_199_254_740_992.0; // 2^53
        assert_eq!(cmp_int_float(big, below), Some(Ordering::Greater));
        assert!(!num_eq(Num::Int(big), Num::Float(below), 0.0));
        assert!(!num_eq(Num::Int(big), Num::Float(below), 0.5));
        assert!(num_eq(Num::Int(big), Num::Float(below), 1.0));

        assert_eq!(cmp_int_float(i64::MAX, TWO_POW_63), Some(Ordering::Less));
        assert_eq!(int_float_abs_diff(i64::MAX, TWO_POW_63), 1.0);
        assert_eq!(cmp_int_float(i64::MIN, -TWO_POW_63), Some(Ordering::Equal));
        assert_eq!(cmp_int_float(i64::MIN, -TWO_POW_63 - 2048.0), Some(Ordering::Greater));
        assert_eq!(int_float_abs_diff(i64::MIN, -TWO_POW_63 - 2048.0), 2048.0);
        assert_eq!(cmp_int_float(0, -0.0), Some(Ordering::Equal));
        assert_eq!(cmp_int_float(0, 1e-300), Some(Ordering::Less));
        assert_eq!(cmp_int_float(0, -1e-300), Some(Ordering::Greater));
        assert_eq!(cmp_int_float(-3, -3.1), Some(Ordering::Greater));
        assert_eq!(cmp_int_float(3, 3.1), Some(Ordering::Less));
        assert_eq!(cmp_int_float(1, f64::NAN), None);
    }
}
