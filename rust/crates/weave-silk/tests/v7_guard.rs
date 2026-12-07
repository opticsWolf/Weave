// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! §18 / §20 M-S9d: the Silk-scoped V6 guard, and the four native v7 fixtures.
//!
//! Silk v0.2.0 removed the V6 class aliases (`kind_for_class`) and publishes its
//! 40 V6 class names as [`silk_nodes::LEGACY_V6_CLASSES`] instead: v7 does not
//! migrate them, so a session that holds one is refused with the kind that
//! replaces it. These tests hold both halves of that — the guard is registered
//! on the catalog and reached through a real `weave-control` session, and every
//! **non-Silk** V6 graph still loads exactly as it does without Silk — and then
//! the other way round: the four native v7 fixtures load, draw nothing on the
//! floor (no placeholder, no dropped wire) and round-trip through
//! `session.save`.
//!
//! Everything runs headless: no GPUI, no Python, no `--features gpui`.

use std::sync::{Arc, Mutex, MutexGuard};

use serde_json::{Value as J, json};
use silk_runtime::RuntimeConfig;
use weave_control::native::NativeSession;
use weave_control::{Control, RpcError};
use weave_core::kernels::Catalog;
use weave_silk::{
    SilkHost, is_legacy_v6_class, legacy_v6_reason, legacy_v6_replacement, native_session,
    register_catalog,
};

/// The process's runtime cell is process-wide (`weave_silk::attached`), so the
/// tests here take turns: two sessions in one binary would otherwise race over
/// whose runtime a catalog constructor reads.
static GATE: Mutex<()> = Mutex::new(());

fn gate() -> MutexGuard<'static, ()> {
    GATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// A runtime in a directory of its own, so no test reads the user's
/// `~/.weave/silk` (pools, grants, pins).
struct Silk {
    host: SilkHost,
}

impl Silk {
    fn new(name: &str) -> Silk {
        let root = std::env::temp_dir().join(format!("weave-silk-v7-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("a temporary state root");
        let host = SilkHost::new(RuntimeConfig::at(root).environment_only()).expect("a temporary runtime");
        Silk { host }
    }

    fn runtime(&self) -> Arc<silk_runtime::SilkRuntime> {
        self.host.runtime().clone()
    }

    /// A real `weave-control` session carrying Silk's 38 kinds, its 23 port
    /// types, the `silk.*` namespace and the V6 guard.
    fn session(&self) -> (Control, NativeSession) {
        let session = native_session(self.runtime()).expect("a Silk session");
        (Control::new(), session)
    }
}

fn ok(control: &mut Control, session: &mut NativeSession, method: &str, params: J) -> J {
    match control.call(session, method, &params) {
        Ok(answer) => answer,
        Err(error) => panic!("{method}: {error} ({})", error.code),
    }
}

fn err(control: &mut Control, session: &mut NativeSession, method: &str, params: J) -> RpcError {
    match control.call(session, method, &params) {
        Ok(answer) => panic!("{method} was expected to fail, answered {answer}"),
        Err(error) => error,
    }
}

/// A file under the Weave worktree's root (`rust/crates/weave-silk`'s third
/// parent): Silk's fixtures and the crates' V6 fixtures both live there.
fn repo_file(rel: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..").join(rel)
}

/// The four native v7 fixtures, by name.
const V7_FIXTURES: [&str; 4] = [
    "prompt_agent_chat",
    "toolbox_role_agent",
    "orchestrator_workers",
    "classifier_kg_pipeline",
];

fn v7_fixture(name: &str) -> String {
    let path = repo_file(&format!("rust/crates/weave-silk/tests/fixtures/v7/{name}.weave"));
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// A session file holding one node per `(uid, class)` pair, as V6 wrote them:
/// the shape a `weave-document-1` load reads before it builds anything.
fn session_of(classes: &[(&str, &str)]) -> String {
    let nodes: Vec<J> = classes
        .iter()
        .map(|(uid, class)| {
            json!({
                "id": uid, "class": class,
                "document": {"uid": uid, "class": class},
            })
        })
        .collect();
    serde_json::to_string(&json!({
        "format": "weave-document-1",
        "nodes": nodes,
        "connections": [],
        "groups": [],
    }))
    .expect("a session")
}

/// Every loaded node: `(uid, class)` in engine order.
fn nodes_of(described: &J) -> Vec<(String, String)> {
    described["nodes"]
        .as_array()
        .expect("a node list")
        .iter()
        .map(|node| (node["uid"].as_str().expect("a uid").into(), node["kind"].as_str().expect("a kind").into()))
        .collect()
}

/// Every wire, as a sorted list of `[src, output, dst, input]`.
fn wires_of(described: &J) -> Vec<Vec<String>> {
    let mut wires: Vec<Vec<String>> = described["wires"]
        .as_array()
        .expect("a wire list")
        .iter()
        .map(|wire| {
            wire.as_array()
                .expect("a wire")
                .iter()
                .map(|part| part.as_str().expect("a wire part").to_string())
                .collect()
        })
        .collect();
    wires.sort();
    wires
}

#[test]
fn the_catalog_registers_the_38_v7_kinds_and_refuses_the_40_v6_classes() {
    let _gate = gate();
    let silk = Silk::new("catalog");
    let mut catalog = Catalog::builtin();
    let core_kinds = catalog.kinds().len();
    register_catalog(&mut catalog, silk.runtime());

    // 38/38 v7 kinds, every one of them placeable by kind and by class, and
    // none of them refused.
    let mut registered = 0;
    for entry in silk_nodes::catalog() {
        let found = catalog.get(entry.id).unwrap_or_else(|| panic!("{} is not registered", entry.id));
        assert_eq!(found.kind, entry.id);
        assert!(catalog.for_class(entry.id).is_some(), "{}: its class resolves", entry.id);
        assert_eq!(catalog.rejection(entry.id), None, "{}: a v7 kind is not refused", entry.id);
        registered += 1;
    }
    let expected = silk_nodes::KINDS.len();
    assert!(expected >= 39, "§15.1 + M8 vram_manager: >= 39 v7 kinds, got {expected}");
    assert_eq!(registered, expected, "every v7 kind registered");
    assert_eq!(catalog.kinds().len(), core_kinds + expected, "and nothing else was added");

    // ... and 40/40 V6 classes refused, each with the kind that replaces it, and
    // none of them resolving to a kind.
    let legacy: Vec<&str> = silk_nodes::LEGACY_V6_CLASSES.iter().map(|class| class.class).collect();
    assert_eq!(legacy.len(), 40, "§15.1: 40 V6 classes");
    for class in silk_nodes::LEGACY_V6_CLASSES {
        let reason = catalog
            .rejection(class.class)
            .unwrap_or_else(|| panic!("{}: not refused", class.class));
        assert!(
            reason.contains(&format!("{:?}", class.replacement)),
            "{}: the reason names its replacement, {reason}",
            class.class
        );
        assert!(
            reason.contains("legacy-qt-v0.1"),
            "{}: and where the Qt canvas is archived, {reason}",
            class.class
        );
        assert!(!reason.contains("--legacy"), "{}: no retired flag in the reason, {reason}", class.class);
        assert!(catalog.for_class(class.class).is_none(), "{}: a refused class is never an alias", class.class);
        assert!(catalog.get(class.class).is_none(), "{}: it is not a kind either", class.class);
    }

    // Nothing that is not Silk's was refused: the core, the library, NumPy,
    // Polars and a plugin suite load on this same catalog.
    assert_eq!(catalog.rejection("Constant"), None);
    assert_eq!(catalog.rejection("ArithmeticNode"), None);
    assert_eq!(catalog.rejection("PolarsExcelReaderNode"), None);

    // The guard's own three helpers, over the same table.
    assert!(is_legacy_v6_class("SilkAgentNode") && is_legacy_v6_class("GGUFLNode"));
    assert!(is_legacy_v6_class("SilkOnnxEmbedderNode"));
    assert!(!is_legacy_v6_class("silk.agent") && !is_legacy_v6_class("Constant"));
    assert_eq!(legacy_v6_replacement("SilkAgentNode"), Some("silk.agent"));
    assert_eq!(legacy_v6_replacement("GGUFLNode"), Some("silk.gguf_loader"));
    assert_eq!(legacy_v6_replacement("SilkOnnxEmbedderNode"), Some("silk.onnx_loader"));
    assert_eq!(legacy_v6_replacement("SilkTaskNode"), Some("silk.task"));
    assert_eq!(legacy_v6_replacement("Constant"), None);
    let reason = legacy_v6_reason("SilkTaskNode").expect("a V6 class has a reason");
    assert!(reason.contains("\"silk.task\""), "{reason}");
    assert!(reason.contains("legacy-qt-v0.1"), "{reason}");
    assert!(!reason.contains("--legacy"), "{reason}");
    assert!(!reason.contains('\n'), "one line: {reason}");
    assert_eq!(legacy_v6_reason("Constant"), None, "nothing else has a reason");
    assert_eq!(legacy_v6_reason("silk.task"), None, "a v7 kind is not a V6 class");
}

#[test]
fn a_v6_silk_session_is_refused_naming_every_class_and_leaves_the_graph_as_it_was() {
    let _gate = gate();
    let silk = Silk::new("refused");
    let (mut control, mut session) = silk.session();

    // An existing graph with history of its own: two nodes and the wire between
    // them, all of it to survive the refused load untouched.
    let constant = ok(
        &mut control,
        &mut session,
        "node.add",
        json!({"kind": "weave.core.constant", "pos": [0.0, 0.0], "params": {"value": 21.0}}),
    )["uid"]
        .as_str()
        .expect("a uid")
        .to_string();
    let arithmetic = ok(
        &mut control,
        &mut session,
        "node.add",
        json!({"kind": "weave.math.arithmetic", "pos": [200.0, 0.0],
               "params": {"op": "Multiply (A * B)", "B": 2.0}}),
    )["uid"]
        .as_str()
        .expect("a uid")
        .to_string();
    ok(
        &mut control,
        &mut session,
        "wire.connect",
        json!({"src": constant, "output": "out", "dst": arithmetic, "input": "A", "check_types": false}),
    );
    let before = ok(&mut control, &mut session, "graph.describe", json!({}));
    assert_eq!(nodes_of(&before).len(), 2);
    assert_eq!(wires_of(&before).len(), 1);
    let depth = before["history"]["undo_depth"].clone();
    assert!(depth.as_u64().is_some_and(|depth| depth > 0), "there is history to keep: {before}");

    // A V6 Silk session: three legacy classes, one of each kind of refusal.
    let legacy = session_of(&[
        ("v6-agent", "SilkAgentNode"),
        ("v6-gguf", "GGUFLNode"),
        ("v6-embedder", "SilkOnnxEmbedderNode"),
    ]);
    let refused = err(&mut control, &mut session, "session.load", json!({"text": legacy}));
    assert_eq!(refused.code, RpcError::DOCUMENT, "{}", refused.message);
    for (class, replacement) in [
        ("SilkAgentNode", "silk.agent"),
        ("GGUFLNode", "silk.gguf_loader"),
        ("SilkOnnxEmbedderNode", "silk.onnx_loader"),
    ] {
        assert!(refused.message.contains(class), "{} is named: {}", class, refused.message);
        assert!(
            refused.message.contains(&format!("{replacement:?}")),
            "{class}: the kind that replaces it: {}",
            refused.message
        );
    }
    assert!(
        refused.message.contains("legacy-qt-v0.1"),
        "and where the Qt canvas is archived: {}",
        refused.message
    );
    assert!(
        !refused.message.contains("--legacy"),
        "no retired flag in the refusal: {}",
        refused.message
    );
    assert!(
        refused.message.contains("unsupported legacy node class"),
        "the core's own refusal: {}",
        refused.message
    );

    // The graph, its wires and its whole undo history are exactly as they were.
    let after = ok(&mut control, &mut session, "graph.describe", json!({}));
    assert_eq!(after, before, "a refused load touches nothing");
    assert_eq!(after["history"]["undo_depth"], depth);

    // The same refusal in a session that holds nothing: still nothing after it.
    let (mut fresh, mut empty) = silk.session();
    let refused = err(&mut fresh, &mut empty, "session.load", json!({"text": legacy}));
    assert_eq!(refused.code, RpcError::DOCUMENT);
    let described = ok(&mut fresh, &mut empty, "graph.describe", json!({}));
    assert!(nodes_of(&described).is_empty(), "no node was added: {described}");
    assert_eq!(described["history"]["undo_depth"], json!(0));
}

#[test]
fn a_mixed_session_is_refused_in_pre_flight_with_no_node_added() {
    let _gate = gate();
    let silk = Silk::new("mixed");
    let (mut control, mut session) = silk.session();

    // A session a person could have: one Constant, saved by this very session,
    // then one V6 Silk node from a graph of theirs.
    let constant = ok(
        &mut control,
        &mut session,
        "node.add",
        json!({"kind": "weave.core.constant", "pos": [0.0, 0.0], "params": {"value": 1.0}}),
    )["uid"]
        .as_str()
        .expect("a uid")
        .to_string();
    let saved = ok(&mut control, &mut session, "session.save", json!({}))["text"]
        .as_str()
        .expect("a session")
        .to_string();
    let mut mixed: J = serde_json::from_str(&saved).expect("the session parses");
    assert_eq!(mixed["nodes"].as_array().map(Vec::len), Some(1));
    assert_eq!(mixed["nodes"][0]["id"], json!(constant), "the file holds the saved Constant");
    mixed["nodes"].as_array_mut().expect("nodes").push(json!({
        "id": "v6-toolbox", "class": "SilkToolBoxNode",
        "document": {"uid": "v6-toolbox", "class": "SilkToolBoxNode"},
    }));
    let mixed = serde_json::to_string(&mixed).expect("a session");

    // Into a session that already holds a node of its own: refused whole, and
    // the node it held is the only one it holds.
    let (mut other, mut held) = silk.session();
    let kept = ok(
        &mut other,
        &mut held,
        "node.add",
        json!({"kind": "weave.core.constant", "pos": [40.0, 40.0], "params": {"value": 2.0}}),
    )["uid"]
        .as_str()
        .expect("a uid")
        .to_string();
    let refused = err(&mut other, &mut held, "session.load", json!({"text": mixed}));
    assert_eq!(refused.code, RpcError::DOCUMENT, "{}", refused.message);
    assert!(refused.message.contains("SilkToolBoxNode"), "{}", refused.message);
    assert!(refused.message.contains("\"silk.toolbox\""), "{}", refused.message);
    assert!(refused.message.contains("legacy-qt-v0.1"), "{}", refused.message);
    assert!(!refused.message.contains("--legacy"), "{}", refused.message);
    let described = ok(&mut other, &mut held, "graph.describe", json!({}));
    assert_eq!(nodes_of(&described), vec![(kept, "Constant".to_string())], "the Constant it held");
    assert!(wires_of(&described).is_empty());

    // Into a session that holds nothing: not one node of it was made — the
    // Constant in the file included, because the check is before the first add.
    let (mut fresh, mut empty) = silk.session();
    let refused = err(&mut fresh, &mut empty, "session.load", json!({"text": mixed}));
    assert_eq!(refused.code, RpcError::DOCUMENT, "{}", refused.message);
    assert!(refused.message.contains("SilkToolBoxNode"), "{}", refused.message);
    assert!(!refused.message.contains("Constant"), "only the refused class is named: {}", refused.message);
    let described = ok(&mut fresh, &mut empty, "graph.describe", json!({}));
    assert!(nodes_of(&described).is_empty(), "0 nodes added: {described}");
}

#[test]
fn node_add_refuses_a_v6_silk_class_with_the_v7_message() {
    let _gate = gate();
    let silk = Silk::new("add");
    let (mut control, mut session) = silk.session();

    for (class, replacement) in [
        ("SilkAgentNode", "silk.agent"),
        ("SilkToolBoxNode", "silk.toolbox"),
        ("SilkOnnxEmbedderNode", "silk.onnx_loader"),
    ] {
        let refused = err(&mut control, &mut session, "node.add", json!({"kind": class, "pos": [0.0, 0.0]}));
        assert_eq!(refused.code, RpcError::DOCUMENT, "{class}: {}", refused.message);
        assert_eq!(
            refused.message,
            format!(
                "cannot create legacy class {class:?}: {}",
                legacy_v6_reason(class).expect("a V6 class")
            ),
            "{class}: the explicit v7 message"
        );
        assert!(refused.message.contains(&format!("{replacement:?}")), "{class}: {}", refused.message);
        assert!(refused.message.contains("legacy-qt-v0.1"), "{class}: {}", refused.message);
        assert!(!refused.message.contains("--legacy"), "{class}: {}", refused.message);
    }
    let described = ok(&mut control, &mut session, "graph.describe", json!({}));
    assert!(nodes_of(&described).is_empty(), "no ghost, no node: {described}");
    assert_eq!(described["history"]["undo_depth"], json!(0), "and no edit was opened");

    // A v7 kind the same class replaces still goes in, and so does the v6 file's
    // own core class.
    let agent = ok(&mut control, &mut session, "node.add", json!({"kind": "silk.agent", "pos": [0.0, 0.0]}));
    assert!(agent["uid"].as_str().is_some());
    ok(&mut control, &mut session, "node.add", json!({"kind": "weave.core.constant", "pos": [0.0, 120.0]}));
    assert_eq!(nodes_of(&ok(&mut control, &mut session, "graph.describe", json!({}))).len(), 2);
}

#[test]
fn non_silk_v6_sessions_still_load_in_the_silk_session() {
    let _gate = gate();
    let silk = Silk::new("v6");
    for rel in [
        "rust/crates/weave-stdlib/tests/fixtures/v6_library.weave",
        "rust/crates/weave-control/tests/fixtures/v6_suites.weave",
    ] {
        let path = repo_file(rel);
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));

        // The same file in a session with no Silk in it at all: what "still
        // loads" means is this, node for node and wire for wire.
        let (mut plain, mut plain_session) = (Control::new(), NativeSession::with_catalog());
        let plain_loaded = ok(&mut plain, &mut plain_session, "session.load", json!({"text": text}));
        let plain_described = ok(&mut plain, &mut plain_session, "graph.describe", json!({}));
        assert!(!nodes_of(&plain_described).is_empty(), "{rel}: the file holds nodes");

        // ... and the same file in the Silk-enabled session.
        let (mut control, mut session) = silk.session();
        let loaded = ok(&mut control, &mut session, "session.load", json!({"text": text}));
        assert_eq!(loaded, plain_loaded, "{rel}: the same load, no refusal");
        let described = ok(&mut control, &mut session, "graph.describe", json!({}));
        assert_eq!(nodes_of(&described), nodes_of(&plain_described), "{rel}: node for node");
        assert_eq!(wires_of(&described), wires_of(&plain_described), "{rel}: wire for wire");
        for node in described["nodes"].as_array().expect("nodes") {
            let kind = node["kind"].as_str().expect("a kind");
            assert!(!kind.starts_with("silk."), "{rel}: {kind} is not a Silk kind");
            assert!(!is_legacy_v6_class(kind), "{rel}: {kind} is not a V6 Silk class");
        }
        assert!(
            loaded["nodes"].as_array().expect("nodes").iter().all(|node| node["placeholder"] == json!(false)),
            "{rel}: every node was built"
        );
    }
}

#[test]
fn the_four_v7_fixtures_load_without_a_placeholder_or_a_dropped_wire() {
    let _gate = gate();
    let silk = Silk::new("fixtures");
    for name in V7_FIXTURES {
        let text = v7_fixture(name);
        let (mut control, mut session) = silk.session();
        let loaded = ok(&mut control, &mut session, "session.load", json!({"text": text}));

        // Nothing went on the floor: no ghost standing in for a class the
        // catalog does not have, and no wire the engine would not take.
        let nodes = loaded["nodes"].as_array().expect("a node list");
        assert!(!nodes.is_empty(), "{name}: the fixture holds nodes");
        for node in nodes {
            assert_eq!(node["placeholder"], json!(false), "{name}: {} is a placeholder", node["uid"]);
            let kind = node["kind"].as_str().expect("a kind");
            assert!(kind.starts_with("silk."), "{name}: {kind} is a v7 Silk kind");
            assert!(silk_nodes::kind(kind).is_some(), "{name}: {kind} is one of the 38");
            assert!(!is_legacy_v6_class(kind), "{name}: {kind} is not a V6 class");
        }
        assert_eq!(loaded["dropped_wires"], json!([]), "{name}: no dropped wire");
        assert_eq!(loaded["dropped_groups"], json!([]), "{name}: no dropped group");
        let described = ok(&mut control, &mut session, "graph.describe", json!({}));
        let wires = wires_of(&described);
        assert!(!wires.is_empty(), "{name}: the fixture wires its nodes");
        assert_eq!(wires.len(), text.matches("\"type\": \"NodeTrace\"").count(), "{name}: every wire landed");
    }
}

#[test]
fn the_four_v7_fixtures_round_trip_through_a_fresh_session() {
    let _gate = gate();
    let silk = Silk::new("round-trip");
    for name in V7_FIXTURES {
        let text = v7_fixture(name);
        let (mut control, mut session) = silk.session();
        ok(&mut control, &mut session, "session.load", json!({"text": text}));
        let before = ok(&mut control, &mut session, "graph.describe", json!({}));
        let (nodes, wires) = (nodes_of(&before), wires_of(&before));

        // Saved by the session, opened by a session of its own: the same graph.
        let saved = ok(&mut control, &mut session, "session.save", json!({}))["text"]
            .as_str()
            .expect("a session")
            .to_string();
        let (mut reopened, mut fresh) = silk.session();
        let loaded = ok(&mut reopened, &mut fresh, "session.load", json!({"text": saved}));
        assert_eq!(loaded["dropped_wires"], json!([]), "{name}: no dropped wire on the way back");
        assert!(
            loaded["nodes"].as_array().expect("nodes").iter().all(|node| node["placeholder"] == json!(false)),
            "{name}: no placeholder on the way back"
        );
        let after = ok(&mut reopened, &mut fresh, "graph.describe", json!({}));
        assert_eq!(nodes_of(&after), nodes, "{name}: the same nodes, kind for kind");
        assert_eq!(wires_of(&after), wires, "{name}: the same wires, port for port");

        // ... and saving that again is the same document, byte for byte.
        let resaved = ok(&mut reopened, &mut fresh, "session.save", json!({}));
        let again = resaved["text"].as_str().expect("a session");
        assert_eq!(again, saved, "{name}: byte-stable");
    }
}
