// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Native value conversions and runtime `ByValue` helpers for port wires.
//!
//! Kept as free functions in a leaf module so `TypeRegistry` stays focused on
//! type registration, lookup, and wire-compatibility queries without module
//! cycles.

use std::sync::Arc;

use crate::array::{Array, DType};
use crate::value::Value;

// Mirror the core built-in ids needed by native converters and runtime typing
// so this module never depends back on `crate::types`.
const GENERIC: i32 = 0;
const DUMMY: i32 = 1;
const BOOL: i32 = 20;
const EXEC: i32 = 70;
const HOST_TYPE_ID_MIN: i32 = 200;

/// Whether *id* is a custom (suite- or plugin-declared) port type rather than a
/// built-in type.
pub fn is_custom_type(id: i32) -> bool {
    id >= HOST_TYPE_ID_MIN
}

/// Whether *source* -> *target* uses runtime `ByValue` checking (`Generic`
/// output into any non-`Exec`, non-`Dummy` target).
pub(super) fn is_by_value(source: i32, target: i32) -> bool {
    source == GENERIC && target != EXEC && target != DUMMY
}

/// The registered type id for a runtime value, or `None` for `Value::None` and
/// opaque values whose type name is not registered.
pub fn value_type_id(value: &Value, lookup: impl Fn(&str) -> Option<i32>) -> Option<i32> {
    match value {
        Value::None => None,
        Value::Bool(_) => Some(BOOL),
        Value::Int(_) => Some(12),
        Value::Float(_) => Some(11),
        Value::Str(_) => Some(30),
        Value::List(_) => Some(41),
        Value::Map(_) => Some(50),
        Value::Bytes(_) => Some(60),
        Value::Array(_) => Some(80),
        Value::Opaque(o) => lookup(&o.type_name()).or_else(|| o.as_table().map(|_| 81)),
    }
}

/// Plain-English error when a value arriving from a `Generic` output cannot
/// feed *port_name* of type *target_id* (`target_name`).
pub fn by_value_mismatch(port_name: &str, target_id: i32, target_name: &str, value: &Value) -> String {
    let port = capitalize_port(port_name);
    let want =
        if is_custom_type(target_id) { with_article(target_name) } else { target_type_phrase(target_name) };
    let got = value_type_phrase(value);
    if target_id == BOOL && matches!(value, Value::List(_) | Value::Map(_)) {
        format!("{port} needs {want}, got {got}. Use Is Empty to check if it is empty.")
    } else if target_id == BOOL && matches!(value, Value::Array(_)) {
        format!("{port} needs {want}, got {got}. Use Array Logic to test each element.")
    } else {
        format!("{port} needs {want}, got {got}.")
    }
}

fn with_article(name: &str) -> String {
    let article = match name.chars().next().map(|c| c.to_ascii_lowercase()) {
        Some('a' | 'e' | 'i' | 'o' | 'u') => "an",
        _ => "a",
    };
    format!("{article} {name}")
}

/// Plain-English phrase for a runtime value's kind (`"a list"`, `"text"`, `"a table"`).
pub fn value_type_phrase(v: &Value) -> String {
    match v {
        Value::None => "no value".into(),
        Value::Bool(_) => "a true/false value".into(),
        Value::Int(_) => "an integer".into(),
        Value::Float(_) => "a number".into(),
        Value::Str(_) => "text".into(),
        Value::List(_) => "a list".into(),
        Value::Map(_) => "a dictionary".into(),
        Value::Bytes(_) => "bytes".into(),
        Value::Array(_) => "an array".into(),
        Value::Opaque(o) => {
            if o.as_table().is_some() {
                "a table".into()
            } else {
                with_article(&o.type_name())
            }
        }
    }
}

/// Plain-English phrase describing what a target port type expects.
pub fn target_type_phrase(name: &str) -> String {
    match name.to_ascii_lowercase().as_str() {
        "bool" => "true or false".into(),
        "int" => "an integer".into(),
        "float" | "number" => "a number".into(),
        "string" => "text".into(),
        "list" => "a list".into(),
        "tuple" => "a tuple".into(),
        "set" => "a set".into(),
        "collection" => "a collection".into(),
        "dict" | "json" => "a dictionary".into(),
        "bytes" => "bytes".into(),
        "ndarray" => "an array".into(),
        "dataframe" => "a table".into(),
        "filepath" => "a file path".into(),
        "dirpath" => "a folder path".into(),
        "dirpath_list" => "a list of folders".into(),
        "pathbase" => "a path".into(),
        "datetime" => "a date and time".into(),
        "color" => "a color".into(),
        "regex" => "a regular expression".into(),
        "image" | "qimage" | "qpixmap" | "pilimage" => "an image".into(),
        _ => with_article(name),
    }
}

/// Prefix a wire-conversion error with the receiving input port's visible name
/// (e.g. `"Y: cannot make an array from a list containing text."`).
pub fn format_cast_error(port_name: &str, err: &str) -> String {
    let port = capitalize_port(port_name);
    let mut chars = err.chars();
    let body = match chars.next() {
        Some(c) if c.is_ascii_uppercase() && chars.as_str().starts_with(|n: char| n.is_ascii_lowercase()) => {
            format!("{}{}", c.to_ascii_lowercase(), chars.as_str())
        }
        _ => err.to_string(),
    };
    format!("{port}: {body}")
}

fn capitalize_port(name: &str) -> String {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
        None => "Input".into(),
    }
}

fn quote_short(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let shown: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() { format!("\"{shown}...\"") } else { format!("\"{shown}\"") }
}

/// A number as `np.asarray` makes it: a 0-d array of its dtype (int64,
/// float64, bool), so a native host feeds a scalar to an array port.
pub(super) fn scalar_to_array(v: &Value) -> Result<Value, String> {
    let a = match v {
        Value::Int(i) => Array::from_vec(vec![*i], Vec::new()),
        Value::Float(f) => Array::from_vec(vec![*f], Vec::new()),
        Value::Bool(b) => Array::from_vec(vec![*b], Vec::new()),
        other => return Err(format!("Cannot make an array from {}.", value_type_phrase(other))),
    };
    a.map(|a| Value::Array(Arc::new(a))).map_err(|e| e.to_string())
}

/// A rectangular native list of numbers, booleans, or missing values (`None`)
/// as an N-dimensional array, keeping `i64` exact when every leaf is an integer
/// and `bool` when every leaf is a boolean; otherwise promoting to `f64` (with
/// missing values beside numbers becoming `NaN`). A list containing only
/// missing values, or missing values beside booleans only, is rejected.
pub(super) fn list_to_array(v: &Value) -> Result<Value, String> {
    #[derive(Clone, Copy)]
    enum Kind {
        Bool,
        Int,
        Float,
    }
    fn walk(
        val: &Value,
        depth: usize,
        shape: &mut Vec<usize>,
        leaf_depth: &mut Option<usize>,
        kind: &mut Option<Kind>,
        has_missing: &mut bool,
        out: &mut Vec<Value>,
    ) -> Result<(), String> {
        match val {
            Value::List(items) => {
                if leaf_depth.is_some_and(|d| depth >= d) {
                    return Err("Cannot make an array from a ragged list.".into());
                }
                if shape.len() == depth {
                    shape.push(items.len());
                } else if shape[depth] != items.len() {
                    return Err("Cannot make an array from a ragged list.".into());
                }
                for item in items.iter() {
                    walk(item, depth + 1, shape, leaf_depth, kind, has_missing, out)?;
                }
                Ok(())
            }
            leaf => {
                match *leaf_depth {
                    None if depth == shape.len() => *leaf_depth = Some(depth),
                    Some(d) if d == depth => {}
                    _ => return Err("Cannot make an array from a ragged list.".into()),
                }
                match leaf {
                    Value::None => *has_missing = true,
                    Value::Bool(_) => {
                        *kind = Some(match *kind {
                            None | Some(Kind::Bool) => Kind::Bool,
                            _ => Kind::Float,
                        });
                    }
                    Value::Int(_) => {
                        *kind = Some(match *kind {
                            None | Some(Kind::Int) => Kind::Int,
                            _ => Kind::Float,
                        });
                    }
                    Value::Float(_) => *kind = Some(Kind::Float),
                    other => {
                        return Err(format!(
                            "Cannot make an array from a list containing {}.",
                            value_type_phrase(other)
                        ));
                    }
                }
                out.push(leaf.clone());
                Ok(())
            }
        }
    }
    let Value::List(_) = v else {
        return Err(format!("Cannot make an array from {}.", value_type_phrase(v)));
    };
    let (mut shape, mut leaf_depth, mut kind, mut has_missing, mut flat) =
        (Vec::new(), None, None, false, Vec::new());
    walk(v, 0, &mut shape, &mut leaf_depth, &mut kind, &mut has_missing, &mut flat)?;
    if flat.len() != shape.iter().product::<usize>() {
        return Err("Cannot make an array from a ragged list.".into());
    }
    if has_missing {
        match kind {
            None => {
                return Err("Cannot make an array from a list containing only missing values.".into());
            }
            Some(Kind::Bool) => {
                return Err(
                    "Cannot make an array from a list containing missing values beside true/false only."
                        .into(),
                );
            }
            Some(Kind::Int | Kind::Float) => kind = Some(Kind::Float),
        }
    }
    let arr = match kind {
        None => Array::from_vec(Vec::<f64>::new(), shape),
        Some(Kind::Bool) => {
            Array::from_vec(flat.into_iter().map(|x| matches!(x, Value::Bool(true))).collect(), shape)
        }
        Some(Kind::Int) => Array::from_vec(
            flat.into_iter().map(|x| if let Value::Int(i) = x { i } else { 0 }).collect(),
            shape,
        ),
        Some(Kind::Float) => Array::from_vec(
            flat.into_iter()
                .map(|x| match x {
                    Value::None => f64::NAN,
                    other => other.as_f64().unwrap_or(f64::NAN),
                })
                .collect(),
            shape,
        ),
    };
    arr.map(|a| Value::Array(Arc::new(a))).map_err(|e| e.to_string())
}

fn array_element(a: &Array, i: usize) -> Result<Value, String> {
    if !a.is_valid(i) {
        return Ok(Value::None);
    }
    let dtype = a.dtype();
    let b = &a.bytes()[i * dtype.size()..(i + 1) * dtype.size()];
    Ok(match dtype {
        DType::Bool => Value::Bool(b[0] != 0),
        DType::I8 => Value::Int(i8::from_le_bytes(b.try_into().unwrap()) as i64),
        DType::I16 => Value::Int(i16::from_le_bytes(b.try_into().unwrap()) as i64),
        DType::I32 => Value::Int(i32::from_le_bytes(b.try_into().unwrap()) as i64),
        DType::I64 => Value::Int(i64::from_le_bytes(b.try_into().unwrap())),
        DType::U8 => Value::Int(b[0] as i64),
        DType::U16 => Value::Int(u16::from_le_bytes(b.try_into().unwrap()) as i64),
        DType::U32 => Value::Int(u32::from_le_bytes(b.try_into().unwrap()) as i64),
        DType::U64 => {
            let x = u64::from_le_bytes(b.try_into().unwrap());
            Value::Int(
                i64::try_from(x).map_err(|_| "An unsigned integer is too large for a 64-bit integer.")?,
            )
        }
        DType::F32 => Value::Float(f32::from_le_bytes(b.try_into().unwrap()) as f64),
        DType::F64 => Value::Float(f64::from_le_bytes(b.try_into().unwrap())),
        DType::C64 => {
            let re = f32::from_le_bytes(b[0..4].try_into().unwrap()) as f64;
            let im = f32::from_le_bytes(b[4..8].try_into().unwrap()) as f64;
            Value::list(vec![Value::Float(re), Value::Float(im)])
        }
        DType::C128 => {
            let re = f64::from_le_bytes(b[0..8].try_into().unwrap());
            let im = f64::from_le_bytes(b[8..16].try_into().unwrap());
            Value::list(vec![Value::Float(re), Value::Float(im)])
        }
    })
}

/// An N-dimensional array as nested native lists, keeping integers exact and
/// booleans as booleans. A 0-D array becomes a one-element list.
pub(super) fn array_to_list(v: &Value) -> Result<Value, String> {
    fn build(a: &Array, shape: &[usize], offset: &mut usize) -> Result<Value, String> {
        let Some((&dim, rest)) = shape.split_first() else {
            let elem = array_element(a, *offset)?;
            *offset += 1;
            return Ok(elem);
        };
        let mut items = Vec::with_capacity(dim);
        for _ in 0..dim {
            items.push(build(a, rest, offset)?);
        }
        Ok(Value::list(items))
    }
    let Value::Array(a) = v else {
        return Err(format!("Expected an array, got {}.", value_type_phrase(v)));
    };
    if a.shape().is_empty() {
        return Ok(Value::list(vec![array_element(a, 0)?]));
    }
    let mut offset = 0;
    build(a, a.shape(), &mut offset)
}

pub(super) fn to_float(v: &Value) -> Result<Value, String> {
    v.as_f64().map(Value::Float).ok_or_else(|| format!("Expected a number, got {}.", value_type_phrase(v)))
}

pub(super) fn to_int(v: &Value) -> Result<Value, String> {
    match v {
        Value::Bool(b) => Ok(Value::Int(*b as i64)),
        Value::Int(i) => Ok(Value::Int(*i)),
        Value::Float(f) => {
            if f.is_nan() {
                return Err("Cannot convert NaN to an integer".into());
            }
            if f.is_infinite() {
                return Err("Cannot convert infinity to an integer".into());
            }
            let t = f.trunc();
            const I64_BOUND: f64 = 9_223_372_036_854_775_808.0; // 2^63
            if !(-I64_BOUND..I64_BOUND).contains(&t) {
                return Err("The result does not fit into a 64-bit integer".into());
            }
            Ok(Value::Int(t as i64))
        }
        other => Err(format!("Expected a number, got {}.", value_type_phrase(other))),
    }
}

/// Format a float as shortest round-trip text: fixed notation for exponents
/// `-4..16` (`3.0`, `0.1`, `1234.5`), scientific notation otherwise (`1e+16`,
/// `1e+300`, `1e-05`), and `nan` / `inf` / `-inf` for non-finite values.
pub fn format_float(x: f64) -> String {
    if x.is_nan() {
        return "nan".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "inf".into() } else { "-inf".into() };
    }
    if x == 0.0 {
        return if x.is_sign_negative() { "-0.0".into() } else { "0.0".into() };
    }
    let sci = format!("{x:e}");
    let (mantissa, exp) = sci.split_once('e').expect("{:e} has an exponent");
    let exp: i32 = exp.parse().expect("an integer exponent");
    let (sign, mantissa) = match mantissa.strip_prefix('-') {
        Some(m) => ("-", m),
        None => ("", mantissa),
    };
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    if (-4..16).contains(&exp) {
        let point = exp + 1;
        let text = if point <= 0 {
            format!("0.{}{}", "0".repeat((-point) as usize), digits)
        } else if point as usize >= digits.len() {
            format!("{}{}.0", digits, "0".repeat(point as usize - digits.len()))
        } else {
            let (a, b) = digits.split_at(point as usize);
            format!("{a}.{b}")
        };
        format!("{sign}{text}")
    } else {
        let (head, tail) = digits.split_at(1);
        let mant = if tail.is_empty() { head.to_string() } else { format!("{head}.{tail}") };
        let esign = if exp < 0 { '-' } else { '+' };
        format!("{sign}{mant}e{esign}{:02}", exp.abs())
    }
}

pub(super) fn number_to_str(v: &Value) -> Result<Value, String> {
    match v {
        Value::Int(i) => Ok(Value::str(i.to_string())),
        Value::Float(f) => Ok(Value::str(format_float(*f))),
        Value::Bool(b) => Ok(Value::str(if *b { "True" } else { "False" })),
        Value::Str(s) => Ok(Value::Str(s.clone())),
        other => Err(format!("Expected a number, got {}.", value_type_phrase(other))),
    }
}

pub(super) fn bool_to_str(v: &Value) -> Result<Value, String> {
    match v {
        Value::Bool(b) => Ok(Value::str(if *b { "True" } else { "False" })),
        Value::Str(s) => Ok(Value::Str(s.clone())),
        other => Err(format!("Cannot convert {} to text.", value_type_phrase(other))),
    }
}

pub(super) fn number_to_bool(v: &Value) -> Result<Value, String> {
    match v {
        Value::Bool(b) => Ok(Value::Bool(*b)),
        Value::Int(i) => Ok(Value::Bool(*i != 0)),
        Value::Float(f) => {
            if f.is_nan() {
                return Err("Cannot turn NaN into true or false.".into());
            }
            Ok(Value::Bool(*f != 0.0))
        }
        other => Err(format!("Cannot turn {} into true or false.", value_type_phrase(other))),
    }
}

pub(super) fn str_to_bool(v: &Value) -> Result<Value, String> {
    match v {
        Value::Str(s) => {
            let trimmed = s.trim();
            if trimmed.eq_ignore_ascii_case("true") {
                Ok(Value::Bool(true))
            } else if trimmed.eq_ignore_ascii_case("false") {
                Ok(Value::Bool(false))
            } else {
                Err(format!("Expected \"true\" or \"false\", got {}.", quote_short(trimmed, 40)))
            }
        }
        other => Err(format!("Expected \"true\" or \"false\", got {}.", value_type_phrase(other))),
    }
}

fn validate_json(v: &Value) -> Result<(), String> {
    match v {
        Value::None | Value::Bool(_) | Value::Int(_) | Value::Str(_) => Ok(()),
        Value::Float(f) if f.is_finite() => Ok(()),
        Value::Float(_) => Err("JSON does not support NaN or infinity.".into()),
        Value::List(items) => {
            for item in items.iter() {
                validate_json(item)?;
            }
            Ok(())
        }
        Value::Map(map) => {
            for item in map.values() {
                validate_json(item)?;
            }
            Ok(())
        }
        other => Err(format!("Cannot use {} as JSON.", value_type_phrase(other))),
    }
}

/// Dictionary, list, or scalar into a `JSON` port: passed unchanged when
/// valid JSON data, otherwise a plain error.
pub(super) fn to_json_value(v: &Value) -> Result<Value, String> {
    validate_json(v)?;
    Ok(v.clone())
}

pub(super) fn json_to_str(v: &Value) -> Result<Value, String> {
    if matches!(v, Value::Str(_)) {
        return Ok(v.clone());
    }
    validate_json(v)?;
    let j = v.to_json().ok_or_else(|| format!("Cannot turn {} into JSON text.", value_type_phrase(v)))?;
    serde_json::to_string(&j).map(Value::str).map_err(|e| e.to_string())
}

pub(super) fn json_to_list(v: &Value) -> Result<Value, String> {
    match v {
        Value::List(_) => Ok(v.clone()),
        other => Err(format!("Expected a list, got {}.", value_type_phrase(other))),
    }
}

pub(super) fn json_to_dict(v: &Value) -> Result<Value, String> {
    match v {
        Value::Map(_) => Ok(v.clone()),
        other => Err(format!("Expected a dictionary, got {}.", value_type_phrase(other))),
    }
}

pub(super) fn bytes_to_str(v: &Value) -> Result<Value, String> {
    match v {
        Value::Str(_) => Ok(v.clone()),
        Value::Bytes(b) => {
            std::str::from_utf8(b).map(Value::str).map_err(|_| "Bytes are not valid UTF-8 text.".into())
        }
        other => Err(format!("Expected bytes, got {}.", value_type_phrase(other))),
    }
}

pub(super) fn bytes_to_list(v: &Value) -> Result<Value, String> {
    match v {
        Value::Bytes(b) => Ok(Value::list(b.iter().map(|&x| Value::Int(x as i64)).collect())),
        other => Err(format!("Expected bytes, got {}.", value_type_phrase(other))),
    }
}

/// `dirpath` / `string` -> `dirpath_list`: one folder is a list of one; empty
/// text becomes an empty list.
pub(super) fn dirpath_to_list(v: &Value) -> Result<Value, String> {
    let items = match v {
        Value::None | Value::Bool(false) => Vec::new(),
        Value::Bool(true) => vec![Value::str("True")],
        Value::Int(0) | Value::Float(0.0) => Vec::new(),
        Value::Str(s) if s.is_empty() => Vec::new(),
        other => vec![other.clone()],
    };
    Ok(Value::list(items))
}

/// `list` -> `dirpath_list`: accepts a list of text paths unchanged.
pub(super) fn list_to_dirpath_list(v: &Value) -> Result<Value, String> {
    let Value::List(items) = v else {
        return Err(format!("Expected a list of folders, got {}.", value_type_phrase(v)));
    };
    for item in items.iter() {
        if !matches!(item, Value::Str(_)) {
            return Err(format!(
                "A folder list may only contain text paths, got {}.",
                value_type_phrase(item)
            ));
        }
    }
    Ok(v.clone())
}

/// `dirpath_list` -> `string`: text passes unchanged; a list joins lines with
/// `\n`.
pub(super) fn dirpath_list_to_str(v: &Value) -> Result<Value, String> {
    match v {
        Value::Str(_) => Ok(v.clone()),
        Value::None => Ok(Value::str("")),
        Value::List(items) => {
            let mut parts = Vec::with_capacity(items.len());
            for item in items.iter() {
                match item {
                    Value::Str(s) => parts.push(s.as_ref()),
                    other => {
                        return Err(format!(
                            "A folder list may only contain text paths, got {}.",
                            value_type_phrase(other)
                        ));
                    }
                }
            }
            Ok(Value::str(parts.join("\n")))
        }
        other => Err(format!("Expected a list of folders, got {}.", value_type_phrase(other))),
    }
}
