// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `weave-stdlib`: Weave's standard library as native kernels
//! (RUST_MASTER_PLAN Phase 2a).
//!
//! Each node is a port of a V6 `weave.library` node: the same class name,
//! ports, controls and saved state, so a `.weave` file saved by V6 loads
//! onto it, and the same results and status texts. The declarations are
//! V6's own (`declarations/*.json`, written by `export_declarations.py`
//! from the Python definitions); `tests/parity.rs` holds each to
//! `weave_lint/node_state_manifest.json` and each dynamic node's facts and
//! structure to the ones V6 builds (`declarations/structures.json`).
//!
//! [`catalog`] is the core's catalog with these nodes added: what a host
//! with no Python offers.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use serde_json::Value as Json;
use weave_core::declaration::{ControlDecl, Declaration, PortDecl};
use weave_core::kernels::{Catalog, Entry};
use weave_core::node::{Kernel, KernelError, KernelOutput, PortSpec, Shape};
use weave_core::types::TypeRegistry;
use weave_core::value::{Value, ValueMap};

pub mod basic;
pub mod button_gallery;
pub mod code;
pub mod collections;
pub(crate) mod compare;
pub mod demo;
pub mod difflib;
pub mod display;
#[cfg(not(target_arch = "wasm32"))]
pub mod file_scan;
pub mod files;
pub mod find_in_files;
pub mod logic;
pub mod paths;
pub mod py;
pub mod text;
pub mod text_files;

/// The V6 declarations, by file (one per `weave.library` module).
const DECLARATIONS: &[&str] = &[
    include_str!("../declarations/basic.json"),
    include_str!("../declarations/basic_converter.json"),
    include_str!("../declarations/list_generators.json"),
    include_str!("../declarations/multi_output.json"),
    include_str!("../declarations/logic.json"),
    include_str!("../declarations/paths.json"),
    include_str!("../declarations/advanced_paths.json"),
    include_str!("../declarations/advanced_text_files.json"),
    include_str!("../declarations/text.json"),
    include_str!("../declarations/generic_display.json"),
    include_str!("../declarations/type_adapter.json"),
    include_str!("../declarations/markdown.json"),
    include_str!("../declarations/code.json"),
    include_str!("../declarations/collections.json"),
    include_str!("../declarations/file_keyword_search.json"),
    include_str!("../declarations/file_tree.json"),
    include_str!("../declarations/folder_list.json"),
    include_str!("../declarations/file_permission.json"),
    include_str!("../declarations/countdown_timer.json"),
    include_str!("../declarations/long_task.json"),
    include_str!("../declarations/button_gallery.json"),
];

/// V6's facts and structures of the dynamic nodes, for the parity tests.
pub const STRUCTURES: &str = include_str!("../declarations/structures.json");

/// A suite's declaration table: every entry of its embedded
/// `declarations/*.json`, by kind, marked as the native kernel of that same
/// kind.
///
/// The loop that does this was the same `table()` in every suite's
/// `lib.rs`, so V6's "the node runs natively now, but what it is and what it
/// saves is V6's" rewrite was written out once per suite. It lives here once;
/// a suite keeps only its own [`OnceLock`] and its [`DECLARATIONS`] list.
pub struct Suite {
    /// The crate this table belongs to, for [`Suite::declaration`]'s panic.
    name: &'static str,
    by_kind: HashMap<String, Arc<Declaration>>,
}

impl Suite {
    /// Read *sources* -- `include_str!` of each `declarations/*.json` -- into
    /// the table of suite *name*.
    pub fn new(name: &'static str, sources: &[&'static str]) -> Suite {
        let mut by_kind = HashMap::new();
        for text in sources {
            let list: Vec<Declaration> =
                serde_json::from_str(text).expect("an embedded declaration file parses");
            for mut d in list {
                // The node runs natively now; what it is and saves is V6's.
                d.language = "rust".into();
                d.provider = "native".into();
                d.native_kernel = Some(d.kind.clone());
                by_kind.insert(d.kind.clone(), Arc::new(d));
            }
        }
        Suite { name, by_kind }
    }

    /// The declaration of class *kind*. Panics on a kind this suite does not
    /// carry: a kernel only asks for its own.
    pub fn declaration(&self, kind: &str) -> Arc<Declaration> {
        self.by_kind
            .get(kind)
            .cloned()
            .unwrap_or_else(|| panic!("{} has no declaration of {kind}", self.name))
    }
}

/// This suite's declarations, read once.
fn table() -> &'static Suite {
    static TABLE: OnceLock<Suite> = OnceLock::new();
    TABLE.get_or_init(|| Suite::new("weave-stdlib", DECLARATIONS))
}

/// The declaration of class *kind*. Panics on a kind this crate does not
/// carry: a kernel only asks for its own.
pub fn declaration(kind: &str) -> Arc<Declaration> {
    table().declaration(kind)
}

/// Every class this crate ports, sorted.
pub fn kinds() -> Vec<&'static str> {
    let mut out: Vec<&'static str> = entries().iter().map(|e| e.kind).collect();
    out.sort_unstable();
    out
}

fn make<K: Kernel + Default + 'static>() -> Box<dyn Kernel> {
    Box::<K>::default()
}

/// The catalog entry of class *kind* (its catalog kind is the class name).
fn entry<K: Kernel + Default + 'static>(kind: &'static str) -> Entry {
    let mut e = Entry::new(kind, (*declaration(kind)).clone(), make::<K>);
    canonical_ports(&mut e.spec.inputs);
    canonical_ports(&mut e.spec.outputs);
    e
}

/// The port types the file nodes register (V6 `weave.library.file_ports`).
pub const FILE_TYPES: [&str; 2] = ["file_permissions", "dirpath_list"];

/// The ids the native host gives them (V6 numbers them as it registers;
/// a session saves type names, never ids).
const FILE_TYPE_IDS: [weave_core::types::TypeId; 2] = [1214, 1150];

/// `dirpath` -> `dirpath_list`: one folder is a list of one.
fn dirpath_to_list(v: &Value) -> Result<Value, String> {
    Ok(Value::list(if py::truthy(v) { vec![Value::str(py::str(v))] } else { Vec::new() }))
}

/// Register the file nodes' port types on *types*, and the cast from a
/// single folder (`weave.library.file_ports`, on import); idempotent.
pub fn register_types(types: &mut TypeRegistry) {
    let ids: Vec<_> =
        FILE_TYPES.iter().zip(FILE_TYPE_IDS).map(|(name, id)| types.register(id, name, -1)).collect();
    let dirpath = types.resolve("dirpath");
    if types.conversion(dirpath, ids[1]).is_none() {
        types.set_cast(dirpath, ids[1], weave_core::types::Cast::Native(dirpath_to_list));
    }
}

/// A port type as V6's `PortRegistry` names it on the canvas and in its
/// sessions: a built-in type by its registry name (`filepath` is
/// `FilePath`), the file nodes' own types by theirs, and any other name
/// (`any`, `str`) is `Generic`.
pub fn canonical_type(name: &str) -> String {
    static TYPES: OnceLock<TypeRegistry> = OnceLock::new();
    let types = TYPES.get_or_init(TypeRegistry::builtin);
    match FILE_TYPES.iter().find(|t| t.eq_ignore_ascii_case(name)) {
        Some(t) => t.to_string(),
        None => types.name(types.resolve(name)).to_string(),
    }
}

fn canonical_ports(ports: &mut [PortSpec]) {
    for p in ports {
        p.datatype = canonical_type(&p.datatype);
    }
}

/// The entry of a dynamic class: its spec is the shape for *facts*.
fn dynamic_entry<K: Kernel + Default + 'static>(kind: &'static str, facts: Json) -> Entry {
    let mut e = entry::<K>(kind);
    let shape = shape(&declaration(kind), &facts_structure(kind, &facts)).expect("the initial shape builds");
    e.spec.inputs = shape.inputs;
    e.spec.outputs = shape.outputs;
    e.spec.params = shape.params;
    e.spec.facts = Value::from_json(&facts);
    e
}

/// The structure JSON a dynamic class builds for *facts*.
fn facts_structure(kind: &str, facts: &Json) -> Json {
    match kind {
        k if basic::is_multi(k) => basic::multi_structure(k, facts),
        k if button_gallery::is_gallery(k) => button_gallery::structure(k, facts),
        "Switch" => logic::switch_structure(facts),
        "PathOperations" => paths::advanced_structure(facts),
        "DetectType" => display::adapter_structure(facts),
        "JoinLists" => collections::join_lists_structure(facts),
        "MakeDictionary" => collections::make_dict_structure(facts),
        k if code::CODE_KINDS.contains(&k) => code::code_structure(k, facts),
        "JoinText" => text::join_structure(facts),
        "TextTemplate" => text::template_structure(facts),
        other => panic!("{other} is not a dynamic weave-stdlib class"),
    }
}

/// The V6 `structure()` of dynamic class *kind* for *facts*, as JSON
/// (`{"inputs", "outputs", "controls"}`, as V6 serializes them).
pub fn structure(kind: &str, facts: &Json) -> Json {
    facts_structure(kind, facts)
}

/// Every native kernel of the standard library.
pub fn entries() -> Vec<Entry> {
    let mut out = basic::entries();
    out.extend(logic::entries());
    out.extend(paths::entries());
    out.extend(text_files::entries());
    out.extend(display::entries());
    out.extend(code::entries());
    out.extend(collections::entries());
    out.extend(text::entries());
    out.extend(files::entries());
    out.extend(demo::entries());
    out.extend(button_gallery::entries());
    out
}

/// The core's catalog with the standard library in it.
pub fn catalog() -> Catalog {
    let mut c = Catalog::builtin();
    for e in entries() {
        c.add(e);
    }
    c
}

/// *decl* with the *structure* JSON spliced in at its `dynamic` control,
/// the roles of its controls following its inputs (V6's `Layout`).
pub fn splice(decl: &Declaration, structure: &Json) -> Result<Declaration, String> {
    let list = |key: &str| structure.get(key).cloned().unwrap_or(Json::Array(Vec::new()));
    let inputs: Vec<PortDecl> =
        serde_json::from_value(list("inputs")).map_err(|e| format!("structure.inputs: {e}"))?;
    let outputs: Vec<PortDecl> =
        serde_json::from_value(list("outputs")).map_err(|e| format!("structure.outputs: {e}"))?;
    let dynamic: Vec<ControlDecl> =
        serde_json::from_value(list("controls")).map_err(|e| format!("structure.controls: {e}"))?;
    let mut merged = decl.clone();
    merged.inputs.extend(inputs);
    merged.outputs.extend(outputs);
    let mut controls = Vec::with_capacity(decl.controls.len() + dynamic.len());
    let mut placed = false;
    for c in &decl.controls {
        if c.kind == "dynamic" {
            controls.extend(dynamic.iter().cloned());
            placed = true;
        } else {
            controls.push(c.clone());
        }
    }
    if !placed {
        controls.extend(dynamic);
    }
    // The roles as `weave-provider`'s splice gives them: actions act,
    // other non-value controls display, a value control backs the input of
    // its name if there is one.
    let names: Vec<&str> = merged.inputs.iter().map(|p| p.name.as_str()).collect();
    for c in &mut controls {
        if c.is_layout() {
            continue;
        }
        if c.kind == "action" || c.role.as_deref() == Some("ACTION") {
            c.role = Some("ACTION".into());
        } else if !c.is_value() {
            c.role = Some("DISPLAY".into());
        } else if let Some(name) = c.name.as_deref() {
            c.role = Some(if names.contains(&name) { "BIDIRECTIONAL" } else { "INTERNAL" }.into());
        }
    }
    merged.controls = controls;
    merged.validate().map_err(|errs| errs.join("; "))?;
    Ok(merged)
}

/// The engine's [`Shape`] of *decl* with *structure* spliced in.
pub fn shape(decl: &Declaration, structure: &Json) -> Result<Shape, KernelError> {
    let mut spec = splice(decl, structure).map_err(KernelError::new)?.to_spec();
    canonical_ports(&mut spec.inputs);
    canonical_ports(&mut spec.outputs);
    Ok(Shape { inputs: spec.inputs, outputs: spec.outputs, params: spec.params })
}

/// `{port: value}` as a kernel's result.
pub(crate) fn out<const N: usize>(items: [(&str, Value); N]) -> Result<KernelOutput, KernelError> {
    Ok(KernelOutput::Map(items.into_iter().map(|(k, v)| (k.to_string(), v)).collect::<ValueMap>()))
}

/// The value of *name* in *inputs*, else `Value::None`.
pub(crate) fn get<'a>(inputs: &'a ValueMap, name: &str) -> &'a Value {
    static NONE: Value = Value::None;
    inputs.get(name).unwrap_or(&NONE)
}

/// The value of *name*, or *default* when it is absent (Python's
/// `inputs.get(name, default)`: a present `None` stays `None`).
pub(crate) fn get_or(inputs: &ValueMap, name: &str, default: Value) -> Value {
    inputs.get(name).cloned().unwrap_or(default)
}
