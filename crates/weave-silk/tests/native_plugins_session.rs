// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! A hybrid Silk + plugin host: Brocart's `[[port_type]] okf_graph` adopts
//! Silk's compiled-in `okf_graph` port type rather than colliding with it,
//! and unloading Brocart restores Silk's type untouched (#WL330).

#![cfg(feature = "plugins")]

use std::path::{Path, PathBuf};

use serde_json::{Value as J, json};
use silk_runtime::RuntimeConfig;
use weave_control::Control;
use weave_control::native::NativeSession;
use weave_core::types::{HOST_TYPE_ID_MIN, PLUGIN_TYPE_ID_BASE};
use weave_silk::{SilkHost, attach_to_catalog, finish_session};

const WORKER: &str = include_str!("fixtures/hybrid-brocart.js");

fn fresh(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("weave-silk-hybrid-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("a temporary test root");
    dir
}

fn port_types() -> &'static str {
    r#"[[port_type]]
name = "okf_graph"
base = "dict"
description = "An OKF graph handle."
encoding = '{"db_path": "/path/to/graph.kdb"}'
required_keys = ["db_path"]
schema = "schemas/okf_graph.json"
"#
}

fn write_set(root: &Path, id: &str, node: &str) -> PathBuf {
    let dir = root.join(id);
    std::fs::create_dir_all(&dir).expect("a plugin set folder");
    std::fs::write(dir.join("worker.js"), WORKER).expect("the fixture worker");
    std::fs::write(
        dir.join("weave-plugin.toml"),
        format!(
            r#"format = "weave-plugin 1.3"

[plugin]
publisher = "test"
id = "{id}"
version = "0.1.0"
weave = ">=0.1, <0.4"

[capabilities]
threads = true

{}

[[component]]
id = "{id}.service"
provider = "process"
path = "worker.js"
contract = "weave-node 2.0"
mode = "service"
args = ["{node}"]
nodes = ["{node}"]
"#,
            port_types()
        ),
    )
    .expect("the manifest");
    dir
}

fn ok(control: &mut Control, session: &mut NativeSession, method: &str, params: J) -> J {
    match control.call(session, method, &params) {
        Ok(answer) => answer,
        Err(error) => panic!("{method}: {error} ({})", error.code),
    }
}

type Hybrid = (Control, NativeSession, SilkHost, PathBuf);

fn hybrid_session(name: &str) -> Hybrid {
    let base = fresh(name);
    let plugins = base.join("plugins");
    std::fs::create_dir_all(&plugins).expect("the plugin roots folder");
    let state = base.join("silk-state");
    std::fs::create_dir_all(&state).expect("the Silk state folder");
    let host = SilkHost::new(RuntimeConfig::at(state)).expect("a temporary Silk runtime");
    let runtime = host.runtime().clone();
    let session = NativeSession::with_plugins_and(vec![plugins.clone()], None, true, None, |catalog| {
        attach_to_catalog(catalog, runtime.clone())
    })
    .expect("a native plugin session with Silk's catalog");
    let session = finish_session(session, runtime).expect("Silk's port types and namespace register");
    (Control::new().with_drafts(true), session, host, base)
}

#[test]
fn brocart_port_type_adopts_silk_okf_graph_and_restores_it_on_unload() {
    let (mut control, mut session, host, base) = hybrid_session("adopt");
    let plugins = base.join("plugins");
    write_set(&plugins, "brocart", "brocart.knowledge_graph");

    let (silk_id, dict_id) = {
        let engine = session.engine.lock().unwrap();
        let silk = engine.types.lookup("okf_graph").expect("Silk registers okf_graph");
        assert!(
            (HOST_TYPE_ID_MIN..PLUGIN_TYPE_ID_BASE).contains(&silk),
            "Silk's okf_graph is a host custom type: {silk}"
        );
        assert_eq!(engine.types.get(silk).unwrap().base, -1);
        assert_eq!(engine.types.meta(silk), None);
        (silk, engine.types.lookup("dict").expect("dict is built in"))
    };

    let report = ok(&mut control, &mut session, "plugins.load", json!({}));
    assert_eq!(report["loaded"], json!(["test/brocart"]), "{report}");

    let (adopted_id, adopted_base, meta) = {
        let engine = session.engine.lock().unwrap();
        let id = engine.types.lookup("okf_graph").expect("okf_graph stays registered");
        (id, engine.types.get(id).unwrap().base, engine.types.meta(id).cloned())
    };
    assert_eq!(adopted_id, silk_id, "adoption preserves Silk's exact TypeId");
    assert_eq!(adopted_base, dict_id, "Brocart enriches the host base with dict");
    let meta = meta.expect("Brocart's TypeMeta is exposed on okf_graph");
    assert_eq!(meta.description.as_deref(), Some("An OKF graph handle."));
    assert_eq!(meta.encoding.as_deref(), Some(r#"{"db_path": "/path/to/graph.kdb"}"#));
    assert_eq!(meta.required_keys, ["db_path"]);
    assert_eq!(meta.schema.as_deref(), Some("schemas/okf_graph.json"));

    let described =
        ok(&mut control, &mut session, "kind.describe", json!({"kind": "brocart.knowledge_graph"}));
    let graph = &described["types"]["okf_graph"];
    assert_eq!(graph["description"], "An OKF graph handle.");
    assert_eq!(graph["encoding"], r#"{"db_path": "/path/to/graph.kdb"}"#);
    assert_eq!(graph["required_keys"], json!(["db_path"]));
    assert_eq!(graph["schema"], "schemas/okf_graph.json");
    assert_eq!(graph["casts"]["dict"], "lossless");
    assert_eq!(graph["generic"], false);
    let silk_described = ok(&mut control, &mut session, "kind.describe", json!({"kind": "silk.okf_tools"}));
    assert_eq!(
        silk_described["types"]["okf_graph"], *graph,
        "Silk's own okf_tools sees Brocart's adopted metadata"
    );

    let brocart_uid = ok(&mut control, &mut session, "node.add", json!({"kind": "brocart.knowledge_graph"}))
        ["uid"]
        .as_str()
        .expect("a brocart node uid")
        .to_string();
    let silk_uid = ok(&mut control, &mut session, "node.add", json!({"kind": "silk.okf_tools"}))["uid"]
        .as_str()
        .expect("a silk node uid")
        .to_string();
    ok(
        &mut control,
        &mut session,
        "wire.connect",
        json!({"src": brocart_uid, "output": "knowledge", "dst": silk_uid, "input": "knowledge_graph"}),
    );
    let graph = ok(&mut control, &mut session, "graph.describe", json!({}));
    assert_eq!(graph["wires"], json!([[brocart_uid, "knowledge", silk_uid, "knowledge_graph"]]));

    write_set(&plugins, "clash", "clash.node");
    let report = ok(&mut control, &mut session, "plugins.load", json!({}));
    let clash = report["sets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|set| set["id"] == "test/clash")
        .unwrap_or_else(|| panic!("no clash line: {report}"));
    assert_eq!(clash["outcome"], "refused", "{clash}");
    let findings = clash["findings"].to_string();
    assert!(
        findings.contains("WL330")
            && findings.contains("okf_graph")
            && findings.contains("already registered"),
        "{clash}"
    );
    {
        let engine = session.engine.lock().unwrap();
        assert_eq!(engine.types.lookup("okf_graph"), Some(silk_id), "the clash changed nothing");
        assert_eq!(engine.types.get(silk_id).unwrap().base, dict_id);
        assert!(engine.types.meta(silk_id).is_some());
    }

    let out = ok(&mut control, &mut session, "plugins.unload", json!({"set": "brocart"}));
    assert_eq!(out["set"], "test/brocart", "{out}");
    {
        let engine = session.engine.lock().unwrap();
        let id = engine.types.lookup("okf_graph").expect("Silk keeps okf_graph after Brocart unloads");
        assert_eq!(id, silk_id);
        assert_eq!(engine.types.name(id), "okf_graph");
        assert_eq!(engine.types.get(id).unwrap().base, -1, "Silk's base is restored");
        assert_eq!(engine.types.meta(id), None, "Brocart's metadata is removed");
    }
    let after = ok(&mut control, &mut session, "kind.describe", json!({"kind": "silk.okf_tools"}));
    assert_eq!(after["types"]["okf_graph"]["generic"], false, "Silk's port stays typed after unload");
    ok(&mut control, &mut session, "node.add", json!({"kind": "silk.okf_tools"}));

    drop(control);
    drop(session);
    drop(host);
    let _ = std::fs::remove_dir_all(&base);
}
