// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The control API over a native session: methods, the op schema, undo,
//! sessions, events, errors, MCP and the transports.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::process::{Command, Stdio};
use std::sync::Arc;

use serde_json::{json, Value as J};
use weave_control::native::NativeSession;
use weave_control::server::{Protocol, Server};
use weave_control::{mcp, method_specs, Control, RpcError};

fn call(c: &mut Control, s: &mut NativeSession, method: &str, params: J) -> Result<J, RpcError> {
    c.call(s, method, &params)
}

fn ok(c: &mut Control, s: &mut NativeSession, method: &str, params: J) -> J {
    call(c, s, method, params).unwrap_or_else(|e| panic!("{method}: {e}"))
}

/// constant(21) -> arithmetic(* 2).
fn build(c: &mut Control, s: &mut NativeSession) -> (String, String) {
    let a = ok(c, s, "node.add", json!({"kind": "weave.core.constant", "params": {"value": 21.0}}))["uid"]
        .as_str()
        .unwrap()
        .to_string();
    let m = ok(
        c,
        s,
        "node.add",
        json!({"kind": "weave.math.arithmetic", "pos": [200, 0], "title": "Times two",
                                         "params": {"op": "Multiply (A * B)", "B": 2.0}}),
    )["uid"]
        .as_str()
        .unwrap()
        .to_string();
    ok(
        c,
        s,
        "wire.connect",
        json!({"src": a, "output": "out", "dst": m, "input": "A", "check_types": false}),
    );
    (a, m)
}

#[test]
fn a_client_builds_evaluates_and_reads_a_graph() {
    let (mut c, mut s) = (Control::new(), NativeSession::with_catalog());
    let hello = ok(&mut c, &mut s, "weave.handshake", json!({"revision": "1.0", "client": "test"}));
    assert_eq!(
        (hello["contract"].as_str(), hello["revision"].as_str()),
        (Some("weave-control"), Some("1.0"))
    );
    assert!(call(&mut c, &mut s, "weave.handshake", json!({"revision": "2.0"}))
        .is_err_and(|e| e.code == RpcError::REVISION));

    let kinds = ok(&mut c, &mut s, "graph.kinds", json!({}));
    assert!(kinds["kinds"].as_array().unwrap().iter().any(|d| d["kind"] == "PythonArithmeticNode"));

    let (a, m) = build(&mut c, &mut s);
    let graph = ok(&mut c, &mut s, "graph.describe", json!({}));
    assert_eq!(graph["nodes"].as_array().unwrap().len(), 2);
    assert_eq!(graph["wires"], json!([[a, "out", m, "A"]]));
    assert_eq!(graph["nodes"][1]["title"], "Times two");
    assert_eq!(graph["nodes"][1]["pos"], json!([200.0, 0.0]));

    let evaluated = ok(&mut c, &mut s, "graph.evaluate", json!({}));
    assert_eq!(evaluated["errors"], json!([]));
    let out = ok(&mut c, &mut s, "node.request", json!({"uid": m, "port": "result"}));
    assert_eq!(out["value"], json!(42.0));
    assert_eq!(out["state"], "NORMAL");

    let node = ok(&mut c, &mut s, "node.describe", json!({"uid": m}));
    let b = node["params"].as_array().unwrap().iter().find(|p| p["name"] == "B").unwrap().clone();
    assert_eq!((b["value"].clone(), b["role"].clone()), (json!(2.0), json!("BIDIRECTIONAL")));
    assert_eq!(node["inputs"][0]["source"], json!([a, "out"]));

    let set = ok(&mut c, &mut s, "param.set", json!({"uid": m, "name": "B", "value": 3.0}));
    assert_eq!(set["value"], json!(3.0));
    assert_eq!(ok(&mut c, &mut s, "node.request", json!({"uid": m, "port": "result"}))["value"], json!(63.0));
}

#[test]
fn every_call_is_one_undo_step_and_a_macro_groups_them() {
    let (mut c, mut s) = (Control::new(), NativeSession::with_catalog());
    let (_a, m) = build(&mut c, &mut s);
    let state = ok(&mut c, &mut s, "history.state", json!({}));
    assert_eq!(state["undo_depth"], 3, "two adds and a wire");
    assert_eq!(state["undo_label"], "Connect");
    ok(&mut c, &mut s, "history.undo", json!({}));
    assert_eq!(ok(&mut c, &mut s, "graph.describe", json!({}))["wires"], json!([]));
    ok(&mut c, &mut s, "history.redo", json!({}));
    assert_eq!(ok(&mut c, &mut s, "graph.describe", json!({}))["wires"].as_array().unwrap().len(), 1);

    ok(&mut c, &mut s, "history.begin", json!({"label": "Tidy up"}));
    ok(&mut c, &mut s, "node.rename", json!({"uid": m, "title": "Doubler"}));
    ok(&mut c, &mut s, "node.move", json!({"moves": {m.clone(): [10, 20]}}));
    ok(&mut c, &mut s, "history.end", json!({}));
    let state = ok(&mut c, &mut s, "history.state", json!({}));
    assert_eq!((state["undo_depth"].clone(), state["undo_label"].clone()), (json!(4), json!("Tidy up")));
    ok(&mut c, &mut s, "history.undo", json!({}));
    let node = ok(&mut c, &mut s, "node.describe", json!({"uid": m}));
    assert_eq!((node["title"].clone(), node["pos"].clone()), (json!("Times two"), json!([200.0, 0.0])));
}

#[test]
fn the_op_schema_round_trips_and_applies_as_one_step() {
    let (mut c, mut s) = (Control::new(), NativeSession::with_catalog());
    let ops = json!([
        {"op": "add_node", "uid": "n1", "kind": "weave.core.constant", "params": {"value": 1.5}},
        {"op": "add_node", "uid": "n2", "kind": "weave.math.unary", "pos": [100, 0]},
        {"op": "connect", "src": "n1", "output": "out", "dst": "n2", "input": "val"},
        {"op": "set_title", "uid": "n2", "title": "Root"},
        {"op": "set_meta", "uid": "n2", "pos": [120, 10], "size": [180, 90]},
        {"op": "set_color", "uid": "n2", "color": 2},
        {"op": "add_port", "uid": "n2", "name": "extra", "datatype": "float"},
        {"op": "set_state", "uid": "n2", "state": "PASSTHROUGH"}
    ]);
    let normal = ok(&mut c, &mut s, "ops.normalize", json!({"ops": ops}));
    assert_eq!(normal["ops"].as_array().unwrap().len(), 8);
    assert_eq!(normal["ops"][0]["state"], "NORMAL", "defaults filled in");
    let done = ok(&mut c, &mut s, "graph.apply", json!({"ops": ops, "label": "Build"}));
    assert_eq!(done["created"], json!(["n1", "n2"]));
    let node = ok(&mut c, &mut s, "node.describe", json!({"uid": "n2"}));
    assert_eq!(
        (node["title"].clone(), node["color"].clone(), node["state"].clone()),
        (json!("Root"), json!(2), json!("PASSTHROUGH"))
    );
    assert!(node["inputs"].as_array().unwrap().iter().any(|p| p["name"] == "extra"));
    ok(&mut c, &mut s, "history.undo", json!({}));
    assert_eq!(ok(&mut c, &mut s, "graph.describe", json!({}))["nodes"], json!([]), "one step");

    assert!(call(&mut c, &mut s, "graph.apply", json!({"ops": [{"op": "bogus"}]}))
        .is_err_and(|e| e.code == RpcError::INVALID_PARAMS));
    assert!(call(&mut c, &mut s, "graph.apply", json!({"ops": [{"op": "remove_node", "uid": "nope"}]}))
        .is_err_and(|e| e.code == RpcError::DOCUMENT));
}

#[test]
fn refusals_say_why() {
    let (mut c, mut s) = (Control::new(), NativeSession::with_catalog());
    let (a, m) = build(&mut c, &mut s);
    let err =
        call(&mut c, &mut s, "wire.connect", json!({"src": a, "output": "out", "dst": m, "input": "B"}))
            .unwrap_err();
    assert_eq!(err.code, RpcError::REFUSED, "any -> float is not the canvas rule: {err}");
    let err = call(
        &mut c,
        &mut s,
        "wire.connect",
        json!({"src": a, "output": "out", "dst": m, "input": "A", "replace": false, "check_types": false}),
    )
    .unwrap_err();
    assert!(err.message.contains("already connected"), "{err}");
    assert_eq!(
        call(&mut c, &mut s, "node.request", json!({"uid": m, "port": "nope"})).unwrap_err().code,
        RpcError::REFUSED
    );
    assert_eq!(
        call(&mut c, &mut s, "node.describe", json!({"uid": "nope"})).unwrap_err().code,
        RpcError::DOCUMENT
    );
    assert_eq!(call(&mut c, &mut s, "node.add", json!({})).unwrap_err().code, RpcError::INVALID_PARAMS);
    assert_eq!(call(&mut c, &mut s, "no.such", json!({})).unwrap_err().code, RpcError::METHOD_NOT_FOUND);
}

#[test]
fn sessions_and_events() {
    let (mut c, mut s) = (Control::new(), NativeSession::with_catalog());
    let (_a, m) = build(&mut c, &mut s);
    let events = ok(&mut c, &mut s, "events.take", json!({"since": 0}));
    let kinds: Vec<&str> =
        events["events"].as_array().unwrap().iter().filter_map(|e| e["kind"].as_str()).collect();
    assert!(
        kinds.contains(&"node_added") && kinds.contains(&"wire") && kinds.contains(&"param"),
        "{kinds:?}"
    );
    let last = events["last"].as_u64().unwrap();
    ok(&mut c, &mut s, "node.rename", json!({"uid": m, "title": "x"}));
    let newer = ok(&mut c, &mut s, "events.take", json!({"since": last}));
    assert!(newer["events"].as_array().unwrap().iter().all(|e| e["seq"].as_u64().unwrap() > last));
    assert!(newer["events"].as_array().unwrap().iter().any(|e| e["kind"] == "title"));

    let text = ok(&mut c, &mut s, "session.save", json!({}))["text"].as_str().unwrap().to_string();
    let (mut c2, mut s2) = (Control::new(), NativeSession::with_catalog());
    let loaded = ok(&mut c2, &mut s2, "session.load", json!({"text": text}));
    assert_eq!(loaded["dropped_wires"], json!([]));
    assert_eq!(
        ok(&mut c2, &mut s2, "session.save", json!({}))["text"].as_str().unwrap(),
        text,
        "byte-stable"
    );
    assert_eq!(
        ok(&mut c2, &mut s2, "node.request", json!({"uid": m, "port": "result"}))["value"],
        json!(42.0)
    );
}

#[test]
fn json_rpc_framing_batches_notifications_and_errors() {
    let (mut c, mut s) = (Control::new(), NativeSession::with_catalog());
    let reply: J = serde_json::from_str(&c.handle_text(&mut s, "{not json").unwrap()).unwrap();
    assert_eq!(reply["error"]["code"], RpcError::PARSE);
    let reply: J =
        serde_json::from_str(&c.handle_text(&mut s, r#"{"id": 1, "method": "history.state"}"#).unwrap())
            .unwrap();
    assert_eq!(reply["error"]["code"], RpcError::INVALID_REQUEST, "jsonrpc 2.0 required");
    assert!(
        c.handle_text(&mut s, r#"{"jsonrpc": "2.0", "method": "history.state"}"#).is_none(),
        "a notification"
    );
    let batch = c
        .handle_text(
            &mut s,
            r#"[{"jsonrpc":"2.0","id":1,"method":"history.state"},
                                  {"jsonrpc":"2.0","method":"history.state"},
                                  {"jsonrpc":"2.0","id":2,"method":"nope"}]"#,
        )
        .unwrap();
    let batch: J = serde_json::from_str(&batch).unwrap();
    assert_eq!(batch.as_array().unwrap().len(), 2);
    assert_eq!(batch[1]["error"]["code"], RpcError::METHOD_NOT_FOUND);
}

#[test]
fn mcp_lists_every_method_as_a_tool() {
    let (mut c, mut s) = (Control::new(), NativeSession::with_catalog());
    let init = mcp::handle(
        &mut c,
        &mut s,
        &json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
                                                    "params": {"protocolVersion": "2025-06-18"}}),
    )
    .unwrap();
    assert_eq!(init["result"]["serverInfo"]["name"], "weave");
    assert!(mcp::handle(&mut c, &mut s, &json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
        .is_none());
    let tools =
        mcp::handle(&mut c, &mut s, &json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"})).unwrap();
    let tools = tools["result"]["tools"].as_array().unwrap().clone();
    assert_eq!(tools.len(), method_specs().len());
    assert!(tools.iter().any(|t| t["name"] == "node_add" && t["inputSchema"]["required"] == json!(["kind"])));
    let added = mcp::handle(
        &mut c,
        &mut s,
        &json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call",
        "params": {"name": "node_add", "arguments": {"kind": "weave.core.constant"}}}),
    )
    .unwrap();
    assert_eq!(added["result"]["isError"], false);
    assert!(added["result"]["structuredContent"]["uid"].is_string());
    let refused = mcp::handle(
        &mut c,
        &mut s,
        &json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call",
        "params": {"name": "node_describe", "arguments": {"uid": "nope"}}}),
    )
    .unwrap();
    assert_eq!(refused["result"]["isError"], true, "a refusal is a tool result the model reads");
}

fn line(reader: &mut impl BufRead) -> J {
    let mut text = String::new();
    reader.read_line(&mut text).unwrap();
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{e}: {text:?}"))
}

#[test]
fn tcp_clients_are_served_from_the_queue_and_subscribers_get_events() {
    let mut server = Server::new();
    let addr = server.listen_tcp("127.0.0.1:0", Protocol::Control).unwrap();
    let handle = std::thread::spawn(move || {
        let (mut c, mut s) = (Control::new(), NativeSession::with_catalog());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut seen = false;
        while std::time::Instant::now() < deadline {
            server.poll(&mut c, &mut s);
            seen |= server.connections() > 0;
            if seen && server.connections() == 0 {
                break; // the client hung up
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    });
    let stream = TcpStream::connect(addr).unwrap();
    let mut writer = stream.try_clone().unwrap();
    let mut reader = BufReader::new(stream);
    writeln!(writer, r#"{{"jsonrpc":"2.0","id":1,"method":"events.subscribe","params":{{"since":0}}}}"#)
        .unwrap();
    assert_eq!(line(&mut reader)["id"], 1);
    writeln!(
        writer,
        r#"{{"jsonrpc":"2.0","id":2,"method":"node.add","params":{{"kind":"weave.core.constant"}}}}"#
    )
    .unwrap();
    let reply = line(&mut reader);
    assert!(reply["result"]["uid"].is_string(), "{reply}");
    let note = line(&mut reader);
    assert_eq!(note["method"], "weave.events");
    assert!(note["params"]["events"].as_array().unwrap().iter().any(|e| e["kind"] == "node_added"));
    drop((writer, reader));
    handle.join().unwrap();
}

#[test]
fn the_binary_serves_stdio_and_mcp() {
    for (args, request, check) in [
        (vec![], r#"{"jsonrpc":"2.0","id":7,"method":"weave.handshake"}"#, "contract"),
        (vec!["--mcp"], r#"{"jsonrpc":"2.0","id":7,"method":"tools/list"}"#, "tools"),
    ] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_weave-control"))
            .args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(format!("{request}\n").as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        let reply: J = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(reply["id"], 7);
        assert!(reply["result"].get(check).is_some(), "{reply}");
    }
}

#[test]
fn the_draft_methods_are_served_only_with_drafts_on() {
    let (mut c, mut s) = (Control::new().with_drafts(false), NativeSession::with_catalog());
    let refused = call(&mut c, &mut s, "node.form", json!({"kind": "weave.core.constant"})).unwrap_err();
    assert_eq!(refused.code, RpcError::METHOD_NOT_FOUND);
    assert!(refused.message.contains("1.1-draft"), "{}", refused.message);
    assert!(call(&mut c, &mut s, "weave.handshake", json!({"revision": "1.1-draft"}))
        .is_err_and(|e| e.code == RpcError::REVISION));
    let hello = ok(&mut c, &mut s, "weave.handshake", json!({"revision": "1.0"}));
    assert_eq!(hello["drafts"], json!([]));
    assert!(!hello["methods"].as_array().unwrap().contains(&json!("plugins.load")));

    let mut c = Control::new().with_drafts(true);
    let hello = ok(&mut c, &mut s, "weave.handshake", json!({"revision": "1.1-draft"}));
    assert_eq!((hello["revision"].clone(), hello["drafts"].clone()), (json!("1.0"), json!(["1.1-draft"])));
    assert!(call(&mut c, &mut s, "weave.handshake", json!({"revision": "1.2-draft"})).is_err());
    let methods = ok(&mut c, &mut s, "weave.methods", json!({}));
    let form = methods.as_array().unwrap().iter().find(|m| m["name"] == "node.form").unwrap();
    assert_eq!(form["revision"], "1.1-draft");
    let tools = mcp::handle(&mut c, &mut s, &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"})).unwrap();
    let tools = tools["result"]["tools"].as_array().unwrap();
    // Every method but `plugins.pin`: a pin records a person's answer, and
    // an MCP client is a model (D3).
    assert_eq!(tools.len(), c.specs().len() - 1);
    assert!(!tools.iter().any(|t| t["name"] == "plugins_pin") && tools.iter().any(|t| t["name"] == "plugins_pins"));
    let called = mcp::handle(&mut c, &mut s, &json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
        "params": {"name": "plugins_pin", "arguments": {"set": "scratch_wasm", "component": "c", "sha256": "0"}}}))
        .unwrap();
    assert!(called["error"]["message"].as_str().is_some_and(|m| m.contains("no tool")), "{called}");
}

#[test]
fn a_form_is_the_kinds_control_rows_with_the_nodes_values() {
    let (mut c, mut s) = (Control::new().with_drafts(true), NativeSession::with_catalog());
    let (_a, m) = build(&mut c, &mut s);
    let form = ok(&mut c, &mut s, "node.form", json!({"uid": m}));
    let rows = form["controls"].as_array().unwrap();
    assert!(rows.iter().any(|r| r["name"] == "B"), "{form}");
    assert_eq!(form["values"]["B"], json!(2.0));
    assert_eq!(form["values"]["op"], json!("Multiply (A * B)"));
    assert_eq!(form["enabled"]["B"], json!(true));
    // Its kind at defaults.
    let at_defaults = ok(&mut c, &mut s, "node.form", json!({"kind": form["kind"]}));
    assert_eq!(at_defaults["uid"], J::Null);
    assert_eq!(at_defaults["controls"], form["controls"]);
    assert_ne!(at_defaults["values"]["B"], json!(2.0));
    assert!(call(&mut c, &mut s, "node.form", json!({})).is_err_and(|e| e.code == RpcError::INVALID_PARAMS));
    assert!(call(&mut c, &mut s, "node.form", json!({"kind": "NoSuchKind"})).is_err_and(|e| e.code == RpcError::DOCUMENT));
}

#[test]
fn reconcile_binds_what_it_can_and_a_host_without_plugins_says_so() {
    let (mut c, mut s) = (Control::new().with_drafts(true), NativeSession::with_catalog());
    let (a, _m) = build(&mut c, &mut s);
    let text = ok(&mut c, &mut s, "session.save", json!({}))["text"].as_str().unwrap().to_string();
    let kind = ok(&mut c, &mut s, "node.describe", json!({"uid": a}))["kind"].as_str().unwrap().to_string();
    let ghostly = text.replace(&format!("\"{kind}\""), "\"weave.test.missing\"");
    assert_ne!(ghostly, text);
    let (mut c, mut s) = (Control::new().with_drafts(true), NativeSession::with_catalog());
    let loaded = ok(&mut c, &mut s, "session.load", json!({"text": ghostly}));
    assert!(loaded["nodes"].as_array().unwrap().iter().any(|n| n["placeholder"] == true));
    let r = ok(&mut c, &mut s, "document.reconcile", json!({}));
    assert_eq!((r["bound"].clone(), r["missing"].clone()), (json!([]), json!([a])));
    let depth = ok(&mut c, &mut s, "history.state", json!({}))["undo_depth"].clone();
    assert_eq!(depth, 0, "not an undo step");

    for (method, params) in [("plugins.list", json!({})), ("plugins.load", json!({"roots": ["/nowhere"]})),
                             ("plugins.reload", json!({}))] {
        let e = call(&mut c, &mut s, method, params).unwrap_err();
        assert_eq!(e.code, RpcError::UNSUPPORTED, "{method}");
    }
    assert!(call(&mut c, &mut s, "plugins.reload", json!({"set": "x"})).is_err_and(|e| e.code == RpcError::INVALID_PARAMS));
}

#[test]
fn group_update_renames_and_drops_members_as_one_undo_step() {
    let (mut c, mut s) = (Control::new().with_drafts(true), NativeSession::with_catalog());
    let (a, m) = build(&mut c, &mut s);
    let b = ok(&mut c, &mut s, "node.add", json!({"kind": "weave.core.constant", "pos": [0, 200]}))["uid"]
        .as_str()
        .unwrap()
        .to_string();
    let g = ok(&mut c, &mut s, "group.create", json!({"uids": [a, m, b], "title": "Three"}))["uid"]
        .as_str()
        .unwrap()
        .to_string();
    let group = |c: &mut Control, s: &mut NativeSession| {
        ok(c, s, "graph.describe", json!({}))["groups"].as_array().unwrap().iter().find(|x| x["uuid"] == g).cloned()
    };

    let r = ok(&mut c, &mut s, "group.update", json!({"uid": g, "title": "Two", "members": [m, a]}));
    assert_eq!(r["changed"], true);
    let now = group(&mut c, &mut s).expect("still a group");
    assert_eq!(now["title"], "Two");
    assert_eq!(now["members"], json!([a, m]), "the kept members, in the group's order");
    assert_eq!(ok(&mut c, &mut s, "history.state", json!({}))["undo_label"], "Edit group");
    assert_eq!(ok(&mut c, &mut s, "group.update", json!({"uid": g, "title": "Two"}))["changed"], false);

    ok(&mut c, &mut s, "history.undo", json!({}));
    let back = group(&mut c, &mut s).unwrap();
    assert_eq!((back["title"].clone(), back["members"].clone()), (json!("Three"), json!([a, m, b])));

    for (params, why) in [
        (json!({"uid": g, "members": [a]}), "one member left"),
        (json!({"uid": g, "members": [a, "nobody"]}), "not a member"),
        (json!({"uid": "nothing", "title": "x"}), "no group"),
    ] {
        assert!(call(&mut c, &mut s, "group.update", params).is_err_and(|e| e.code == RpcError::INVALID_PARAMS), "{why}");
    }
}

#[test]
fn node_timing_counts_the_kernels_computes_and_starts_over_on_reset() {
    let (mut c, mut s) = (Control::new().with_drafts(true), NativeSession::with_catalog());
    let (_a, m) = build(&mut c, &mut s);
    let before = ok(&mut c, &mut s, "node.timing", json!({"uid": m}));
    assert_eq!(before["runs"], json!(0), "{before}");
    assert_eq!(ok(&mut c, &mut s, "node.request", json!({"uid": m, "port": "result"}))["value"], json!(42.0));
    ok(&mut c, &mut s, "node.describe", json!({"uid": m}));
    for b in [3.0, 4.0] {
        ok(&mut c, &mut s, "param.set", json!({"uid": m, "name": "B", "value": b}));
        ok(&mut c, &mut s, "node.request", json!({"uid": m, "port": "result"}));
    }
    let t = ok(&mut c, &mut s, "node.timing", json!({"uid": m, "reset": true}));
    assert_eq!(t["runs"], json!(3), "{t}");
    let (last, mean, min, total) =
        (t["last_ms"].as_f64().unwrap(), t["mean_ms"].as_f64().unwrap(), t["min_ms"].as_f64().unwrap(), t["total_ms"].as_f64().unwrap());
    assert!(min <= mean && min <= last && total >= last && (total / 3.0 - mean).abs() < 1e-6, "{t}");
    assert_eq!(ok(&mut c, &mut s, "node.timing", json!({"uid": m}))["runs"], json!(0), "reset after the answer");
    let refused = call(&mut Control::new().with_drafts(false), &mut s, "node.timing", json!({"uid": m})).unwrap_err();
    assert_eq!(refused.code, RpcError::METHOD_NOT_FOUND, "a draft method");
}

/// A kernel that shows a 1000 × 2 × 3 array on a table display, the same
/// array on a plain one, and hand-built rows on another table.
mod tables {
    use std::sync::Arc;

    use weave_core::array::Array;
    use weave_core::declaration::Declaration;
    use weave_core::document::NodeFactory;
    use weave_core::node::{Context, Kernel, KernelError, KernelOutput, NodeSpec, Role};
    use weave_core::value::{Value, ValueMap};

    pub const KIND: &str = "TableShow";

    struct Show;

    impl Kernel for Show {
        fn compute(&mut self, _inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
            let a = Value::Array(Arc::new(Array::from_vec((0..6000).map(|i| i as f64 / 4.0).collect(), vec![1000, 2, 3]).unwrap()));
            ctx.display("grid", a.clone());
            ctx.display("raw", a);
            ctx.display("rows", Value::from_json(&serde_json::json!({"columns": ["k"], "rows": [[1, true], ["x"]]})));
            Ok(KernelOutput::Scalar(Value::Int(1)))
        }
    }

    pub fn spec() -> NodeSpec {
        NodeSpec::new(KIND)
            .output("out", "int")
            .param("grid", Role::Display, Value::list(Vec::new()))
            .param("raw", Role::Display, Value::None)
            .param("rows", Role::Display, Value::list(Vec::new()))
    }

    pub struct Factory;

    impl NodeFactory for Factory {
        fn make(&self, class_name: &str) -> Option<(NodeSpec, Box<dyn Kernel>)> {
            (class_name == KIND).then(|| (spec(), Box::new(Show) as Box<dyn Kernel>))
        }
    }

    pub fn declaration() -> Declaration {
        let mut d = Declaration::from_spec(KIND, &spec());
        for c in &mut d.controls {
            match c.name.as_deref() {
                Some("grid") => {
                    c.format = Some("table".into());
                    c.columns = Some(vec!["first".into()]);
                }
                Some("rows") => c.format = Some("table".into()),
                _ => {}
            }
        }
        d
    }
}

#[test]
fn an_array_table_display_is_described_by_its_size_and_read_by_window() {
    let mut s = NativeSession::new(Arc::new(tables::Factory), vec![tables::declaration()]);
    let mut c = Control::new().with_drafts(true);
    let uid = ok(&mut c, &mut s, "node.add", json!({"kind": tables::KIND}))["uid"].as_str().unwrap().to_string();
    ok(&mut c, &mut s, "graph.evaluate", json!({}));
    ok(&mut c, &mut s, "node.request", json!({"uid": uid, "port": "out"}));

    let node = ok(&mut c, &mut s, "node.describe", json!({"uid": uid}));
    let displays = &node["displays"];
    assert_eq!(
        displays["grid"],
        json!({"$table": {"rows": 1000, "cols": 6, "shape": [1000, 2, 3], "dtype": "float64", "columns": []}}),
        "an array on a table display is never sent whole"
    );
    assert_eq!(displays["raw"].as_array().map(Vec::len), Some(1000), "another display gets its value");
    assert_eq!(displays["rows"]["rows"], json!([[1, true], ["x"]]), "hand-built rows stay inline");

    let w = ok(&mut c, &mut s, "node.table",
               json!({"uid": uid, "name": "grid", "row": 998, "rows": 50, "column": 0, "columns": 2}));
    assert_eq!((w["rows"].clone(), w["cols"].clone(), w["row"].clone()), (json!(1000), json!(6), json!(998)));
    assert_eq!(w["columns"], json!(["first", "1"]), "declared names, then indices");
    assert_eq!(w["cells"], json!([["1497", "1497.25"], ["1498.5", "1498.75"]]));
    let all_cols = ok(&mut c, &mut s, "node.table", json!({"uid": uid, "name": "grid", "rows": 1}));
    assert_eq!(all_cols["cells"], json!([["0", "0.25", "0.5", "0.75", "1", "1.25"]]));

    let rows = ok(&mut c, &mut s, "node.table", json!({"uid": uid, "name": "rows"}));
    assert_eq!(rows["columns"], json!(["k", ""]));
    assert_eq!(rows["cells"], json!([["1", "true"], ["x", ""]]));

    assert!(call(&mut c, &mut s, "node.table", json!({"uid": uid, "name": "nope"}))
        .is_err_and(|e| e.code == RpcError::INVALID_PARAMS));
    assert!(call(&mut c, &mut s, "node.table", json!({"uid": uid, "name": "grid", "row": -1}))
        .is_err_and(|e| e.code == RpcError::INVALID_PARAMS));

    // A 1.0 client reads every display whole, as before the draft.
    let whole = ok(&mut Control::new().with_drafts(false), &mut s, "node.describe", json!({"uid": uid}));
    assert_eq!(whole["displays"]["grid"].as_array().map(Vec::len), Some(1000));
}

/// A kernel with a file path that keeps two recent paths, and a plain text.
mod picker {
    use weave_core::declaration::Declaration;
    use weave_core::document::NodeFactory;
    use weave_core::node::{Context, FnKernel, Kernel, KernelOutput, NodeSpec, ParamSpec, Role};
    use weave_core::value::{Value, ValueMap};

    pub const KIND: &str = "Picker";

    pub fn spec() -> NodeSpec {
        let mut spec = NodeSpec::new(KIND).output("out", "string");
        spec.params.push(ParamSpec {
            name: "path".into(),
            role: Role::Internal,
            default: Value::str(""),
            persist: true,
            enabled: true,
            history: 2,
        });
        spec.param("plain", Role::Internal, Value::str(""))
    }

    pub struct Factory;

    impl NodeFactory for Factory {
        fn make(&self, class_name: &str) -> Option<(NodeSpec, Box<dyn Kernel>)> {
            let kernel = FnKernel(|i: &ValueMap, _: &mut Context| Ok(KernelOutput::Scalar(i["path"].clone())));
            (class_name == KIND).then(|| (spec(), Box::new(kernel) as Box<dyn Kernel>))
        }
    }

    pub fn declaration() -> Declaration {
        Declaration::from_spec(KIND, &spec())
    }
}

#[test]
fn a_path_with_a_history_remembers_its_picks_and_describes_them() {
    let mut s = NativeSession::new(std::sync::Arc::new(picker::Factory), vec![picker::declaration()]);
    let mut c = Control::new().with_drafts(true);
    let uid = ok(&mut c, &mut s, "node.add", json!({"kind": picker::KIND}))["uid"].as_str().unwrap().to_string();
    let recent = |c: &mut Control, s: &mut NativeSession| {
        let d = ok(c, s, "node.describe", json!({"uid": uid}));
        let rows = d["params"].as_array().unwrap().clone();
        let row = |n: &str| rows.iter().find(|p| p["name"] == n).unwrap().clone();
        (row("path").get("recent").cloned(), row("plain").get("recent").cloned())
    };
    assert_eq!(recent(&mut c, &mut s), (Some(json!([])), None), "only a history control reports recent");

    ok(&mut c, &mut s, "param.set", json!({"uid": uid, "name": "path", "value": "a.xlsx"}));
    let out = ok(&mut c, &mut s, "param.remember", json!({"uid": uid, "name": "path"}));
    assert_eq!(out["recent"], json!(["a.xlsx"]), "no path: the current value");
    ok(&mut c, &mut s, "param.remember", json!({"uid": uid, "name": "path", "path": "b.xlsx"}));
    let out = ok(&mut c, &mut s, "param.remember", json!({"uid": uid, "name": "path", "path": "c.xlsx"}));
    assert_eq!(out["recent"], json!(["c.xlsx", "b.xlsx"]), "newest first, two kept");
    assert_eq!(recent(&mut c, &mut s).0, Some(json!(["c.xlsx", "b.xlsx"])));

    assert!(call(&mut c, &mut s, "param.remember", json!({"uid": uid, "name": "plain", "path": "x"}))
        .is_err_and(|e| e.code == RpcError::REFUSED && e.message.contains("keeps no history")));
    // A 1.0 client has no such method.
    assert!(call(&mut Control::new().with_drafts(false), &mut s, "param.remember", json!({"uid": uid, "name": "path"}))
        .is_err());
}

/// A kernel that shows its `root` parameter as its permission tree's scope.
mod scoped {
    use weave_core::declaration::Declaration;
    use weave_core::document::NodeFactory;
    use weave_core::node::{Context, FnKernel, Kernel, KernelOutput, NodeSpec, Role};
    use weave_core::value::{Value, ValueMap};

    pub const KIND: &str = "Scoped";

    pub fn spec() -> NodeSpec {
        NodeSpec::new(KIND)
            .output("out", "int")
            .param("root", Role::Internal, Value::str(""))
            .param("modes", Role::Internal, Value::list(Vec::new()))
    }

    pub struct Factory;

    impl NodeFactory for Factory {
        fn make(&self, class_name: &str) -> Option<(NodeSpec, Box<dyn Kernel>)> {
            let kernel = FnKernel(|i: &ValueMap, ctx: &mut Context| {
                let root = match &i["root"] {
                    Value::Str(s) => s.to_string(),
                    _ => String::new(),
                };
                ctx.display("modes", Value::from_json(&serde_json::json!({"roots": [root], "ceiling": null})));
                Ok(KernelOutput::Scalar(Value::Int(1)))
            });
            (class_name == KIND).then(|| (spec(), Box::new(kernel) as Box<dyn Kernel>))
        }
    }

    pub fn declaration() -> Declaration {
        let mut d = Declaration::from_spec(KIND, &spec());
        for c in &mut d.controls {
            if c.name.as_deref() == Some("modes") {
                c.kind = "permission_tree".into();
            }
        }
        d
    }
}

#[test]
fn a_folder_lists_only_under_the_roots_its_node_shows() {
    let tmp = std::env::temp_dir().join(format!("weave-control-fs-{}", std::process::id()));
    let root = tmp.join("root");
    std::fs::create_dir_all(root.join("sub")).unwrap();
    std::fs::write(root.join("a.txt"), "x").unwrap();
    std::fs::create_dir_all(tmp.join("other")).unwrap();
    let posix = |p: &std::path::Path| p.to_string_lossy().replace('\\', "/");
    let (r, other) = (posix(&root), posix(&tmp.join("other")));

    let mut s = NativeSession::new(Arc::new(scoped::Factory), vec![scoped::declaration()]);
    let mut c = Control::new().with_drafts(true);
    let uid = ok(&mut c, &mut s, "node.add", json!({"kind": scoped::KIND}))["uid"].as_str().unwrap().to_string();
    let list = |c: &mut Control, s: &mut NativeSession, path: &str| {
        call(c, s, "fs.list", json!({"uid": uid, "name": "modes", "path": path}))
    };
    // Before it shows anything, nothing lists.
    assert!(list(&mut c, &mut s, &r).is_err_and(|e| e.code == RpcError::REFUSED));

    ok(&mut c, &mut s, "param.set", json!({"uid": uid, "name": "root", "value": r}));
    ok(&mut c, &mut s, "graph.evaluate", json!({}));
    let out = list(&mut c, &mut s, &r).unwrap();
    assert_eq!(
        out["entries"],
        json!([{"name": "sub", "path": format!("{r}/sub"), "dir": true},
               {"name": "a.txt", "path": format!("{r}/a.txt"), "dir": false}])
    );
    assert!(list(&mut c, &mut s, &other).is_err_and(|e| e.message.contains("not under a root")));
    assert!(list(&mut c, &mut s, &format!("{r}/../other")).is_err(), "no way round");
    assert!(call(&mut c, &mut s, "fs.list", json!({"uid": uid, "name": "root", "path": r})).is_err(), "not a scope");
    assert!(call(&mut Control::new().with_drafts(false), &mut s, "fs.list",
                 json!({"uid": uid, "name": "modes", "path": r})).is_err(), "a draft method");
    let _ = std::fs::remove_dir_all(&tmp);
}

/// A kernel that takes `ms` to add one to `a`, gives up when cancelled, and
/// fails while `fail` is set.
mod slow {
    use weave_core::declaration::Declaration;
    use weave_core::document::NodeFactory;
    use weave_core::node::{Context, FnKernel, Kernel, KernelError, KernelOutput, NodeSpec, Role};
    use weave_core::value::{Value, ValueMap};

    pub const KIND: &str = "Slow";
    /// The same, manual: it runs only when asked.
    pub const MANUAL: &str = "SlowManual";

    pub fn spec() -> NodeSpec {
        spec_of(KIND)
    }

    pub fn spec_of(kind: &str) -> NodeSpec {
        NodeSpec::new(kind)
            .manual(kind == MANUAL)
            .input("a", "float")
            .output("out", "float")
            .param("a", Role::Input, Value::Float(0.0))
            .param("ms", Role::Internal, Value::Int(150))
            .param("fail", Role::Internal, Value::Bool(false))
    }

    fn compute(i: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        let ms = i["ms"].as_f64().unwrap_or(0.0) as u64;
        let start = std::time::Instant::now();
        while start.elapsed().as_millis() < ms as u128 {
            if ctx.is_cancelled() {
                return Err(KernelError::new("cancelled"));
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        if i["fail"] == Value::Bool(true) {
            return Err(KernelError::new("asked to fail"));
        }
        Ok(KernelOutput::Scalar(Value::Float(i["a"].as_f64().unwrap_or(0.0) + 1.0)))
    }

    pub struct Factory;

    impl NodeFactory for Factory {
        fn make(&self, class_name: &str) -> Option<(NodeSpec, Box<dyn Kernel>)> {
            [KIND, MANUAL]
                .contains(&class_name)
                .then(|| (spec_of(class_name), Box::new(FnKernel(compute)) as Box<dyn Kernel>))
        }
    }

    pub fn declarations() -> Vec<Declaration> {
        vec![Declaration::from_spec(KIND, &spec()), Declaration::from_spec(MANUAL, &spec_of(MANUAL))]
    }
}

fn slow_session() -> (Control, NativeSession) {
    (Control::new().with_drafts(true), NativeSession::new(Arc::new(slow::Factory), slow::declarations()))
}

fn add_slow(c: &mut Control, s: &mut NativeSession, params: J) -> String {
    ok(c, s, "node.add", json!({"kind": slow::KIND, "params": params}))["uid"].as_str().unwrap().to_string()
}

/// Call `graph.start` until nothing runs or starts; every uid finished, in order.
fn settle(c: &mut Control, s: &mut NativeSession) -> Vec<String> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let mut finished = Vec::new();
    loop {
        let r = ok(c, s, "graph.start", json!({}));
        finished.extend(r["finished"].as_array().unwrap().iter().map(|u| u.as_str().unwrap().to_string()));
        if r["running"].as_array().unwrap().is_empty() && r["started"].as_array().unwrap().is_empty() {
            return finished;
        }
        assert!(std::time::Instant::now() < deadline, "graph.start never settled");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

fn out(c: &mut Control, s: &mut NativeSession, uid: &str) -> J {
    ok(c, s, "node.cached", json!({"uid": uid, "port": "out"}))
}

#[test]
fn graph_start_evaluates_in_the_background_upstream_first() {
    let (mut c, mut s) = slow_session();
    let a = add_slow(&mut c, &mut s, json!({"a": 1.0}));
    let b = add_slow(&mut c, &mut s, json!({}));
    ok(&mut c, &mut s, "wire.connect", json!({"src": a, "output": "out", "dst": b, "input": "a"}));

    let t = std::time::Instant::now();
    let first = ok(&mut c, &mut s, "graph.start", json!({}));
    assert!(t.elapsed().as_millis() < 100, "returns at once");
    assert_eq!(first["started"], json!([a]), "the downstream waits for its upstream");
    let d = ok(&mut c, &mut s, "node.describe", json!({"uid": a}));
    assert_eq!(d["state"], "COMPUTING");
    let events = ok(&mut c, &mut s, "events.take", json!({}));
    assert!(events.to_string().contains("\"computing\""), "a computing event: {events}");

    assert_eq!(settle(&mut c, &mut s), vec![a.clone(), b.clone()]);
    assert_eq!(out(&mut c, &mut s, &b)["value"], json!(3.0));
    assert_eq!(out(&mut c, &mut s, &b)["dirty"], json!(false));
    assert_eq!(ok(&mut c, &mut s, "node.describe", json!({"uid": b}))["state"], "NORMAL");

    // Without drafts there is no graph.start.
    assert!(call(&mut Control::new().with_drafts(false), &mut s, "graph.start", json!({})).is_err());
}

#[test]
fn an_edit_while_a_node_computes_cancels_it_and_it_runs_again() {
    let (mut c, mut s) = slow_session();
    let a = add_slow(&mut c, &mut s, json!({"a": 1.0, "ms": 2000}));
    ok(&mut c, &mut s, "graph.start", json!({}));
    std::thread::sleep(std::time::Duration::from_millis(30));
    ok(&mut c, &mut s, "param.set", json!({"uid": a, "name": "ms", "value": 10}));
    ok(&mut c, &mut s, "param.set", json!({"uid": a, "name": "a", "value": 5.0}));
    let t = std::time::Instant::now();
    settle(&mut c, &mut s);
    assert!(t.elapsed().as_millis() < 1500, "the long run was cancelled");
    let o = out(&mut c, &mut s, &a);
    assert_eq!((o["value"].clone(), o["dirty"].clone(), o["state"].clone()), (json!(6.0), json!(false), json!("NORMAL")));
}

#[test]
fn a_failed_node_waits_for_an_edit_and_blocking_calls_land_the_jobs_first() {
    let (mut c, mut s) = slow_session();
    let a = add_slow(&mut c, &mut s, json!({"ms": 10, "fail": true}));
    settle(&mut c, &mut s);
    assert_eq!(out(&mut c, &mut s, &a)["state"], "ERROR");
    assert_eq!(ok(&mut c, &mut s, "graph.start", json!({}))["started"], json!([]), "not retried by itself");
    // It says so, in both describes; a 1.0 client is not told.
    assert_eq!(ok(&mut c, &mut s, "node.describe", json!({"uid": a}))["waiting"], json!(true));
    assert_eq!(ok(&mut c, &mut s, "graph.describe", json!({}))["nodes"][0]["waiting"], json!(true));
    let plain = ok(&mut Control::new().with_drafts(false), &mut s, "node.describe", json!({"uid": a}));
    assert!(plain.get("waiting").is_none());
    ok(&mut c, &mut s, "param.set", json!({"uid": a, "name": "fail", "value": false}));
    assert!(ok(&mut c, &mut s, "node.describe", json!({"uid": a})).get("waiting").is_none(), "an edit lifts it");
    assert_eq!(ok(&mut c, &mut s, "graph.start", json!({}))["started"], json!([a]), "an edit retries it");

    // A blocking evaluation waits for the job out.
    ok(&mut c, &mut s, "graph.evaluate", json!({}));
    let o = out(&mut c, &mut s, &a);
    assert_eq!((o["value"].clone(), o["state"].clone()), (json!(1.0), json!("NORMAL")));
    assert_eq!(ok(&mut c, &mut s, "graph.start", json!({}))["running"], json!([]));
}

#[test]
fn run_starts_a_manual_or_failed_node_once_and_what_is_below_follows() {
    let (mut c, mut s) = slow_session();
    let m = ok(&mut c, &mut s, "node.add", json!({"kind": slow::MANUAL, "params": {"a": 1.0, "ms": 10}}))["uid"]
        .as_str()
        .unwrap()
        .to_string();
    let below = add_slow(&mut c, &mut s, json!({"ms": 10}));
    ok(&mut c, &mut s, "wire.connect", json!({"src": m, "output": "out", "dst": below, "input": "a"}));
    settle(&mut c, &mut s);
    assert_eq!(out(&mut c, &mut s, &m)["dirty"], json!(true), "a manual node waits");

    let r = ok(&mut c, &mut s, "graph.start", json!({"run": [m]}));
    assert_eq!(r["started"], json!([m]), "returns at once with it started");
    settle(&mut c, &mut s);
    assert_eq!(out(&mut c, &mut s, &below)["value"], json!(3.0), "below it followed");
    assert_eq!(out(&mut c, &mut s, &m)["dirty"], json!(false));

    // Run again though clean: it runs, and so does what is below.
    ok(&mut c, &mut s, "graph.start", json!({"run": [m]}));
    assert_eq!(settle(&mut c, &mut s), vec![m.clone(), below.clone()], "it ran, then the node below");

    // A failed node is retried when asked, without an edit.
    let f = add_slow(&mut c, &mut s, json!({"ms": 10, "fail": true}));
    settle(&mut c, &mut s);
    assert_eq!(ok(&mut c, &mut s, "graph.start", json!({}))["started"], json!([]));
    assert_eq!(ok(&mut c, &mut s, "graph.start", json!({"run": [f]}))["started"], json!([f]));
    settle(&mut c, &mut s);

    assert!(call(&mut c, &mut s, "graph.start", json!({"run": ["nope"]})).is_err(), "an unknown node is refused");
}
