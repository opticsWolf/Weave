// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Values that flow along wires and sit in parameters.
//!
//! The Python engine passes arbitrary objects.  The Rust core needs to
//! *read* some of them (a native kernel adding two floats) and only
//! *carry* the rest (a NumPy array going from one Python node to the
//! next).  [`Value`] therefore has native variants for what serializes
//! as JSON, and [`Value::Opaque`] for everything else: a host object the
//! core moves around without looking inside.  The Python bindings put a
//! `PyObject` there, so values between two Python nodes are never
//! converted, and cloning a value is a reference-count bump.

use std::any::Any;
use std::fmt;
use std::sync::Arc;

use indexmap::IndexMap;

use crate::array::Array;

/// A host object the core carries but cannot inspect.
pub trait Opaque: Send + Sync + fmt::Debug {
    /// Name of the host type, for messages (`"ndarray"`).
    fn type_name(&self) -> String;
    /// Downcasting hook for the host that created it.
    fn as_any(&self) -> &dyn Any;
    /// The value as native data, if it has a native form (a Python list,
    /// a NumPy scalar).  Lets a native kernel read what a host node made.
    fn to_native(&self) -> Option<Value> {
        None
    }
    /// The value as a table read cell by cell (a native DataFrame), so a
    /// table display can show it a window at a time without knowing its
    /// type. Must not call into a host: it is read while the graph is held.
    fn as_table(&self) -> Option<&dyn Table> {
        None
    }
}

/// A table a value holds: named, typed columns of equal length, read
/// one cell at a time ([`Opaque::as_table`]).
pub trait Table {
    /// The number of rows.
    fn rows(&self) -> usize;
    /// The column names, in order.
    fn columns(&self) -> Vec<String>;
    /// Each column's type, as its library names it (`"Int64"`).
    fn dtypes(&self) -> Vec<String>;
    /// The cell at *row*, *col* as the table view shows it.
    fn cell_text(&self, row: usize, col: usize) -> String;
    /// Whether the cell at *row*, *col* is missing (empty / `null`).
    /// Defaults to checking whether `cell_text` equals `"null"`.
    fn is_null(&self, row: usize, col: usize) -> bool {
        self.cell_text(row, col) == "null"
    }
}

/// A value on a wire, in a cache or in a parameter.
#[derive(Clone, Debug, Default)]
pub enum Value {
    /// Absence.  Python's `None`: what an unconnected input delivers.
    #[default]
    None,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(Arc<str>),
    List(Arc<Vec<Value>>),
    Map(Arc<IndexMap<String, Value>>),
    Bytes(Arc<[u8]>),
    /// An N-dimensional array with Arrow's layout ([`crate::array`]):
    /// what a NumPy array becomes when a native kernel reads it, and what
    /// a native kernel hands back.
    Array(Arc<Array>),
    Opaque(Arc<dyn Opaque>),
}

impl Value {
    pub fn is_none(&self) -> bool {
        matches!(self, Value::None)
    }

    pub fn str(s: impl AsRef<str>) -> Value {
        Value::Str(Arc::from(s.as_ref()))
    }

    pub fn list(items: Vec<Value>) -> Value {
        Value::List(Arc::new(items))
    }

    pub fn map(items: IndexMap<String, Value>) -> Value {
        Value::Map(Arc::new(items))
    }

    /// A number as `f64` (Python's `float(x)` for bools and ints too).
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Float(f) => Some(*f),
            Value::Int(i) => Some(*i as f64),
            Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
            // A one-element array reads as its element, as Python's
            // float() of it did.
            Value::Array(a) if a.len() == 1 && !a.dtype().is_complex() => a.to_f64().first().copied(),
            Value::Opaque(o) => o.to_native().and_then(|v| match v {
                Value::Opaque(_) => None,
                native => native.as_f64(),
            }),
            _ => None,
        }
    }

    /// The value with an opaque host object replaced by its native form,
    /// where it has one (see [`Opaque::to_native`]).
    pub fn native(&self) -> Value {
        match self {
            Value::Opaque(o) => o.to_native().unwrap_or_else(|| self.clone()),
            other => other.clone(),
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }

    /// Short type name, for messages.
    pub fn kind(&self) -> String {
        match self {
            Value::None => "None".into(),
            Value::Bool(_) => "bool".into(),
            Value::Int(_) => "int".into(),
            Value::Float(_) => "float".into(),
            Value::Str(_) => "str".into(),
            Value::List(_) => "list".into(),
            Value::Map(_) => "dict".into(),
            Value::Bytes(_) => "bytes".into(),
            Value::Array(_) => "ndarray".into(),
            Value::Opaque(o) => o.type_name(),
        }
    }

    /// The value as JSON, or `None` for an opaque value (which has no
    /// JSON form; the host serializes those itself).
    pub fn to_json(&self) -> Option<serde_json::Value> {
        use serde_json::Value as J;
        Some(match self {
            Value::None => J::Null,
            Value::Bool(b) => J::Bool(*b),
            Value::Int(i) => J::from(*i),
            // JSON has no NaN/inf; Python's json writes NaN/Infinity,
            // which serde_json cannot.  Null is the safe reading.
            Value::Float(f) => serde_json::Number::from_f64(*f).map(J::Number).unwrap_or(J::Null),
            Value::Str(s) => J::String(s.to_string()),
            Value::List(items) => J::Array(items.iter().map(|v| v.to_json()).collect::<Option<Vec<_>>>()?),
            Value::Map(items) => {
                let mut out = serde_json::Map::new();
                for (k, v) in items.iter() {
                    out.insert(k.clone(), v.to_json()?);
                }
                J::Object(out)
            }
            Value::Bytes(b) => J::Array(b.iter().map(|x| J::from(*x)).collect()),
            Value::Array(a) => a.to_json(),
            Value::Opaque(_) => return None,
        })
    }

    pub fn from_json(json: &serde_json::Value) -> Value {
        use serde_json::Value as J;
        match json {
            J::Null => Value::None,
            J::Bool(b) => Value::Bool(*b),
            J::Number(n) => match n.as_i64() {
                Some(i) => Value::Int(i),
                None => Value::Float(n.as_f64().unwrap_or(f64::NAN)),
            },
            J::String(s) => Value::str(s),
            J::Array(items) => Value::list(items.iter().map(Value::from_json).collect()),
            J::Object(items) => {
                Value::map(items.iter().map(|(k, v)| (k.clone(), Value::from_json(v))).collect())
            }
        }
    }
}

/// Equality as Python's `==` would see it for native values: `1 == 1.0`,
/// `True == 1`.  Opaque values are equal only when they are the same
/// object.
impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        use Value::*;
        match (self, other) {
            (None, None) => true,
            (Str(a), Str(b)) => a == b,
            (List(a), List(b)) => a == b,
            (Map(a), Map(b)) => a == b,
            (Bytes(a), Bytes(b)) => a == b,
            (Array(a), Array(b)) => Arc::ptr_eq(a, b) || a == b,
            (Opaque(a), Opaque(b)) => Arc::ptr_eq(a, b),
            (a, b) => match (a.as_f64(), b.as_f64()) {
                (Some(x), Some(y)) => x == y,
                _ => false,
            },
        }
    }
}

impl From<Array> for Value {
    fn from(a: Array) -> Self {
        Value::Array(Arc::new(a))
    }
}

impl Value {
    /// The array, if this is one (or an opaque host array with a native
    /// form, read without a copy where the host allows it).
    pub fn as_array(&self) -> Option<Arc<Array>> {
        match self {
            Value::Array(a) => Some(a.clone()),
            Value::Opaque(o) => match o.to_native() {
                Some(Value::Array(a)) => Some(a),
                _ => None,
            },
            _ => None,
        }
    }
}

impl From<f64> for Value {
    fn from(v: f64) -> Self {
        Value::Float(v)
    }
}
impl From<i64> for Value {
    fn from(v: i64) -> Self {
        Value::Int(v)
    }
}
impl From<bool> for Value {
    fn from(v: bool) -> Self {
        Value::Bool(v)
    }
}
impl From<&str> for Value {
    fn from(v: &str) -> Self {
        Value::str(v)
    }
}
impl From<String> for Value {
    fn from(v: String) -> Self {
        Value::str(v)
    }
}

/// Ordered name → value map: a node's inputs or outputs.
pub type ValueMap = IndexMap<String, Value>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_equality() {
        assert_eq!(Value::Int(1), Value::Float(1.0));
        assert_eq!(Value::Bool(true), Value::Int(1));
        assert_ne!(Value::str("1"), Value::Int(1));
    }

    #[test]
    fn json_round_trip_keeps_order() {
        let json: serde_json::Value =
            serde_json::from_str(r#"{"b": 1, "a": [1.5, "x", null, true]}"#).unwrap();
        let v = Value::from_json(&json);
        assert_eq!(v.to_json().unwrap(), json);
        if let Value::Map(m) = v {
            assert_eq!(m.keys().collect::<Vec<_>>(), ["b", "a"]);
        }
    }
}
