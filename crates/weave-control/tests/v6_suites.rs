// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! A session V6 saved with the scientific suites (`fixtures/v6_suites.weave`:
//! one of every `weave.plugins.numpy` and `weave.plugins.polars` node, wired
//! and edited, written by `fixtures/make_v6_suites_session.py`) opens on the
//! native host's catalog with no Python: every node is a native kernel, the
//! wires hold, the edited values evaluate, and it saves back as it was read.

use std::sync::Arc;

use serde_json::{Value as J, json};
use weave_control::native::host_catalog;
use weave_core::document::Document;
use weave_core::document::persist::to_text;
use weave_core::engine::Engine;

const SESSION: &str = include_str!("fixtures/v6_suites.weave");

fn uid_of(session: &J, class: &str) -> String {
    session["nodes"].as_array().unwrap().iter().find(|n| n["class"] == class).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string()
}

fn open(session: &J) -> (Engine, Document, weave_core::document::persist::Loaded) {
    let mut eng = Engine::new();
    weave_stdlib::register_types(&mut eng.types);
    let mut doc = Document::new(Arc::new(host_catalog()));
    let loaded = doc.load(&mut eng, session).unwrap();
    (eng, doc, loaded)
}

#[test]
fn a_v6_session_of_the_numpy_and_polars_nodes_opens_evaluates_and_saves_back() {
    let session: J = serde_json::from_str(SESSION).unwrap();
    let (mut eng, mut doc, loaded) = open(&session);

    assert_eq!(loaded.nodes.len(), 35);
    // Every one is a node of the two suites; nodes V6 never had may come on top.
    let suites: Vec<_> = weave_nodes_array::entries()
        .into_iter()
        .chain(weave_nodes_table::entries())
        .map(|e| e.spec.class_name)
        .collect();
    for node in &loaded.nodes {
        assert!(suites.contains(&node.class_name), "{} is in neither suite", node.class_name);
    }
    let stand_ins: Vec<_> = loaded.nodes.iter().filter(|n| n.placeholder).map(|n| &n.class_name).collect();
    assert!(stand_ins.is_empty(), "no stand-ins: {stand_ins:?}");
    assert!(loaded.dropped_wires.is_empty(), "{:?}", loaded.dropped_wires);

    // The edited values evaluate down the wires: max(2 * square wave) and
    // the mean of arange(0, 5).
    let mut value = |class: &str, port: &str| {
        let id = doc.resolve(&eng, &uid_of(&session, class)).unwrap();
        eng.request(id, port).unwrap().native().to_json().unwrap()
    };
    assert_eq!(value("ArrayReduce", "result"), json!([2.0]));
    let mean = value("BasicStatistics", "result");
    assert!(mean == json!(2.0) || mean == json!([2.0]), "{mean}");
    let signal = value("SignalGenerator1D", "signal");
    assert_eq!(signal.as_array().unwrap().len(), 64, "the edited sample count");

    // Saved back as V6 wrote it, but for the Qt widgets' records: a native
    // kernel keeps none, so each node is `{id, class, document}`.
    let saved = doc.save(&eng, loaded.sections.clone()).unwrap();
    let first = to_text(&saved);
    for key in ["format", "meta", "canvas", "panels", "groups", "connections"] {
        assert_eq!(saved[key], session[key], "{key}");
    }
    let catalog = host_catalog();
    let (ours, theirs) = (saved["nodes"].as_array().unwrap(), session["nodes"].as_array().unwrap());
    assert_eq!(ours.len(), theirs.len());
    for (o, t) in ours.iter().zip(theirs) {
        assert_eq!(o.as_object().unwrap().keys().collect::<Vec<_>>(), ["id", "class", "document"]);
        assert_eq!((&o["id"], &o["class"]), (&t["id"], &t["class"]));
        let (mut od, mut td) = (o["document"].clone(), t["document"].clone());
        assert_eq!(od["recorded"], J::Bool(false));
        // Not saved state, though V6 writes them: whether it was computing,
        // and the action buttons' labels.
        for key in ["recorded", "state"] {
            od.as_object_mut().unwrap().remove(key);
            td.as_object_mut().unwrap().remove(key);
        }
        let class = t["class"].as_str().unwrap();
        let decl = &catalog.get(class).unwrap().declaration;
        let actions: Vec<_> =
            decl.controls.iter().filter(|c| c.kind == "action").filter_map(|c| c.name.clone()).collect();
        td["params"].as_object_mut().unwrap().retain(|k, _| !actions.contains(k));
        assert_eq!(od, td, "{class}: the document part");
    }

    let again: J = serde_json::from_str(&first).unwrap();
    let (eng2, mut doc2, loaded2) = open(&again);
    assert_eq!(
        to_text(&doc2.save(&eng2, loaded2.sections).unwrap()),
        first,
        "save, load, save: the same bytes"
    );
}
