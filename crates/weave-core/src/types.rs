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
//! 4. a `Generic` target accepts everything;
//! 5. a `Generic` source connects to any target except `Exec` and `Dummy`
//!    ([`Conversion::ByValue`]), checked and converted at run time from the
//!    arriving value's own type.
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
pub const DUMMY: TypeId = 1;
pub const BOOL: TypeId = 20;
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
    /// A `Generic` (`any`) output wired to a typed input: allowed when
    /// connecting, checked and converted at run time from the arriving
    /// value's own type.
    ByValue,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TypeMeta {
    pub description: Option<String>,
    pub encoding: Option<String>,
    pub required_keys: Vec<String>,
    pub schema: Option<String>,
}

#[derive(Clone, Debug)]
pub struct TypeRegistry {
    by_id: HashMap<TypeId, PortType>,
    by_name: HashMap<String, TypeId>,
    casts: HashMap<(TypeId, TypeId), Cast>,
    meta: HashMap<TypeId, TypeMeta>,
    next_plugin_id: TypeId,
    /// Host custom types a plugin set adopted through `[[port_type]]`: the
    /// host's original base and metadata, restored when that set unloads.
    adopted_host: HashMap<TypeId, (TypeId, Option<TypeMeta>)>,
}

/// Host custom types live from here up, below plugin-declared types: built-ins
/// stop at 145, compiled-in suites such as Silk start at 200, and plugin sets
/// allocate from [`PLUGIN_TYPE_ID_BASE`].
pub const HOST_TYPE_ID_MIN: TypeId = 200;

/// Plugin-declared port types take ids from here up, away from the
/// built-in ids and the numbers the standard library uses.
pub const PLUGIN_TYPE_ID_BASE: TypeId = 10_000;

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
    (123, "dirpath_list", 41),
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
    (123, 41),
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
    (30, 123),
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
    (123, 30),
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

/// A rectangular native list of numbers or booleans as an N-dimensional array,
/// keeping `i64` exact when every leaf is an integer and `bool` when every leaf
/// is a boolean; otherwise promoting to `f64`.
fn list_to_array(v: &Value) -> Result<Value, String> {
    use crate::array::Array;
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
                    walk(item, depth + 1, shape, leaf_depth, kind, out)?;
                }
                Ok(())
            }
            leaf => {
                match *leaf_depth {
                    None if depth == shape.len() => *leaf_depth = Some(depth),
                    Some(d) if d == depth => {}
                    _ => return Err("Cannot make an array from a ragged list.".into()),
                }
                let next = match leaf {
                    Value::Bool(_) => Kind::Bool,
                    Value::Int(_) => Kind::Int,
                    Value::Float(_) => Kind::Float,
                    other => {
                        return Err(format!(
                            "Cannot make an array from a list containing {}.",
                            value_type_phrase(other)
                        ));
                    }
                };
                *kind = Some(match (*kind, next) {
                    (None, k) => k,
                    (Some(Kind::Bool), Kind::Bool) => Kind::Bool,
                    (Some(Kind::Int), Kind::Int) => Kind::Int,
                    _ => Kind::Float,
                });
                out.push(leaf.clone());
                Ok(())
            }
        }
    }
    let Value::List(_) = v else {
        return Err(format!("Cannot make an array from {}.", value_type_phrase(v)));
    };
    let (mut shape, mut leaf_depth, mut kind, mut flat) = (Vec::new(), None, None, Vec::new());
    walk(v, 0, &mut shape, &mut leaf_depth, &mut kind, &mut flat)?;
    if flat.len() != shape.iter().product::<usize>() {
        return Err("Cannot make an array from a ragged list.".into());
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
        Some(Kind::Float) => {
            Array::from_vec(flat.into_iter().map(|x| x.as_f64().unwrap_or(f64::NAN)).collect(), shape)
        }
    };
    arr.map(|a| Value::Array(std::sync::Arc::new(a))).map_err(|e| e.to_string())
}

fn to_float(v: &Value) -> Result<Value, String> {
    v.as_f64()
        .map(Value::Float)
        .ok_or_else(|| format!("float() argument must be a number, not '{}'", v.kind()))
}

fn to_int(v: &Value) -> Result<Value, String> {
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
        other => Err(format!("Expected a number, got {}", other.kind())),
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
    // Rust's `{:e}` is the shortest round-trip form: "-1.2345e3".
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

fn number_to_str(v: &Value) -> Result<Value, String> {
    match v {
        Value::Int(i) => Ok(Value::str(i.to_string())),
        Value::Float(f) => Ok(Value::str(format_float(*f))),
        Value::Bool(b) => Ok(Value::str(if *b { "True" } else { "False" })),
        Value::Str(s) => Ok(Value::Str(s.clone())),
        other => Err(format!("Expected a number, got {}", other.kind())),
    }
}

fn bool_to_str(v: &Value) -> Result<Value, String> {
    match v {
        Value::Bool(b) => Ok(Value::str(if *b { "True" } else { "False" })),
        Value::Str(s) => Ok(Value::Str(s.clone())),
        other => Err(format!("cannot convert '{}' to str natively", other.kind())),
    }
}

fn quote_short(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let shown: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() { format!("\"{shown}...\"") } else { format!("\"{shown}\"") }
}

fn number_to_bool(v: &Value) -> Result<Value, String> {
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

fn str_to_bool(v: &Value) -> Result<Value, String> {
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

fn capitalize_port(name: &str) -> String {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
        None => "Input".into(),
    }
}

/// `dirpath` -> `dirpath_list`: one folder is a list of one.
fn dirpath_to_list(v: &Value) -> Result<Value, String> {
    let items = match v {
        Value::None | Value::Bool(false) => Vec::new(),
        Value::Bool(true) => vec![Value::str("True")],
        Value::Int(0) | Value::Float(0.0) => Vec::new(),
        Value::Str(s) if s.is_empty() => Vec::new(),
        other => vec![other.clone()],
    };
    Ok(Value::list(items))
}

impl Default for TypeRegistry {
    fn default() -> Self {
        Self::builtin()
    }
}

impl TypeRegistry {
    pub fn empty() -> Self {
        TypeRegistry {
            by_id: HashMap::new(),
            by_name: HashMap::new(),
            casts: HashMap::new(),
            meta: HashMap::new(),
            next_plugin_id: PLUGIN_TYPE_ID_BASE,
            adopted_host: HashMap::new(),
        }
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
        reg.casts.insert((10, 11), Cast::Native(to_float));
        reg.casts.insert((10, 12), Cast::Native(to_int));
        reg.casts.insert((10, 20), Cast::Native(number_to_bool));
        reg.casts.insert((10, 30), Cast::Native(number_to_str));
        reg.casts.insert((10, 80), Cast::Native(scalar_to_array));
        reg.casts.insert((11, 20), Cast::Native(number_to_bool));
        reg.casts.insert((12, 11), Cast::Native(to_float));
        reg.casts.insert((12, 20), Cast::Native(number_to_bool));
        reg.casts.insert((20, 10), Cast::PassThrough);
        reg.casts.insert((20, 11), Cast::Native(to_float));
        reg.casts.insert((20, 12), Cast::Native(to_int));
        reg.casts.insert((20, 30), Cast::Native(bool_to_str));
        reg.casts.insert((30, 20), Cast::Native(str_to_bool));
        reg.casts.insert((41, 80), Cast::Native(list_to_array));
        // Python's `np.asarray` for a float or an int, done here.
        reg.casts.insert((11, 80), Cast::Native(scalar_to_array));
        reg.casts.insert((12, 80), Cast::Native(scalar_to_array));
        // One folder is a list of one.
        reg.casts.insert((122, 123), Cast::Native(dirpath_to_list));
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

    /// The id of the type named *name* (case-insensitive), if any.
    pub fn lookup(&self, name: &str) -> Option<TypeId> {
        let key = name.to_lowercase();
        self.by_name
            .get(&key)
            .or_else(|| {
                // V6 spells the folder-list port both ways.
                (key == "dirpathlist").then(|| self.by_name.get("dirpath_list")).flatten()
            })
            .copied()
    }

    /// A type by (case-insensitive) name; unknown names are `Generic`, as
    /// `PortRegistry.get` -- `"any"` included.
    pub fn resolve(&self, name: &str) -> TypeId {
        self.lookup(name).unwrap_or(GENERIC)
    }

    /// Register or adopt a port type declared by a plugin set (`[[port_type]]`):
    /// refused when the name is taken by a built-in, another set, or an already
    /// adopted host type, or when the base is unknown. A fresh id is allocated
    /// from [`PLUGIN_TYPE_ID_BASE`]; a compiled-in host custom type
    /// (`[`HOST_TYPE_ID_MIN`]`..[`PLUGIN_TYPE_ID_BASE`]) is adopted in place,
    /// keeping its exact id so already-compiled kernels keep wiring to it, and
    /// its base/metadata are restored on [`TypeRegistry::unregister`].
    pub fn register_declared(
        &mut self,
        name: &str,
        base: Option<&str>,
        meta: TypeMeta,
    ) -> Result<TypeId, String> {
        if name.is_empty()
            || !name.bytes().next().is_some_and(|b| b.is_ascii_lowercase())
            || !name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        {
            return Err(format!("{name:?} is not a port type name (lower-case, as \"okf_graph\")"));
        }
        let base_id = match base.map(str::trim).filter(|b| !b.is_empty()) {
            None => GENERIC,
            Some(b) if b.eq_ignore_ascii_case("generic") || b.eq_ignore_ascii_case("any") => GENERIC,
            Some(b) => self.lookup(b).ok_or_else(|| format!("unknown base port type {b:?}"))?,
        };
        let key = name.to_lowercase();
        if let Some(&existing_id) = self.by_name.get(&key) {
            if (HOST_TYPE_ID_MIN..PLUGIN_TYPE_ID_BASE).contains(&existing_id)
                && !self.adopted_host.contains_key(&existing_id)
            {
                if base_id == existing_id {
                    return Err(format!("port type {name:?} cannot be its own base"));
                }
                let mut cursor = base_id;
                let mut steps = 0usize;
                while cursor >= 0 && steps <= self.by_id.len() {
                    if cursor == existing_id {
                        return Err(format!("port type {name:?} would create a base cycle"));
                    }
                    let Some(parent) = self.by_id.get(&cursor).map(|ty| ty.base) else {
                        break;
                    };
                    cursor = parent;
                    steps += 1;
                }
                let Some(prior) = self.by_id.get(&existing_id).cloned() else {
                    return Err(format!("port type {name:?} is already registered"));
                };
                let prior_meta = self.meta.get(&existing_id).cloned();
                let prior_base = prior.base;
                self.adopted_host.insert(existing_id, (prior_base, prior_meta.clone()));
                if prior_base == -1
                    && base_id != GENERIC
                    && let Some(ty) = self.by_id.get_mut(&existing_id)
                {
                    ty.base = base_id;
                }
                self.meta.insert(existing_id, meta);
                return Ok(existing_id);
            }
            return Err(format!("port type {name:?} is already registered"));
        }
        let id = loop {
            let id = self.next_plugin_id;
            self.next_plugin_id = self.next_plugin_id.checked_add(1).ok_or("port type ids exhausted")?;
            if !self.by_id.contains_key(&id) {
                break id;
            }
        };
        self.by_name.insert(key, id);
        self.by_id.insert(id, PortType { id, name: name.to_string(), base: base_id });
        self.meta.insert(id, meta);
        Ok(id)
    }

    /// Remove type *id* and every cast that names it; types whose base it
    /// was go too. Whether it was registered. An adopted host type is only
    /// released: its host base and metadata are restored and it stays
    /// registered for the compiled-in suite that owns it.
    pub fn unregister(&mut self, id: TypeId) -> bool {
        if let Some((prior_base, prior_meta)) = self.adopted_host.remove(&id) {
            let Some(ty) = self.by_id.get_mut(&id) else { return false };
            ty.base = prior_base;
            match prior_meta {
                Some(meta) => {
                    self.meta.insert(id, meta);
                }
                None => {
                    self.meta.remove(&id);
                }
            }
            return true;
        }
        let Some(ty) = self.by_id.remove(&id) else { return false };
        self.by_name.remove(&ty.name.to_lowercase());
        self.meta.remove(&id);
        self.casts.retain(|&(source, target), _| source != id && target != id);
        let dependents: Vec<TypeId> =
            self.by_id.iter().filter(|(_, ty)| ty.base == id).map(|(id, _)| *id).collect();
        for dep in dependents {
            self.unregister(dep);
        }
        true
    }

    /// The metadata a plugin declared for *id*, if any.
    pub fn meta(&self, id: TypeId) -> Option<&TypeMeta> {
        self.meta.get(&id)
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
        // A Generic (`any`) output may feed any typed input except Exec and
        // Dummy; the arriving value's own type is checked and converted at run
        // time so nodes like If, Switch, Default Value, and Get Item can feed
        // typed inputs without losing runtime type safety.
        if source == GENERIC && target != EXEC && target != DUMMY {
            return Some(Conversion::ByValue);
        }
        None
    }

    /// The registered type id for a runtime value, or `None` for `Value::None`
    /// and opaque values whose type name is not registered.
    pub fn value_type_id(&self, value: &Value) -> Option<TypeId> {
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
            Value::Opaque(o) => {
                if let Some(id) = self.lookup(&o.type_name()) {
                    Some(id)
                } else if o.as_table().is_some() {
                    Some(81)
                } else {
                    None
                }
            }
        }
    }

    /// Whether *id* is a custom (suite- or plugin-declared) port type rather
    /// than a built-in type.
    pub fn is_custom_type(&self, id: TypeId) -> bool {
        id >= HOST_TYPE_ID_MIN
    }

    /// Plain-English error when a value arriving from a `Generic` output
    /// cannot feed *port_name* of type *target*.
    pub fn by_value_mismatch(&self, port_name: &str, target: TypeId, value: &Value) -> String {
        let port = capitalize_port(port_name);
        let want = target_type_phrase(self.name(target));
        let got = value_type_phrase(value);
        if target == BOOL && matches!(value, Value::List(_) | Value::Map(_)) {
            format!("{port} needs {want}, got {got}. Use Is Empty to check if it is empty.")
        } else {
            format!("{port} needs {want}, got {got}.")
        }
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
    fn dirpath_list_is_a_builtin_list_with_a_native_cast_from_one_folder() {
        let r = TypeRegistry::builtin();
        let list = r.lookup("dirpath_list").expect("dirpath_list is built in");
        assert_eq!(r.name(list), "dirpath_list");
        assert_eq!(r.lookup("DirPathList"), Some(list), "the V6 spelling finds it too");
        assert_eq!(r.get(list).unwrap().base, r.lookup("list").unwrap());
        let dir = r.lookup("dirpath").unwrap();
        let Some(Conversion::Cast(Cast::Native(convert))) = r.conversion(dir, list) else {
            panic!("dirpath -> dirpath_list is a native cast");
        };
        assert_eq!(convert(&Value::str("/tmp")).unwrap(), Value::list(vec![Value::str("/tmp")]));
        assert_eq!(convert(&Value::None).unwrap(), Value::list(Vec::new()));
        assert!(matches!(r.conversion(list, r.lookup("list").unwrap()), Some(Conversion::Keep)));
        assert!(matches!(
            r.conversion(list, r.lookup("string").unwrap()),
            Some(Conversion::Cast(Cast::Host))
        ));
        assert!(r.can_connect(r.lookup("string").unwrap(), list));
    }

    #[test]
    fn plugin_declared_types_register_and_unregister_cleanly() {
        let mut r = TypeRegistry::builtin();
        let id = r
            .register_declared(
                "okf_graph",
                Some("dict"),
                TypeMeta {
                    description: Some("An OKF graph handle.".into()),
                    encoding: Some("{\"path\":\"g.okf\"}".into()),
                    required_keys: vec!["path".into()],
                    schema: Some("schemas/okf_graph.json".into()),
                },
            )
            .unwrap();
        assert!(id >= PLUGIN_TYPE_ID_BASE);
        assert_eq!(r.lookup("OKF_GRAPH"), Some(id));
        assert_eq!(r.name(id), "okf_graph");
        assert_eq!(r.get(id).unwrap().base, r.lookup("dict").unwrap());
        let meta = r.meta(id).unwrap();
        assert_eq!(meta.description.as_deref(), Some("An OKF graph handle."));
        assert_eq!(meta.encoding.as_deref(), Some("{\"path\":\"g.okf\"}"));
        assert_eq!(meta.required_keys, ["path"]);
        assert_eq!(meta.schema.as_deref(), Some("schemas/okf_graph.json"));
        assert!(matches!(r.conversion(id, r.lookup("dict").unwrap()), Some(Conversion::Keep)));
        assert_eq!(r.meta(GENERIC), None);

        let child = r.register_declared("okf_graph_node", Some("okf_graph"), TypeMeta::default()).unwrap();
        r.set_cast(id, r.lookup("string").unwrap(), Cast::Host);
        assert!(r.register_declared("dict", None, TypeMeta::default()).is_err());
        assert!(r.register_declared("Bad-Name", None, TypeMeta::default()).is_err());
        assert!(r.register_declared("okf_other", Some("no_such_base"), TypeMeta::default()).is_err());
        assert!(r.unregister(id));
        assert!(!r.unregister(id));
        assert_eq!(r.lookup("okf_graph"), None);
        assert_eq!(r.lookup("okf_graph_node"), None, "a dependent type follows its base");
        assert!(r.get(child).is_none());
        assert!(r.conversion(id, r.lookup("string").unwrap()).is_none(), "its casts are gone");
        assert_eq!(r.meta(id), None);
    }

    #[test]
    fn plugin_declared_types_do_not_adopt_builtins_or_other_plugin_types() {
        let mut r = TypeRegistry::builtin();
        let dict_id = r.lookup("dict").unwrap();
        let dict_base = r.get(dict_id).unwrap().base;
        for name in ["dict", "dirpath_list"] {
            let error = r.register_declared(name, Some("string"), TypeMeta::default()).unwrap_err();
            assert!(error.contains("already registered"), "{name}: {error}");
        }
        assert_eq!(r.get(dict_id).unwrap().base, dict_base, "a refused built-in adoption changes nothing");
        assert_eq!(r.meta(dict_id), None);

        let id = r.register_declared("plugin_type", Some("dict"), TypeMeta::default()).unwrap();
        assert!(id >= PLUGIN_TYPE_ID_BASE);
        let error = r.register_declared("plugin_type", Some("dict"), TypeMeta::default()).unwrap_err();
        assert!(error.contains("already registered"), "{error}");
        assert!(r.adopted_host.is_empty(), "fresh plugin types are not host adoptions");
    }

    #[test]
    fn plugin_declared_type_adopts_a_host_custom_type_and_restores_it() {
        let mut r = TypeRegistry::builtin();
        assert_eq!(r.register(215, "okf_graph", -1), 215);
        let meta = TypeMeta {
            description: Some("An OKF graph handle.".into()),
            encoding: Some("{\"db_path\": \"/path/to/graph.kdb\"}".into()),
            required_keys: vec!["db_path".into()],
            schema: Some("schemas/okf_graph.json".into()),
        };

        // A bad base and a self-cycle fail before mutating the host type.
        let bad_base = r.register_declared("okf_graph", Some("no_such_base"), meta.clone()).unwrap_err();
        assert!(bad_base.contains("unknown base"), "{bad_base}");
        let self_base = r.register_declared("okf_graph", Some("okf_graph"), meta.clone()).unwrap_err();
        assert!(self_base.contains("own base"), "{self_base}");
        assert_eq!(r.get(215).unwrap().base, -1);
        assert_eq!(r.meta(215), None);

        let id = r.register_declared("okf_graph", Some("dict"), meta.clone()).unwrap();
        assert_eq!(id, 215, "adoption keeps the compiled-in host id");
        assert_eq!(r.lookup("OKF_GRAPH"), Some(215));
        assert_eq!(r.name(215), "okf_graph");
        assert_eq!(r.get(215).unwrap().base, r.lookup("dict").unwrap());
        assert_eq!(r.meta(215), Some(&meta));
        assert!(matches!(r.conversion(215, r.lookup("dict").unwrap()), Some(Conversion::Keep)));
        assert!(matches!(r.conversion(id, id), Some(Conversion::Keep)));

        let second = r.register_declared("okf_graph", Some("dict"), TypeMeta::default()).unwrap_err();
        assert!(second.contains("already registered"), "{second}");
        assert_eq!(r.meta(215), Some(&meta), "a refused second plugin leaves the first adoption");

        assert!(r.unregister(215));
        assert_eq!(r.lookup("okf_graph"), Some(215), "the host type stays registered");
        assert_eq!(r.name(215), "okf_graph");
        assert_eq!(r.get(215).unwrap().base, -1, "the host's prior base is restored");
        assert_eq!(r.meta(215), None, "the plugin's metadata is removed");
        assert!(r.adopted_host.is_empty());
    }

    #[test]
    fn adopting_a_host_type_keeps_an_existing_host_base() {
        let mut r = TypeRegistry::builtin();
        let list = r.lookup("list").unwrap();
        assert_eq!(r.register(216, "host_map", list), 216);
        let meta = TypeMeta { description: Some("Host map adopted by a set.".into()), ..TypeMeta::default() };
        let id = r.register_declared("host_map", Some("dict"), meta.clone()).unwrap();
        assert_eq!(id, 216);
        assert_eq!(r.get(216).unwrap().base, list, "a host base is not overwritten");
        assert_eq!(r.meta(216), Some(&meta));
        assert!(r.unregister(216));
        assert_eq!(r.get(216).unwrap().base, list);
        assert_eq!(r.meta(216), None);
    }

    #[test]
    fn adopting_a_host_type_rejects_multi_hop_base_cycles() {
        let mut r = TypeRegistry::builtin();
        assert_eq!(r.register(215, "host_a", -1), 215);
        assert_eq!(r.register(216, "host_b", 215), 216);
        assert_eq!(r.register(217, "host_c", 216), 217);

        let meta = TypeMeta { description: Some("cyclic".into()), ..TypeMeta::default() };
        let two_hop = r.register_declared("host_a", Some("host_b"), meta.clone()).unwrap_err();
        assert!(two_hop.contains("base cycle"), "{two_hop}");
        let three_hop = r.register_declared("host_a", Some("host_c"), meta).unwrap_err();
        assert!(three_hop.contains("base cycle"), "{three_hop}");

        assert_eq!(r.get(215).unwrap().base, -1, "rejected cycle leaves host_a unchanged");
        assert_eq!(r.meta(215), None);
        assert!(r.adopted_host.is_empty());
    }

    #[test]
    fn number_connects_to_float_int_string_and_array_preserving_integers() {
        let r = TypeRegistry::builtin();
        let (number, float, int, string, nd, boolean) = (
            r.resolve("number"),
            r.resolve("float"),
            r.resolve("int"),
            r.resolve("string"),
            r.resolve("ndarray"),
            r.resolve("bool"),
        );
        let big = (1_i64 << 53) + 1;
        assert!(matches!(r.conversion(boolean, number), Some(Conversion::Keep)));
        let Some(Conversion::Cast(Cast::Native(to_i))) = r.conversion(number, int) else {
            panic!("number -> int is native");
        };
        assert!(matches!(to_i(&Value::Int(big)).unwrap(), Value::Int(x) if x == big));
        assert!(to_i(&Value::Float(f64::NAN)).is_err());
        assert!(to_i(&Value::Float(f64::INFINITY)).is_err());
        assert!(to_i(&Value::Float(1e30)).is_err());

        let Some(Conversion::Cast(Cast::Native(to_f))) = r.conversion(number, float) else {
            panic!("number -> float is native");
        };
        assert!(matches!(to_f(&Value::Int(3)).unwrap(), Value::Float(x) if x == 3.0));

        let Some(Conversion::Cast(Cast::Native(to_s))) = r.conversion(number, string) else {
            panic!("number -> string is native");
        };
        assert_eq!(to_s(&Value::Int(big)).unwrap(), Value::str("9007199254740993"));
        assert_eq!(to_s(&Value::Float(3.0)).unwrap(), Value::str("3.0"));
        assert_eq!(to_s(&Value::Float(2.5)).unwrap(), Value::str("2.5"));
        assert_eq!(to_s(&Value::Float(1e300)).unwrap(), Value::str("1e+300"));
        assert_eq!(to_s(&Value::Bool(true)).unwrap(), Value::str("True"));
        assert_eq!(to_s(&Value::Bool(false)).unwrap(), Value::str("False"));

        let Some(Conversion::Cast(Cast::Native(to_a))) = r.conversion(number, nd) else {
            panic!("number -> ndarray is native");
        };
        let Value::Array(arr) = to_a(&Value::Int(big)).unwrap() else { panic!("expected array") };
        assert_eq!(arr.as_slice::<i64>().unwrap(), &[big]);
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
