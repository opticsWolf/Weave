// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The revision table holds: frozen revisions are what they were frozen
//! as, the WIT parses, and references bind by the six rules.

use weave_contracts::{ContractRef, Policy, Status, TABLE, bind, bind_str, current, revisions};

#[test]
fn a_frozen_revision_is_what_it_was_frozen_as() {
    for rev in TABLE {
        match rev.status {
            Status::Draft => assert!(rev.frozen.is_none(), "{} is a draft and has no digest yet", rev.name()),
            _ => assert_eq!(
                rev.frozen,
                Some(rev.digest().as_str()),
                "{} changed since it was frozen: make a new revision, never edit one",
                rev.name()
            ),
        }
        assert!(
            !rev.files.is_empty() && rev.files.iter().all(|f| !f.text.trim().is_empty()),
            "{}",
            rev.name()
        );
        assert!(!rev.binders.is_empty(), "{}", rev.name());
    }
}

#[test]
fn every_revision_of_the_kernel_contract_is_a_wit_package() {
    for rev in revisions("weave-node").filter(|rev| rev.file("node.wit").is_some()) {
        // The folder is one package, read as wit-bindgen reads a directory.
        let mut resolve = wit_parser::Resolve::default();
        let dir = std::env::temp_dir().join(format!("weave-wit-{}-{}", rev.major, rev.minor));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for f in rev.files {
            std::fs::write(dir.join(f.name), f.text).unwrap();
        }
        let (id, _) = resolve.push_dir(&dir).unwrap_or_else(|e| panic!("{}: {e:#}", rev.name()));
        let package = &resolve.packages[id];
        assert_eq!(package.name.to_string(), format!("weave:node@{}.{}.0", rev.major, rev.minor));
        let world = resolve.select_world(&[id], Some("node")).expect("the node world");
        let exports: Vec<String> =
            resolve.worlds[world].exports.keys().map(|k| resolve.name_world_key(k)).collect();
        assert!(
            exports.contains(&"describe".to_string()) && exports.contains(&"compute".to_string()),
            "{exports:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn the_function_contract_is_a_wit_package() {
    for rev in revisions("weave-fn") {
        let (resolve, id) = package(rev);
        assert_eq!(resolve.packages[id].name.to_string(), format!("weave:fn@{}.{}.0", rev.major, rev.minor));
        let world = resolve.select_world(&[id], Some("tool-component")).expect("the tool-component world");
        let exports: Vec<String> =
            resolve.worlds[world].exports.keys().map(|k| resolve.name_world_key(k)).collect();
        assert_eq!(exports, ["list-functions", "call"]);
    }
}

#[test]
fn the_plugin_schema_is_json() {
    for rev in revisions("weave-plugin") {
        let schema: serde_json::Value =
            serde_json::from_str(rev.file("manifest.schema.json").unwrap()).unwrap();
        assert_eq!(schema["$id"], rev.name());
    }
}

#[test]
fn the_declaration_schema_is_json() {
    let revs: Vec<_> = revisions("weave-declaration").collect();
    assert!(!revs.is_empty());
    for rev in revs {
        let text = rev.file("declaration.schema.json").unwrap();
        let schema: serde_json::Value = serde_json::from_str(text).unwrap();
        assert_eq!(schema["$id"], rev.name());
        assert_eq!(schema["properties"]["format"]["const"], format!("weave-declaration-{}", rev.major));
    }
}

#[test]
fn a_stable_revision_binds_and_others_say_why_not() {
    let strict = Policy::default();
    let bound = bind_str("weave-node 1.0", strict).unwrap();
    assert_eq!(bound.revision.name(), "weave-node 1.0");
    assert!(bound.warning.is_none());
    assert_eq!(current("weave-control").unwrap().name(), "weave-control 1.0");

    let newer = bind_str("weave-node 1.7", strict).unwrap_err();
    assert_eq!(newer.rule, "WL401");
    assert!(
        newer.message.contains("weave-node 1.7") && newer.message.contains("binds weave-node 1.0"),
        "{newer}"
    );
    assert_eq!(bind_str("weave-wire 1.0", strict).unwrap_err().rule, "WL400");
    assert_eq!(bind_str("weave-node", strict).unwrap_err().rule, "WL405");
    // A stable revision asked for as a draft is not that draft.
    assert_eq!(bind_str("weave-node 1.0-draft", Policy { drafts: true }).unwrap_err().rule, "WL401");
    let mut r = ContractRef::new("weave-node", 1, 0);
    r.draft = false;
    assert!(bind(&r, strict).is_ok());
}

fn package(rev: &weave_contracts::Revision) -> (wit_parser::Resolve, wit_parser::PackageId) {
    let mut resolve = wit_parser::Resolve::default();
    let dir = std::env::temp_dir().join(format!(
        "weave-wit-pkg-{}-{}-{}-{}",
        rev.contract,
        rev.major,
        rev.minor,
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for f in rev.files.iter().filter(|f| f.name.ends_with(".wit")) {
        std::fs::write(dir.join(f.name), f.text).unwrap();
    }
    let (id, _) = resolve.push_dir(&dir).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    (resolve, id)
}

/// Every function of a package, as `interface.name: signature`, with the
/// package version left out (a minor revision is a new package version).
fn surface(rev: &weave_contracts::Revision) -> std::collections::BTreeMap<String, String> {
    use wit_parser::{TypeDefKind, WorldItem};
    let (resolve, id) = package(rev);
    let mut out = std::collections::BTreeMap::new();
    let sig = |f: &wit_parser::Function| {
        let params: Vec<String> = f.params.iter().map(|(n, t)| format!("{n}: {t:?}")).collect();
        format!("({}) -> {:?}", params.join(", "), f.result)
    };
    let pkg = &resolve.packages[id];
    for (name, iface) in &pkg.interfaces {
        let iface = &resolve.interfaces[*iface];
        for (fname, f) in &iface.functions {
            out.insert(format!("{name}.{fname}"), sig(f));
        }
        for (tname, ty) in &iface.types {
            let def = &resolve.types[*ty];
            let shape = match &def.kind {
                TypeDefKind::Record(r) => {
                    format!("record {:?}", r.fields.iter().map(|f| (&f.name, f.ty)).collect::<Vec<_>>())
                }
                TypeDefKind::Variant(v) => {
                    format!("variant {:?}", v.cases.iter().map(|c| (&c.name, c.ty)).collect::<Vec<_>>())
                }
                other => other.as_str().to_string(),
            };
            out.insert(format!("{name}.type {tname}"), shape);
        }
    }
    let world = resolve.select_world(&[id], Some("node")).unwrap();
    for (key, item) in &resolve.worlds[world].exports {
        if let WorldItem::Function(f) = item {
            out.insert(format!("export {}", resolve.name_world_key(key)), sig(f));
        }
    }
    out
}

#[test]
fn a_minor_revision_only_adds() {
    let node: Vec<_> = revisions("weave-node").collect();
    for pair in node.windows(2) {
        let (old, new) = (pair[0], pair[1]);
        if old.major != new.major {
            continue;
        }
        let a = surface(old);
        let b = if new.file("node.wit").is_some() { surface(new) } else { a.clone() };
        for (name, shape) in &a {
            // Type ids differ between two resolves; the shape's text names
            // them by arena index, so compare what can be compared.
            let other = b
                .get(name)
                .unwrap_or_else(|| panic!("{} drops {name}, which {} has", new.name(), old.name()));
            if !name.contains(".type ") {
                assert_eq!(
                    shape.matches(',').count(),
                    other.matches(',').count(),
                    "{name} changed in {}",
                    new.name()
                );
            } else {
                assert_eq!(
                    shape.split(' ').next(),
                    other.split(' ').next(),
                    "{name} changed kind in {}",
                    new.name()
                );
            }
        }
        let added: Vec<&String> = b.keys().filter(|k| !a.contains_key(*k)).collect();
        // The child-process binding's messages: it keeps every one, and a
        // revision may add only there (1.2: resident instances).
        let (old_ops, new_ops) = (process_ops(old), process_ops(new));
        for op in &old_ops {
            assert!(new_ops.contains(op), "{} drops the {op} message, which {} has", new.name(), old.name());
        }
        let added_ops: Vec<&String> = new_ops.iter().filter(|o| !old_ops.contains(*o)).collect();
        assert!(!added.is_empty() || !added_ops.is_empty(), "{} adds nothing to {}", new.name(), old.name());
    }
}

/// The messages a revision's `process.md` names (`"op": "<name>"`).
fn process_ops(rev: &weave_contracts::Revision) -> std::collections::BTreeSet<String> {
    let Some(text) = rev.file("process.md") else { return Default::default() };
    let mut out = if text.contains("../1.3/process.md") {
        process_ops(bind_str("weave-node 1.3", Policy::default()).unwrap().revision)
    } else {
        std::collections::BTreeSet::new()
    };
    for part in text.split("\"op\":").skip(1) {
        if let Some(name) = part.trim_start().strip_prefix('"').and_then(|part| part.split('"').next()) {
            out.insert(name.to_string());
        }
    }
    out
}

#[test]
fn one_three_adds_port_type_declarations_and_declaration_two_is_stable() {
    let strict = Policy::default();
    let plugin = bind_str("weave-plugin 1.3", strict).unwrap().revision;
    assert_eq!((plugin.status, plugin.frozen.is_some()), (Status::Stable, true));
    assert!(plugin.file("manifest.schema.json").unwrap().contains("\"port_type\""));

    let schema: serde_json::Value =
        serde_json::from_str(plugin.file("manifest.schema.json").unwrap()).unwrap();
    let port_type = &schema["properties"]["port_type"];
    assert_eq!(port_type["type"], "array");
    assert_eq!(port_type["items"]["required"], serde_json::json!(["name"]));
    assert_eq!(port_type["items"]["properties"]["name"]["pattern"], "^[a-z][a-z0-9_]*$");

    let one_two = bind_str("weave-plugin 1.2", strict).unwrap().revision;
    let pattern = &schema_pattern(one_two.file("manifest.schema.json").unwrap());
    assert!(pattern.contains(r"2\.[0-9]+"), "1.2 accepts weave-node 2.x: {pattern}");

    let declaration = bind_str("weave-declaration 2.0", strict).unwrap().revision;
    assert_eq!((declaration.status, declaration.frozen.is_some()), (Status::Stable, true));
    assert!(declaration.file("declaration.schema.json").is_some());
}

/// Every `"pattern"` in *schema* that mentions `weave-node` 1.4's old range.
fn schema_pattern(text: &str) -> String {
    let schema: serde_json::Value = serde_json::from_str(text).unwrap();
    let mut found = String::new();
    fn walk(value: &serde_json::Value, found: &mut String) {
        match value {
            serde_json::Value::Object(map) => {
                if let Some(pattern) = map.get("pattern").and_then(serde_json::Value::as_str)
                    && pattern.contains("weave-node")
                {
                    found.push_str(pattern);
                }
                for child in map.values() {
                    walk(child, found);
                }
            }
            serde_json::Value::Array(items) => {
                for child in items {
                    walk(child, found);
                }
            }
            _ => {}
        }
    }
    walk(&schema, &mut found);
    found
}

#[test]
fn one_four_adds_only_a_process_binding() {
    let revision = bind_str("weave-node 1.4", Policy::default()).unwrap().revision;
    assert_eq!(current("weave-node").unwrap().name(), "weave-node 2.0");
    assert_eq!(revision.binders, &[weave_contracts::Binder::Process]);
    let ops = process_ops(revision);
    for op in [
        "detached",
        "finished",
        "rpc",
        "rpc_cancel",
        "rpc_result",
        "control",
        "control_result",
        "control_cancel",
        "control_event",
    ] {
        assert!(ops.contains(op), "{op}");
    }
}

#[test]
fn one_one_was_promoted_and_carries_every_binding() {
    // The first draft-to-stable cycle (P4): 1.1 binds without the flag,
    // a build still naming the draft is told it is stable now, and new
    // components are built against it.
    let bound = bind_str("weave-node 1.1", Policy::default()).unwrap();
    let rev = bound.revision;
    assert_eq!(rev.status, Status::Stable);
    assert!(rev.frozen.is_some());
    let stale = bind_str("weave-node 1.1-draft", Policy { drafts: true }).unwrap_err();
    assert_eq!(stale.rule, "WL401");
    assert!(stale.message.contains("stable"), "{}", stale.message);
    // 1.0 still binds: a component built against it keeps working.
    assert_eq!(bind_str("weave-node 1.0", Policy::default()).unwrap().revision.minor, 0);
    // The C header names the revision the table gives it, as stable.
    let header = rev.file("weave_node.h").unwrap();
    let stable = format!("{} {}.{}", rev.contract, rev.major, rev.minor);
    assert!(header.contains(&format!("#define WEAVE_NODE_REVISION \"{stable}\"")), "{stable}");
    for symbol in [
        "weave_node_revision",
        "weave_node_declarations",
        "weave_node_compute",
        "weave_node_migrate",
        "weave_node_set_threads",
        "weave_node_release",
    ] {
        assert!(header.contains(&format!("{symbol}(")), "{symbol}");
    }
    let protocol = rev.file("process.md").unwrap();
    for op in [
        "hello",
        "describe",
        "declarations",
        "threads",
        "compute",
        "result",
        "error",
        "cancel",
        "migrate",
        "migrated",
        "bye",
        "status",
        "progress",
        "set_state",
    ] {
        assert!(protocol.contains(&format!("\"op\": \"{op}\"")), "{op}");
    }
}

#[test]
fn one_three_was_promoted_and_carries_every_binding() {
    let bound = bind_str("weave-node 1.3", Policy::default()).unwrap();
    let rev = bound.revision;
    assert_eq!(rev.status, Status::Stable);
    assert!(rev.frozen.is_some());
    assert_eq!(bind_str("weave-node 1.2", Policy::default()).unwrap().revision.minor, 2);
    assert_eq!(bind_str("weave-node 1.2-draft", Policy { drafts: true }).unwrap_err().rule, "WL401");
    let header = rev.file("weave_node.h").unwrap();
    assert!(header.contains("#define WEAVE_NODE_REVISION \"weave-node 1.3\""));
    for symbol in [
        "weave_node_revision",
        "weave_node_declarations",
        "weave_node_compute",
        "weave_node_migrate",
        "weave_node_set_threads",
        "weave_node_release",
        "weave_node_compute_13",
        "weave_node_facts",
        "weave_node_structure",
        "weave_node_on_action",
        "weave_node_on_finished",
        "weave_node_release_instance",
    ] {
        assert!(header.contains(&format!("{symbol}(")), "{symbol}");
    }
    assert!(header.contains("WeaveHost13"));
    let protocol = rev.file("process.md").unwrap();
    for op in [
        "hello",
        "describe",
        "declarations",
        "threads",
        "compute",
        "result",
        "error",
        "cancel",
        "migrate",
        "migrated",
        "release",
        "bye",
        "status",
        "progress",
        "set_state",
        "display",
        "stream",
        "pulse",
        "facts",
        "facts_result",
        "structure",
        "structure_result",
        "on_action",
        "on_finished",
        "hook_result",
    ] {
        assert!(protocol.contains(&format!("\"op\": \"{op}\"")), "{op}");
    }
}
