// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Port types: which wires are allowed and how a value crosses one.
//!
//! The same rules as `weave.node.port_registry.PortRegistry.get_converter`,
//! in the same order:
//!
//! 1. identity -- same type id;
//! 2. an explicit cast registered for the (source, target) pair;
//! 3. an upcast -- the source's base type is the target;
//! 4. a `Generic` target accepts everything.
//!
//! Only an explicit cast changes the value.  A cast is either
//! [`Cast::PassThrough`] (allowed, value unchanged), [`Cast::Native`]
//! (done here, for native values), or [`Cast::Host`] (the converter is a
//! host function -- a Python callable -- run through the engine's cast
//! hook).  The built-in table matches Python's ids, names and bases; the
//! Python bindings can sync custom types and casts from the live
//! registry.

use std::collections::HashMap;

use crate::value::Value;

pub type TypeId = i32;

pub const GENERIC: TypeId = 0;
/// Flow-control ports (`run`, `done`): a wire of this type carries a
/// pulse, never dirtiness.
pub const EXEC: TypeId = 70;

/// A native converter: the value, or a message saying why not.
pub type NativeCast = fn(&Value) -> Result<Value, String>;

#[derive(Clone, Copy, Debug)]
pub enum Cast {
    PassThrough,
    Native(NativeCast),
    Host,
}

#[derive(Clone, Debug)]
pub struct PortType {
    pub id: TypeId,
    pub name: String,
    pub base: TypeId,
}

/// What a wire between two types does.
#[derive(Clone, Copy, Debug)]
pub enum Conversion {
    /// The value crosses unchanged.
    Keep,
    Cast(Cast),
}

#[derive(Clone, Debug)]
pub struct TypeRegistry {
    by_id: HashMap<TypeId, PortType>,
    by_name: HashMap<String, TypeId>,
    casts: HashMap<(TypeId, TypeId), Cast>,
}

/// `(id, name, base)` of the built-in types, as `setup_default_ports`.
const BUILTIN: &[(TypeId, &str, TypeId)] = &[
    (0, "Generic", -1),
    (1, "Dummy", -1),
    (10, "Number", 0),
    (11, "Float", 10),
    (12, "Int", 10),
    (20, "Bool", -1),
    (30, "String", -1),
    (40, "Collection", 0),
    (41, "List", 40),
    (42, "Tuple", 40),
    (43, "Set", 40),
    (50, "Dict", -1),
    (51, "JSON", -1),
    (60, "Bytes", -1),
    (70, "Exec", -1),
    (80, "NdArray", -1),
    (81, "DataFrame", -1),
    (100, "Image", 0),
    (101, "QImage", 100),
    (102, "QPixmap", 100),
    (103, "PILImage", 100),
    (110, "DateTime", -1),
    (115, "Color", -1),
    (120, "PathBase", 0),
    (121, "FilePath", 120),
    (122, "DirPath", 120),
    (130, "Enum", -1),
    (140, "Regex", -1),
    (145, "Error", -1),
];

/// Pairs Python registers with a `None` converter: allowed, unchanged.
const PASS_THROUGH: &[(TypeId, TypeId)] = &[
    (30, 41),
    (30, 42),
    (41, 30),
    (42, 30),
    (43, 30),
    (50, 30),
    (50, 41),
    (50, 42),
    (50, 43),
    (80, 30),
    (81, 30),
    (103, 30),
    (122, 41),
];

/// Pairs whose converter is a Python function.  Values the core knows
/// natively are converted here for the first three; the rest need the
/// host.
const HOST: &[(TypeId, TypeId)] = &[
    (11, 80),
    (12, 80),
    (30, 110),
    (30, 115),
    (30, 120),
    (30, 121),
    (30, 122),
    (30, 140),
    (41, 42),
    (41, 43),
    (41, 51),
    (41, 80),
    (41, 81),
    (41, 115),
    (42, 41),
    (42, 43),
    (42, 80),
    (42, 115),
    (43, 41),
    (43, 42),
    (50, 51),
    (50, 81),
    (51, 30),
    (51, 41),
    (51, 50),
    (51, 81),
    (60, 30),
    (60, 41),
    (80, 41),
    (80, 42),
    (80, 81),
    (80, 103),
    (81, 41),
    (81, 50),
    (81, 51),
    (81, 80),
    (101, 60),
    (101, 102),
    (101, 103),
    (102, 60),
    (102, 101),
    (103, 80),
    (103, 101),
    (110, 11),
    (110, 12),
    (110, 30),
    (115, 30),
    (115, 41),
    (115, 42),
    (115, 50),
    (120, 30),
    (121, 30),
    (121, 60),
    (122, 30),
    (130, 12),
    (130, 30),
    (140, 30),
    (145, 20),
    (145, 30),
];

/// A number as `np.asarray` makes it: a 0-d array of its dtype (int64,
/// float64), so a native host feeds a scalar to an array port.
fn scalar_to_array(v: &Value) -> Result<Value, String> {
    use crate::array::Array;
    let a = match v {
        Value::Int(i) => Array::from_vec(vec![*i], Vec::new()),
        Value::Float(f) => Array::from_vec(vec![*f], Vec::new()),
        Value::Bool(b) => Array::from_vec(vec![*b], Vec::new()),
        other => return Err(format!("cannot make an array of '{}'", other.kind())),
    };
    a.map(|a| Value::Array(std::sync::Arc::new(a))).map_err(|e| e.to_string())
}

fn to_float(v: &Value) -> Result<Value, String> {
    v.as_f64()
        .map(Value::Float)
        .ok_or_else(|| format!("float() argument must be a number, not '{}'", v.kind()))
}

fn bool_to_int(v: &Value) -> Result<Value, String> {
    match v {
        Value::Bool(b) => Ok(Value::Int(*b as i64)),
        Value::Int(i) => Ok(Value::Int(*i)),
        Value::Float(f) => Ok(Value::Int(f.trunc() as i64)),
        other => Err(format!("int() argument must be a number, not '{}'", other.kind())),
    }
}

fn bool_to_str(v: &Value) -> Result<Value, String> {
    match v {
        Value::Bool(b) => Ok(Value::str(if *b { "True" } else { "False" })),
        Value::Str(s) => Ok(Value::Str(s.clone())),
        other => Err(format!("cannot convert '{}' to str natively", other.kind())),
    }
}

impl Default for TypeRegistry {
    fn default() -> Self {
        Self::builtin()
    }
}

impl TypeRegistry {
    pub fn empty() -> Self {
        TypeRegistry { by_id: HashMap::new(), by_name: HashMap::new(), casts: HashMap::new() }
    }

    /// The built-in types and casts.
    pub fn builtin() -> Self {
        let mut reg = Self::empty();
        for &(id, name, base) in BUILTIN {
            reg.register(id, name, base);
        }
        for &pair in PASS_THROUGH {
            reg.casts.insert(pair, Cast::PassThrough);
        }
        for &pair in HOST {
            reg.casts.insert(pair, Cast::Host);
        }
        reg.casts.insert((12, 11), Cast::Native(to_float));
        reg.casts.insert((20, 11), Cast::Native(to_float));
        reg.casts.insert((20, 12), Cast::Native(bool_to_int));
        reg.casts.insert((20, 30), Cast::Native(bool_to_str));
        // Python's `np.asarray` for a float or an int, done here.
        reg.casts.insert((11, 80), Cast::Native(scalar_to_array));
        reg.casts.insert((12, 80), Cast::Native(scalar_to_array));
        reg
    }

    /// Register a type (idempotent on the name, like Python's).
    pub fn register(&mut self, id: TypeId, name: &str, base: TypeId) -> TypeId {
        let key = name.to_lowercase();
        if let Some(&existing) = self.by_name.get(&key) {
            return existing;
        }
        self.by_name.insert(key, id);
        self.by_id.insert(id, PortType { id, name: name.to_string(), base });
        id
    }

    pub fn set_cast(&mut self, source: TypeId, target: TypeId, cast: Cast) {
        self.casts.insert((source, target), cast);
    }

    /// A type by (case-insensitive) name; unknown names are `Generic`, as
    /// `PortRegistry.get` -- `"any"` included.
    pub fn resolve(&self, name: &str) -> TypeId {
        self.by_name.get(&name.to_lowercase()).copied().unwrap_or(GENERIC)
    }

    /// Every registered type, by id.
    pub fn ids(&self) -> Vec<TypeId> {
        let mut ids: Vec<TypeId> = self.by_id.keys().copied().collect();
        ids.sort();
        ids
    }

    pub fn get(&self, id: TypeId) -> Option<&PortType> {
        self.by_id.get(&id)
    }

    pub fn name(&self, id: TypeId) -> &str {
        self.by_id.get(&id).map(|t| t.name.as_str()).unwrap_or("Generic")
    }

    /// Whether a wire from `source` to `target` is allowed, and what it does.
    pub fn conversion(&self, source: TypeId, target: TypeId) -> Option<Conversion> {
        if source == target {
            return Some(Conversion::Keep);
        }
        if let Some(cast) = self.casts.get(&(source, target)) {
            return Some(match cast {
                Cast::PassThrough => Conversion::Keep,
                other => Conversion::Cast(*other),
            });
        }
        if self.by_id.get(&source).map(|t| t.base) == Some(target) {
            return Some(Conversion::Keep);
        }
        if target == GENERIC {
            return Some(Conversion::Keep);
        }
        None
    }

    pub fn can_connect(&self, source: TypeId, target: TypeId) -> bool {
        self.conversion(source, target).is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_becomes_a_0d_array_natively() {
        let r = TypeRegistry::builtin();
        let (int, nd) = (r.resolve("Int"), r.resolve("NdArray"));
        let Some(Conversion::Cast(Cast::Native(f))) = r.conversion(int, nd) else { panic!("native") };
        let Value::Array(a) = f(&Value::Int(7)).unwrap() else { panic!("an array") };
        assert_eq!((a.shape().len(), a.len()), (0, 1));
        assert_eq!(a.to_f64(), vec![7.0]);
    }

    #[test]
    fn rules_in_python_order() {
        let r = TypeRegistry::builtin();
        let (float, int, number, string) =
            (r.resolve("float"), r.resolve("Int"), r.resolve("number"), r.resolve("string"));
        assert!(matches!(r.conversion(int, int), Some(Conversion::Keep)));
        assert!(matches!(r.conversion(int, float), Some(Conversion::Cast(Cast::Native(_)))));
        assert!(matches!(r.conversion(float, number), Some(Conversion::Keep))); // upcast
        assert!(matches!(r.conversion(string, GENERIC), Some(Conversion::Keep)));
        assert!(r.conversion(float, int).is_none());
        assert_eq!(r.resolve("any"), GENERIC);
    }
}
