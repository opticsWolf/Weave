// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The values a kernel reads and writes: the contract's `value` variant.

use serde_json::Value as Json;
use weave_array::Array;

/// A value on a port or in a parameter (`weave:node/types.value`).
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Value {
    #[default]
    None,
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(String),
    Json(Json),
    Array(Array),
}

impl Value {
    /// What a parameter's JSON reads as: numbers, flags and text as
    /// themselves, anything else as JSON.
    pub fn from_json(json: Json) -> Value {
        match json {
            Json::Null => Value::None,
            Json::Bool(b) => Value::Bool(b),
            Json::Number(n) => match n.as_i64() {
                Some(i) => Value::Int(i),
                None => Value::Float(n.as_f64().unwrap_or(f64::NAN)),
            },
            Json::String(s) => Value::Text(s),
            other => Value::Json(other),
        }
    }

    /// The value as JSON (an array as nested lists).
    pub fn to_json(&self) -> Json {
        match self {
            Value::None => Json::Null,
            Value::Bool(b) => Json::Bool(*b),
            Value::Int(i) => Json::from(*i),
            Value::Float(f) => serde_json::Number::from_f64(*f).map(Json::Number).unwrap_or(Json::Null),
            Value::Text(s) => Json::String(s.clone()),
            Value::Json(j) => j.clone(),
            Value::Array(a) => a.to_json(),
        }
    }

    fn kind(&self) -> &'static str {
        match self {
            Value::None => "nothing",
            Value::Bool(_) => "a flag",
            Value::Int(_) => "an integer",
            Value::Float(_) => "a number",
            Value::Text(_) => "text",
            Value::Json(_) => "JSON",
            Value::Array(_) => "an array",
        }
    }
}

/// A Rust type a kernel reads a value as.
pub trait FromValue: Sized {
    fn from_value(v: &Value) -> Result<Self, String>;
}

/// A Rust type a kernel writes as a value.
pub trait IntoValue {
    fn into_value(self) -> Value;
}

/// A value's JSON (the derive writes defaults with it).
pub fn to_json<T: IntoValue + Clone>(v: &T) -> Json {
    v.clone().into_value().to_json()
}

fn expected(what: &str, v: &Value) -> String {
    format!("expected {what}, got {}", v.kind())
}

impl FromValue for Value {
    fn from_value(v: &Value) -> Result<Self, String> {
        Ok(v.clone())
    }
}

impl<T: FromValue> FromValue for Option<T> {
    fn from_value(v: &Value) -> Result<Self, String> {
        match v {
            Value::None => Ok(None),
            other => T::from_value(other).map(Some),
        }
    }
}

impl FromValue for f64 {
    fn from_value(v: &Value) -> Result<Self, String> {
        match v {
            Value::Float(f) => Ok(*f),
            Value::Int(i) => Ok(*i as f64),
            Value::Bool(b) => Ok(if *b { 1.0 } else { 0.0 }),
            Value::Array(a) if a.len() == 1 && !a.dtype().is_complex() => Ok(a.to_f64()[0]),
            other => Err(expected("a number", other)),
        }
    }
}

impl FromValue for f32 {
    fn from_value(v: &Value) -> Result<Self, String> {
        f64::from_value(v).map(|f| f as f32)
    }
}

impl FromValue for i64 {
    fn from_value(v: &Value) -> Result<Self, String> {
        match v {
            Value::Int(i) => Ok(*i),
            Value::Bool(b) => Ok(*b as i64),
            Value::Float(f) if f.fract() == 0.0 && f.is_finite() => Ok(*f as i64),
            other => Err(expected("an integer", other)),
        }
    }
}

macro_rules! int_from {
    ($($t:ty),+) => {$(
        impl FromValue for $t {
            fn from_value(v: &Value) -> Result<Self, String> {
                let i = i64::from_value(v)?;
                <$t>::try_from(i).map_err(|_| format!("{i} is out of range for {}", stringify!($t)))
            }
        }
    )+};
}
int_from!(i32, i16, i8, u64, u32, u16, u8, usize, isize);

impl FromValue for bool {
    fn from_value(v: &Value) -> Result<Self, String> {
        match v {
            Value::Bool(b) => Ok(*b),
            Value::Int(i) => Ok(*i != 0),
            other => Err(expected("a flag", other)),
        }
    }
}

impl FromValue for String {
    fn from_value(v: &Value) -> Result<Self, String> {
        match v {
            Value::Text(s) => Ok(s.clone()),
            Value::Json(Json::String(s)) => Ok(s.clone()),
            other => Err(expected("text", other)),
        }
    }
}

impl FromValue for Json {
    fn from_value(v: &Value) -> Result<Self, String> {
        Ok(match v {
            Value::Json(j) => j.clone(),
            Value::Text(s) => serde_json::from_str(s).unwrap_or_else(|_| Json::String(s.clone())),
            other => other.to_json(),
        })
    }
}

/// Nested lists of numbers as a float64 array.
fn array_of_lists(j: &Json) -> Result<Array, String> {
    let mut shape = Vec::new();
    let mut at = j;
    while let Json::Array(items) = at {
        shape.push(items.len());
        match items.first() {
            Some(first) => at = first,
            None => break,
        }
    }
    let mut flat = Vec::new();
    fn walk(j: &Json, depth: usize, shape: &[usize], flat: &mut Vec<f64>) -> Result<(), String> {
        match j {
            Json::Array(items) => {
                if depth >= shape.len() || items.len() != shape[depth] {
                    return Err("a ragged list is not an array".into());
                }
                items.iter().try_for_each(|i| walk(i, depth + 1, shape, flat))
            }
            Json::Number(n) if depth == shape.len() => {
                flat.push(n.as_f64().unwrap_or(f64::NAN));
                Ok(())
            }
            Json::Bool(b) if depth == shape.len() => {
                flat.push(if *b { 1.0 } else { 0.0 });
                Ok(())
            }
            _ => Err("a list of numbers is an array; this list holds something else".into()),
        }
    }
    walk(j, 0, &shape, &mut flat)?;
    Array::from_vec(flat, shape).map_err(|e| e.0)
}

impl FromValue for Array {
    fn from_value(v: &Value) -> Result<Self, String> {
        match v {
            Value::Array(a) => Ok(a.clone()),
            Value::Json(j @ Json::Array(_)) => array_of_lists(j),
            Value::Float(f) => Array::from_vec(vec![*f], vec![]).map_err(|e| e.0),
            Value::Int(i) => Array::from_vec(vec![*i as f64], vec![]).map_err(|e| e.0),
            other => Err(expected("an array", other)),
        }
    }
}

impl FromValue for Vec<f64> {
    fn from_value(v: &Value) -> Result<Self, String> {
        let a = Array::from_value(v)?;
        if a.dtype().is_complex() {
            return Err("expected real numbers, got a complex array".into());
        }
        Ok(a.to_f64())
    }
}

impl IntoValue for Value {
    fn into_value(self) -> Value {
        self
    }
}

impl<T: IntoValue> IntoValue for Option<T> {
    fn into_value(self) -> Value {
        self.map(IntoValue::into_value).unwrap_or(Value::None)
    }
}

impl IntoValue for f64 {
    fn into_value(self) -> Value {
        Value::Float(self)
    }
}

impl IntoValue for f32 {
    fn into_value(self) -> Value {
        Value::Float(self as f64)
    }
}

macro_rules! int_into {
    ($($t:ty),+) => {$(
        impl IntoValue for $t {
            fn into_value(self) -> Value {
                Value::Int(self as i64)
            }
        }
    )+};
}
int_into!(i64, i32, i16, i8, u32, u16, u8, usize, isize);

impl IntoValue for bool {
    fn into_value(self) -> Value {
        Value::Bool(self)
    }
}

impl IntoValue for String {
    fn into_value(self) -> Value {
        Value::Text(self)
    }
}

impl IntoValue for &str {
    fn into_value(self) -> Value {
        Value::Text(self.to_string())
    }
}

impl IntoValue for Json {
    fn into_value(self) -> Value {
        Value::Json(self)
    }
}

impl IntoValue for Array {
    fn into_value(self) -> Value {
        Value::Array(self)
    }
}

impl IntoValue for Vec<f64> {
    fn into_value(self) -> Value {
        Value::Array(Array::vector(self))
    }
}

impl IntoValue for Vec<f32> {
    fn into_value(self) -> Value {
        Value::Array(Array::vector(self))
    }
}

impl IntoValue for Vec<i64> {
    fn into_value(self) -> Value {
        Value::Array(Array::vector(self))
    }
}

impl FromValue for Vec<String> {
    fn from_value(v: &Value) -> Result<Self, String> {
        match v {
            Value::Json(Json::Array(items)) => items
                .iter()
                .map(|item| match item {
                    Json::String(s) => Ok(s.clone()),
                    other => Ok(other.to_string()),
                })
                .collect(),
            Value::Text(s) => {
                if let Ok(Json::Array(items)) = serde_json::from_str::<Json>(s) {
                    return items
                        .iter()
                        .map(|item| Ok(item.as_str().map(str::to_string).unwrap_or_else(|| item.to_string())))
                        .collect();
                }
                Err(expected("a list of strings", v))
            }
            other => Err(expected("a list of strings", other)),
        }
    }
}

impl IntoValue for Vec<String> {
    fn into_value(self) -> Value {
        Value::Json(Json::Array(self.into_iter().map(Json::String).collect()))
    }
}

impl FromValue for Vec<Vec<Json>> {
    fn from_value(v: &Value) -> Result<Self, String> {
        match v {
            Value::Json(Json::Array(rows)) => rows
                .iter()
                .map(|row| match row {
                    Json::Array(cells) => Ok(cells.clone()),
                    other => Err(format!("expected table row array, got {other}")),
                })
                .collect(),
            other => Err(expected("a table (list of rows)", other)),
        }
    }
}

impl IntoValue for Vec<Vec<Json>> {
    fn into_value(self) -> Value {
        Value::Json(Json::Array(self.into_iter().map(Json::Array).collect()))
    }
}
