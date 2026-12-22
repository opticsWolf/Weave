// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! §19.4: every `silk-nodes` declaration is a Weave declaration, every kind is
//! a catalog entry, and the one dynamic kind reshapes through the engine's own
//! `Hooks::facts` + `Hooks::shape` path.
//!
//! The declarations are parsed here **from `silk-nodes`' own text**, not through
//! `weave_silk::declarations`, so a helper that quietly rebuilt them could not
//! hide a declaration Weave cannot read. And the vendored
//! `weave-declaration-2` schema is held to Weave's own contract file, digest and
//! all: if Silk ever vendors a schema Weave does not serve, this fails before a
//! graph does.

use std::sync::Arc;

use sha2::Digest as _;
use silk_runtime::RuntimeConfig;
use weave_core::declaration::Declaration;
use weave_core::engine::Engine;
use weave_core::kernels::Catalog;
use weave_core::types::{GENERIC, TypeId, TypeRegistry};
use weave_core::value::Value;
use weave_core::value::ValueMap;
use weave_silk::{SilkHost, declarations, register_catalog, register_types};

/// A runtime in a directory of its own, so no test reads the user's
/// `~/.weave/silk` (pools, grants, pins).
fn host(name: &str) -> SilkHost {
    let root = std::env::temp_dir().join(format!("weave-silk-decl-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&root).expect("a temporary state root");
    SilkHost::new(RuntimeConfig::at(root)).expect("a runtime in a temporary directory")
}

#[test]
fn every_silk_kind_parses_into_a_weave_declaration() {
    let expected = silk_nodes::KINDS.len();
    assert!(expected >= 39, "§15.1 + M8 vram_manager: >= 39 kinds, got {expected}");
    assert_eq!(silk_nodes::catalog().len(), expected);
    for entry in silk_nodes::catalog() {
        let declaration: Declaration =
            serde_json::from_str(entry.declaration).unwrap_or_else(|error| panic!("{}: {error}", entry.id));
        assert_eq!(declaration.kind, entry.id, "a declaration names its kind");
        assert_eq!(declaration.format, weave_core::declaration::FORMAT);
        if let Err(errors) = declaration.validate() {
            panic!("{}: {errors:?}", entry.id);
        }
    }
    // ... and the crate's own reader agrees with the text, kind for kind.
    let parsed = declarations();
    assert_eq!(parsed.len(), silk_nodes::KINDS.len());
    let kinds: Vec<&str> = parsed.iter().map(|declaration| declaration.kind.as_str()).collect();
    let expected: Vec<&str> = silk_nodes::catalog().iter().map(|entry| entry.id).collect();
    assert_eq!(kinds, expected, "the same order, the same kinds");
}

#[test]
fn register_catalog_registers_every_kind() {
    let host = host("catalog");
    let mut catalog = Catalog::builtin();
    let before = catalog.kinds().len();
    register_catalog(&mut catalog, host.runtime().clone());
    let expected = silk_nodes::KINDS.len();
    assert_eq!(catalog.kinds().len(), before + expected, "{expected} kinds joined the core's own");
    for entry in silk_nodes::catalog() {
        let registered = catalog.get(entry.id).unwrap_or_else(|| panic!("{} is not registered", entry.id));
        assert_eq!(registered.kind, entry.id);
        // A kind is saved by its kind id (a v7 graph), and its declaration is
        // the one Silk wrote.
        assert_eq!(registered.spec.class_name, entry.id);
        if registered.declaration.structure.dynamic {
            // A dynamic kind starts one port ahead: the open slot it grows into.
            assert_eq!(registered.spec.inputs.len(), registered.declaration.inputs.len() + 1);
            assert!(!registered.spec.structure_keys.is_empty(), "{}: keys the engine watches", entry.id);
        } else {
            assert_eq!(registered.spec.inputs.len(), registered.declaration.inputs.len());
        }
        assert!(catalog.for_class(entry.id).is_some(), "{}: its class resolves", entry.id);
    }
    // A kind's kernel and its hooks are two halves of one instance.
    let task = catalog.get("silk.task").expect("registered");
    let kernel = (task.make)();
    assert!(kernel.hooks().is_some(), "a Silk kind has hooks for the engine's thread");
    assert_eq!(kernel.get_state(), Value::None, "a fresh kernel keeps no state");
}

#[test]
fn register_types_registers_silk_port_types_and_keeps_dirpath_list_builtin() {
    let mut types = TypeRegistry::builtin();
    let before = types.ids().len();
    let dirpath_list = types.lookup("dirpath_list").expect("dirpath_list is built into Weave core");
    register_types(&mut types);
    // `dirpath_list` is one of Silk's 23 names but Weave core owns its id now:
    // registering it again is idempotent, so the other 22 add custom types.
    assert_eq!(silk_wire::PORT_TYPES.len(), 23, "§5.1: 23 port types");
    let custom = silk_wire::PORT_TYPES.iter().filter(|port| port.name != "dirpath_list").count();
    assert_eq!(custom, 22);
    assert_eq!(types.ids().len(), before + custom);
    for port in silk_wire::PORT_TYPES.iter() {
        let id: TypeId = types.resolve(port.name);
        assert_ne!(id, GENERIC, "{}: registered, not the Generic fallback", port.name);
        assert_eq!(types.name(id), port.name);
        if port.name == "dirpath_list" {
            assert_eq!(id, dirpath_list, "dirpath_list keeps Weave core's built-in id");
        } else {
            assert!(id >= weave_silk::SILK_TYPE_BASE, "{}: a custom id (>= 200)", port.name);
        }
    }
    // Registering twice is a no-op: `TypeRegistry::register` is idempotent on
    // the name, and a plugin reload must not shift a port's id.
    let ids: Vec<TypeId> = silk_wire::PORT_TYPES.iter().map(|port| types.resolve(port.name)).collect();
    register_types(&mut types);
    let again: Vec<TypeId> = silk_wire::PORT_TYPES.iter().map(|port| types.resolve(port.name)).collect();
    assert_eq!(ids, again);
}

#[test]
fn silk_model_fallback_reshapes_through_the_engines_hooks() {
    let host = host("reshape");
    let mut catalog = Catalog::builtin();
    register_catalog(&mut catalog, host.runtime().clone());
    let kind = "silk.model_fallback";
    let entry = catalog.get(kind).expect("registered");

    let mut engine = Engine::new();
    register_types(&mut engine.types);
    assert!(!entry.spec.structure_keys.is_empty(), "a dynamic kind has keys the engine can watch");
    let id = engine.add_node(&entry.spec, (entry.make)());

    // The declaration's own shape: the two V6 members and one open slot.
    let ports: Vec<String> =
        engine.node(id).expect("the node has inputs").inputs().into_iter().map(|(n, _)| n).collect();
    assert_eq!(ports, ["primary", "fallback", "model_1"], "the members and the open slot a wire can land in");

    // Facts come from the kind's own `Hooks::facts`, for the members a run has
    // wired: two grown members here (the open slot and the next one).
    let hooks = (entry.make)().hooks().expect("a Silk kind has hooks");
    let handle = silk_nodes::kinds::model_wire::to_value(&silk_models::ModelHandle::pool("local", None));
    let wired: ValueMap = [
        ("primary".to_string(), Value::from_json(&handle)),
        ("model_1".to_string(), Value::from_json(&handle)),
    ]
    .into_iter()
    .collect();
    let facts = hooks.facts(&wired).expect("the kind reports facts");
    assert_eq!(facts, Value::from_json(&serde_json::json!({"extra": 1})));

    // ... and the engine applies the shape those facts call for, through
    // `Hooks::shape`, exactly as it does for any dynamic node (R6).
    engine.restore_shape(id, facts.clone()).expect("the engine applies the shape");
    assert_eq!(engine.node(id).expect("the node has facts").facts(), &facts);
    let ports: Vec<String> =
        engine.node(id).expect("the node has inputs").inputs().into_iter().map(|(n, _)| n).collect();
    assert_eq!(ports, ["primary", "fallback", "model_1", "model_2"], "one more slot, {ports:?}");
    // The controls came with the shape (the same rows the declaration gives).
    assert!(engine.node(id).expect("outputs").outputs().iter().any(|(name, _)| name == "model_obj"));
}

#[test]
fn the_vendored_declaration_schema_is_weaves_own() {
    let vendored = silk_nodes::DECLARATION_SCHEMA;
    // `weave-declaration 2.0` is stable: `current` is the revision Weave
    // serves to new components, and it is the folder Silk vendors.
    let revision =
        weave_contracts::current("weave-declaration").expect("Weave serves a stable weave-declaration");
    let theirs = revision.file("declaration.schema.json").expect("the schema is in the folder");
    assert_eq!(vendored, theirs, "Silk's copy is the file Weave serves, byte for byte");

    let digest = sha2::Sha256::digest(vendored.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    assert_eq!(digest, silk_nodes::DECLARATION_SCHEMA_SHA256, "the digest Silk records");
    assert_eq!(digest, "40148e8c6eb7d6009533f03c39f619edad4807186134202f208e04e7f0e09c94");
}

#[test]
fn the_catalog_is_registrable_twice_without_losing_a_kind() {
    // A plugin reload re-registers the suite: `Catalog::add` replaces by kind, so
    // the registry is idempotent and every node keeps a kernel it can build.
    let host = host("twice");
    let runtime: Arc<silk_runtime::SilkRuntime> = host.runtime().clone();
    let mut catalog = Catalog::builtin();
    register_catalog(&mut catalog, runtime.clone());
    let once = catalog.kinds().len();
    register_catalog(&mut catalog, runtime);
    assert_eq!(catalog.kinds().len(), once);
}
