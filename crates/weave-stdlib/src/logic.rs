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

use crate::compare::{
    TWO_POW_63, bool_setting, is_empty_value, is_missing, unwrap_native, value_type_phrase, values_equal,
    values_order, wait_for,
};
use crate::{declaration, dynamic_entry, entry, get, get_or, out, py, shape};

const SWITCH_MIN: i64 = 2;
const SWITCH_MAX: i64 = 16;
const SWITCH_INITIAL: i64 = 2;

fn err(message: impl Into<String>) -> KernelError {
    KernelError::new(message)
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

// --- Compare --------------------------------------------------------------

fn contains_array(v: &Value) -> bool {
    match v {
        Value::Array(_) => true,
        Value::Opaque(o) => matches!(o.to_native(), Some(Value::Array(_))),
        _ => false,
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
            "equal" => values_equal("Compare", a, b, tolerance, match_case).map_err(err)?,
            "not_equal" => !values_equal("Compare", a, b, tolerance, match_case).map_err(err)?,
            "less" => matches!(values_order("Compare", a, b, match_case).map_err(err)?, Some(Ordering::Less)),
            "less_equal" => {
                matches!(
                    values_order("Compare", a, b, match_case).map_err(err)?,
                    Some(Ordering::Less | Ordering::Equal)
                )
            }
            "greater" => {
                matches!(values_order("Compare", a, b, match_case).map_err(err)?, Some(Ordering::Greater))
            }
            "greater_equal" => matches!(
                values_order("Compare", a, b, match_case).map_err(err)?,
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
