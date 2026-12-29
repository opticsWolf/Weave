// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Shared value comparison, emptiness, and input-checking helpers for
//! `weave-stdlib` nodes (such as Logic and List nodes).

use std::cmp::Ordering;
use std::sync::Arc;

use weave_core::node::KernelError;
use weave_core::value::{Value, ValueMap};

use crate::py;

/// `2^63`: exact in `f64`, and the exclusive upper bound of `i64`.
pub(crate) const TWO_POW_63: f64 = 9_223_372_036_854_775_808.0;

/// Whether an input port is absent or holds `Value::None`.
pub(crate) fn is_missing(inputs: &ValueMap, name: &str) -> bool {
    inputs.get(name).is_none_or(Value::is_none)
}

/// A boolean setting from a `bool` value or `"true"` / `"false"` token.
pub(crate) fn bool_setting(inputs: &ValueMap, name: &str, default: bool) -> Result<bool, KernelError> {
    match inputs.get(name) {
        None | Some(Value::None) => Ok(default),
        Some(Value::Bool(b)) => Ok(*b),
        Some(Value::Str(s)) if s.trim().eq_ignore_ascii_case("true") => Ok(true),
        Some(Value::Str(s)) if s.trim().eq_ignore_ascii_case("false") => Ok(false),
        Some(other) => Err(KernelError::new(format!(
            "{name} must be true or false, got {}.",
            py::type_with_article(other)
        ))),
    }
}

/// Unwrap an opaque value that has a native representation when checking type
/// names, keeping the original value if it stays opaque.
pub(crate) fn value_type_phrase(v: &Value) -> String {
    match v {
        Value::Opaque(o) if o.as_table().is_some() => "a table".into(),
        Value::Opaque(o) => match o.to_native() {
            Some(native) if !matches!(native, Value::Opaque(_)) => py::type_with_article(&native),
            _ => py::type_with_article(v),
        },
        other => py::type_with_article(other),
    }
}

/// `Value` unwrapped to its native form when it is an opaque wrapper around a
/// native value; otherwise a clone.
pub(crate) fn unwrap_native(v: &Value) -> Value {
    match v {
        Value::Opaque(o) => match o.to_native() {
            Some(native) if !matches!(native, Value::Opaque(_)) => native,
            _ => v.clone(),
        },
        other => other.clone(),
    }
}

/// Wait status for missing required inputs.
pub(crate) fn wait_for(missing: &[&str]) -> String {
    match missing {
        [] => "Waiting for input".into(),
        [only] => format!("Waiting for {only}"),
        [first, second] => format!("Waiting for {first} and {second}"),
        many => format!("Waiting for {}", many.join(", ")),
    }
}

/// Exact mathematical ordering of an `i64` and an `f64` without converting
/// large integers to `f64`. Returns `None` only when `f` is `NaN`.
pub(crate) fn cmp_int_float(i: i64, f: f64) -> Option<Ordering> {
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
pub(crate) enum Num {
    Int(i64),
    Float(f64),
}

pub(crate) fn as_num(v: &Value) -> Option<Num> {
    match v {
        Value::Int(i) => Some(Num::Int(*i)),
        Value::Float(f) => Some(Num::Float(*f)),
        _ => None,
    }
}

pub(crate) fn cmp_num(a: Num, b: Num) -> Option<Ordering> {
    match (a, b) {
        (Num::Int(x), Num::Int(y)) => Some(x.cmp(&y)),
        (Num::Float(x), Num::Float(y)) => x.partial_cmp(&y),
        (Num::Int(i), Num::Float(f)) => cmp_int_float(i, f),
        (Num::Float(f), Num::Int(i)) => cmp_int_float(i, f).map(Ordering::reverse),
    }
}

pub(crate) fn num_eq(a: Num, b: Num, tolerance: f64) -> bool {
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

/// Content equality for native values, with exact integer-vs-float comparison,
/// numeric tolerance, optional text case sensitivity, and pointer identity for
/// opaque objects (including tables). Rejects arrays using `node` in the error.
pub(crate) fn values_equal(
    node: &str,
    a: &Value,
    b: &Value,
    tolerance: f64,
    match_case: bool,
) -> Result<bool, String> {
    let a = unwrap_native(a);
    let b = unwrap_native(b);
    if matches!(a, Value::Array(_)) || matches!(b, Value::Array(_)) {
        return Err(format!("{node} does not handle arrays. Use the Array Logic node instead."));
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
                if !values_equal(node, li, ri, tolerance, match_case)? {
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
                if !values_equal(node, lv, rv, tolerance, match_case)? {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        (Value::Opaque(x), Value::Opaque(y)) => Ok(Arc::ptr_eq(x, y)),
        _ => Ok(false),
    }
}

/// Ordering for numbers (exact int vs float) and text (Unicode order, optional
/// case sensitivity). Rejects arrays using `node` in the error and rejects
/// other mismatched or unorderable kinds with a plain-English error.
pub(crate) fn values_order(
    node: &str,
    a: &Value,
    b: &Value,
    match_case: bool,
) -> Result<Option<Ordering>, String> {
    let a = unwrap_native(a);
    let b = unwrap_native(b);
    if matches!(a, Value::Array(_)) || matches!(b, Value::Array(_)) {
        return Err(format!("{node} does not handle arrays. Use the Array Logic node instead."));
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

/// Whether *v* counts as empty. `0` and `false` are never empty.
pub(crate) fn is_empty_value(v: &Value, blank_as_empty: bool) -> bool {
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

    #[test]
    fn array_error_names_the_caller() {
        let arr = Value::Array(Arc::new(weave_core::array::Array::from_vec(vec![1i64, 2], vec![2]).unwrap()));
        let eq_err = values_equal("Filter", &arr, &Value::Int(1), 0.0, true).unwrap_err();
        assert_eq!(eq_err, "Filter does not handle arrays. Use the Array Logic node instead.");
        let ord_err = values_order("Sort", &arr, &Value::Int(1), true).unwrap_err();
        assert_eq!(ord_err, "Sort does not handle arrays. Use the Array Logic node instead.");
    }
}
