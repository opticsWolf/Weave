// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! A session V6 saved (`fixtures/v6_library.weave`: one of every
//! `weave.library` node, wired and edited, written by
//! `fixtures/make_v6_library_session.py`) opens over the native standard
//! library with no Python: every node is a native kernel, the wires hold,
//! the edited values evaluate, and it saves back as it was read.

use std::sync::Arc;

use serde_json::Value as J;
use weave_core::document::Document;
use weave_core::document::persist::to_text;
use weave_core::engine::Engine;
use weave_core::value::Value;

const SESSION: &str = include_str!("fixtures/v6_library.weave");

fn uid_of(session: &J, class: &str) -> String {
    session["nodes"].as_array().unwrap().iter().find(|n| n["class"] == class).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string()
}

#[test]
fn a_v6_session_opens_evaluates_and_saves_back() {
    let session: J = serde_json::from_str(SESSION).unwrap();
    let mut eng = Engine::new();
    weave_stdlib::register_types(&mut eng.types);
    let mut doc = Document::new(Arc::new(weave_stdlib::catalog()));
    let loaded = doc.load(&mut eng, &session).unwrap();

    // The V6 fixture holds the ported V6 nodes; the 7 Logic and 12 D1 nodes were added in Rust.
    let v6_kinds: Vec<&str> = weave_stdlib::kinds()
        .into_iter()
        .filter(|k| {
            !matches!(
                *k,
                "Compare"
                    | "BooleanLogic"
                    | "Not"
                    | "IfElse"
                    | "Switch"
                    | "IsEmpty"
                    | "DefaultValue"
                    | "GetItem"
                    | "SetItem"
                    | "ItemCount"
                    | "SortList"
                    | "FilterList"
                    | "ReverseList"
                    | "JoinLists"
                    | "UniqueItems"
                    | "MakeDictionary"
                    | "DictionaryKeys"
                    | "ReadJson"
                    | "WriteJson"
            )
        })
        .collect();
    assert_eq!(loaded.nodes.len(), v6_kinds.len());
    let stand_ins: Vec<_> = loaded.nodes.iter().filter(|n| n.placeholder).map(|n| &n.class_name).collect();
    assert!(stand_ins.is_empty(), "no stand-ins: {stand_ins:?}");
    assert!(loaded.dropped_wires.is_empty(), "{:?}", loaded.dropped_wires);

    // The dynamic node is built from its saved facts.
    let path = doc.resolve(&eng, &uid_of(&session, "PathOperations")).unwrap();
    let outs: Vec<_> = eng.node(path).unwrap().outputs().into_iter().map(|(n, _)| n).collect();
    assert_eq!(outs, ["folder_out", "filename_out"]);

    // The edited values evaluate down the wires: floor(2.5) into the display.
    let int = doc.resolve(&eng, &uid_of(&session, "FloatToInteger")).unwrap();
    assert_eq!(eng.request(int, "result").unwrap(), Value::Int(2));
    let shown = doc.resolve(&eng, &uid_of(&session, "IntegerInput")).unwrap();
    assert_eq!(eng.request(shown, "value").unwrap(), Value::Int(42));

    // Saved back as V6 wrote it, but for the Qt widgets' records: a native
    // kernel keeps none, so each node is `{id, class, document}`.
    let saved = doc.save(&eng, loaded.sections.clone()).unwrap();
    let first = to_text(&saved);
    if let Ok(dump) = std::env::var("WEAVE_STDLIB_DUMP") {
        std::fs::write(dump, &first).unwrap();
    }
    for key in ["format", "meta", "canvas", "panels", "groups", "connections"] {
        assert_eq!(saved[key], session[key], "{key}");
    }
    let (ours, theirs) = (saved["nodes"].as_array().unwrap(), session["nodes"].as_array().unwrap());
    assert_eq!(ours.len(), theirs.len());
    for (o, t) in ours.iter().zip(theirs) {
        assert_eq!(o.as_object().unwrap().keys().collect::<Vec<_>>(), ["id", "class", "document"]);
        assert_eq!((&o["id"], &o["class"]), (&t["id"], &t["class"]));
        let (mut od, mut td) = (o["document"].clone(), t["document"].clone());
        assert_eq!(od["recorded"], J::Bool(false));
        // Not saved state, though V6 writes them: whether it was computing
        // (the long task was, mid-run), and the action buttons' labels.
        for key in ["recorded", "state"] {
            od.as_object_mut().unwrap().remove(key);
            td.as_object_mut().unwrap().remove(key);
        }
        let decl = weave_stdlib::declaration(t["class"].as_str().unwrap());
        let actions: Vec<_> =
            decl.controls.iter().filter(|c| c.kind == "action").filter_map(|c| c.name.clone()).collect();
        td["params"].as_object_mut().unwrap().retain(|k, _| !actions.contains(k));
        // FloatToInteger now takes `Number` instead of `Float` so integers stay exact.
        if t["class"].as_str() == Some("FloatToInteger") {
            td["inputs"] = serde_json::json!([["val", "Number"]]);
        }
        assert_eq!(od, td, "{}: the document part", t["class"]);
    }

    let mut eng2 = Engine::new();
    weave_stdlib::register_types(&mut eng2.types);
    let mut doc2 = Document::new(Arc::new(weave_stdlib::catalog()));
    let again = doc2.load(&mut eng2, &serde_json::from_str(&first).unwrap()).unwrap();
    assert_eq!(
        to_text(&doc2.save(&eng2, again.sections).unwrap()),
        first,
        "save, load, save: the same bytes"
    );
}

#[test]
fn the_file_types_connect_as_in_v6() {
    let mut eng = Engine::new();
    weave_stdlib::register_types(&mut eng.types);
    let t = &eng.types;
    let (dir, list, perm) = (t.resolve("DirPath"), t.resolve("dirpath_list"), t.resolve("file_permissions"));
    assert_ne!(list, perm);
    assert!(t.can_connect(dir, list), "one folder feeds a folder list");
    assert!(!t.can_connect(t.resolve("Int"), perm));

    // A folder wired into the selector arrives as a list of one.
    let mut doc = Document::new(Arc::new(weave_stdlib::catalog()));
    let folder = doc.add_node(&mut eng, "FolderPath", (0.0, 0.0), 0).unwrap();
    let sel = doc.add_node(&mut eng, "FileTree", (300.0, 0.0), 0).unwrap();
    doc.set_param(
        &mut eng,
        &folder,
        "internal_path",
        Value::str("/data"),
        weave_core::history::Coalesce::Window,
        0,
    )
    .unwrap();
    doc.connect(&mut eng, &folder, "path", &sel, "root_paths", 0).unwrap();
    let id = doc.resolve(&eng, &sel).unwrap();
    let Value::Map(perm) = eng.request(id, "permissions").unwrap() else { panic!() };
    // `str(Path("/data"))`, as the folder node emits it (`\data` on Windows).
    let shown = weave_stdlib::paths::PyPath::new("/data").to_string();
    assert_eq!(perm["roots"], Value::list(vec![Value::str(shown)]));
}
