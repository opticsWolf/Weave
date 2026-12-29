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
//! host function run through the engine's cast hook).  Built-in types use
//! native or pass-through conversions only; suites such as `weave-nodes-table`
//! register their own native conversions via `register_types`.

use std::collections::HashMap;

use crate::value::Value;

pub mod convert;

pub use convert::{
    by_value_mismatch, format_float, is_custom_type, target_type_phrase, value_type_id, value_type_phrase,
};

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

/// Pairs allowed with no value conversion (unchanged on the wire).
const PASS_THROUGH: &[(TypeId, TypeId)] = &[
    (30, 41),
    (30, 42),
    // Paths carry text (`Value::Str`).
    (30, 120),
    (30, 121),
    (30, 122),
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
    (120, 30),
    (121, 30),
    (122, 30),
    (122, 41),
    (123, 41),
];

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

    /// The built-in types and casts. No built-in pair uses [`Cast::Host`]:
    /// `weave-nodes-table` registers `DataFrame` casts when loaded, and legacy
    /// types with no built-in producer/consumer (images, colors, dates, regex,
    /// enum, error, tuple, set) are not connected until a host registers casts.
    pub fn builtin() -> Self {
        let mut reg = Self::empty();
        for &(id, name, base) in BUILTIN {
            reg.register(id, name, base);
        }
        for &pair in PASS_THROUGH {
            reg.casts.insert(pair, Cast::PassThrough);
        }
        reg.casts.insert((10, 11), Cast::Native(convert::to_float));
        reg.casts.insert((10, 12), Cast::Native(convert::to_int));
        reg.casts.insert((10, 20), Cast::Native(convert::number_to_bool));
        reg.casts.insert((10, 30), Cast::Native(convert::number_to_str));
        reg.casts.insert((10, 51), Cast::Native(convert::to_json_value));
        reg.casts.insert((10, 80), Cast::Native(convert::scalar_to_array));
        reg.casts.insert((11, 20), Cast::Native(convert::number_to_bool));
        reg.casts.insert((11, 51), Cast::Native(convert::to_json_value));
        reg.casts.insert((11, 80), Cast::Native(convert::scalar_to_array));
        reg.casts.insert((12, 11), Cast::Native(convert::to_float));
        reg.casts.insert((12, 20), Cast::Native(convert::number_to_bool));
        reg.casts.insert((12, 51), Cast::Native(convert::to_json_value));
        reg.casts.insert((12, 80), Cast::Native(convert::scalar_to_array));
        reg.casts.insert((20, 10), Cast::PassThrough);
        reg.casts.insert((20, 11), Cast::Native(convert::to_float));
        reg.casts.insert((20, 12), Cast::Native(convert::to_int));
        reg.casts.insert((20, 30), Cast::Native(convert::bool_to_str));
        reg.casts.insert((20, 51), Cast::Native(convert::to_json_value));
        reg.casts.insert((30, 20), Cast::Native(convert::str_to_bool));
        reg.casts.insert((30, 51), Cast::Native(convert::to_json_value));
        reg.casts.insert((30, 123), Cast::Native(convert::dirpath_to_list));
        reg.casts.insert((41, 51), Cast::Native(convert::to_json_value));
        reg.casts.insert((41, 80), Cast::Native(convert::list_to_array));
        reg.casts.insert((41, 123), Cast::Native(convert::list_to_dirpath_list));
        reg.casts.insert((50, 51), Cast::Native(convert::to_json_value));
        reg.casts.insert((51, 30), Cast::Native(convert::json_to_str));
        reg.casts.insert((51, 41), Cast::Native(convert::json_to_list));
        reg.casts.insert((51, 50), Cast::Native(convert::json_to_dict));
        reg.casts.insert((60, 30), Cast::Native(convert::bytes_to_str));
        reg.casts.insert((60, 41), Cast::Native(convert::bytes_to_list));
        reg.casts.insert((80, 41), Cast::Native(convert::array_to_list));
        reg.casts.insert((122, 123), Cast::Native(convert::dirpath_to_list));
        reg.casts.insert((123, 30), Cast::Native(convert::dirpath_list_to_str));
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
        if !is_declared_name(name) {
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
                if descends_from(&self.by_id, base_id, existing_id) {
                    return Err(format!("port type {name:?} would create a base cycle"));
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

    /// The name of port type *id* shown to a person. Built-in identifiers in
    /// [`BUILTIN`] and [`Self::name`] stay unchanged for lookup and saved graphs.
    pub fn display_name(&self, id: TypeId) -> &str {
        match self.by_id.get(&id) {
            Some(ty) => shown_name(id).unwrap_or(&ty.name),
            None => "Any",
        }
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
        if convert::is_by_value(source, target) {
            return Some(Conversion::ByValue);
        }
        None
    }

    pub fn can_connect(&self, source: TypeId, target: TypeId) -> bool {
        self.conversion(source, target).is_some()
    }
}

/// What people read for a built-in type whose identifier is not that name.
fn shown_name(id: TypeId) -> Option<&'static str> {
    match id {
        GENERIC => Some("Any"),
        11 => Some("Float"),
        12 => Some("Integer"),
        80 => Some("Array"),
        81 => Some("Table"),
        _ => None,
    }
}

/// Whether *name* is one a plugin may give a port type: lower-case letters,
/// digits and underscores, starting with a letter.
fn is_declared_name(name: &str) -> bool {
    name.bytes().next().is_some_and(|b| b.is_ascii_lowercase())
        && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// Whether *id* is *ancestor* or has it among its bases.
fn descends_from(types: &HashMap<TypeId, PortType>, id: TypeId, ancestor: TypeId) -> bool {
    let mut cursor = id;
    // No chain is longer than the number of types, so a cycle ends here too.
    for _ in 0..=types.len() {
        if cursor < 0 {
            return false;
        }
        if cursor == ancestor {
            return true;
        }
        let Some(ty) = types.get(&cursor) else { return false };
        cursor = ty.base;
    }
    false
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
            Some(Conversion::Cast(Cast::Native(_)))
        ));
        assert!(matches!(
            r.conversion(r.lookup("string").unwrap(), list),
            Some(Conversion::Cast(Cast::Native(_)))
        ));
        assert!(matches!(
            r.conversion(r.lookup("list").unwrap(), list),
            Some(Conversion::Cast(Cast::Native(_)))
        ));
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

    #[test]
    fn builtin_registry_has_no_host_casts() {
        let r = TypeRegistry::builtin();
        for src in r.ids() {
            for dst in r.ids() {
                assert!(
                    !matches!(r.conversion(src, dst), Some(Conversion::Cast(Cast::Host))),
                    "{} -> {} still uses Cast::Host",
                    r.name(src),
                    r.name(dst)
                );
            }
        }
    }

    #[test]
    fn shown_name_of_every_builtin_type() {
        let r = TypeRegistry::builtin();
        for &(id, raw_name, _) in BUILTIN {
            let expected = match id {
                0 => "Any",
                11 => "Float",
                12 => "Integer",
                80 => "Array",
                81 => "Table",
                _ => raw_name,
            };
            assert_eq!(r.display_name(id), expected, "id {id} ({raw_name})");
            assert_eq!(r.name(id), raw_name, "identifier for id {id} stays unchanged");
        }
        assert_eq!(r.display_name(9999), "Any");
    }

    #[test]
    fn four_identifiers_still_resolve_and_plugin_names_do_not_collide() {
        let mut r = TypeRegistry::builtin();
        assert_eq!(r.lookup("int"), Some(12));
        assert_eq!(r.resolve("int"), 12);
        assert_eq!(r.lookup("float"), Some(11));
        assert_eq!(r.resolve("float"), 11);
        assert_eq!(r.lookup("generic"), Some(GENERIC));
        assert_eq!(r.resolve("generic"), GENERIC);
        assert_eq!(r.resolve("any"), GENERIC);
        assert_eq!(r.lookup("dataframe"), Some(81));
        assert_eq!(r.resolve("dataframe"), 81);
        assert_eq!(r.lookup("Integer"), None);
        assert_eq!(r.lookup("Table"), None);

        // Host/Silk types that pick the shown names do not collide with built-ins.
        assert_eq!(r.register(205, "Any", -1), 205);
        assert_eq!(r.register(206, "Table", -1), 206);
        assert_eq!(r.lookup("Any"), Some(205));
        assert_eq!(r.resolve("Any"), 205);
        assert_eq!(r.lookup("Table"), Some(206));
        assert_eq!(r.resolve("Table"), 206);
        assert_eq!(r.lookup("generic"), Some(GENERIC));
        assert_eq!(r.lookup("dataframe"), Some(81));
        assert_eq!(r.display_name(GENERIC), "Any");
        assert_eq!(r.display_name(81), "Table");
        assert_eq!(r.display_name(205), "Any");
        assert_eq!(r.display_name(206), "Table");
        assert!(!r.can_connect(206, 81));

        // Plugin-declared types keep their registered name.
        let pid = r.register_declared("custom_thing", None, TypeMeta::default()).unwrap();
        assert_eq!(r.display_name(pid), "custom_thing");
    }

    #[test]
    fn conversion_errors_speak_of_table_and_integer() {
        let int_err = by_value_mismatch("count", 12, "Int", &Value::str("hi"));
        assert_eq!(int_err, "Count needs an integer, got text.");
        let table_err = by_value_mismatch("data", 81, "DataFrame", &Value::Int(7));
        assert_eq!(table_err, "Data needs a table, got an integer.");
        // A custom type named "Table" is not confused with built-in DataFrame.
        let custom_err = by_value_mismatch("out", 206, "Table", &Value::Int(7));
        assert_eq!(custom_err, "Out needs a Table, got an integer.");
        assert!(convert::to_float(&Value::str("abc")).unwrap_err().contains("text"));
        assert!(convert::to_int(&Value::str("abc")).unwrap_err().contains("text"));
        assert!(convert::number_to_str(&Value::list(vec![])).unwrap_err().contains("a list"));
    }
}
