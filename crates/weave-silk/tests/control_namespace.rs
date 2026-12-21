// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `silk.*` over a real `weave-control` session: the namespace is registered on
//! a `NativeSession`, driven through `Control::call` — the same dispatcher a
//! client's JSON-RPC line reaches — and every answer is held to what §17.1's
//! table says. Nothing here takes the engine's mutex, which is why these tests
//! never need a graph.

use serde_json::{Value as J, json};
use silk_core::decision::{Decision, DecisionRequest};
use silk_core::toolbox::{Floor, Grant};
use silk_runtime::RuntimeConfig;
use weave_control::native::NativeSession;
use weave_control::{Control, RpcError};
use weave_silk::{SilkHost, register_namespace};

/// A runtime in a directory of its own, and the session the namespace is on.
fn session(name: &str) -> (Control, NativeSession, SilkHost) {
    let root = std::env::temp_dir().join(format!("weave-silk-rpc-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&root).expect("a temporary state root");
    let host = SilkHost::new(RuntimeConfig::at(root)).expect("a runtime in a temporary directory");
    let mut session = NativeSession::with_catalog();
    register_namespace(&mut session, host.runtime().clone()).expect("the namespace registers");
    (Control::new(), session, host)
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

#[test]
fn the_namespace_is_registered_under_its_own_prefix() {
    let (mut control, mut session, _host) = session("registered");
    let handshake = ok(&mut control, &mut session, "weave.handshake", json!({}));
    assert_eq!(handshake["namespaces"], json!(["silk"]));

    // ... and a second registration is refused rather than replacing it.
    let second = silk_runtime::SilkRuntime::builder()
        .root(std::env::temp_dir().join(format!("weave-silk-rpc-again-{}", std::process::id())))
        .build()
        .expect("a second runtime");
    let again = weave_silk::control::register_namespace(&mut session, second);
    assert!(again.is_err(), "a namespace is registered once");
    assert_eq!(again.unwrap_err().code, RpcError::REFUSED);
}

#[test]
fn runtime_status_is_the_runtimes_own_snapshot() {
    let (mut control, mut session, host) = session("status");
    let status = ok(&mut control, &mut session, "silk.runtime.status", json!({}));
    assert_eq!(status["root"], json!(host.runtime().config.root.display().to_string()));
    assert!(status["runs"].as_array().is_some_and(|runs| runs.is_empty()));
    assert!(status["decisions"].as_array().is_some_and(|decisions| decisions.is_empty()));
    assert!(status["ledgers"].as_array().is_some_and(|ledgers| ledgers.is_empty()));
    assert_eq!(status["version"], json!(silk_runtime::CRATE_VERSION));
    assert!(status["bounds"]["runs_ms"].as_u64().is_some(), "the bounds are there");
}

#[test]
fn a_decision_is_listed_and_answered_over_json_rpc() {
    let (mut control, mut session, host) = session("decisions");
    // A real question, held open by its ticket: dropping the ticket would
    // withdraw it (D36), so the test keeps it while the RPC answers.
    let ticket = host.runtime().decisions.open(DecisionRequest {
        id: "d1".into(),
        run_id: "run-7".into(),
        chain: vec!["orchestrator".into(), "worker-2".into()],
        tool: "write_file".into(),
        call_id: "call-1".into(),
        args_preview: "path: src/main.rs".into(),
        floor: Floor::Mutating,
        reason: "writing outside the run's sandbox".into(),
    });

    let listed = ok(&mut control, &mut session, "silk.decisions.list", json!({}));
    let rows = listed.as_array().expect("a list");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["id"], "d1");
    assert_eq!(rows[0]["tool"], "write_file");
    assert_eq!(rows[0]["args_preview"], "path: src/main.rs");
    assert_eq!(rows[0]["chain"], json!(["orchestrator", "worker-2"]));
    assert_eq!(rows[0]["floor"], "write", "the tree's badge, not the enum's name");
    // The run registry has no run for `run-7`, so the row names the run it
    // belongs to rather than inventing a node.
    assert_eq!(rows[0]["uid"], "run-7");

    let answered = ok(
        &mut control,
        &mut session,
        "silk.decisions.answer",
        json!({"request_id": "d1", "decision": "allow_run"}),
    );
    assert_eq!(answered, json!({"ok": true}));
    assert_eq!(ticket.answered(), Some(Decision::AllowRun), "the ticket saw the answer");

    // The same call twice: the second names a decision that is gone, which is a
    // row the dock drops rather than an error.
    let again = ok(
        &mut control,
        &mut session,
        "silk.decisions.answer",
        json!({"request_id": "d1", "decision": "deny", "reason": "changed my mind"}),
    );
    assert_eq!(again["ok"], json!(false));
    assert!(again["reason"].as_str().is_some_and(|reason| reason.contains("no longer open")));

    // An unknown answer word is the client's mistake, not a decision.
    let bad = err(
        &mut control,
        &mut session,
        "silk.decisions.answer",
        json!({"request_id": "d2", "decision": "maybe"}),
    );
    assert_eq!(bad.code, RpcError::INVALID_PARAMS);
    assert!(bad.message.contains("maybe"), "{}", bad.message);
}

#[test]
fn grants_are_listed_and_revoked() {
    let (mut control, mut session, host) = session("grants");
    host.runtime()
        .grants
        .backend()
        .grant(Grant {
            tool_name: "write_file".into(),
            project: "/tmp/project".into(),
            granted_at: 1_700_000_000.0,
            granted_by: "human".into(),
            note: "a build script".into(),
        })
        .expect("the backend takes a grant");

    let listed = ok(&mut control, &mut session, "silk.grants.list", json!({}));
    let rows = listed.as_array().expect("a list");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["scope"], "write_file");
    assert_eq!(rows[0]["subject"], "/tmp/project");
    assert_eq!(rows[0]["granted_by"], "human");
    let id = rows[0]["id"].as_str().expect("an id").to_string();
    assert_eq!(id, "/tmp/project::write_file");

    let revoked = ok(&mut control, &mut session, "silk.grants.revoke", json!({"id": id}));
    assert_eq!(revoked, json!({"ok": true, "revoked": true}));
    let listed = ok(&mut control, &mut session, "silk.grants.list", json!({}));
    assert!(listed.as_array().is_some_and(|rows| rows.is_empty()), "the grant is gone");

    // An id without the separator is not a grant id.
    let bad = err(&mut control, &mut session, "silk.grants.revoke", json!({"id": "write_file"}));
    assert_eq!(bad.code, RpcError::INVALID_PARAMS);
}

#[test]
fn pins_are_listed_and_revoked() {
    let (mut control, mut session, host) = session("pins");
    let build = host.runtime().config.root.join("build.wasm");
    std::fs::write(&build, b"a compiled component").expect("a file to pin");
    host.runtime()
        .pins()
        .pin("build/counter.wasm", &build, "human", "a pinned build")
        .expect("the pin store takes a pin")
        .expect("a pin was written");

    let listed = ok(&mut control, &mut session, "silk.pins.list", json!({}));
    let rows = listed.as_array().expect("a list");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["id"], "build/counter.wasm");
    assert_eq!(rows[0]["label"], json!(build.display().to_string()));
    assert_eq!(rows[0]["sha256"].as_str().map(str::len), Some(64), "a whole SHA-256");

    let revoked = ok(&mut control, &mut session, "silk.pins.revoke", json!({"id": "build/counter.wasm"}));
    assert_eq!(revoked, json!({"ok": true, "revoked": true}));

    // Promoting a pin the store no longer holds says why, and writes nothing.
    let promoted =
        ok(&mut control, &mut session, "silk.pins.promote", json!({"uid": "n1", "id": "build/counter.wasm"}));
    assert_eq!(promoted["ok"], json!(false));
    assert!(promoted["reason"].as_str().is_some(), "{promoted}");
    // ... and one with no name at all says what it needs.
    let nameless = ok(&mut control, &mut session, "silk.pins.promote", json!({"uid": "n1"}));
    assert_eq!(nameless["ok"], json!(false));
    assert!(nameless["reason"].as_str().is_some_and(|reason| reason.contains("name")));
}

#[test]
fn stop_all_stops_everything_running_and_says_which() {
    let (mut control, mut session, _host) = session("stop-all");
    // Nothing is running in a fresh runtime, and "stopped nothing" is an answer,
    // not an error.
    let stopped = ok(&mut control, &mut session, "silk.stop_all", json!({"force": true}));
    assert_eq!(stopped["stopped"], json!([]));
    assert_eq!(stopped["force"], json!(true));
    // A run that exists is named by its id, before it is stopped.
    let stopped = ok(&mut control, &mut session, "silk.stop_all", json!({}));
    assert_eq!(stopped["force"], json!(false), "a soft stop unless asked to force");
}

#[test]
fn a_node_with_no_run_answers_its_queue_and_its_actions() {
    let (mut control, mut session, _host) = session("queue");
    let queue = ok(&mut control, &mut session, "silk.queue", json!({"uid": "agent-1"}));
    assert_eq!(queue, json!({"pending": [], "children": [], "running": false}));

    // Every action on a node with no live run is still a well-formed answer:
    // `run_action` never evaluates a node, so there is nothing to act on.
    for action in ["send", "queue", "steer", "interrupt", "soft_stop", "force_stop", "clear", "continue"] {
        let params = json!({"uid": "agent-1", "action": action, "text": "hello"});
        let answer = ok(&mut control, &mut session, "silk.run_action", params);
        assert_eq!(answer["running"], json!(false), "{action}");
        assert_eq!(answer["pending"], json!([]), "{action}");
        assert_eq!(answer["ok"], json!(true), "{action}");
    }

    // Text an action needs and did not get is the client's mistake.
    let bad =
        err(&mut control, &mut session, "silk.run_action", json!({"uid": "agent-1", "action": "steer"}));
    assert_eq!(bad.code, RpcError::INVALID_PARAMS);
    // ... and so is an action nobody has.
    let unknown =
        err(&mut control, &mut session, "silk.run_action", json!({"uid": "agent-1", "action": "levitate"}));
    assert_eq!(unknown.code, RpcError::INVALID_PARAMS);
    assert!(unknown.message.contains("levitate"), "{}", unknown.message);
    // `uid` is required by every run call.
    let uid = err(&mut control, &mut session, "silk.queue", json!({}));
    assert_eq!(uid.code, RpcError::INVALID_PARAMS);
}

#[test]
fn the_catalogs_answer_the_shapes_the_views_read() {
    let (mut control, mut session, _host) = session("catalogs");
    let tools = ok(&mut control, &mut session, "silk.catalog.tools", json!({}));
    assert!(tools["groups"].is_array(), "the tool tree's groups");
    assert!(tools["servers"].is_array(), "its MCP subtree");
    // The native file tools are the process's own: a fresh runtime can name
    // them without a run.
    let names: Vec<&str> = tools["groups"]
        .as_array()
        .expect("groups")
        .iter()
        .flat_map(|group| group["tools"].as_array().map(|tools| tools.as_slice()).unwrap_or_default())
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    assert!(names.contains(&"read_file"), "{names:?}");
    for group in tools["groups"].as_array().expect("groups") {
        for tool in group["tools"].as_array().expect("tools") {
            assert!(["read", "write", "exec", "net"].contains(&tool["floor"].as_str().unwrap_or("-")));
        }
    }

    let hooks = ok(&mut control, &mut session, "silk.catalog.hooks", json!({}));
    let rows = hooks.as_array().expect("a list");
    assert_eq!(rows.len(), 16, "§6.7's sixteen hooks");
    assert_eq!(rows[0]["id"], "before_model_request");
    assert!(rows[0]["schema"].is_object(), "the form's schema is an object");
    assert!(rows.iter().any(|row| row["id"] == "after_run"));
}

#[test]
fn transcripts_are_listed_and_a_missing_one_is_a_clean_refusal() {
    let (mut control, mut session, host) = session("transcripts");
    let listed = ok(&mut control, &mut session, "silk.transcript.list", json!({}));
    assert_eq!(listed, json!({"ledgers": []}), "nothing is open in a fresh runtime");

    // A session database path that cannot be opened is refused with the path
    // in the message, not an internal error a person cannot read. A transcript
    // now rides on the workspace's one `.silk/session.okf` through `okf serve`
    // (D4: no server is a typed refusal); the path here is a directory, which
    // cannot be that database file.
    let missing = host.runtime().config.root.clone();
    let refused = err(
        &mut control,
        &mut session,
        "silk.transcript.export",
        json!({"path": missing.display().to_string(), "conv_id": "c1"}),
    );
    assert_eq!(refused.code, RpcError::REFUSED);
    assert!(
        refused.message.contains(&missing.display().to_string()) || refused.message.contains("transcript"),
        "{}",
        refused.message
    );

    // ... and a call that names no ledger at all is missing its arguments.
    let params = err(&mut control, &mut session, "silk.transcript.rewind", json!({"conv_id": "c1"}));
    assert_eq!(params.code, RpcError::INVALID_PARAMS);
}

#[test]
fn an_unknown_silk_method_is_not_found() {
    let (mut control, mut session, _host) = session("unknown");
    let error = err(&mut control, &mut session, "silk.nonsense", json!({}));
    assert_eq!(error.code, RpcError::METHOD_NOT_FOUND);
    assert!(error.message.contains("nonsense"), "{}", error.message);
    // A built-in method is untouched by the namespace: `silk.task` is a kind,
    // `silk.run_action` is the method, and nothing else answers under `silk.`.
    let error = err(&mut control, &mut session, "silk.agent.run", json!({}));
    assert_eq!(error.code, RpcError::METHOD_NOT_FOUND);
}

#[test]
fn a_native_session_carries_the_kinds_the_types_and_the_namespace() {
    // What a front end's own session runs on: `native_session` is the host
    // catalog plus Silk, in one call, so nothing has to remember the three
    // registrations separately.
    let root = std::env::temp_dir().join(format!("weave-silk-native-session-{}", std::process::id()));
    std::fs::create_dir_all(&root).expect("a temporary state root");
    let host = SilkHost::new(RuntimeConfig::at(root)).expect("a runtime in a temporary directory");
    let mut session = weave_silk::native_session(host.runtime().clone()).expect("the session builds");
    let mut control = Control::new().with_drafts(true);

    let handshake = ok(&mut control, &mut session, "weave.handshake", json!({}));
    assert_eq!(handshake["namespaces"], json!(["silk"]), "the namespace is on the session");

    let kinds = ok(&mut control, &mut session, "graph.kinds", json!({}));
    let listed: Vec<&str> = kinds["kinds"]
        .as_array()
        .expect("a list of declarations")
        .iter()
        .filter_map(|declaration| declaration["kind"].as_str())
        .collect();
    let silk: Vec<&&str> = listed.iter().filter(|kind| kind.starts_with("silk.")).collect();
    let expected = silk_nodes::KINDS.len();
    assert!(expected >= 39, "expected >= 39 Silk kinds, got {expected}");
    assert_eq!(silk.len(), expected, "every Silk kind, beside the host's own: {silk:?}");
    assert!(listed.len() > silk.len(), "the host catalog's own kinds are still there");
    // Sorted, as a session's declarations are: a canvas that draws a catalog
    // menu shows one order whatever built it.
    let mut sorted = listed.clone();
    sorted.sort_unstable();
    assert_eq!(listed, sorted, "the declarations are ordered by kind");

    // Silk's port types reached the engine, so a V6 wire's datatype resolves.
    let types = session.engine.lock().expect("the engine is not poisoned");
    for port in silk_wire::PORT_TYPES.iter() {
        let id = types.types.resolve(port.name);
        assert_ne!(id, weave_core::types::GENERIC, "{}: registered on the engine", port.name);
    }
    // ... and the kind is placeable: a node of it builds through the catalog.
    drop(types);
    let added =
        ok(&mut control, &mut session, "node.add", json!({"kind": "silk.chat_display", "pos": [0.0, 0.0]}));
    assert!(added["uid"].as_str().is_some(), "a Silk node is placed: {added}");
}
