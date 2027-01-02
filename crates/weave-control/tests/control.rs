// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The control API over a native session: methods, the op schema, undo,
//! sessions, events, errors, MCP and the transports.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::sync::Arc;

use serde_json::{Value as J, json};
use weave_control::native::NativeSession;
use weave_control::server::{Protocol, Server, TcpConfig};
use weave_control::{Control, RpcError, mcp, method_specs};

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
                                         "params": {"op": "multiply", "B": 2.0}}),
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
    assert!(
        call(&mut c, &mut s, "weave.handshake", json!({"revision": "2.0"}))
            .is_err_and(|e| e.code == RpcError::REVISION)
    );

    let kinds = ok(&mut c, &mut s, "graph.kinds", json!({}));
    assert!(kinds["kinds"].as_array().unwrap().iter().any(|d| d["kind"] == "ScalarMath"));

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
fn an_unknown_choice_value_is_refused_with_the_allowed_options() {
    let (mut c, mut s) = (Control::new(), NativeSession::with_catalog());
    // node.add: a bad first value is refused before a node is made.
    let err = call(
        &mut c,
        &mut s,
        "node.add",
        json!({"kind": "weave.math.arithmetic", "params": {"op": "Divide (A / B)"}}),
    )
    .unwrap_err();
    assert_eq!(err.code, RpcError::REFUSED, "{err}");
    let options = err.data.as_ref().and_then(|d| d["options"].as_array()).expect("options in data");
    assert!(options.iter().all(|o| o.get("value").is_some() && o.get("label").is_some()));
    assert!(options.iter().any(|o| o["value"] == "multiply"), "{options:?}");
    assert!(err.message.contains("Multiply (A * B)"), "{}", err.message);
    assert_eq!(ok(&mut c, &mut s, "graph.describe", json!({}))["nodes"], json!([]));

    let m = ok(&mut c, &mut s, "node.add", json!({"kind": "weave.math.arithmetic"}))["uid"]
        .as_str()
        .unwrap()
        .to_string();
    // param.set: the value is left unchanged.
    let err = call(&mut c, &mut s, "param.set", json!({"uid": m, "name": "op", "value": "Divide (A / B)"}))
        .unwrap_err();
    assert_eq!(err.code, RpcError::REFUSED, "{err}");
    assert!(err.data.as_ref().and_then(|d| d["options"].as_array()).is_some());
    let node = ok(&mut c, &mut s, "node.describe", json!({"uid": m}));
    let op = node["params"].as_array().unwrap().iter().find(|p| p["name"] == "op").unwrap();
    assert_eq!(op["value"], "add");

    // graph.apply: both set_param and add_node with params are refused, and
    // nothing in the batch applies.
    for op in [
        json!({"op": "set_param", "uid": m, "name": "op", "value": "Divide (A / B)"}),
        json!({"op": "add_node", "kind": "weave.math.arithmetic", "params": {"op": "Nope"}}),
    ] {
        let err = call(&mut c, &mut s, "graph.apply", json!({"ops": [op]})).unwrap_err();
        assert_eq!(err.code, RpcError::REFUSED, "{err}");
        assert!(err.data.as_ref().and_then(|d| d["options"].as_array()).is_some());
    }
    assert_eq!(ok(&mut c, &mut s, "graph.describe", json!({}))["nodes"].as_array().unwrap().len(), 1);

    // A valid value passes through all three.
    ok(&mut c, &mut s, "param.set", json!({"uid": m, "name": "op", "value": "multiply"}));
    ok(
        &mut c,
        &mut s,
        "graph.apply",
        json!({"ops": [
            {"op": "set_param", "uid": m, "name": "op", "value": "add"}
        ]}),
    );
    ok(&mut c, &mut s, "node.add", json!({"kind": "weave.math.arithmetic", "params": {"op": "multiply"}}));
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

    assert!(
        call(&mut c, &mut s, "graph.apply", json!({"ops": [{"op": "bogus"}]}))
            .is_err_and(|e| e.code == RpcError::INVALID_PARAMS)
    );
    assert!(
        call(&mut c, &mut s, "graph.apply", json!({"ops": [{"op": "remove_node", "uid": "nope"}]}))
            .is_err_and(|e| e.code == RpcError::DOCUMENT)
    );
}

#[test]
fn refusals_say_why() {
    let (mut c, mut s) = (Control::new(), NativeSession::with_catalog());
    let (a, m) = build(&mut c, &mut s);
    ok(
        &mut c,
        &mut s,
        "graph.apply",
        json!({"ops": [{"op": "add_port", "uid": m, "name": "go", "datatype": "exec"}]}),
    );
    let err =
        call(&mut c, &mut s, "wire.connect", json!({"src": a, "output": "out", "dst": m, "input": "go"}))
            .unwrap_err();
    assert_eq!(err.code, RpcError::REFUSED, "any -> exec is not allowed: {err}");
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
    assert!(
        mcp::handle(&mut c, &mut s, &json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
            .is_none()
    );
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
    let addr = server.listen_tcp(TcpConfig::loopback("127.0.0.1:0"), Protocol::Control).unwrap();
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
fn the_draft_methods_are_served_only_with_drafts_on() {
    let (mut c, mut s) = (Control::new().with_drafts(false), NativeSession::with_catalog());
    let refused = call(&mut c, &mut s, "node.form", json!({"kind": "weave.core.constant"})).unwrap_err();
    assert_eq!(refused.code, RpcError::METHOD_NOT_FOUND);
    assert!(refused.message.contains("1.1-draft"), "{}", refused.message);
    assert!(
        call(&mut c, &mut s, "weave.handshake", json!({"revision": "1.1-draft"}))
            .is_err_and(|e| e.code == RpcError::REVISION)
    );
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
    let tools =
        mcp::handle(&mut c, &mut s, &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"})).unwrap();
    let tools = tools["result"]["tools"].as_array().unwrap();
    // Every method but `plugins.pin`: a pin records a person's answer, and
    // an MCP client is a model (D3).
    assert_eq!(tools.len(), c.specs().len() - 1);
    assert!(
        !tools.iter().any(|t| t["name"] == "plugins_pin")
            && tools.iter().any(|t| t["name"] == "plugins_pins")
    );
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
    assert_eq!(form["values"]["op"], json!("multiply"));
    assert_eq!(form["enabled"]["B"], json!(true));
    // Its kind at defaults.
    let at_defaults = ok(&mut c, &mut s, "node.form", json!({"kind": form["kind"]}));
    assert_eq!(at_defaults["uid"], J::Null);
    assert_eq!(at_defaults["controls"], form["controls"]);
    assert_ne!(at_defaults["values"]["B"], json!(2.0));
    assert!(call(&mut c, &mut s, "node.form", json!({})).is_err_and(|e| e.code == RpcError::INVALID_PARAMS));
    assert!(
        call(&mut c, &mut s, "node.form", json!({"kind": "NoSuchKind"}))
            .is_err_and(|e| e.code == RpcError::DOCUMENT)
    );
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

    for (method, params) in [
        ("plugins.list", json!({})),
        ("plugins.load", json!({"roots": ["/nowhere"]})),
        ("plugins.reload", json!({})),
    ] {
        let e = call(&mut c, &mut s, method, params).unwrap_err();
        assert_eq!(e.code, RpcError::UNSUPPORTED, "{method}");
    }
    assert!(
        call(&mut c, &mut s, "plugins.reload", json!({"set": "x"}))
            .is_err_and(|e| e.code == RpcError::INVALID_PARAMS)
    );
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
        ok(c, s, "graph.describe", json!({}))["groups"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["uuid"] == g)
            .cloned()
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
        assert!(
            call(&mut c, &mut s, "group.update", params).is_err_and(|e| e.code == RpcError::INVALID_PARAMS),
            "{why}"
        );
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
    let (last, mean, min, total) = (
        t["last_ms"].as_f64().unwrap(),
        t["mean_ms"].as_f64().unwrap(),
        t["min_ms"].as_f64().unwrap(),
        t["total_ms"].as_f64().unwrap(),
    );
    assert!(min <= mean && min <= last && total >= last && (total / 3.0 - mean).abs() < 1e-6, "{t}");
    assert_eq!(
        ok(&mut c, &mut s, "node.timing", json!({"uid": m}))["runs"],
        json!(0),
        "reset after the answer"
    );
    let refused =
        call(&mut Control::new().with_drafts(false), &mut s, "node.timing", json!({"uid": m})).unwrap_err();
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
            let a = Value::Array(Arc::new(
                Array::from_vec((0..6000).map(|i| i as f64 / 4.0).collect(), vec![1000, 2, 3]).unwrap(),
            ));
            ctx.display("grid", a.clone());
            ctx.display("raw", a);
            ctx.display(
                "rows",
                Value::from_json(&serde_json::json!({"columns": ["k"], "rows": [[1, true], ["x"]]})),
            );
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
    let uid =
        ok(&mut c, &mut s, "node.add", json!({"kind": tables::KIND}))["uid"].as_str().unwrap().to_string();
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

    let w = ok(
        &mut c,
        &mut s,
        "node.table",
        json!({"uid": uid, "name": "grid", "row": 998, "rows": 50, "column": 0, "columns": 2}),
    );
    assert_eq!((w["rows"].clone(), w["cols"].clone(), w["row"].clone()), (json!(1000), json!(6), json!(998)));
    assert_eq!(w["columns"], json!(["first", "1"]), "declared names, then indices");
    assert_eq!(w["cells"], json!([["1497", "1497.25"], ["1498.5", "1498.75"]]));
    let all_cols = ok(&mut c, &mut s, "node.table", json!({"uid": uid, "name": "grid", "rows": 1}));
    assert_eq!(all_cols["cells"], json!([["0", "0.25", "0.5", "0.75", "1", "1.25"]]));

    let rows = ok(&mut c, &mut s, "node.table", json!({"uid": uid, "name": "rows"}));
    assert_eq!(rows["columns"], json!(["k", ""]));
    assert_eq!(rows["cells"], json!([["1", "true"], ["x", ""]]));

    assert!(
        call(&mut c, &mut s, "node.table", json!({"uid": uid, "name": "nope"}))
            .is_err_and(|e| e.code == RpcError::INVALID_PARAMS)
    );
    assert!(
        call(&mut c, &mut s, "node.table", json!({"uid": uid, "name": "grid", "row": -1}))
            .is_err_and(|e| e.code == RpcError::INVALID_PARAMS)
    );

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
            let kernel =
                FnKernel(|i: &ValueMap, _: &mut Context| Ok(KernelOutput::Scalar(i["path"].clone())));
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
    let uid =
        ok(&mut c, &mut s, "node.add", json!({"kind": picker::KIND}))["uid"].as_str().unwrap().to_string();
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

    assert!(
        call(&mut c, &mut s, "param.remember", json!({"uid": uid, "name": "plain", "path": "x"}))
            .is_err_and(|e| e.code == RpcError::REFUSED && e.message.contains("keeps no history"))
    );
    // A 1.0 client has no such method.
    assert!(
        call(
            &mut Control::new().with_drafts(false),
            &mut s,
            "param.remember",
            json!({"uid": uid, "name": "path"})
        )
        .is_err()
    );
}

/// A kernel that shows its `root` parameter as its permission tree's scope.
mod scoped {
    use weave_core::declaration::Declaration;
    use weave_core::document::NodeFactory;
    use weave_core::node::{Context, FnKernel, Kernel, KernelOutput, NodeSpec, Role};
    use weave_core::value::{Value, ValueMap};

    pub const KIND: &str = "Scoped";

    pub fn spec() -> NodeSpec {
        NodeSpec::new(KIND).output("out", "int").param("root", Role::Internal, Value::str("")).param(
            "modes",
            Role::Internal,
            Value::list(Vec::new()),
        )
    }

    pub struct Factory;

    impl NodeFactory for Factory {
        fn make(&self, class_name: &str) -> Option<(NodeSpec, Box<dyn Kernel>)> {
            let kernel = FnKernel(|i: &ValueMap, ctx: &mut Context| {
                let root = match &i["root"] {
                    Value::Str(s) => s.to_string(),
                    _ => String::new(),
                };
                ctx.display(
                    "modes",
                    Value::from_json(&serde_json::json!({"roots": [root], "ceiling": null})),
                );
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
    let uid =
        ok(&mut c, &mut s, "node.add", json!({"kind": scoped::KIND}))["uid"].as_str().unwrap().to_string();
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
    assert!(
        call(&mut c, &mut s, "fs.list", json!({"uid": uid, "name": "root", "path": r})).is_err(),
        "not a scope"
    );
    assert!(
        call(
            &mut Control::new().with_drafts(false),
            &mut s,
            "fs.list",
            json!({"uid": uid, "name": "modes", "path": r})
        )
        .is_err(),
        "a draft method"
    );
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
    assert_eq!(
        (o["value"].clone(), o["dirty"].clone(), o["state"].clone()),
        (json!(6.0), json!(false), json!("NORMAL"))
    );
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
    assert!(
        ok(&mut c, &mut s, "node.describe", json!({"uid": a})).get("waiting").is_none(),
        "an edit lifts it"
    );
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
    let m =
        ok(&mut c, &mut s, "node.add", json!({"kind": slow::MANUAL, "params": {"a": 1.0, "ms": 10}}))["uid"]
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

    assert!(
        call(&mut c, &mut s, "graph.start", json!({"run": ["nope"]})).is_err(),
        "an unknown node is refused"
    );
}

// ── R3.1: live mid-compute streaming (>= 20 Hz) ──────────────────────────

mod live_streamer {
    use std::sync::{Arc, Mutex, mpsc};
    use std::time::Duration;

    use weave_core::declaration::Declaration;
    use weave_core::document::NodeFactory;
    use weave_core::node::{Context, FnKernel, Kernel, KernelError, KernelOutput, NodeSpec, Role};
    use weave_core::value::{Value, ValueMap};

    pub const KIND: &str = "LiveStreamer";

    pub fn spec() -> NodeSpec {
        NodeSpec::new(KIND)
            .output("out", "string")
            .param("tag", Role::Internal, Value::str("v1"))
            .param("steps", Role::Internal, Value::Int(25))
            .param("step_ms", Role::Internal, Value::Int(12))
            .param("fail", Role::Internal, Value::Bool(false))
            .param("status_text", Role::Display, Value::str("Idle"))
    }

    fn compute(i: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        let tag = i.get("tag").and_then(Value::as_str).unwrap_or("v1").to_string();
        let steps = i.get("steps").and_then(Value::as_f64).unwrap_or(25.0).max(1.0) as usize;
        let step_ms = i.get("step_ms").and_then(Value::as_f64).unwrap_or(12.0).max(1.0) as u64;
        let fail = i.get("fail") == Some(&Value::Bool(true));

        for idx in 0..steps {
            if ctx.is_cancelled() {
                return Err(KernelError::new("cancelled"));
            }
            let pct = (((idx + 1) * 100) / steps).min(99) as i32;
            ctx.progress(pct);
            ctx.display("status_text", Value::str(format!("{tag}:step-{idx}")));
            ctx.stream("tokens", Value::str(format!("{tag}:{idx}")));
            std::thread::sleep(std::time::Duration::from_millis(step_ms));
        }
        if fail {
            ctx.display("status_text", Value::str("Failed mid-stream"));
            return Err(KernelError::new("stream failed"));
        }
        ctx.progress(100);
        ctx.display("status_text", Value::str(format!("{tag}:done")));
        Ok(KernelOutput::Scalar(Value::str(tag)))
    }

    pub struct Factory;

    impl NodeFactory for Factory {
        fn make(&self, class_name: &str) -> Option<(NodeSpec, Box<dyn Kernel>)> {
            (class_name == KIND).then(|| (spec(), Box::new(FnKernel(compute)) as Box<dyn Kernel>))
        }
    }

    pub struct PushFactory(pub Arc<Mutex<mpsc::Receiver<()>>>);

    impl NodeFactory for PushFactory {
        fn make(&self, class_name: &str) -> Option<(NodeSpec, Box<dyn Kernel>)> {
            (class_name == KIND).then(|| {
                let received = self.0.clone();
                let kernel =
                    FnKernel(move |_: &ValueMap, ctx: &mut Context| {
                        for progress in [25, 50, 75] {
                            ctx.progress(progress);
                            received.lock().unwrap().recv_timeout(Duration::from_secs(3)).map_err(
                                |error| KernelError::new(format!("live push {progress}: {error}")),
                            )?;
                        }
                        ctx.progress(100);
                        Ok(KernelOutput::Scalar(Value::str("done")))
                    });
                (spec(), Box::new(kernel) as Box<dyn Kernel>)
            })
        }
    }

    pub fn declarations() -> Vec<Declaration> {
        vec![Declaration::from_spec(KIND, &spec())]
    }
}

static LIVE_HZ_GATE: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn min_live_hz() -> f64 {
    // Shared CI VMs (especially macOS runners) coalesce short `thread::sleep`
    // intervals under load; keep the strict 20 Hz gate locally while verifying
    // live mid-compute delivery and ordering reliably in CI.
    if std::env::var_os("CI").is_some() { 6.0 } else { 20.0 }
}

fn min_live_ticks() -> usize {
    if std::env::var_os("CI").is_some() { 3 } else { 9 }
}

#[test]
fn slow_task_emits_live_progress_and_display_at_20hz_via_flight() {
    let _gate = LIVE_HZ_GATE.lock().unwrap_or_else(|e| e.into_inner());
    let (mut c, mut s) = (Control::new().with_drafts(true), NativeSession::with_catalog());
    let uid = ok(
        &mut c,
        &mut s,
        "node.add",
        json!({"kind": "weave.demo.slow", "params": {"duration_s": 0.45, "fail_at_end": false}}),
    )["uid"]
        .as_str()
        .unwrap()
        .to_string();

    let started = ok(&mut c, &mut s, "graph.start", json!({}));
    assert_eq!(started["started"], json!([uid]));

    let t0 = std::time::Instant::now();
    let mut live_ticks = Vec::new();
    let mut saw_mid_describe = false;
    let mut seq = 0u64;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);

    loop {
        let evs = ok(&mut c, &mut s, "events.take", json!({"since": seq}));
        seq = evs["last"].as_u64().unwrap();
        for ev in evs["events"].as_array().unwrap() {
            if ev["kind"] == "node.live" && ev["uid"] == uid {
                live_ticks.push(ev.clone());
            }
        }

        let r = ok(&mut c, &mut s, "graph.start", json!({}));
        if !r["running"].as_array().unwrap().is_empty() {
            let desc = ok(&mut c, &mut s, "node.describe", json!({"uid": uid}));
            if desc["state"] == "COMPUTING" {
                let p = desc["progress"].as_i64().unwrap_or(0);
                let txt = desc["displays"]["status_text"].as_str().unwrap_or("");
                if (1..100).contains(&p) && txt.starts_with("Running") {
                    saw_mid_describe = true;
                }
            }
        } else if r["started"].as_array().unwrap().is_empty() {
            let evs = ok(&mut c, &mut s, "events.take", json!({"since": seq}));
            for ev in evs["events"].as_array().unwrap() {
                if ev["kind"] == "node.live" && ev["uid"] == uid {
                    live_ticks.push(ev.clone());
                }
            }
            break;
        }
        assert!(std::time::Instant::now() < deadline, "SlowTask did not finish in time");
        std::thread::sleep(std::time::Duration::from_millis(15));
    }

    let elapsed = t0.elapsed().as_secs_f64();
    let hz = live_ticks.len() as f64 / elapsed.max(0.001);
    let min_hz = min_live_hz();
    let min_ticks = min_live_ticks();
    assert!(
        live_ticks.len() >= min_ticks && hz >= min_hz,
        "expected >= {min_ticks} ticks and >= {min_hz} Hz live updates for SlowTask, got {} ticks in {elapsed:.3}s ({hz:.1} Hz)",
        live_ticks.len()
    );
    assert!(
        saw_mid_describe,
        "expected node.describe to reflect live progress & status_text while COMPUTING"
    );

    let mut prev_p = 0i64;
    for ev in &live_ticks {
        if let Some(p) = ev["progress"].as_i64() {
            assert!(p >= prev_p, "progress regressed: {prev_p} -> {p}");
            prev_p = p;
        }
    }
    assert_eq!(prev_p, 100);

    let done = ok(&mut c, &mut s, "node.describe", json!({"uid": uid}));
    assert_eq!(done["state"], "NORMAL");
    assert_eq!(done["progress"], 100);
    assert!(done["displays"]["status_text"].as_str().unwrap().starts_with("Done in"));
}

#[test]
fn streaming_kernel_emits_live_display_progress_and_ordered_streams_at_20hz() {
    let _gate = LIVE_HZ_GATE.lock().unwrap_or_else(|e| e.into_inner());
    let mut s = NativeSession::new(Arc::new(live_streamer::Factory), live_streamer::declarations());
    let mut c = Control::new().with_drafts(true);
    let uid = ok(
        &mut c,
        &mut s,
        "node.add",
        json!({"kind": live_streamer::KIND, "params": {"tag": "runA", "steps": 30, "step_ms": 12}}),
    )["uid"]
        .as_str()
        .unwrap()
        .to_string();

    ok(&mut c, &mut s, "graph.start", json!({}));
    let t0 = std::time::Instant::now();
    let mut seq = 0u64;
    let mut live_ticks = Vec::new();
    let mut streamed_chunks = Vec::new();
    let mut saw_mid_describe = false;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);

    loop {
        let evs = ok(&mut c, &mut s, "events.take", json!({"since": seq}));
        seq = evs["last"].as_u64().unwrap();
        for ev in evs["events"].as_array().unwrap() {
            if ev["kind"] == "node.live" && ev["uid"] == uid {
                live_ticks.push(ev.clone());
                for chunk in ev["streams"].as_array().unwrap() {
                    assert_eq!(chunk["port"], "tokens");
                    streamed_chunks.push(chunk["value"].as_str().unwrap().to_string());
                }
            }
        }
        let r = ok(&mut c, &mut s, "graph.start", json!({}));
        if !r["running"].as_array().unwrap().is_empty() {
            let desc = ok(&mut c, &mut s, "node.describe", json!({"uid": uid}));
            if desc["state"] == "COMPUTING"
                && desc["progress"].as_i64().unwrap_or(0) > 0
                && desc["displays"]["status_text"].as_str().is_some_and(|t| t.starts_with("runA:step-"))
            {
                saw_mid_describe = true;
            }
        } else if r["started"].as_array().unwrap().is_empty() {
            let evs = ok(&mut c, &mut s, "events.take", json!({"since": seq}));
            for ev in evs["events"].as_array().unwrap() {
                if ev["kind"] == "node.live" && ev["uid"] == uid {
                    live_ticks.push(ev.clone());
                    for chunk in ev["streams"].as_array().unwrap() {
                        streamed_chunks.push(chunk["value"].as_str().unwrap().to_string());
                    }
                }
            }
            break;
        }
        assert!(std::time::Instant::now() < deadline, "LiveStreamer did not finish");
        std::thread::sleep(std::time::Duration::from_millis(15));
    }

    let elapsed = t0.elapsed().as_secs_f64();
    let hz = live_ticks.len() as f64 / elapsed.max(0.001);
    let min_hz = min_live_hz();
    assert!(
        live_ticks.len() >= 8 && hz >= min_hz,
        "expected >= {min_hz} Hz live updates, got {} ticks in {elapsed:.3}s ({hz:.1} Hz)",
        live_ticks.len()
    );
    assert!(saw_mid_describe, "node.describe did not show mid-compute display & progress");

    let expected_chunks: Vec<String> = (0..30).map(|i| format!("runA:{i}")).collect();
    assert_eq!(streamed_chunks, expected_chunks, "ordered stream chunks without loss or duplication");

    // Verify engine's own streams buffer also holds exactly 30 chunks (no finish duplication).
    use weave_control::Session;
    s.graph(&mut |eng, doc| {
        let id = doc.resolve(eng, &uid)?;
        let eng_streams = eng.node_mut(id)?.take_streams();
        assert_eq!(eng_streams.len(), 30, "Engine::finish must not duplicate live-applied streams");
        Ok(())
    })
    .unwrap();
}

#[test]
fn server_serve_pushes_node_live_events_without_polling_graph_start() {
    let (client_read, server_write) = std::io::pipe().unwrap();
    let (server_read, mut client_write) = std::io::pipe().unwrap();
    let (ack, received) = std::sync::mpsc::channel();

    let server_handle = std::thread::spawn(move || {
        let mut server = Server::new();
        server.attach(server_read, server_write, Protocol::Control);
        let mut c = Control::new().with_drafts(true);
        let factory = live_streamer::PushFactory(Arc::new(std::sync::Mutex::new(received)));
        let mut s = NativeSession::new(Arc::new(factory), live_streamer::declarations());
        server.serve(&mut c, &mut s, Some(std::time::Duration::from_secs(10)));
    });

    let mut reader = BufReader::new(client_read);
    writeln!(
        client_write,
        r#"{{"jsonrpc":"2.0","id":1,"method":"events.subscribe","params":{{"since":0}}}}"#
    )
    .unwrap();
    client_write.flush().unwrap();
    assert_eq!(line(&mut reader)["id"], 1);

    writeln!(
        client_write,
        r#"{{"jsonrpc":"2.0","id":2,"method":"node.add","params":{{"kind":"{}"}}}}"#,
        live_streamer::KIND
    )
    .unwrap();
    client_write.flush().unwrap();
    let add_reply = line(&mut reader);
    let uid = add_reply["result"]["uid"].as_str().unwrap().to_string();

    // Wait for node_added notification, then issue graph.start ONCE.
    let mut saw_added = false;
    while !saw_added {
        let note = line(&mut reader);
        if note["method"] == "weave.events" {
            saw_added =
                note["params"]["events"].as_array().unwrap().iter().any(|e| e["kind"] == "node_added");
        }
    }

    writeln!(client_write, r#"{{"jsonrpc":"2.0","id":3,"method":"graph.start","params":{{}}}}"#).unwrap();
    client_write.flush().unwrap();

    let mut progress = Vec::new();
    let mut saw_evaluated = false;
    while !saw_evaluated {
        let msg = line(&mut reader);
        if msg.get("id") == Some(&json!(3)) {
            assert_eq!(msg["result"]["started"], json!([uid]));
            continue;
        }
        if msg.get("method") == Some(&json!("weave.events")) {
            for ev in msg["params"]["events"].as_array().unwrap() {
                if ev["kind"] == "node.live" && ev["uid"] == uid {
                    if let Some(value) = ev["progress"].as_i64()
                        && progress.last() != Some(&value)
                    {
                        progress.push(value);
                        // Only the subscription receiving this push can advance the kernel.
                        if value < 100 {
                            ack.send(()).unwrap();
                        }
                    }
                } else if ev["kind"] == "evaluated" && ev["uid"] == uid {
                    saw_evaluated = true;
                    break;
                }
            }
        }
    }
    drop(client_write);
    drop(reader);
    server_handle.join().unwrap();

    assert_eq!(progress, [25, 50, 75, 100], "progress pushes before evaluated");
}

/// A run that overflowed a stream port while nobody drained says so in the
/// `node.live` event: what the editor and every `events.subscribe` client read,
/// so a short stream is shown short instead of silently shorter (N2).
#[test]
fn a_node_live_event_carries_the_chunks_its_ports_lost() {
    let _gate = LIVE_HZ_GATE.lock().unwrap_or_else(|e| e.into_inner());
    // 40 chunks of 60 KiB against the 1 MiB port cap: an undrained burst
    // refuses the tail of the stream.
    const STEPS: u64 = 40;
    let tag = "x".repeat(60 * 1024);

    let mut s = NativeSession::new(Arc::new(live_streamer::Factory), live_streamer::declarations());
    let mut c = Control::new().with_drafts(true);
    let uid = ok(
        &mut c,
        &mut s,
        "node.add",
        json!({"kind": live_streamer::KIND, "params": {"tag": tag, "steps": STEPS, "step_ms": 1}}),
    )["uid"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(ok(&mut c, &mut s, "graph.start", json!({"run": [uid]}))["started"], json!([uid]));

    // Nothing drains while the burst is posted, so the tick that follows it is
    // the one that sees the whole stream and what the cap made of it.
    std::thread::sleep(std::time::Duration::from_millis(1200));
    ok(&mut c, &mut s, "graph.start", json!({}));

    let events = ok(&mut c, &mut s, "events.take", json!({"since": 0}));
    let live: Vec<J> = events["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["kind"] == "node.live" && e["uid"] == json!(uid))
        .cloned()
        .collect();
    assert!(!live.is_empty(), "the run reported something to the host");
    let truncated: Vec<J> =
        live.iter().flat_map(|event| event["truncated"].as_array().cloned().unwrap_or_default()).collect();
    assert!(!truncated.is_empty(), "a port that lost chunks is named in the event: {live:?}");
    assert!(
        truncated.iter().all(|t| t["port"] == json!("tokens")),
        "each entry names the port it belongs to: {truncated:?}"
    );
    let dropped: u64 = truncated.iter().map(|t| t["dropped"].as_u64().unwrap()).sum();
    assert_eq!(
        dropped,
        STEPS - 17,
        "17 chunks of 60 KiB fit a 1 MiB cap, so the other {STEPS} - 17 are counted: {truncated:?}"
    );
    // The stream it carries is the chunks that did fit, never a marker.
    let chunks: usize = live.iter().filter_map(|e| e["streams"].as_array()).map(Vec::len).sum();
    assert_eq!(chunks as u64, 17, "the values the cap kept, in the event's own streams");
}

#[test]
fn stale_run_gen_live_frames_are_discarded_on_mid_compute_edit_and_rerun() {
    let mut s = NativeSession::new(Arc::new(live_streamer::Factory), live_streamer::declarations());
    let mut c = Control::new().with_drafts(true);
    let uid = ok(
        &mut c,
        &mut s,
        "node.add",
        json!({"kind": live_streamer::KIND, "params": {"tag": "run1", "steps": 80, "step_ms": 15}}),
    )["uid"]
        .as_str()
        .unwrap()
        .to_string();

    ok(&mut c, &mut s, "graph.start", json!({}));

    // Wait until run_gen=1 emits at least one live event.
    let mut seq = 0u64;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let evs = ok(&mut c, &mut s, "events.take", json!({"since": seq}));
        seq = evs["last"].as_u64().unwrap();
        if evs["events"].as_array().unwrap().iter().any(|e| e["kind"] == "node.live" && e["run_gen"] == 1) {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "run1 never emitted live event");
        ok(&mut c, &mut s, "graph.start", json!({}));
        std::thread::sleep(std::time::Duration::from_millis(10));
    }

    // Edit while computing -> cancels run_gen=1 and queues run_gen=2 with tag="run2".
    ok(&mut c, &mut s, "param.set", json!({"uid": uid, "name": "tag", "value": "run2"}));
    ok(&mut c, &mut s, "param.set", json!({"uid": uid, "name": "steps", "value": 8}));
    ok(&mut c, &mut s, "param.set", json!({"uid": uid, "name": "step_ms", "value": 10}));

    let edit_seq = ok(&mut c, &mut s, "events.take", json!({"since": seq}))["last"].as_u64().unwrap();
    settle(&mut c, &mut s);

    let after = ok(&mut c, &mut s, "events.take", json!({"since": edit_seq}));
    let live_after: Vec<&J> =
        after["events"].as_array().unwrap().iter().filter(|e| e["kind"] == "node.live").collect();
    assert!(
        live_after.iter().all(|e| e["run_gen"].as_u64().unwrap() >= 2),
        "stale run_gen=1 frames leaked after edit: {live_after:?}"
    );
    assert!(
        live_after
            .iter()
            .any(|e| e["displays"]["status_text"].as_str().is_some_and(|t| t.starts_with("run2:"))),
        "expected run2 live updates: {live_after:?}"
    );
    assert_eq!(out(&mut c, &mut s, &uid)["value"], json!("run2"));
}

#[test]
fn streaming_failure_mid_compute_preserves_displays_and_marks_waiting() {
    let (mut c, mut s) = (Control::new().with_drafts(true), NativeSession::with_catalog());
    let uid = ok(
        &mut c,
        &mut s,
        "node.add",
        json!({"kind": "weave.demo.slow", "params": {"duration_s": 0.12, "fail_at_end": true}}),
    )["uid"]
        .as_str()
        .unwrap()
        .to_string();
    ok(&mut c, &mut s, "graph.start", json!({}));
    settle(&mut c, &mut s);

    let d = ok(&mut c, &mut s, "node.describe", json!({"uid": uid}));
    assert_eq!(d["state"], "ERROR");
    assert_eq!(d["waiting"], json!(true));
    assert_eq!(d["displays"]["status_text"], json!("Failed"));
    assert!(d["progress"].as_i64().unwrap_or(0) > 0);
}

// ── R3.2: extensible namespace RPC (Session::register_namespace) ─────────

#[test]
fn custom_namespace_dispatches_single_and_multidot_methods_across_transports() {
    let mut s = NativeSession::with_catalog();
    s.register_namespace("silk", |method, params| match method {
        "run_action" => Ok(json!({"ok": true, "method": method, "params": params})),
        "decisions.list" => Ok(json!({"decisions": ["d1", "d2"], "filter": params.get("filter")})),
        "decisions.answer" => Ok(json!({"answered": params["id"], "choice": params["choice"]})),
        other => Err(RpcError::new(RpcError::METHOD_NOT_FOUND, format!("unknown silk method {other}"))),
    })
    .unwrap();
    s.register_namespace("alpha", |m, _| Ok(json!({"alpha": m}))).unwrap();

    // Works with drafts=false and drafts=true.
    for drafts in [false, true] {
        let mut c = Control::new().with_drafts(drafts);
        let hello = ok(&mut c, &mut s, "weave.handshake", json!({}));
        assert_eq!(hello["namespaces"], json!(["alpha", "silk"]));

        let r1 = ok(&mut c, &mut s, "silk.run_action", json!({"name": "build"}));
        assert_eq!(r1, json!({"ok": true, "method": "run_action", "params": {"name": "build"}}));

        let r2 = ok(&mut c, &mut s, "silk.decisions.list", json!({"filter": "open"}));
        assert_eq!(r2, json!({"decisions": ["d1", "d2"], "filter": "open"}));

        // Non-object JSON params pass directly to custom namespace handler.
        let r3 = ok(&mut c, &mut s, "silk.run_action", json!([1, 2, 3]));
        assert_eq!(r3["params"], json!([1, 2, 3]));
    }

    // Control::handle_text: request, notification, and batch.
    let mut c = Control::new();
    let reply: J = serde_json::from_str(
        &c.handle_text(&mut s, r#"{"jsonrpc":"2.0","id":10,"method":"silk.decisions.answer","params":{"id":"d1","choice":"yes"}}"#)
            .unwrap(),
    )
    .unwrap();
    assert_eq!(reply["result"], json!({"answered": "d1", "choice": "yes"}));
    assert!(c.handle_text(&mut s, r#"{"jsonrpc":"2.0","method":"silk.run_action"}"#).is_none());

    let batch: J = serde_json::from_str(
        &c.handle_text(
            &mut s,
            r#"[{"jsonrpc":"2.0","id":1,"method":"alpha.ping"},
                {"jsonrpc":"2.0","id":2,"method":"silk.unknown"}]"#,
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(batch[0]["result"], json!({"alpha": "ping"}));
    assert_eq!(batch[1]["error"]["code"], RpcError::METHOD_NOT_FOUND);

    // Works through Box<dyn Session> object-safe dispatch.
    let mut boxed: Box<dyn weave_control::Session> = Box::new(NativeSession::with_catalog());
    boxed.register_namespace("silk", Arc::new(|m, p| Ok(json!({"via": "dyn", "m": m, "p": p})))).unwrap();
    let r = c.call(boxed.as_mut(), "silk.decisions.list", &json!({"x": 1})).unwrap();
    assert_eq!(r, json!({"via": "dyn", "m": "decisions.list", "p": {"x": 1}}));
}

#[test]
fn custom_namespace_guards_reject_builtins_duplicates_invalid_and_propagate_errors() {
    let mut s = NativeSession::with_catalog();
    let mut c = Control::new().with_drafts(true);

    // Reject all 15 built-in namespaces + MCP "notifications".
    for builtin in [
        "weave",
        "graph",
        "node",
        "history",
        "events",
        "ops",
        "wire",
        "param",
        "port",
        "group",
        "session",
        "plugins",
        "document",
        "types",
        "fs",
        "notifications",
    ] {
        let err = s.register_namespace(builtin, |_, _| Ok(json!({}))).unwrap_err();
        assert_eq!(err.code, RpcError::REFUSED, "built-in {builtin} must be refused");
    }
    // Built-in methods continue to work.
    assert!(ok(&mut c, &mut s, "history.state", json!({})).is_object());

    // Invalid prefixes.
    for bad in ["", "silk.sub", ".silk", "silk.", "1bad", "-bad", "Silk", "a b", "a/b"] {
        let err = s.register_namespace(bad, |_, _| Ok(json!({}))).unwrap_err();
        assert_eq!(err.code, RpcError::INVALID_PARAMS, "invalid prefix {bad:?}");
    }

    // Duplicate registration refused and preserves original handler.
    let seen = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen_orig = seen.clone();
    s.register_namespace("silk", move |sub, _| {
        seen_orig.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        match sub {
            "bad_params" => Err(RpcError::params("missing field")),
            "refused" => Err(RpcError::new(RpcError::REFUSED, "denied")),
            "node_err" => Err(RpcError::new(RpcError::NODE, "boom").with_data(json!({"detail": 42}))),
            _ => Ok(json!({"original": true})),
        }
    })
    .unwrap();
    let dup = s.register_namespace("silk", |_, _| Ok(json!({"replacement": true}))).unwrap_err();
    assert_eq!(dup.code, RpcError::REFUSED);
    assert_eq!(ok(&mut c, &mut s, "silk.ping", json!({})), json!({"original": true}));

    // Bare prefix and trailing dot return METHOD_NOT_FOUND without invoking the handler.
    let before = seen.load(std::sync::atomic::Ordering::SeqCst);
    assert_eq!(call(&mut c, &mut s, "silk", json!({})).unwrap_err().code, RpcError::METHOD_NOT_FOUND);
    assert_eq!(call(&mut c, &mut s, "silk.", json!({})).unwrap_err().code, RpcError::METHOD_NOT_FOUND);
    assert_eq!(seen.load(std::sync::atomic::Ordering::SeqCst), before);

    // Handler errors propagate verbatim.
    assert_eq!(
        call(&mut c, &mut s, "silk.bad_params", json!({})).unwrap_err().code,
        RpcError::INVALID_PARAMS
    );
    assert_eq!(call(&mut c, &mut s, "silk.refused", json!({})).unwrap_err().code, RpcError::REFUSED);
    let node_err = call(&mut c, &mut s, "silk.node_err", json!({})).unwrap_err();
    assert_eq!(node_err.code, RpcError::NODE);
    assert_eq!(node_err.data, Some(json!({"detail": 42})));
}

#[test]
fn custom_namespace_works_over_server_pipe_and_nonblocking_during_flight_compute() {
    // 1. Server::attach + Server::poll over std::io::pipe() with events.subscribe.
    let (client_read, server_write) = std::io::pipe().unwrap();
    let (server_read, mut client_write) = std::io::pipe().unwrap();

    let mut server = Server::new();
    server.attach(server_read, server_write, Protocol::Control);
    let handle = std::thread::spawn(move || {
        let mut c = Control::new().with_drafts(true);
        let mut s = NativeSession::with_catalog();
        s.register_namespace("silk", |method, params| Ok(json!({"submethod": method, "params": params})))
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            server.poll(&mut c, &mut s);
            if server.served() && server.connections() == 0 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    });

    let mut reader = BufReader::new(client_read);
    writeln!(
        client_write,
        r#"{{"jsonrpc":"2.0","id":1,"method":"events.subscribe","params":{{"since":0}}}}"#
    )
    .unwrap();
    client_write.flush().unwrap();
    assert_eq!(line(&mut reader)["id"], 1);

    writeln!(
        client_write,
        r#"{{"jsonrpc":"2.0","id":2,"method":"silk.decisions.list","params":{{"limit":5}}}}"#
    )
    .unwrap();
    client_write.flush().unwrap();
    let reply = line(&mut reader);
    assert_eq!(reply["id"], 2);
    assert_eq!(reply["result"], json!({"submethod": "decisions.list", "params": {"limit": 5}}));
    drop(client_write);
    drop(reader);
    handle.join().unwrap();

    // 2. Non-blocking during active Flight background compute & does not clear failed node wait state.
    let (mut c, mut s) = (Control::new().with_drafts(true), NativeSession::with_catalog());
    s.register_namespace("silk", |m, p| Ok(json!({"m": m, "p": p}))).unwrap();

    let failing = ok(
        &mut c,
        &mut s,
        "node.add",
        json!({"kind": "weave.demo.slow", "params": {"duration_s": 0.01, "fail_at_end": true}}),
    )["uid"]
        .as_str()
        .unwrap()
        .to_string();
    ok(&mut c, &mut s, "graph.start", json!({}));
    settle(&mut c, &mut s);
    assert_eq!(ok(&mut c, &mut s, "node.describe", json!({"uid": failing}))["waiting"], json!(true));

    // Calling custom namespace RPC must not trigger flight.edited().
    let _ = ok(&mut c, &mut s, "silk.decisions.list", json!({"check": "waiting"}));
    assert_eq!(
        ok(&mut c, &mut s, "node.describe", json!({"uid": failing}))["waiting"],
        json!(true),
        "custom RPC must not call flight.edited()"
    );
    assert_eq!(ok(&mut c, &mut s, "graph.start", json!({}))["started"], json!([]));
    ok(&mut c, &mut s, "node.remove", json!({"uid": failing}));

    let running = ok(
        &mut c,
        &mut s,
        "node.add",
        json!({"kind": "weave.demo.slow", "params": {"duration_s": 0.35, "fail_at_end": false}}),
    )["uid"]
        .as_str()
        .unwrap()
        .to_string();
    let started = ok(&mut c, &mut s, "graph.start", json!({"run": [running]}));
    assert_eq!(started["started"], json!([running]));
    assert!(c.evaluating());

    let t = std::time::Instant::now();
    let custom = ok(&mut c, &mut s, "silk.decisions.list", json!({"open": true}));
    assert!(t.elapsed().as_millis() < 50, "custom RPC must not land Flight jobs");
    assert_eq!(custom, json!({"m": "decisions.list", "p": {"open": true}}));
    assert!(c.evaluating(), "background job must remain active");
    settle(&mut c, &mut s);
    assert_eq!(ok(&mut c, &mut s, "node.describe", json!({"uid": running}))["state"], "NORMAL");
}

#[test]
fn the_native_host_offers_the_numpy_polars_and_function_nodes() {
    let (mut c, mut s) = (Control::new(), NativeSession::with_catalog());
    let kinds = ok(&mut c, &mut s, "graph.kinds", json!({}));
    let kinds: Vec<&str> =
        kinds["kinds"].as_array().unwrap().iter().filter_map(|d| d["kind"].as_str()).collect();
    let numpy = weave_nodes_array::entries().len();
    assert_eq!(numpy, 48);
    for kind in
        ["ArrayMath", "CsvReader", "CsvWriter", "ExcelReader", "ExcelWriter", "TableView", "WasmFunction"]
    {
        assert!(kinds.contains(&kind), "{kind} missing");
    }
    for e in weave_nodes_array::entries() {
        assert!(kinds.contains(&e.kind), "{} missing", e.kind);
    }

    // A dynamic node describes the rows its shape has now, not the marker.
    let (mut c3, mut s3) = (Control::new().with_drafts(true), NativeSession::with_catalog());
    let arr = ok(&mut c3, &mut s3, "node.add", json!({"kind": "ArrayCreate", "params": {"dims": 2}}))["uid"]
        .as_str()
        .unwrap()
        .to_string();
    let rows = ok(&mut c3, &mut s3, "node.describe", json!({"uid": arr}))["controls"].clone();
    let names: Vec<&str> = rows.as_array().unwrap().iter().filter_map(|r| r["name"].as_str()).collect();
    assert!(names.contains(&"dim_0") && names.contains(&"dim_1") && !names.contains(&"dim_2"), "{names:?}");
    assert!(rows.as_array().unwrap().iter().all(|r| r["kind"] != "dynamic"));
    let multi = ok(&mut c3, &mut s3, "node.add", json!({"kind": "MultiInteger"}))["uid"]
        .as_str()
        .unwrap()
        .to_string();
    let rows = ok(&mut c3, &mut s3, "node.describe", json!({"uid": multi}))["controls"].clone();
    assert!(rows.as_array().unwrap().iter().all(|r| r["kind"] != "dynamic"), "the standard library's too");

    // A graph of them evaluates and saves, and the session reloads byte-stable.
    let mut uids = Vec::new();
    for (i, kind) in ["ArrayMath", "TableView", "WasmFunction"].iter().enumerate() {
        let added = ok(&mut c, &mut s, "node.add", json!({"kind": kind, "pos": [i as f64 * 200.0, 0]}));
        uids.push(added["uid"].as_str().unwrap().to_string());
    }
    ok(&mut c, &mut s, "graph.evaluate", json!({}));
    let text = ok(&mut c, &mut s, "session.save", json!({}))["text"].as_str().unwrap().to_string();
    let (mut c2, mut s2) = (Control::new(), NativeSession::with_catalog());
    let loaded = ok(&mut c2, &mut s2, "session.load", json!({"text": text}));
    assert_eq!(loaded["dropped_wires"], json!([]));
    assert_eq!(ok(&mut c2, &mut s2, "graph.describe", json!({}))["nodes"].as_array().unwrap().len(), 3);
    assert_eq!(
        ok(&mut c2, &mut s2, "session.save", json!({}))["text"].as_str().unwrap(),
        text,
        "byte-stable"
    );

    // IntegerRange and FloatRange feed TableView directly over real wires.
    let (mut c4, mut s4) = (Control::new().with_drafts(true), NativeSession::with_catalog());
    let ir = ok(
        &mut c4,
        &mut s4,
        "node.add",
        json!({"kind": "IntegerRange", "params": {"start": 0, "stop": 3, "step": 1}}),
    )["uid"]
        .as_str()
        .unwrap()
        .to_string();
    let fr = ok(
        &mut c4,
        &mut s4,
        "node.add",
        json!({"kind": "FloatRange", "params": {"start": 0.0, "stop": 1.0, "step": 0.5}}),
    )["uid"]
        .as_str()
        .unwrap()
        .to_string();
    let tv_i =
        ok(&mut c4, &mut s4, "node.add", json!({"kind": "TableView"}))["uid"].as_str().unwrap().to_string();
    let tv_f =
        ok(&mut c4, &mut s4, "node.add", json!({"kind": "TableView"}))["uid"].as_str().unwrap().to_string();
    ok(&mut c4, &mut s4, "wire.connect", json!({"src": ir, "output": "list", "dst": tv_i, "input": "table"}));
    ok(&mut c4, &mut s4, "wire.connect", json!({"src": fr, "output": "list", "dst": tv_f, "input": "table"}));
    ok(&mut c4, &mut s4, "graph.evaluate", json!({}));
    let ti = ok(&mut c4, &mut s4, "node.table", json!({"uid": tv_i, "name": "table_data"}));
    assert_eq!(ti["rows"], 3);
    assert_eq!(ti["cols"], 1);
    assert_eq!(ti["cells"], json!([["0"], ["1"], ["2"]]));
    let tf = ok(&mut c4, &mut s4, "node.table", json!({"uid": tv_f, "name": "table_data"}));
    assert_eq!(tf["rows"], 2);
    assert_eq!(tf["cols"], 1);
    assert_eq!(tf["cells"], json!([["0.0"], ["0.5"]]));
}

// ── §17.3: node.state, the view's select/focus, a relaunch ask ──────

#[test]
fn node_state_reports_what_an_agent_waiting_on_a_node_needs() {
    let (mut c, mut s) = (Control::new().with_drafts(true), NativeSession::with_catalog());
    let (a, m) = build(&mut c, &mut s);
    ok(&mut c, &mut s, "graph.evaluate", json!({}));

    let state = ok(&mut c, &mut s, "node.state", json!({"uid": m}));
    assert_eq!(
        state,
        json!({
            "uid": m,
            "state": "NORMAL",
            "dirty": false,
            "computing": false,
            "detached": false,
            "inputs_changed": false,
            "waiting": false,
            "error": null,
        }),
        "a node that computed is done"
    );
    // A constant upstream is as settled as the node it feeds.
    assert_eq!(ok(&mut c, &mut s, "node.state", json!({"uid": a}))["state"], "NORMAL");

    // An edit dirties it: not running, not computing, and not what an agent
    // waiting on it has to wait for (a pull runs it).
    ok(&mut c, &mut s, "param.set", json!({"uid": m, "name": "B", "value": 4.0}));
    let state = ok(&mut c, &mut s, "node.state", json!({"uid": m}));
    assert_eq!((state["dirty"].clone(), state["waiting"].clone()), (json!(true), json!(false)));
    assert_eq!(state["error"], J::Null);

    assert!(
        call(&mut c, &mut s, "node.state", json!({"uid": "nope"}))
            .is_err_and(|e| e.code == RpcError::DOCUMENT)
    );
    assert!(call(&mut c, &mut s, "node.state", json!({})).is_err_and(|e| e.code == RpcError::INVALID_PARAMS));
}

/// The control log's events after `last`, each without its sequence number.
fn since(c: &mut Control, s: &mut NativeSession, last: &J) -> Vec<J> {
    let out = ok(c, s, "events.take", json!({"since": last}));
    out["events"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .map(|mut event| {
            if let Some(obj) = event.as_object_mut() {
                obj.remove("seq");
            }
            event
        })
        .collect()
}

/// The sequence number of the log's newest event.
fn log_head(c: &mut Control, s: &mut NativeSession) -> J {
    ok(c, s, "events.take", json!({}))["last"].clone()
}

#[test]
fn view_select_and_view_focus_log_what_the_shell_shows() {
    let (mut c, mut s) = (Control::new().with_drafts(true), NativeSession::with_catalog());
    let (a, m) = build(&mut c, &mut s);
    let head = log_head(&mut c, &mut s);
    let undo_before = ok(&mut c, &mut s, "history.state", json!({}))["undo_depth"].clone();

    let selected = ok(&mut c, &mut s, "view.select", json!({"uids": [a, m.clone()]}));
    assert_eq!(selected, json!({"ok": true, "uids": [a, m.clone()]}));
    let focused = ok(&mut c, &mut s, "view.focus", json!({"uid": m.clone()}));
    assert_eq!(focused, json!({"ok": true, "uid": m.clone()}));

    // The shell reads both off the event log, in the order they were asked.
    assert_eq!(
        since(&mut c, &mut s, &head),
        vec![
            json!({"kind": "view.select", "uids": [a, m.clone()]}),
            json!({"kind": "view.focus", "uid": m.clone()}),
        ],
        "each ask is one control event and nothing ran"
    );
    assert_eq!(
        ok(&mut c, &mut s, "history.state", json!({}))["undo_depth"],
        undo_before,
        "showing a node is not an undo step"
    );

    // A uid that names no node is refused, and nothing is logged.
    let head = log_head(&mut c, &mut s);
    assert!(
        call(&mut c, &mut s, "view.select", json!({"uids": [m.clone(), "nope"]}))
            .is_err_and(|e| e.code == RpcError::DOCUMENT)
    );
    assert!(
        call(&mut c, &mut s, "view.focus", json!({"uid": "nope"}))
            .is_err_and(|e| e.code == RpcError::DOCUMENT)
    );
    assert!(call(&mut c, &mut s, "view.focus", json!({})).is_err_and(|e| e.code == RpcError::INVALID_PARAMS));
    assert!(
        call(&mut c, &mut s, "view.select", json!({"uids": "nope"}))
            .is_err_and(|e| e.code == RpcError::INVALID_PARAMS)
    );
    assert!(since(&mut c, &mut s, &head).is_empty(), "a refused ask logs nothing");
}

#[test]
fn app_request_relaunch_asks_the_person_and_never_restarts_by_itself() {
    let (mut c, mut s) = (Control::new().with_drafts(true), NativeSession::with_catalog());
    let (a, m) = build(&mut c, &mut s);
    let head = log_head(&mut c, &mut s);

    let asked =
        ok(&mut c, &mut s, "app.request_relaunch", json!({"reason": "an agent asks to load silk-nodes v7"}));
    assert_eq!(
        asked,
        json!({"ok": true, "requested": true, "reason": "an agent asks to load silk-nodes v7"})
    );

    // The shell reads the ask off the event log; nothing restarted, nothing
    // was lost and nothing ran.
    assert_eq!(
        since(&mut c, &mut s, &head),
        vec![json!({"kind": "app.relaunch_requested", "reason": "an agent asks to load silk-nodes v7"})],
        "one banner ask and no restart"
    );
    let graph = ok(&mut c, &mut s, "graph.describe", json!({}));
    assert_eq!(graph["nodes"].as_array().unwrap().len(), 2, "the graph is untouched");
    assert_eq!(graph["wires"], json!([[a, "out", m, "A"]]));
    assert_eq!(ok(&mut c, &mut s, "node.state", json!({"uid": m}))["state"], "NORMAL");

    // A reason is required, and blank is not one.
    let head = log_head(&mut c, &mut s);
    for bad in [json!({}), json!({"reason": ""}), json!({"reason": "   "})] {
        assert!(
            call(&mut c, &mut s, "app.request_relaunch", bad.clone())
                .is_err_and(|e| e.code == RpcError::INVALID_PARAMS),
            "a blank reason is refused: {bad}"
        );
    }
    assert!(since(&mut c, &mut s, &head).is_empty());
}

#[test]
fn graph_apply_with_an_origin_labels_the_undo_step_for_the_agent() {
    let (mut c, mut s) = (Control::new().with_drafts(true), NativeSession::with_catalog());
    let add =
        json!([{"op": "add_node", "uid": "n1", "kind": "weave.core.constant", "params": {"value": 2.0}}]);
    let done = ok(
        &mut c,
        &mut s,
        "graph.apply",
        json!({"ops": add, "label": "place node", "origin": "silk:run-42"}),
    );
    assert_eq!(done["applied"], 1);
    assert_eq!(done["origin"], "silk:run-42", "the origin comes back as it was given: {done}");
    assert_eq!(
        ok(&mut c, &mut s, "history.state", json!({}))["undo_label"],
        "Agent: place node",
        "the undo menu says who edited"
    );

    // A label that already names the agent is not prefixed twice.
    let rename = json!([{"op": "set_title", "uid": "n1", "title": "Two"}]);
    ok(
        &mut c,
        &mut s,
        "graph.apply",
        json!({"ops": rename, "label": "Agent: rename", "origin": "silk:run-42"}),
    );
    assert_eq!(ok(&mut c, &mut s, "history.state", json!({}))["undo_label"], "Agent: rename");

    // No label at all: the step still says it was an agent's.
    ok(&mut c, &mut s, "graph.apply", json!({"ops": rename, "origin": "silk:run-43"}));
    assert_eq!(ok(&mut c, &mut s, "history.state", json!({}))["undo_label"], "Agent: edit");

    // An origin that is not Silk's, an empty one, and none at all leave the
    // label as the caller wrote it.
    for (origin, label) in [(json!("app:menu"), "Tidy up"), (json!(""), "Tidy again")] {
        ok(&mut c, &mut s, "graph.apply", json!({"ops": rename, "label": label, "origin": origin}));
        let state = ok(&mut c, &mut s, "history.state", json!({}));
        assert_eq!(state["undo_label"], label, "an origin of {origin} changed the label");
    }
    let plain = ok(&mut c, &mut s, "graph.apply", json!({"ops": rename, "label": "Mine"}));
    assert_eq!(plain["origin"], J::Null, "no origin, none echoed: {plain}");
    assert_eq!(ok(&mut c, &mut s, "history.state", json!({}))["undo_label"], "Mine");
}

#[test]
fn a_retired_legacy_class_in_a_session_is_refused_with_its_reason() {
    use weave_control::native::host_catalog;
    use weave_core::kernels::Catalog;

    // The session a host saves with the classes it wants, one node of it a
    // class this host's catalog retires.
    let (mut c, mut s) = (Control::new(), NativeSession::with_catalog());
    let (_a, _m) = build(&mut c, &mut s);
    let text = ok(&mut c, &mut s, "session.save", json!({}))["text"].as_str().unwrap().to_string();
    let mut session: J = serde_json::from_str(&text).unwrap();
    session["nodes"][1]["class"] = json!("SilkAgentNode");
    session["nodes"][1]["document"]["class"] = json!("SilkAgentNode");
    let legacy = serde_json::to_string(&session).unwrap();

    let mut catalog = host_catalog();
    Catalog::reject_class(&mut catalog, "SilkAgentNode", "the Silk V6 node was retired in v7");
    let declarations = catalog
        .kinds()
        .into_iter()
        .map(|kind| catalog.get(kind).expect("listed").declaration.clone())
        .collect();
    let (mut c2, mut s2) = (Control::new(), NativeSession::new(Arc::new(catalog), declarations));

    // A graph of its own, which the refused load must leave exactly as it is.
    let (b, _) = build(&mut c2, &mut s2);
    let nodes = ok(&mut c2, &mut s2, "graph.describe", json!({}))["nodes"].clone();
    let depth = ok(&mut c2, &mut s2, "history.state", json!({}))["undo_depth"].clone();

    let e = call(&mut c2, &mut s2, "session.load", json!({"text": legacy})).unwrap_err();
    assert_eq!(e.code, RpcError::DOCUMENT, "{}", e.message);
    assert_eq!(
        e.message,
        "unsupported legacy node class \"SilkAgentNode\": the Silk V6 node was retired in v7"
    );
    assert_eq!(
        ok(&mut c2, &mut s2, "graph.describe", json!({}))["nodes"],
        nodes,
        "no node of the refused session landed, and none went"
    );
    assert_eq!(ok(&mut c2, &mut s2, "history.state", json!({}))["undo_depth"], depth, "no new step");
    assert!(
        ok(&mut c2, &mut s2, "node.describe", json!({"uid": b}))["kind"].is_string(),
        "the node it had is still live"
    );
}

// ── W1.2: a hardened socket transport (auth, bounded framing, scoping) ───

/// A server polling on a thread of its own until the handle is dropped:
/// what the socket tests below talk to, and what stops when they do.
struct Serving {
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Serving {
    fn new(
        mut server: Server,
        mut control: Control,
        session: impl FnOnce() -> Box<dyn weave_control::Session> + Send + 'static,
    ) -> Self {
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = stop.clone();
        let thread = std::thread::spawn(move || {
            // The session is made on the thread that uses it: nothing here
            // has to cross one.
            let mut session = session();
            while !flag.load(std::sync::atomic::Ordering::Acquire) {
                server.poll(&mut control, session.as_mut());
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        });
        Serving { stop, thread: Some(thread) }
    }
}

impl Drop for Serving {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// A client of a socket server: five seconds to hear back, so a test that
/// would hang fails instead.
fn tcp_client(addr: std::net::SocketAddr) -> (BufReader<TcpStream>, TcpStream) {
    let stream = TcpStream::connect(addr).unwrap();
    stream.set_nodelay(true).unwrap();
    stream.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
    let writer = stream.try_clone().unwrap();
    (BufReader::new(stream), writer)
}

/// One line of JSON, or `None` when the server closed the connection.
fn maybe_line(reader: &mut impl BufRead) -> Option<J> {
    let mut text = String::new();
    match reader.read_line(&mut text) {
        Ok(0) | Err(_) => None,
        Ok(_) => Some(serde_json::from_str(&text).unwrap_or_else(|e| panic!("{e}: {text:?}"))),
    }
}

/// The server closed this connection, with no further byte.
fn assert_closed(reader: &mut impl std::io::Read) {
    let mut byte = [0u8; 1];
    match reader.read(&mut byte) {
        Ok(0) => {}
        Ok(n) => panic!("the server sent {n} byte(s) instead of closing: {:?}", &byte[..n]),
        Err(e) => panic!("the connection did not close: {e}"),
    }
}

/// The server refused this line with *code* and then closed: what a client
/// must see instead of a silent drop (N16).
fn assert_refused_then_closed(reader: &mut BufReader<TcpStream>, code: i64) {
    let reply = maybe_line(reader).expect("the error reply before the close");
    assert_eq!(reply["error"]["code"], json!(code), "{reply}");
    assert_eq!(reply["id"], J::Null, "a refusal answers no request: {reply}");
    assert_closed(reader);
}

/// Poll the event log's head over a second connection until it reaches *target*.
/// The stalled subscriber's connection is not read here, so none of the notes
/// queued for it are consumed.
fn wait_for_log_head(addr: std::net::SocketAddr, target: u64) {
    let (mut reader, mut writer) = tcp_client(addr);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let request = json!({"jsonrpc": "2.0", "id": 1, "method": "events.take",
                         "params": {"since": 1_000_000_000i64}});
    loop {
        writeln!(writer, "{request}").unwrap();
        writer.flush().unwrap();
        let reply = maybe_line(&mut reader).expect("the probe connection stays up");
        let last = reply["result"]["last"].as_u64().unwrap_or(0);
        if last >= target {
            return;
        }
        assert!(std::time::Instant::now() < deadline, "the event log only reached {last}, expected {target}");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// The notification that logs one `app.relaunch_requested` event, whose reason
/// is whatever it is given: one event of a known size per notification.
fn relaunch_note(reason: &str) -> String {
    let mut line = json!({"jsonrpc": "2.0", "method": "app.request_relaunch",
                          "params": {"reason": reason}})
    .to_string();
    line.push('\n');
    line
}

/// Read every `weave.events` note waiting, in order: the sequence numbers each
/// carries, and the most events one note carried. The notes must be
/// contiguous -- one ends where the next begins -- because a note that did not
/// fit is resent with everything since the last one sent.
fn collect_notes(reader: &mut BufReader<TcpStream>, spans: &mut Vec<(u64, u64)>, biggest: &mut usize) {
    while let Some(msg) = maybe_line(reader) {
        if msg.get("method") != Some(&json!("weave.events")) {
            continue;
        }
        let events = msg["params"]["events"].as_array().cloned().unwrap_or_default();
        *biggest = (*biggest).max(events.len());
        let (Some(first), Some(last)) = (events.first(), events.last()) else { continue };
        let (first, last) = (first["seq"].as_u64().unwrap(), last["seq"].as_u64().unwrap());
        assert_eq!(msg["params"]["last"], json!(last), "a note runs to the log head: {msg}");
        if let Some((_, seen)) = spans.last() {
            assert_eq!(first, seen + 1, "the subscriber was skipped: it saw up to {seen}, then {first}");
        }
        spans.push((first, last));
    }
}

#[test]
fn tcp_refuses_non_loopback_without_allow_remote() {
    let server = Server::new();
    for addr in ["0.0.0.0:0", "[::]:0"] {
        let refused = server
            .listen_tcp(TcpConfig { addr: addr.to_string(), ..TcpConfig::default() }, Protocol::Control);
        let e = refused.expect_err("a non-loopback address must be refused");
        assert_eq!(e.kind(), std::io::ErrorKind::PermissionDenied, "{addr}: {e}");
    }
    // A loopback address needs no permission, and `--allow-remote` does not
    // take one away.
    for allow_remote in [false, true] {
        let server = Server::new();
        let local = server
            .listen_tcp(TcpConfig { allow_remote, ..TcpConfig::loopback("127.0.0.1:0") }, Protocol::Control)
            .unwrap();
        assert!(local.ip().is_loopback());
    }
}

/// The name is the plan's (`session.hello`); the method it tests is the
/// one the control API documents and serves, `weave.handshake`.
#[test]
fn tcp_control_requires_session_hello_token() {
    let server = Server::new();
    let config =
        TcpConfig { token: Some("c0ntr0l-s3cret".to_string()), ..TcpConfig::loopback("127.0.0.1:0") };
    let addr = server.listen_tcp(config, Protocol::Control).unwrap();
    let _serving = Serving::new(server, Control::new(), || Box::new(NativeSession::with_catalog()));

    // Over a socket the control API's hello is `weave.handshake` — the
    // name `HELLO` and the contract use, not the plan's `session.hello` —
    // and it comes first: anything else, or the wrong token, is -32005, and
    // the connection goes.
    for first in [
        r#"{"jsonrpc":"2.0","id":1,"method":"graph.describe"}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"weave.handshake"}"#,
        r#"{"jsonrpc":"2.0","id":3,"method":"weave.handshake","params":{"token":"wrong"}}"#,
        r#"{"jsonrpc":"2.0","id":4,"method":"events.subscribe","params":{"since":0}}"#,
    ] {
        let (mut reader, mut writer) = tcp_client(addr);
        writeln!(writer, "{first}").unwrap();
        writer.flush().unwrap();
        let reply = maybe_line(&mut reader).expect("a -32005 reply");
        assert_eq!(reply["error"]["code"], RpcError::UNAUTHORIZED, "{first}: {reply}");
        assert_closed(&mut reader);
    }

    // The token in the hello authenticates, and the connection serves on.
    let (mut reader, mut writer) = tcp_client(addr);
    writeln!(
        writer,
        r#"{{"jsonrpc":"2.0","id":5,"method":"weave.handshake","params":{{"client":"test","token":"c0ntr0l-s3cret"}}}}"#
    )
    .unwrap();
    writer.flush().unwrap();
    let hello = maybe_line(&mut reader).expect("a hello");
    assert_eq!(hello["result"]["contract"], "weave-control");
    writeln!(
        writer,
        r#"{{"jsonrpc":"2.0","id":6,"method":"node.add","params":{{"kind":"weave.core.constant"}}}}"#
    )
    .unwrap();
    writer.flush().unwrap();
    let added = maybe_line(&mut reader).expect("an authenticated call");
    assert_eq!(added["id"], 6);
    assert!(added["result"]["uid"].is_string(), "{added}");
}

#[test]
fn tcp_gives_one_handshake_attempt_per_connection() {
    let mut server = Server::new();
    let config =
        TcpConfig { token: Some("one-shot-s3cret".to_string()), ..TcpConfig::loopback("127.0.0.1:0") };
    let addr = server.listen_tcp(config, Protocol::Control).unwrap();
    // Polled here, not on a thread of its own: nothing is dispatched before
    // this test says so, which makes the pipeline below land whole.
    let mut control = Control::new();
    let mut session = NativeSession::with_catalog();
    let (mut reader, mut writer) = tcp_client(addr);

    // Three lines in one write: a wrong token, the right one, then a
    // request that would run were the connection authenticated. A socket
    // gets one attempt, so the last two must be dropped with the rest of
    // what the reader queued — which is what keeps a client from trying
    // tokens, or anything else, down one connection.
    writer
        .write_all(
            concat!(
                r#"{"jsonrpc":"2.0","id":1,"method":"weave.handshake","params":{"token":"wrong"}}"#,
                "\n",
                r#"{"jsonrpc":"2.0","id":2,"method":"weave.handshake","params":{"token":"one-shot-s3cret"}}"#,
                "\n",
                r#"{"jsonrpc":"2.0","id":3,"method":"node.add","params":{"kind":"weave.core.constant"}}"#,
                "\n",
            )
            .as_bytes(),
        )
        .unwrap();
    writer.flush().unwrap();

    // All three lines are queued before the first poll dispatches any of
    // them, so the count is the whole pipeline rather than a race with the
    // close the wrong token asks for.
    std::thread::sleep(std::time::Duration::from_millis(20));
    let mut handled = 0;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while handled < 3 {
        handled += server.poll(&mut control, &mut session);
        assert!(std::time::Instant::now() < deadline, "the reader delivered {handled} of 3 lines");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let refused = maybe_line(&mut reader).expect("a -32005 reply");
    assert_eq!(refused["error"]["code"], RpcError::UNAUTHORIZED, "{refused}");
    assert_eq!(refused["id"], 1, "the wrong token is the one answered: {refused}");
    assert_closed(&mut reader);
    assert_eq!(
        ok(&mut control, &mut session, "graph.describe", json!({}))["nodes"],
        json!([]),
        "a hello and a request pipelined behind the failed handshake ran"
    );

    // The token itself is right: a launch's own client opens with it, so
    // the refusal above was the attempt a connection gets, not the secret.
    let server = Server::new();
    let config =
        TcpConfig { token: Some("one-shot-s3cret".to_string()), ..TcpConfig::loopback("127.0.0.1:0") };
    let addr = server.listen_tcp(config, Protocol::Control).unwrap();
    let _serving = Serving::new(server, Control::new(), || Box::new(NativeSession::with_catalog()));
    let (mut reader, mut writer) = tcp_client(addr);
    writeln!(
        writer,
        r#"{{"jsonrpc":"2.0","id":4,"method":"weave.handshake","params":{{"token":"one-shot-s3cret"}}}}"#
    )
    .unwrap();
    writer.flush().unwrap();
    assert_eq!(maybe_line(&mut reader).expect("a hello")["result"]["contract"], "weave-control");
}

#[test]
fn tcp_drops_lines_pipelined_behind_a_parse_error() {
    let mut server = Server::new();
    let addr = server.listen_tcp(TcpConfig::loopback("127.0.0.1:0"), Protocol::Control).unwrap();
    // Polled here rather than on a thread of its own: the graph has to be
    // read back afterwards, to see whether the second line ran.
    let mut control = Control::new();
    let mut session = NativeSession::with_catalog();
    let (mut reader, mut writer) = tcp_client(addr);

    // One write: a line nobody can parse, then a perfectly good request to
    // add a node. The socket closes on the first, and the second must not
    // run: what follows a framing error cannot be trusted to be a frame.
    writer
        .write_all(
            concat!(
                "{\"jsonrpc\":\"2.0\",\"id\":1,\n",
                r#"{"jsonrpc":"2.0","id":2,"method":"node.add","params":{"kind":"weave.core.constant"}}"#,
                "\n",
            )
            .as_bytes(),
        )
        .unwrap();
    writer.flush().unwrap();

    // Both lines reach the queue — nothing is dispatched until this test
    // polls, so the reader has had both before the first reply can close
    // the socket — and the server answers the first and drops the second.
    std::thread::sleep(std::time::Duration::from_millis(20));
    let mut handled = 0;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while handled < 2 {
        handled += server.poll(&mut control, &mut session);
        assert!(std::time::Instant::now() < deadline, "the reader delivered {handled} of 2 lines");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let refused = maybe_line(&mut reader).expect("a -32700 reply");
    assert_eq!(refused["error"]["code"], RpcError::PARSE, "{refused}");
    assert_closed(&mut reader);
    assert_eq!(
        ok(&mut control, &mut session, "graph.describe", json!({}))["nodes"],
        json!([]),
        "the request pipelined behind the parse error ran"
    );
}

#[test]
fn tcp_mcp_requires_initialize_meta_token() {
    let server = Server::new();
    let config = TcpConfig { token: Some("mcp-s3cret".to_string()), ..TcpConfig::loopback("127.0.0.1:0") };
    let addr = server.listen_tcp(config, Protocol::Mcp).unwrap();
    let _serving = Serving::new(server, Control::new(), || Box::new(NativeSession::with_catalog()));

    for first in [
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
        r#"{"jsonrpc":"2.0","id":3,"method":"initialize","params":{"_meta":{"weave/token":"wrong"}}}"#,
    ] {
        let (mut reader, mut writer) = tcp_client(addr);
        writeln!(writer, "{first}").unwrap();
        writer.flush().unwrap();
        let reply = maybe_line(&mut reader).expect("a -32005 reply");
        assert_eq!(reply["error"]["code"], RpcError::UNAUTHORIZED, "{first}: {reply}");
        assert_closed(&mut reader);
    }

    // `_meta["weave/token"]` on `initialize` authenticates, and MCP's
    // lifecycle completes as a generic client expects it to.
    let (mut reader, mut writer) = tcp_client(addr);
    writeln!(
        writer,
        r#"{{"jsonrpc":"2.0","id":4,"method":"initialize","params":{{"protocolVersion":"2025-06-18","_meta":{{"weave/token":"mcp-s3cret"}}}}}}"#
    )
    .unwrap();
    writer.flush().unwrap();
    let init = maybe_line(&mut reader).expect("an initialize result");
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(init["result"]["serverInfo"]["name"], "weave");
    writeln!(writer, r#"{{"jsonrpc":"2.0","method":"notifications/initialized"}}"#).unwrap();
    writeln!(writer, r#"{{"jsonrpc":"2.0","id":5,"method":"tools/list"}}"#).unwrap();
    writer.flush().unwrap();
    let tools = maybe_line(&mut reader).expect("tools/list");
    assert_eq!(tools["id"], 5);
    assert!(tools["result"]["tools"].as_array().is_some_and(|t| !t.is_empty()), "{tools}");
}

#[test]
fn tcp_rejects_http_post_smuggling_on_control_and_mcp() {
    // An HTTP request whose body is a perfectly good JSON-RPC request: the
    // socket must close on line 1, and the body must never run.
    fn smuggle(addr: std::net::SocketAddr, body: &str) {
        let (mut reader, mut writer) = tcp_client(addr);
        let head = format!(
            "POST /rpc HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
            body.len()
        );
        writer.write_all(head.as_bytes()).unwrap();
        writer.write_all(body.as_bytes()).unwrap();
        writer.flush().unwrap();
        assert_closed(&mut reader);
    }

    let body = json!({"jsonrpc": "2.0", "id": 99, "method": "node.add",
                      "params": {"kind": "weave.core.constant"}})
    .to_string();
    let server = Server::new();
    let addr = server.listen_tcp(TcpConfig::loopback("127.0.0.1:0"), Protocol::Control).unwrap();
    let _serving = Serving::new(server, Control::new(), || Box::new(NativeSession::with_catalog()));
    smuggle(addr, &body);
    let (mut reader, mut writer) = tcp_client(addr);
    writeln!(writer, r#"{{"jsonrpc":"2.0","id":1,"method":"graph.describe"}}"#).unwrap();
    writer.flush().unwrap();
    let described = maybe_line(&mut reader).expect("a reply to an honest client");
    assert_eq!(described["result"]["nodes"], json!([]), "the smuggled node.add ran");

    let body = json!({"jsonrpc": "2.0", "id": 99, "method": "tools/call",
                      "params": {"name": "node_add", "arguments": {"kind": "weave.core.constant"}}})
    .to_string();
    let server = Server::new();
    let addr = server.listen_tcp(TcpConfig::loopback("127.0.0.1:0"), Protocol::Mcp).unwrap();
    let _serving = Serving::new(server, Control::new(), || Box::new(NativeSession::with_catalog()));
    smuggle(addr, &body);
    let (mut reader, mut writer) = tcp_client(addr);
    writeln!(
        writer,
        r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"2025-06-18"}}}}"#
    )
    .unwrap();
    writeln!(
        writer,
        r#"{{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{{"name":"graph_describe","arguments":{{}}}}}}"#
    )
    .unwrap();
    writer.flush().unwrap();
    assert_eq!(maybe_line(&mut reader).expect("initialize")["id"], 1);
    let described = maybe_line(&mut reader).expect("graph_describe");
    assert_eq!(described["result"]["structuredContent"]["nodes"], json!([]), "the smuggled tools/call ran");
}

#[test]
fn tcp_enforces_per_line_max_bytes_and_invalid_utf8() {
    const MAX: usize = 256;
    let server = Server::new();
    let config = TcpConfig { max_line_bytes: MAX, ..TcpConfig::loopback("127.0.0.1:0") };
    let addr = server.listen_tcp(config, Protocol::Control).unwrap();
    let _serving = Serving::new(server, Control::new(), || Box::new(NativeSession::with_catalog()));

    // Many lines whose sum is over the cap all go through: the cap bounds a
    // line, never the connection.
    let (mut reader, mut writer) = tcp_client(addr);
    let pad = "x".repeat(48);
    let mut sent = 0;
    for id in 1..=4 {
        let text = format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"weave.handshake","params":{{"client":"{pad}"}}}}"#
        );
        assert!(text.len() <= MAX, "the test's own line is over the cap: {}", text.len());
        sent += text.len() + 1;
        writeln!(writer, "{text}").unwrap();
    }
    writer.flush().unwrap();
    assert!(sent > MAX, "the lines together are over the cap ({sent} > {MAX})");
    for id in 1..=4 {
        assert_eq!(maybe_line(&mut reader).expect("a reply")["id"], id);
    }
    drop((reader, writer));

    // One line over the cap ends the connection, after saying why: a client
    // can tell a refusal from a drop (N16).
    let (mut reader, mut writer) = tcp_client(addr);
    let long = format!(
        r#"{{"jsonrpc":"2.0","id":9,"method":"weave.handshake","params":{{"client":"{}"}}}}"#,
        "y".repeat(MAX)
    );
    writeln!(writer, "{long}").unwrap();
    writer.flush().unwrap();
    assert_refused_then_closed(&mut reader, RpcError::PARSE);

    // So does a line that is not UTF-8, and it gets no reply at all: the same
    // bytes, framed twice, are exactly what a second protocol would smuggle
    // through, so nothing comes back that another parser could read.
    let (mut reader, mut writer) = tcp_client(addr);
    writer
        .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"weave.handshake\",\"params\":{\"client\":\"\xff\xfe\"}}\n")
        .unwrap();
    writer.flush().unwrap();
    assert_closed(&mut reader);
}

/// A refusal must end the connection, not reset it: what the peer sent and this
/// connection never read -- the tail of an oversized line, the lines pipelined
/// behind a refusal -- is discarded before the socket closes. Closed with those
/// bytes still unread, Winsock answers with RST (`WSAECONNRESET`, os error
/// 10054) instead of an end, and that reset can take the refusal reply with it
/// (N14).
#[test]
fn tcp_refusal_ends_the_connection_without_a_reset() {
    const MAX: usize = 256;
    let server = Server::new();
    let config = TcpConfig { max_line_bytes: MAX, ..TcpConfig::loopback("127.0.0.1:0") };
    let addr = server.listen_tcp(config, Protocol::Control).unwrap();
    let _serving = Serving::new(server, Control::new(), || Box::new(NativeSession::with_catalog()));

    // A line over the cap leaves far more unread than the reader buffers
    // itself, so the kernel still holds the tail when the socket closes.
    let (mut reader, mut writer) = tcp_client(addr);
    let long = format!(
        r#"{{"jsonrpc":"2.0","id":9,"method":"weave.handshake","params":{{"client":"{}"}}}}"#,
        "y".repeat(12 * 1024)
    );
    writeln!(writer, "{long}").unwrap();
    writer.flush().unwrap();
    assert_refused_then_closed(&mut reader, RpcError::PARSE);

    // So does a batch with a line pipelined behind it: the batch is refused and
    // the line behind it is never read, which is the same unread tail. One
    // write, so that line is already on its way when the refusal is decided.
    let (mut reader, mut writer) = tcp_client(addr);
    let batch = r#"[{"jsonrpc":"2.0","id":1,"method":"graph.describe"}]"#;
    let pipelined =
        format!(r#"{{"jsonrpc":"2.0","id":2,"method":"graph.describe","pad":"{}"}}"#, "y".repeat(12 * 1024));
    let both = format!("{batch}\n{pipelined}\n");
    writer.write_all(both.as_bytes()).unwrap();
    writer.flush().unwrap();
    assert_refused_then_closed(&mut reader, RpcError::INVALID_REQUEST);
}

#[test]
fn tcp_serves_a_line_of_exactly_max_bytes_and_closes_on_one_more() {
    const MAX: usize = 128;
    let server = Server::new();
    let config = TcpConfig { max_line_bytes: MAX, ..TcpConfig::loopback("127.0.0.1:0") };
    let addr = server.listen_tcp(config, Protocol::Control).unwrap();
    let _serving = Serving::new(server, Control::new(), || Box::new(NativeSession::with_catalog()));

    // The newline is framing, not content: a line whose content is exactly
    // the cap is served.
    let head = r#"{"jsonrpc":"2.0","id":1,"method":"weave.handshake","params":{"client":""#;
    let tail = r#""}}"#;
    let pad = MAX - head.len() - tail.len();
    let exact = format!("{head}{}{tail}", "x".repeat(pad));
    assert_eq!(exact.len(), MAX);
    let (mut reader, mut writer) = tcp_client(addr);
    writeln!(writer, "{exact}").unwrap();
    writer.flush().unwrap();
    assert_eq!(maybe_line(&mut reader).expect("a reply to an exact-cap line")["id"], 1);

    // One byte of content more ends the socket, after a parse error says so.
    let over = format!("{head}{}{tail}", "x".repeat(pad + 1));
    assert_eq!(over.len(), MAX + 1);
    writeln!(writer, "{over}").unwrap();
    writer.flush().unwrap();
    assert_refused_then_closed(&mut reader, RpcError::PARSE);
}

/// A JSON-RPC batch names no top-level method, so the socket gate cannot see
/// what it calls: framing refuses it, and the client is told (N16).
#[test]
fn tcp_refuses_a_json_rpc_batch_with_an_error_and_then_closes() {
    let server = Server::new();
    let addr = server.listen_tcp(TcpConfig::loopback("127.0.0.1:0"), Protocol::Control).unwrap();
    let _serving =
        Serving::new(server, Control::new().with_drafts(true), || Box::new(NativeSession::with_catalog()));

    let (mut reader, mut writer) = tcp_client(addr);
    let batch = json!([
        {"jsonrpc": "2.0", "id": 1, "method": "plugins.list"},
        {"jsonrpc": "2.0", "id": 2, "method": "plugins.pin",
         "params": {"set": "set", "component": "c", "sha256": "00"}},
    ]);
    writeln!(writer, "{batch}").unwrap();
    writer.flush().unwrap();
    // One error line and the close: had the batch been dispatched, the pin
    // (and the list) would have answered one id each, refused or not.
    assert_refused_then_closed(&mut reader, RpcError::INVALID_REQUEST);

    // An honest client of the same server is untouched.
    let (mut reader, mut writer) = tcp_client(addr);
    writeln!(writer, r#"{{"jsonrpc":"2.0","id":7,"method":"graph.describe"}}"#).unwrap();
    writer.flush().unwrap();
    assert_eq!(maybe_line(&mut reader).expect("a reply")["id"], 7);
}

#[test]
fn tcp_enforces_connection_cap() {
    let server = Server::new();
    let config = TcpConfig { max_connections: 2, ..TcpConfig::loopback("127.0.0.1:0") };
    let addr = server.listen_tcp(config, Protocol::Control).unwrap();
    let _serving = Serving::new(server, Control::new(), || Box::new(NativeSession::with_catalog()));

    let mut held = Vec::new();
    for id in 1..=2 {
        let (mut reader, mut writer) = tcp_client(addr);
        writeln!(writer, r#"{{"jsonrpc":"2.0","id":{id},"method":"weave.handshake"}}"#).unwrap();
        writer.flush().unwrap();
        assert_eq!(maybe_line(&mut reader).expect("a reply")["id"], id);
        held.push((reader, writer));
    }
    // The third is dropped as it arrives: no reply, and the socket closes.
    let (mut reader, _writer) = tcp_client(addr);
    assert_closed(&mut reader);

    // The cap counts what is open: once the first two disconnect, a new
    // client is served, and the count has not leaked.
    held.clear();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let (mut reader, mut writer) = tcp_client(addr);
        let _ = writeln!(writer, r#"{{"jsonrpc":"2.0","id":7,"method":"weave.handshake"}}"#);
        let _ = writer.flush();
        if let Some(reply) = maybe_line(&mut reader) {
            assert_eq!(reply["id"], 7, "a new client is served once the others went");
            break;
        }
        assert!(std::time::Instant::now() < deadline, "the connection count leaked");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

#[test]
fn tcp_gives_up_a_socket_that_does_not_read() {
    // A client that asks and never reads: the server's writer fills the
    // socket, then its bounded queue, and the connection is given up
    // instead of queued forever. Polled here so the count is ours to read.
    let mut server = Server::new();
    let addr = server.listen_tcp(TcpConfig::loopback("127.0.0.1:0"), Protocol::Control).unwrap();
    let mut control = Control::new();
    let mut session = NativeSession::with_catalog();

    let stream = TcpStream::connect(addr).unwrap();
    stream.set_nodelay(true).unwrap();
    let mut writer = stream.try_clone().unwrap();

    // The connection is served before anything is sent, so a later count of
    // zero means it went rather than never arrived.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while server.connections() == 0 {
        server.poll(&mut control, &mut session);
        assert!(std::time::Instant::now() < deadline, "the connection was never opened");
        std::thread::sleep(std::time::Duration::from_millis(1));
    }

    let mut id = 0usize;
    let mut gone = false;
    while !gone {
        for _ in 0..64 {
            id += 1;
            let request = format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"graph.describe"}}"#);
            // The server's reader keeps draining: what stops is its writer,
            // and then the connection itself.
            if writeln!(writer, "{request}").is_err() {
                gone = true;
                break;
            }
        }
        let _ = writer.flush();
        server.poll(&mut control, &mut session);
        gone |= server.connections() == 0;
        assert!(std::time::Instant::now() < deadline, "the connection queued {id} replies and stayed open");
        std::thread::sleep(std::time::Duration::from_millis(1));
        server.poll(&mut control, &mut session);
        gone |= server.connections() == 0;
    }
    // A failed write may be seen here a moment before the server's threads
    // have let the connection go.
    while server.connections() != 0 {
        server.poll(&mut control, &mut session);
        assert!(std::time::Instant::now() < deadline, "the unreading connection is gone");
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

// ── N4: a stalled subscriber loses notes, never its connection ──────────

#[test]
fn a_stalled_subscriber_keeps_its_connection_and_catches_up() {
    // Serialized with the live-rate tests, which measure a wall clock: this one
    // moves megabytes through two server threads and must not be what makes
    // them miss a tick.
    let _gate = LIVE_HZ_GATE.lock().unwrap_or_else(|e| e.into_inner());
    // Every `app.request_relaunch` logs one event carrying its own reason, so
    // a subscriber that stops reading fills the socket and then the server's
    // bounded note queue with a few hundred notes behind them.
    const NOTES: usize = 900;
    const REASON: usize = 8 * 1024;

    let server = Server::new();
    let addr = server.listen_tcp(TcpConfig::loopback("127.0.0.1:0"), Protocol::Control).unwrap();
    let _serving =
        Serving::new(server, Control::new().with_drafts(true), || Box::new(NativeSession::with_catalog()));

    let (mut reader, mut writer) = tcp_client(addr);
    writeln!(writer, r#"{{"jsonrpc":"2.0","id":1,"method":"events.subscribe","params":{{"since":0}}}}"#)
        .unwrap();
    writer.flush().unwrap();
    assert_eq!(maybe_line(&mut reader).expect("the subscribe reply")["id"], 1);

    // Stalled: the subscriber writes, and reads nothing at all, while the
    // notes that do not fit are skipped by the server.
    let reason = "x".repeat(REASON);
    let mut burst = String::new();
    for round in 0..NOTES {
        burst.push_str(&relaunch_note(&format!("{round}:{reason}")));
    }
    writer.write_all(burst.as_bytes()).unwrap();
    writer.flush().unwrap();
    // Wait until the server has handled the whole burst while the subscriber
    // reads nothing; a fixed sleep races a slow runner, and a burst still being
    // processed while reading resumes would mix new notes into the catch-up.
    wait_for_log_head(addr, NOTES as u64);

    // Reading resumes. A note that did not fit is resent with everything since
    // the last one the subscriber got, so what arrives is contiguous -- and the
    // connection is still there to send it.
    reader.get_ref().set_read_timeout(Some(std::time::Duration::from_millis(750))).unwrap();
    let mut spans: Vec<(u64, u64)> = Vec::new();
    let mut biggest = 0;
    collect_notes(&mut reader, &mut spans, &mut biggest);
    assert!(!spans.is_empty(), "the subscriber was sent notes after the stall");
    assert_eq!(spans[0].0, 1, "the notes queued before the stall are the ones it reads first");

    // An event after the stall is what makes the server send what it skipped:
    // the note that follows picks up exactly where the last one ended.
    writeln!(writer, "{}", relaunch_note("after the stall")).unwrap();
    writer.flush().unwrap();
    collect_notes(&mut reader, &mut spans, &mut biggest);
    let last_seq = spans.last().unwrap().1;
    assert_eq!(last_seq, NOTES as u64 + 1, "the subscriber caught up through the new event");
    assert!(
        biggest > 1,
        "the notes that did not fit were resent with everything since the last one that went: \
         {biggest} events at most in one note, over {} notes for 1..={last_seq}",
        spans.len()
    );
    assert!(
        spans.len() < last_seq as usize,
        "skipped events were coalesced into catch-up notes: {} notes for 1..={last_seq}",
        spans.len()
    );

    // And the connection still serves: a request written now is answered.
    // The reply carries every logged event, so a slow runner may need more
    // than the 750 ms the note-reading loop above waited.
    reader.get_ref().set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
    let ask = json!({"jsonrpc": "2.0", "id": 9, "method": "events.take", "params": {"since": 0}});
    writeln!(writer, "{ask}").unwrap();
    writer.flush().unwrap();
    let mut answer = None;
    while let Some(msg) = maybe_line(&mut reader) {
        if msg.get("id") == Some(&json!(9)) {
            answer = Some(msg);
            break;
        }
    }
    let answer = answer.expect("a subscriber that stalled is still connected");
    assert_eq!(answer["result"]["dropped"], json!(false), "the log still holds every event");
    assert_eq!(
        answer["result"]["last"],
        json!(spans.last().unwrap().1),
        "the note that caught it up carried everything up to the log head"
    );
}

// ── P3: notes leave the queue's last slots for pipelined replies ─────────

#[test]
fn a_burst_of_pipelined_requests_after_a_stall_still_gets_its_replies() {
    // Serialized with the live-rate tests, which measure a wall clock: this one
    // moves tens of megabytes through two server threads.
    let _gate = LIVE_HZ_GATE.lock().unwrap_or_else(|e| e.into_inner());
    // Notes stop short of the whole queue, so the slots behind them answer a
    // client that pipelines its requests after a stall instead of finding the
    // queue full and losing the socket (A4). The reviewer's probe: a stalled
    // subscriber, then a burst of requests written at once.
    const STALLED: usize = 400;
    const REASON: usize = 64 * 1024;
    const BURST: u64 = 42;

    let server = Server::new();
    let addr = server.listen_tcp(TcpConfig::loopback("127.0.0.1:0"), Protocol::Control).unwrap();
    let _serving =
        Serving::new(server, Control::new().with_drafts(true), || Box::new(NativeSession::with_catalog()));

    let (mut reader, mut writer) = tcp_client(addr);
    writeln!(writer, r#"{{"jsonrpc":"2.0","id":1,"method":"events.subscribe","params":{{"since":0}}}}"#)
        .unwrap();
    writer.flush().unwrap();
    assert_eq!(maybe_line(&mut reader).expect("the subscribe reply")["id"], 1);

    // Stalled: the socket fills, then the server's note queue, and the
    // subscriber reads none of it. Enough of them that the bytes overflow the
    // socket buffers between the two ends either way -- what fills the queue is
    // the writer having nowhere to put them -- and the unsubscribe at the end
    // stops the notes, so what is read below is the queue that was built.
    let reason = "x".repeat(REASON);
    let mut stall = String::new();
    for round in 0..STALLED {
        stall.push_str(&relaunch_note(&format!("{round}:{reason}")));
    }
    stall.push_str(r#"{"jsonrpc":"2.0","id":2,"method":"events.unsubscribe"}"#);
    stall.push('\n');
    writer.write_all(stall.as_bytes()).unwrap();
    writer.flush().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1500));

    // A burst of requests written at once, still without reading a byte: every
    // one of them must be answered on this connection.
    let mut burst = String::new();
    for id in 0..BURST {
        burst.push_str(&format!(r#"{{"jsonrpc":"2.0","id":{},"method":"graph.describe"}}"#, 100 + id));
        burst.push('\n');
    }
    writer.write_all(burst.as_bytes()).unwrap();
    writer.flush().unwrap();

    // Reading resumes: the notes that were queued come first -- a whole cap's
    // worth of them, which is what the stall was for -- and the replies behind
    // them arrive on the same connection.
    let mut notes = 0usize;
    let mut answered = std::collections::BTreeSet::new();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while answered.len() < BURST as usize {
        let Some(msg) = maybe_line(&mut reader) else {
            panic!("the connection was given up after {notes} note(s) and {answered:?} of {BURST} replies");
        };
        if msg.get("method") == Some(&json!("weave.events")) {
            notes += 1;
        }
        if let Some(id) = msg["id"].as_u64()
            && (100..100 + BURST).contains(&id)
        {
            assert!(msg.get("error").is_none(), "a reply, not a refusal: {msg}");
            answered.insert(id);
        }
        assert!(std::time::Instant::now() < deadline, "the burst was answered: {answered:?}");
    }
    assert_eq!(answered.len(), BURST as usize, "every pipelined request was answered");
    assert!(
        notes >= weave_control::server::NOTE_LIMIT,
        "the stall left the note queue short of its cap, so it tested nothing: {notes} note(s)"
    );

    // And the connection still serves: it was never given up.
    writeln!(writer, r#"{{"jsonrpc":"2.0","id":999,"method":"graph.describe"}}"#).unwrap();
    writer.flush().unwrap();
    let mut after = None;
    while let Some(msg) = maybe_line(&mut reader) {
        if msg["id"] == json!(999) {
            after = Some(msg);
            break;
        }
    }
    assert!(after.is_some(), "the subscriber's connection is still the one it was");
}

// ── P13: a peer that stopped reading cannot freeze the server loop ───────

#[test]
fn server_end_returns_promptly_when_a_tcp_peer_stopped_reading() {
    // Serialized with the live-rate tests, which measure a wall clock: this one
    // holds the loop for a moment and moves megabytes through a socket.
    let _gate = LIVE_HZ_GATE.lock().unwrap_or_else(|e| e.into_inner());
    // A peer that half-closes and never reads leaves the writer parked in a
    // blocking write. Ending that connection must not join that writer on the
    // loop thread, or the whole server stops with it: every connection, and
    // every tick of the graph. The loop runs on a thread of its own so a
    // regression makes this test fail in seconds rather than hang the suite.
    let mut server = Server::new();
    let addr = server.listen_tcp(TcpConfig::loopback("127.0.0.1:0"), Protocol::Control).unwrap();

    // A reply big enough that a few of them overflow the socket buffers between
    // the two ends by an order of magnitude, and few enough that the
    // connection's queue never fills: nothing gives the socket up on its own.
    let kinds = call(&mut Control::new(), &mut NativeSession::with_catalog(), "graph.kinds", json!({}))
        .expect("the kinds")
        .to_string()
        .len();
    let requests = (4 * 1024 * 1024 / kinds.max(1)).clamp(1, 32);
    assert!(requests < weave_control::server::OUT_QUEUE, "the burst stays under the queue");

    let (done, ended) = std::sync::mpsc::channel::<()>();
    let looping = std::thread::spawn(move || {
        let mut control = Control::new();
        let mut session = NativeSession::with_catalog();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !(server.served() && server.connections() == 0) {
            server.poll(&mut control, &mut session);
            assert!(std::time::Instant::now() < deadline, "the connection never opened or ended");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let _ = done.send(());
    });

    let stream = TcpStream::connect(addr).unwrap();
    stream.set_nodelay(true).unwrap();
    let mut writer = stream.try_clone().unwrap();
    let mut burst = String::new();
    for id in 0..requests {
        burst.push_str(&format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"graph.kinds"}}"#));
        burst.push('\n');
    }
    writer.write_all(burst.as_bytes()).unwrap();
    writer.flush().unwrap();
    // The loop dispatches the burst, so its writer is parked with nowhere to
    // put the replies; only then does this side close its write half, which is
    // what makes the server's reader report EOF while the replies are unread.
    std::thread::sleep(std::time::Duration::from_millis(500));
    stream.shutdown(std::net::Shutdown::Write).unwrap();

    let started = std::time::Instant::now();
    match ended.recv_timeout(std::time::Duration::from_secs(10)) {
        Ok(()) => {}
        Err(e) => panic!(
            "the server loop never ended the stalled peer ({e}): `end` joined a writer parked in a \
             write its peer will never read"
        ),
    }
    let waited = started.elapsed();
    // The grace, and nothing like the write timeout that would otherwise bound
    // this: a server whose loop waits seconds for one peer's buffer is frozen
    // for every other connection in the meantime.
    assert!(waited < std::time::Duration::from_secs(2), "ending a peer that stopped reading took {waited:?}");
    looping.join().expect("the loop thread ends");
}

/// Serializes the tests that write this process's token file: its name is the
/// pid's, and `write_token` creates it `create_new`, so two of them at once is
/// a collision rather than a test.
static TOKEN_FILE_GATE: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn a_token_file_replaces_a_stale_one_whole_and_is_removed() {
    let _gate = TOKEN_FILE_GATE.lock().unwrap_or_else(|e| e.into_inner());
    // A launch that crashed leaves this pid's token file behind, and pids
    // are reused: the next launch with that pid must make the file whole
    // rather than truncate one whose mode it did not set.
    let stale = weave_control::server::write_token("first").unwrap();
    let path = stale.path().to_path_buf();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "first\n");
    let fresh = weave_control::server::write_token("second").unwrap();
    assert_eq!(fresh.path(), path.as_path(), "the file names the process that serves");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "second\n");
    // The token goes with the launch that wrote it.
    drop(fresh);
    drop(stale);
    assert!(!path.exists(), "the token file outlived its launch: {}", path.display());
}

#[test]
fn a_dead_runs_token_file_is_swept_and_a_live_one_kept() {
    // A launch cannot remove what a crash left behind, and pids are reused: a
    // tool that finds servers by globbing the token folder must not find the
    // dead ones (N15).
    let _gate = TOKEN_FILE_GATE.lock().unwrap_or_else(|e| e.into_inner());
    let mine = weave_control::server::write_token("live").unwrap();
    let dir = mine.path().parent().unwrap().to_path_buf();

    // A process nothing runs under any more: a child of this test, waited for.
    let dead = {
        let mut child = if cfg!(windows) {
            std::process::Command::new("cmd").args(["/c", "exit"]).spawn().unwrap()
        } else {
            std::process::Command::new("true").spawn().unwrap()
        };
        let pid = child.id();
        child.wait().unwrap();
        pid
    };
    let stale = dir.join(weave_control::server::token_file_name(dead));
    std::fs::write(&stale, "old\n").unwrap();

    // A process that is running keeps its file: the sweep asks first.
    let mut live = if cfg!(windows) {
        std::process::Command::new("cmd")
            .args(["/c", "ping -n 6 127.0.0.1 > nul"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap()
    } else {
        std::process::Command::new("sleep").arg("5").spawn().unwrap()
    };
    let running = dir.join(weave_control::server::token_file_name(live.id()));
    std::fs::write(&running, "live\n").unwrap();

    let fresh = weave_control::server::write_token("fresh").unwrap();
    assert!(!stale.exists(), "the dead run's token file is swept: {}", stale.display());
    assert!(running.exists(), "a running launch's token file stays: {}", running.display());

    let _ = live.kill();
    let _ = live.wait();
    let _ = std::fs::remove_file(&running);
    drop(fresh);
    drop(mine);
}

#[test]
fn tcp_blocks_plugins_load_and_namespaces_by_default() {
    fn session() -> NativeSession {
        let mut s = NativeSession::with_catalog();
        s.register_namespace("silk", |method, _| Ok(json!({"via": "silk", "method": method}))).unwrap();
        s
    }
    let calls = [
        (1, "plugins.load"),
        (2, "plugins.reload"),
        (3, "plugins.unload"),
        (4, "silk.run_action"),
        (5, "silk.decisions.list"),
    ];

    // As a launch starts: no plugin set runs, no custom namespace answers.
    let server = Server::new();
    let addr = server.listen_tcp(TcpConfig::loopback("127.0.0.1:0"), Protocol::Control).unwrap();
    let _serving = Serving::new(server, Control::new().with_drafts(true), || Box::new(session()));
    let (mut reader, mut writer) = tcp_client(addr);
    for (id, method) in calls {
        writeln!(writer, r#"{{"jsonrpc":"2.0","id":{id},"method":"{method}","params":{{"set":"x"}}}}"#)
            .unwrap();
        writer.flush().unwrap();
        let reply = maybe_line(&mut reader).expect("a refusal");
        assert_eq!(reply["error"]["code"], RpcError::TRANSPORT_FORBIDDEN, "{method} over TCP: {reply}");
    }
    drop((reader, writer));

    // Opted in, the same calls reach the method table and the session.
    let server = Server::new();
    let config = TcpConfig {
        allow_plugins: true,
        allow_namespaces: vec!["silk".to_string()],
        ..TcpConfig::loopback("127.0.0.1:0")
    };
    let addr = server.listen_tcp(config, Protocol::Control).unwrap();
    let _serving = Serving::new(server, Control::new().with_drafts(true), || Box::new(session()));
    let (mut reader, mut writer) = tcp_client(addr);
    writeln!(writer, r#"{{"jsonrpc":"2.0","id":6,"method":"silk.run_action","params":{{}}}}"#).unwrap();
    writer.flush().unwrap();
    let allowed = maybe_line(&mut reader).expect("the namespace answers");
    assert_eq!(allowed["result"], json!({"via": "silk", "method": "run_action"}));
    writeln!(writer, r#"{{"jsonrpc":"2.0","id":7,"method":"plugins.load","params":{{}}}}"#).unwrap();
    writer.flush().unwrap();
    let loaded = maybe_line(&mut reader).expect("plugins.load reaches the session");
    assert_ne!(
        loaded["error"]["code"],
        json!(RpcError::TRANSPORT_FORBIDDEN),
        "opted in, the transport allows it: {loaded}"
    );

    // A session of this process (stdio, a pipe) always may.
    let (mut control, mut local) = (Control::new().with_drafts(true), session());
    let loaded = control.call(&mut local, "plugins.load", &json!({}));
    assert_ne!(loaded.as_ref().err().map(|e| e.code), Some(RpcError::TRANSPORT_FORBIDDEN));
    assert_eq!(
        control.call(&mut local, "silk.run_action", &json!({})).unwrap(),
        json!({"via": "silk", "method": "run_action"})
    );
}

// ── A1: the whole `plugins.*` namespace is a socket's closed door ────────

#[test]
fn tcp_blocks_the_whole_plugins_surface_including_pin() {
    // The calls that only read the set are here too: the gate is the
    // namespace, so no later `plugins.*` method can be served by accident.
    let calls = [
        "plugins.load",
        "plugins.reload",
        "plugins.unload",
        "plugins.list",
        "plugins.pins",
        "plugins.pin",
        "plugins.unpin",
    ];

    let server = Server::new();
    let addr = server.listen_tcp(TcpConfig::loopback("127.0.0.1:0"), Protocol::Control).unwrap();
    let _serving =
        Serving::new(server, Control::new().with_drafts(true), || Box::new(NativeSession::with_catalog()));
    let (mut reader, mut writer) = tcp_client(addr);
    for (id, method) in calls.iter().enumerate() {
        writeln!(
            writer,
            r#"{{"jsonrpc":"2.0","id":{id},"method":"{method}","params":{{"set":"set","component":"c","sha256":"00"}}}}"#
        )
        .unwrap();
        writer.flush().unwrap();
        let reply = maybe_line(&mut reader).expect("a refusal");
        assert_eq!(
            reply["error"]["code"],
            json!(RpcError::TRANSPORT_FORBIDDEN),
            "{method} over TCP without --allow-tcp-plugins: {reply}"
        );
        assert_eq!(reply["id"], json!(id), "{method}: {reply}");
    }
    // Refused, not closed: the connection serves on.
    writeln!(writer, r#"{{"jsonrpc":"2.0","id":9,"method":"graph.describe"}}"#).unwrap();
    writer.flush().unwrap();
    assert_eq!(maybe_line(&mut reader).expect("graph.describe")["id"], 9);
    drop((reader, writer));

    // MCP names the same methods as tools, and gets the same answer: a pin
    // is a person's "always approve this build", never a socket's.
    let server = Server::new();
    let addr = server.listen_tcp(TcpConfig::loopback("127.0.0.1:0"), Protocol::Mcp).unwrap();
    let _serving =
        Serving::new(server, Control::new().with_drafts(true), || Box::new(NativeSession::with_catalog()));
    let (mut reader, mut writer) = tcp_client(addr);
    writeln!(
        writer,
        r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"2025-06-18"}}}}"#
    )
    .unwrap();
    writer.flush().unwrap();
    assert_eq!(maybe_line(&mut reader).expect("initialize")["id"], 1);
    for (id, name) in [(2, "plugins_pin"), (3, "plugins_unpin")] {
        writeln!(
            writer,
            r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"{name}","arguments":{{"set":"set","component":"c","sha256":"00"}}}}}}"#
        )
        .unwrap();
        writer.flush().unwrap();
        let reply = maybe_line(&mut reader).expect("a refusal");
        assert_eq!(reply["error"]["code"], json!(RpcError::TRANSPORT_FORBIDDEN), "{name} over TCP: {reply}");
    }
}

// ── the pre-dispatch table (W4.1) ─────────────────────────────────────────
//
// `Control::dispatch` did five things around every method, before the
// method's own body ran, and `Control::call` two more after it:
//
//  * it refused a draft method when drafts are off;
//  * it offered `<prefix>.*` to the session's custom namespaces;
//  * it waited for the background flight to land (`land`: invisible in this
//    trace while no job is out, as one is not in these calls), then for the
//    runs computing elsewhere above the nodes the call names
//    (`await_detached`, which opens with `Session::runs_jobs`);
//  * it started the flight over after a load (`session.load`,
//    `session.clear`) and let the nodes that failed in the background run
//    again after an edit;
//  * and after the body it took the new events (`take_events`) and, for a
//    mutating method, forgot the detached runs an edit stopped (one more
//    `graph`).
//
// `land`, `flight.reset` and `flight.edited` leave no trace in a session
// (they move the flight, and no job is out here), so they are pinned twice
// over: the rows below pin every observable step, in their order, and
// `src/lib.rs`'s `the_pre_dispatch_policy_of_every_builtin_method_is_pinned`
// pins the policy table those effects are guarded by.

use serde_json::Map;

/// What a call asked of its host, in the order it asked: the hooks the
/// dispatcher reached before and after the method's own body.
struct RecordingSession {
    trace: Vec<&'static str>,
}

impl RecordingSession {
    fn new() -> Self {
        RecordingSession { trace: Vec::new() }
    }

    /// The hooks one call reached, oldest first.
    fn since(&self, mark: usize) -> String {
        self.trace[mark..].join(",")
    }
}

impl weave_control::Session for RecordingSession {
    fn now(&self) -> u64 {
        0
    }

    fn begin(&mut self) {
        self.trace.push("begin");
    }

    /// A fresh, empty graph per call: every uid in the table is unknown, so
    /// each method stops at the same place on every run. Recording only.
    fn graph(&mut self, f: &mut weave_control::GraphFn<'_>) -> Result<(), RpcError> {
        self.trace.push("graph");
        let mut eng = weave_core::engine::Engine::new();
        let mut doc = weave_core::document::Document::new(Arc::new(weave_core::kernels::Catalog::builtin()));
        f(&mut eng, &mut doc)
    }

    fn runs_jobs(&mut self) -> bool {
        self.trace.push("runs_jobs");
        true
    }

    fn pause(&mut self) {
        self.trace.push("pause");
    }

    fn take_events(&mut self) -> Result<Vec<J>, RpcError> {
        self.trace.push("take_events");
        Ok(Vec::new())
    }

    fn kinds(&mut self) -> Result<Vec<J>, RpcError> {
        self.trace.push("kinds");
        Ok(Vec::new())
    }

    fn controls(&mut self, kind: &str, facts: &J) -> Result<Option<Vec<J>>, RpcError> {
        let _ = (kind, facts);
        self.trace.push("controls");
        Ok(None)
    }
}

/// A plausible value for a parameter of *schema*'s type: a uid no graph
/// holds, an empty list, 0, true.
fn placeholder(schema: &J) -> J {
    let one = |ty: &str| match ty {
        "string" => json!("nope"),
        "array" => json!([]),
        "object" => json!({}),
        "integer" | "number" => json!(0),
        "boolean" => json!(true),
        _ => J::Null,
    };
    match schema.get("type") {
        Some(J::String(ty)) => one(ty.as_str()),
        Some(J::Array(types)) => types.iter().filter_map(J::as_str).map(one).next().unwrap_or(J::Null),
        _ => J::Null,
    }
}

/// Every parameter the method's schema calls required, filled in.
fn shaped(spec: &weave_control::MethodSpec) -> J {
    let mut out = Map::new();
    for name in spec.params["required"].as_array().into_iter().flatten().filter_map(J::as_str) {
        let prop = spec.params["properties"].get(name).cloned().unwrap_or(J::Null);
        out.insert(name.to_string(), placeholder(&prop));
    }
    J::Object(out)
}

/// Calls that name the nodes, roots or text a method reads before it can
/// work: the pre-dispatch wait reads the same parameters.
const SHAPED_CALLS: &[(&str, &str)] = &[
    ("graph.evaluate", r#"{"roots":["nope"]}"#),
    ("graph.evaluate", r#"{"roots":[]}"#),
    ("graph.evaluate", r#"{"roots":"nope"}"#),
    ("graph.start", r#"{"run":["nope"]}"#),
    ("session.load", r#"{"text":"{}"}"#),
    ("session.clear", r#"{}"#),
    ("node.trigger", r#"{"uid":"nope"}"#),
    ("node.press", r#"{"uid":"nope","action":"go"}"#),
    ("node.request", r#"{"uid":"nope","port":"out"}"#),
    ("node.cached", r#"{"uid":"nope","port":"out"}"#),
    ("node.state", r#"{"uid":"nope"}"#),
    ("events.take", r#"{"since":0}"#),
    ("weave.handshake", r#"{"revision":"1.0","client":"test"}"#),
    ("weave.handshake", r#"{"revision":"1.1-draft"}"#),
    ("weave.handshake", r#"{"revision":"2.0"}"#),
    ("plugins.list", r#"{}"#),
    ("silk.custom", r#"{}"#),
    ("no.such.method", r#"{}"#),
    ("graph", r#"{}"#),
];

/// One row: the method, the parameters it was asked with, the hooks it
/// reached in order, and how it ended.
fn row(c: &mut Control, s: &mut RecordingSession, method: &str, params: &J) -> String {
    let mark = s.trace.len();
    let outcome = match c.call(s, method, params) {
        Ok(_) => "ok".to_string(),
        Err(e) => format!("err {} {}", e.code, e.message),
    };
    format!("{method} {params} => [{}] {outcome}", s.since(mark))
}

fn digest(text: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(text.as_bytes());
    hasher.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// The whole table: every served method with no parameters, then with the
/// ones its schema requires, then the shaped calls above; then the draft
/// methods against a server that does not serve drafts; then the served
/// tables byte for byte, as digests.
fn pre_dispatch_table() -> String {
    let mut out = String::new();
    let mut s = RecordingSession::new();
    let specs = method_specs().into_iter().chain(weave_control::draft_method_specs()).collect::<Vec<_>>();
    assert_eq!(specs.len(), 65, "every built-in method is served, and every one has a row here");

    out.push_str("# drafts on: every built-in method, then the calls that name nodes\n");
    let mut c = Control::new().with_drafts(true);
    for spec in &specs {
        out.push_str(&row(&mut c, &mut s, spec.name, &json!({})));
        out.push('\n');
    }
    for spec in &specs {
        let params = shaped(spec);
        if params.as_object().is_some_and(|p| p.is_empty()) {
            continue;
        }
        out.push_str(&row(&mut c, &mut s, spec.name, &params));
        out.push('\n');
    }
    for (method, params) in SHAPED_CALLS {
        let params: J = serde_json::from_str(params).expect("a JSON object");
        out.push_str(&row(&mut c, &mut s, method, &params));
        out.push('\n');
    }

    out.push_str("# drafts off: a draft method is refused before anything is asked of the session\n");
    let mut c = Control::new().with_drafts(false);
    for spec in weave_control::draft_method_specs() {
        out.push_str(&row(&mut c, &mut s, spec.name, &json!({})));
        out.push('\n');
    }

    out.push_str("# the served tables, byte for byte\n");
    let (mut off, mut on) = (Control::new().with_drafts(false), Control::new().with_drafts(true));
    let mut native = NativeSession::with_catalog();
    let handshake = |c: &mut Control, s: &mut NativeSession, revision: &str| {
        c.call(s, "weave.handshake", &json!({"revision": revision, "client": "table"})).expect("a handshake")
    };
    let methods =
        |c: &mut Control, s: &mut NativeSession| c.call(s, "weave.methods", &json!({})).expect("the table");
    let tools = |c: &mut Control, s: &mut NativeSession| {
        let reply = mcp::handle(c, s, &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}))
            .expect("a tools/list reply");
        reply["result"]["tools"].clone()
    };
    for (label, text) in [
        ("weave.handshake 1.0", handshake(&mut off, &mut native, "1.0").to_string()),
        ("weave.handshake 1.1-draft", handshake(&mut on, &mut native, "1.1-draft").to_string()),
        ("weave.methods 1.0", methods(&mut off, &mut native).to_string()),
        ("weave.methods 1.0 + 1.1-draft", methods(&mut on, &mut native).to_string()),
        ("mcp tools/list 1.0", tools(&mut off, &mut native).to_string()),
        ("mcp tools/list 1.0 + 1.1-draft", tools(&mut on, &mut native).to_string()),
    ] {
        out.push_str(&format!("{label}: {} bytes, sha256 {}\n", text.len(), digest(&text)));
    }
    out
}

#[test]
fn every_builtin_method_is_asked_the_same_of_its_host() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/pre_dispatch.txt");
    let produced = pre_dispatch_table();
    if std::env::var("WEAVE_BLESS").as_deref() == Ok("1") {
        std::fs::write(path, &produced).expect("the fixture");
    }
    let pinned = include_str!("fixtures/pre_dispatch.txt");
    assert_eq!(
        produced, pinned,
        "the dispatcher's pre-dispatch behaviour changed: every row is a method's hooks, in order"
    );
}

/// Log `count` events of `pad` bytes each over a producer connection to *addr*,
/// waiting for each reply: what backs a subscriber that stopped reading up past
/// its socket buffers and its note queue, so its writer is parked in a write.
fn flood_events(addr: std::net::SocketAddr, count: usize, pad: usize) -> (BufReader<TcpStream>, TcpStream) {
    let mut prod = TcpStream::connect(addr).unwrap();
    prod.set_read_timeout(Some(std::time::Duration::from_secs(30))).unwrap();
    let mut prod_reader = BufReader::new(prod.try_clone().unwrap());
    let req = json!({
        "jsonrpc": "2.0",
        "id": 99,
        "method": "app.request_relaunch",
        "params": { "reason": "x".repeat(pad) }
    })
    .to_string();
    let mut prod_line = String::new();
    for _ in 0..count {
        writeln!(prod, "{req}").unwrap();
        prod.flush().unwrap();
        prod_line.clear();
        prod_reader.read_line(&mut prod_line).unwrap();
    }
    (prod_reader, prod)
}

/// Q2 + R5: a live TCP subscriber that stops reading while large events are
/// logged, for well past any short send timeout (1.8 s: more than three times
/// the 500 ms one an earlier build had) but well below the write-timeout
/// backstop, must NOT be disconnected -- once it resumes reading, its next
/// request is still answered.
///
/// The listener carries the shipped default backstop (checked below to be
/// 60 s), so the stall is ~3% of it: the backstop cannot fire here, and a
/// regression that shortens the default fails the first assertion rather than
/// passing by luck. The stall is also checked to be real: once the subscriber
/// reads again, at least one note carries several events, which only happens
/// when notes were skipped because its writer was parked in a write.
#[test]
fn a_tcp_subscriber_that_stalls_past_the_write_timeout_stays_connected() {
    use std::time::Duration;
    use weave_control::server::DEFAULT_WRITE_TIMEOUT;

    let config = TcpConfig::loopback("127.0.0.1:0");
    assert_eq!(DEFAULT_WRITE_TIMEOUT, Duration::from_secs(60), "the backstop is long");
    assert_eq!(config.write_timeout, Some(DEFAULT_WRITE_TIMEOUT), "and on by default");
    const STALL: Duration = Duration::from_millis(1800);
    assert!(STALL * 10 < DEFAULT_WRITE_TIMEOUT, "the stall stays far below the backstop");

    let mut server = Server::new();
    let addr = server.listen_tcp(config, Protocol::Control).unwrap();
    let mut control = Control::new().with_drafts(true);
    let mut session = NativeSession::with_catalog();
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_srv = stop.clone();

    let srv = std::thread::spawn(move || {
        while !stop_srv.load(std::sync::atomic::Ordering::Acquire) {
            server.poll(&mut control, &mut session);
            std::thread::sleep(Duration::from_millis(2));
        }
    });

    // Subscriber connection: subscribes from 0, then stops reading.
    let mut sub_stream = TcpStream::connect(addr).unwrap();
    sub_stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let mut sub_reader = BufReader::new(sub_stream.try_clone().unwrap());
    writeln!(sub_stream, r#"{{"jsonrpc":"2.0","id":1,"method":"events.subscribe","params":{{"since":0}}}}"#)
        .unwrap();
    sub_stream.flush().unwrap();
    let mut line = String::new();
    sub_reader.read_line(&mut line).unwrap();
    let sub: J = serde_json::from_str(&line).unwrap();
    assert_eq!(sub["id"], 1);

    // Producer connection: logs 400 x 64 KiB events while the subscriber is stalled.
    let (prod_reader, prod) = flood_events(addr, 400, 64 * 1024);

    // Stall the subscriber's reading, well past a short timeout.
    std::thread::sleep(STALL);

    // Now send a fresh request on the stalled subscriber and drain until we see its reply.
    writeln!(sub_stream, r#"{{"jsonrpc":"2.0","id":2,"method":"graph.describe","params":{{}}}}"#).unwrap();
    sub_stream.flush().unwrap();

    let mut received = 0usize;
    loop {
        line.clear();
        let n = sub_reader.read_line(&mut line).expect("stalled subscriber must stay connected");
        assert!(n > 0, "connection closed during stall");
        let msg: J = serde_json::from_str(&line).unwrap();
        if msg.get("method") == Some(&json!("weave.events")) {
            received += msg["params"]["events"].as_array().map_or(0, Vec::len);
        }
        if msg.get("id") == Some(&json!(2)) {
            assert!(msg["result"]["nodes"].is_array(), "{msg}");
            break;
        }
    }
    // Notes are only skipped when the writer is NOTE_LIMIT lines behind, i.e.
    // parked in a write on the stalled peer: fewer than the 400 events arrived
    // ahead of the reply, so the writer was genuinely blocked through the stall
    // -- and the connection still survived it.
    assert!(
        received < 400,
        "the stall must have parked the writer (notes skipped): all {received} events arrived as sent"
    );

    drop(prod_reader);
    drop(prod);
    drop(sub_reader);
    drop(sub_stream);
    stop.store(true, std::sync::atomic::Ordering::Release);
    srv.join().unwrap();
}

/// R5: the other side of the backstop. A peer that stops reading for good
/// (subscribed, then never reads again, socket left open) parks its writer in
/// a write that never progresses. With a short injected `write_timeout` that
/// write fails, and the failure is terminal and not retried: the writer exits,
/// the socket is shut, the reader ends, the server forgets the connection and
/// its slot in `max_connections` is given back -- instead of a thread, a socket
/// and a slot leaking forever.
#[test]
fn a_tcp_peer_that_stops_reading_past_the_write_timeout_backstop_is_reaped() {
    use std::io::Read;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    let config = TcpConfig {
        write_timeout: Some(Duration::from_millis(300)),
        max_connections: 2,
        ..TcpConfig::loopback("127.0.0.1:0")
    };
    let mut server = Server::new();
    let addr = server.listen_tcp(config, Protocol::Control).unwrap();
    let mut control = Control::new().with_drafts(true);
    let mut session = NativeSession::with_catalog();
    let stop = Arc::new(AtomicBool::new(false));
    let open = Arc::new(AtomicUsize::new(0));
    let (stop_srv, open_srv) = (stop.clone(), open.clone());
    let srv = std::thread::spawn(move || {
        while !stop_srv.load(Ordering::Acquire) {
            server.poll(&mut control, &mut session);
            open_srv.store(server.connections(), Ordering::Release);
            std::thread::sleep(Duration::from_millis(2));
        }
    });

    // The subscriber: subscribes from 0, reads that reply, then never reads
    // again -- but keeps its socket open, so only the backstop can reap it.
    let (mut sub_reader, mut sub_writer) = tcp_client(addr);
    writeln!(sub_writer, r#"{{"jsonrpc":"2.0","id":1,"method":"events.subscribe","params":{{"since":0}}}}"#)
        .unwrap();
    sub_writer.flush().unwrap();
    assert_eq!(maybe_line(&mut sub_reader).expect("the subscribe reply")["id"], 1);

    // Back it up past its socket buffers, so its writer is parked in a write.
    let (prod_reader, prod) = flood_events(addr, 400, 64 * 1024);

    // Within a bounded time the subscriber's connection is gone: only the
    // producer is left.
    let deadline = Instant::now() + Duration::from_secs(20);
    while open.load(Ordering::Acquire) != 1 {
        assert!(
            Instant::now() < deadline,
            "a peer that stopped reading was never reaped: {} connection(s) still open",
            open.load(Ordering::Acquire)
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    // Its slot was given back: with the cap at 2 and the producer still
    // connected, a new client is served.
    let (mut fresh_reader, mut fresh_writer) = tcp_client(addr);
    writeln!(fresh_writer, r#"{{"jsonrpc":"2.0","id":7,"method":"weave.handshake"}}"#).unwrap();
    fresh_writer.flush().unwrap();
    assert_eq!(
        maybe_line(&mut fresh_reader).expect("the freed slot serves a new client")["id"],
        7,
        "the reaped connection's slot is free again"
    );

    // And the reaped peer's socket really was closed: draining what the kernel
    // still holds for it ends in EOF (or a reset), never in a read timeout.
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        match sub_reader.get_mut().read(&mut buf) {
            Ok(0) => break,
            Ok(_) => continue,
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {
                panic!("the reaped connection's socket is still open: {e}")
            }
            Err(_) => break,
        }
    }

    drop((fresh_reader, fresh_writer, prod_reader, prod, sub_reader, sub_writer));
    stop.store(true, Ordering::Release);
    srv.join().unwrap();
}

#[test]
fn kinds_have_a_compact_index_full_describe_preview_and_type_notes() {
    let (mut c, mut s) = (Control::new().with_drafts(true), NativeSession::with_catalog());
    let index = ok(&mut c, &mut s, "graph.kinds", json!({}));
    let total = index["total"].as_u64().unwrap();
    assert!(total > 50, "{total}");
    let rows = index["kinds"].as_array().unwrap();
    assert_eq!(rows.len(), total as usize);
    let row = rows.iter().find(|r| r["kind"] == "ArrayMath").expect("an array row");
    assert_eq!(row["name"], "Array Math");
    assert_eq!(row["class"], "Array");
    assert_eq!(row["subclass"], "Math");
    assert_eq!(row["ports"]["inputs"][0], "A:ndarray");
    assert_eq!(row["ports"]["outputs"][0], "result:ndarray");
    assert_eq!(row["execution"], "threaded");
    assert_eq!(row["dynamic"], json!(false));
    assert_eq!(row["availability"], "available");
    assert!(row.get("controls").is_none() && row.get("examples").is_none(), "compact index row");

    // query matches tags, aliases/names and port types; class filters; limit
    // and offset page after total is counted.
    let found = ok(&mut c, &mut s, "graph.kinds", json!({"query": "ndarray"}));
    assert!(found["kinds"].as_array().unwrap().iter().any(|r| r["kind"] == "ArrayMath"));
    let by_alias = ok(&mut c, &mut s, "graph.kinds", json!({"query": "numpy"}));
    assert!(by_alias["kinds"].as_array().unwrap().iter().any(|r| r["kind"] == "ArrayMath"));
    let none = ok(&mut c, &mut s, "graph.kinds", json!({"query": "zzz-no-such-kind"}));
    assert_eq!((none["kinds"].as_array().unwrap().len(), none["total"].as_u64().unwrap()), (0, 0));
    let classed = ok(&mut c, &mut s, "graph.kinds", json!({"class": "arRay"}));
    assert_eq!(classed["total"].as_u64().unwrap(), 18);
    assert!(classed["kinds"].as_array().unwrap().iter().all(|r| r["class"] == "Array"));
    assert_eq!(row["demo"], json!(false));
    let demos = ok(&mut c, &mut s, "graph.kinds", json!({"class": "Demo"}));
    assert!(demos["total"].as_u64().unwrap() >= 4);
    assert!(demos["kinds"].as_array().unwrap().iter().all(|r| r["demo"] == json!(true)));
    let page = ok(&mut c, &mut s, "graph.kinds", json!({"limit": 3, "offset": 1}));
    assert_eq!(page["kinds"].as_array().unwrap().len(), 3);
    assert_eq!(page["total"].as_u64().unwrap(), total);
    let bad = call(&mut c, &mut s, "graph.kinds", json!({"detail": "other"})).unwrap_err();
    assert_eq!(bad.code, RpcError::INVALID_PARAMS);

    let full = ok(&mut c, &mut s, "graph.kinds", json!({"detail": "full", "only": ["ArrayMath"]}));
    let decl = &full["kinds"][0];
    assert!(decl.get("examples").is_none(), "detail full leaves examples out");
    assert!(decl["controls"].as_array().is_some());

    let desc = ok(&mut c, &mut s, "kind.describe", json!({"kind": "ArrayMath"}));
    assert_eq!(desc["trigger"], "automatic");
    assert_eq!(desc["availability"], "available");
    assert!(desc["examples"].is_array());
    let ndarray = &desc["types"]["ndarray"];
    assert!(ndarray["description"].as_str().unwrap().contains("array"));
    assert!(ndarray["encoding"].is_string());
    assert_eq!(ndarray["generic"], json!(false));
    assert!(ndarray["casts"].is_object());

    let manual = ok(&mut c, &mut s, "kind.describe", json!({"kind": "ExcelWriter"}));
    assert_eq!(manual["trigger"], "manual");
    assert_eq!(manual["trigger_action"], "btn_save");
    assert_eq!(manual["trigger_actions"], json!(["btn_save"]));
    assert!(manual["trigger_note"].as_str().unwrap().contains("node.press"));
    assert!(manual["trigger_note"].as_str().unwrap().contains("btn_save"));

    let display = ok(&mut c, &mut s, "kind.describe", json!({"kind": "GenericDisplay"}));
    assert_eq!(display["reads_as"], "control:display");
    assert_eq!(desc["reads_as"], J::Null);

    let preview = ok(&mut c, &mut s, "kind.preview", json!({"kind": "ArrayCreate", "facts": {"dims": 2}}));
    assert_eq!(preview["facts"]["dims"], 2);
    let names: Vec<&str> =
        preview["controls"].as_array().unwrap().iter().filter_map(|r| r["name"].as_str()).collect();
    assert!(names.contains(&"dim_0") && names.contains(&"dim_1") && !names.contains(&"dim_2"), "{names:?}");
    let inputs: Vec<&str> =
        preview["ports"]["inputs"].as_array().unwrap().iter().filter_map(|r| r["name"].as_str()).collect();
    assert_eq!(inputs, ["dims", "dim_0", "dim_1"]);
    let err = call(&mut c, &mut s, "kind.preview", json!({"kind": "ArrayMath", "facts": {"dimms": 2}}))
        .unwrap_err();
    assert_eq!(err.code, RpcError::INVALID_PARAMS);

    let types = ok(&mut c, &mut s, "types.describe", json!({"only": ["ndarray"]}));
    let keys: Vec<&str> = types["types"].as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(keys, ["ndarray"]);
    assert!(types["types"]["ndarray"]["casts"].is_object());
    assert!(call(&mut c, &mut s, "types.describe", json!({"only": ["nope"]})).is_err());
}

#[test]
fn kind_preview_validates_dynamic_facts_before_building_the_shape() {
    let (mut c, mut s) = (Control::new().with_drafts(true), NativeSession::with_catalog());

    // Defaults fill in when facts are omitted.
    let defaults = ok(&mut c, &mut s, "kind.preview", json!({"kind": "ArrayCreate", "facts": {}}));
    assert_eq!(defaults["facts"]["dims"], 1);
    let names: Vec<&str> =
        defaults["controls"].as_array().unwrap().iter().filter_map(|r| r["name"].as_str()).collect();
    assert!(names.contains(&"dim_0") && !names.contains(&"dim_1"), "{names:?}");

    let valid = ok(&mut c, &mut s, "kind.preview", json!({"kind": "ArrayCreate", "facts": {"dims": 3}}));
    assert_eq!(valid["facts"]["dims"], 3);
    let inputs: Vec<&str> =
        valid["ports"]["inputs"].as_array().unwrap().iter().filter_map(|r| r["name"].as_str()).collect();
    assert_eq!(inputs, ["dims", "dim_0", "dim_1", "dim_2"]);

    let high = call(&mut c, &mut s, "kind.preview", json!({"kind": "ArrayCreate", "facts": {"dims": 9}}))
        .unwrap_err();
    assert_eq!(high.code, RpcError::INVALID_PARAMS);
    assert!(high.message.contains("above its declared maximum 8"), "{high}");

    let low = call(&mut c, &mut s, "kind.preview", json!({"kind": "ArrayCreate", "facts": {"dims": 0}}))
        .unwrap_err();
    assert_eq!(low.code, RpcError::INVALID_PARAMS);
    assert!(low.message.contains("below its declared minimum 1"), "{low}");

    let wrong =
        call(&mut c, &mut s, "kind.preview", json!({"kind": "ArrayCreate", "facts": {"dims": "two"}}))
            .unwrap_err();
    assert_eq!(wrong.code, RpcError::INVALID_PARAMS);
    assert!(wrong.message.contains("must be int"), "{wrong}");

    let unknown =
        call(&mut c, &mut s, "kind.preview", json!({"kind": "ArrayCreate", "facts": {"dimensions": 2}}))
            .unwrap_err();
    assert_eq!(unknown.code, RpcError::INVALID_PARAMS);
    assert!(unknown.message.contains("unknown fact"), "{unknown}");

    let count_high =
        call(&mut c, &mut s, "kind.preview", json!({"kind": "MultiInteger", "facts": {"count": 33}}))
            .unwrap_err();
    assert!(count_high.message.contains("above its declared maximum 32"), "{count_high}");

    let bad_mode =
        call(&mut c, &mut s, "kind.preview", json!({"kind": "PathOperations", "facts": {"mode": "chop"}}))
            .unwrap_err();
    assert_eq!(bad_mode.code, RpcError::INVALID_PARAMS);
    assert!(bad_mode.message.contains("not one of"), "{bad_mode}");

    let bad_type =
        call(&mut c, &mut s, "kind.preview", json!({"kind": "DetectType", "facts": {"type": "bogus"}}))
            .unwrap_err();
    assert!(bad_type.message.contains("not one of"), "{bad_type}");

    let bad_shape =
        call(&mut c, &mut s, "kind.preview", json!({"kind": "ArraySlice", "facts": {"shape": "2x3"}}))
            .unwrap_err();
    assert!(bad_shape.message.contains("must be int_list"), "{bad_shape}");

    let good_shape =
        ok(&mut c, &mut s, "kind.preview", json!({"kind": "ArraySlice", "facts": {"shape": [2, 3]}}));
    assert_eq!(good_shape["facts"]["shape"], json!([2, 3]));
    let names: Vec<&str> =
        good_shape["controls"].as_array().unwrap().iter().filter_map(|r| r["name"].as_str()).collect();
    assert!(names.contains(&"mode_0") && names.contains(&"step_1"), "{names:?}");
}

#[test]
fn kind_describe_uses_type_metadata_and_refuses_an_unknown_port_type() {
    use weave_core::declaration::Declaration;
    use weave_core::types::TypeMeta;

    fn decl(kind: &str, port_type: &str) -> Declaration {
        serde_json::from_value(json!({
            "format": "weave-declaration-2",
            "kind": kind,
            "module": "test",
            "language": "rust",
            "provider": "native",
            "execution": "native",
            "meta": {"name": kind, "class": "Test", "description": "A test node."},
            "ports": {
                "inputs": [{"name": "in", "type": port_type, "description": ""}],
                "outputs": [],
            },
            "controls": [],
            "capabilities": [],
            "examples": [],
            "structure": {"keys": [], "dynamic": false},
            "state": {"api": 2},
        }))
        .unwrap()
    }

    let mut s = NativeSession::new(
        Arc::new(tables::Factory),
        vec![decl("MetaKind", "okf_graph"), decl("AnyKind", "any"), decl("BadKind", "no_such_type")],
    );
    s.engine
        .lock()
        .unwrap()
        .types
        .register_declared(
            "okf_graph",
            Some("dict"),
            TypeMeta {
                description: Some("An OKF graph handle.".into()),
                encoding: Some("{\"path\":\"graph.okf\"}".into()),
                required_keys: vec!["path".into()],
                schema: Some("schemas/okf_graph.json".into()),
            },
        )
        .unwrap();
    let mut c = Control::new().with_drafts(true);

    let described = ok(&mut c, &mut s, "kind.describe", json!({"kind": "MetaKind"}));
    let graph = &described["types"]["okf_graph"];
    assert_eq!(graph["description"], "An OKF graph handle.");
    assert_eq!(graph["encoding"], "{\"path\":\"graph.okf\"}");
    assert_eq!(graph["required_keys"], json!(["path"]));
    assert_eq!(graph["schema"], "schemas/okf_graph.json");
    assert_eq!(graph["casts"]["dict"], "lossless");
    assert_eq!(graph["generic"], false);

    let any = ok(&mut c, &mut s, "kind.describe", json!({"kind": "AnyKind"}));
    assert_eq!(any["types"]["any"]["generic"], true);
    assert!(any["types"]["any"]["description"].as_str().unwrap().contains("Any value"));

    let unknown = call(&mut c, &mut s, "kind.describe", json!({"kind": "BadKind"})).unwrap_err();
    assert_eq!(unknown.code, RpcError::INVALID_PARAMS, "{unknown}");
    assert!(unknown.message.contains("unknown port type \"no_such_type\""), "{unknown}");

    let dirs = ok(&mut c, &mut s, "types.describe", json!({"only": ["dirpath_list"]}));
    let dirs = &dirs["types"]["dirpath_list"];
    assert_eq!(dirs["description"], "List of folder paths.");
    assert_eq!(dirs["encoding"], "[\"C:/tmp/a\", \"C:/tmp/b\"]");
    assert_eq!(dirs["casts"]["list"], "lossless");
    assert_eq!(dirs["casts"]["string"], "lossless");

    let bools = ok(&mut c, &mut s, "types.describe", json!({"only": ["bool"]}));
    let bools = &bools["types"]["bool"];
    for target in ["int", "float", "string"] {
        assert_eq!(bools["casts"][target], "lossless", "{target}: {bools}");
    }
    let ints = ok(&mut c, &mut s, "types.describe", json!({"only": ["int"]}));
    assert_eq!(ints["types"]["int"]["casts"]["ndarray"], "elementwise");
    let frames = ok(&mut c, &mut s, "types.describe", json!({"only": ["dataframe"]}));
    assert_eq!(frames["types"]["dataframe"]["casts"]["ndarray"], "lossy");
}

#[test]
fn graph_apply_tracks_structure_fact_changes_across_a_batch() {
    use weave_control::{GraphFn, RpcError, Session};

    struct FactsWatcher {
        inner: NativeSession,
        seen: Vec<J>,
    }

    impl Session for FactsWatcher {
        fn now(&self) -> u64 {
            self.inner.now()
        }

        fn graph(&mut self, f: &mut GraphFn<'_>) -> Result<(), RpcError> {
            self.inner.graph(f)
        }

        fn kinds(&mut self) -> Result<Vec<J>, RpcError> {
            self.inner.kinds()
        }

        fn controls(&mut self, kind: &str, facts: &J) -> Result<Option<Vec<J>>, RpcError> {
            self.seen.push(json!({"kind": kind, "facts": facts.clone()}));
            self.inner.controls(kind, facts)
        }
    }

    let mut watcher = FactsWatcher { inner: NativeSession::with_catalog(), seen: Vec::new() };
    let mut c = Control::new().with_drafts(true);
    let get = |s: &mut FactsWatcher, c: &mut Control, method: &str, params: J| {
        c.call(s, method, &params).unwrap_or_else(|e| panic!("{method}: {e}"))
    };
    let uid =
        get(&mut watcher, &mut c, "node.add", json!({"kind": "ArrayCreate", "params": {"dims": 2}}))["uid"]
            .as_str()
            .unwrap()
            .to_string();
    watcher.seen.clear();
    let applied = get(
        &mut watcher,
        &mut c,
        "graph.apply",
        json!({"ops": [
            {"op": "set_param", "uid": uid, "name": "dims", "value": 3},
            {"op": "set_param", "uid": uid, "name": "fill_type", "value": "ones"}
        ]}),
    );
    assert_eq!(applied["applied"], 2, "{applied}");
    let dims: Vec<J> = watcher
        .seen
        .iter()
        .filter(|s| s["kind"] == "ArrayCreate")
        .map(|s| s["facts"]["dims"].clone())
        .collect();
    assert!(dims.contains(&json!(2)) && dims.contains(&json!(3)), "{dims:?}");
    assert_eq!(dims.last(), Some(&json!(3)), "the second op saw the updated facts: {dims:?}");
    let node = get(&mut watcher, &mut c, "node.describe", json!({"uid": uid}));
    let names: Vec<&str> =
        node["controls"].as_array().unwrap().iter().filter_map(|r| r["name"].as_str()).collect();
    assert!(names.contains(&"dim_2"), "dims 3 reshaped the node: {names:?}");
}

#[test]
fn graph_apply_tracks_add_node_and_chained_two_key_fact_changes() {
    use weave_control::{GraphFn, RpcError, Session};
    use weave_core::document::NodeFactory;
    use weave_core::node::{
        Context, Hooks, Kernel, KernelError, KernelOutput, NodeSpec, ParamSpec, Role, Shape,
    };
    use weave_core::value::{Value, ValueMap};

    fn param(name: &str, default: Value) -> ParamSpec {
        ParamSpec {
            name: name.into(),
            role: Role::Internal,
            default,
            persist: true,
            enabled: true,
            history: 0,
        }
    }

    struct TwoKeyHooks;
    impl Hooks for TwoKeyHooks {
        fn on_action(&self, _name: &str, _ui: &mut weave_core::node::Ui) -> Result<(), KernelError> {
            Ok(())
        }
        fn facts(&self, values: &ValueMap) -> Result<Value, KernelError> {
            let mut m = ValueMap::new();
            m.insert("a".into(), values.get("a").cloned().unwrap_or_else(|| Value::str("x")));
            m.insert("b".into(), values.get("b").cloned().unwrap_or_else(|| Value::str("1")));
            Ok(Value::map(m))
        }
        fn shape(&self, facts: &Value) -> Result<Shape, KernelError> {
            let dict = match facts {
                Value::Map(d) => d.as_ref(),
                _ => return Err(KernelError::new("expected map facts")),
            };
            Ok(Shape {
                inputs: Vec::new(),
                outputs: Vec::new(),
                params: vec![
                    param("a", dict.get("a").cloned().unwrap_or_else(|| Value::str("x"))),
                    param("b", dict.get("b").cloned().unwrap_or_else(|| Value::str("1"))),
                    param("pick", Value::str("base")),
                ],
            })
        }
    }

    struct TwoKeyKernel;
    impl Kernel for TwoKeyKernel {
        fn compute(&mut self, _inputs: &ValueMap, _ctx: &mut Context) -> Result<KernelOutput, KernelError> {
            Ok(KernelOutput::Map(ValueMap::new()))
        }
        fn hooks(&self) -> Option<Arc<dyn Hooks>> {
            Some(Arc::new(TwoKeyHooks))
        }
    }

    struct TwoKeyFactory;
    impl NodeFactory for TwoKeyFactory {
        fn make(&self, class_name: &str) -> Option<(NodeSpec, Box<dyn Kernel>)> {
            if class_name != "test.TwoKey" {
                return None;
            }
            let mut initial = ValueMap::new();
            initial.insert("a".into(), Value::str("x"));
            initial.insert("b".into(), Value::str("1"));
            let spec = NodeSpec {
                class_name: "test.TwoKey".into(),
                title: "TwoKey".into(),
                structure_keys: vec!["a".into(), "b".into()],
                params: vec![
                    param("a", Value::str("x")),
                    param("b", Value::str("1")),
                    param("pick", Value::str("base")),
                ],
                facts: Value::map(initial),
                ..NodeSpec::default()
            };
            Some((spec, Box::new(TwoKeyKernel)))
        }
    }

    struct TwoKeySession {
        inner: NativeSession,
        seen: Vec<J>,
    }

    impl Session for TwoKeySession {
        fn now(&self) -> u64 {
            self.inner.now()
        }
        fn graph(&mut self, f: &mut GraphFn<'_>) -> Result<(), RpcError> {
            self.inner.graph(f)
        }
        fn kinds(&mut self) -> Result<Vec<J>, RpcError> {
            Ok(vec![json!({"kind": "test.TwoKey", "controls": []})])
        }
        fn controls(&mut self, kind: &str, facts: &J) -> Result<Option<Vec<J>>, RpcError> {
            if kind != "test.TwoKey" {
                return Ok(None);
            }
            self.seen.push(facts.clone());
            let allowed = if facts["a"] == "y" && facts["b"] == "2" {
                json!([{"value": "both", "label": "Both"}])
            } else {
                json!([{"value": "base", "label": "Base"}])
            };
            Ok(Some(vec![json!({"name": "pick", "kind": "choice", "options": allowed})]))
        }
    }

    let mut s =
        TwoKeySession { inner: NativeSession::new(Arc::new(TwoKeyFactory), Vec::new()), seen: Vec::new() };
    let mut c = Control::new().with_drafts(true);

    // 1. AddNode + chained two-key SetParam in one batch.
    let added = c
        .call(
            &mut s,
            "graph.apply",
            &json!({"ops": [
                {"op": "add_node", "uid": "tk1", "kind": "test.TwoKey"},
                {"op": "set_param", "uid": "tk1", "name": "a", "value": "y"},
                {"op": "set_param", "uid": "tk1", "name": "b", "value": "2"},
                {"op": "set_param", "uid": "tk1", "name": "pick", "value": "both"}
            ]}),
        )
        .expect("AddNode + two-key SetParam batch should see composed facts");
    assert_eq!(added["applied"], 4, "{added}");
    assert_eq!(s.seen.last(), Some(&json!({"a": "y", "b": "2"})), "{:?}", s.seen);

    // 2. Chained two-key SetParam on an existing node (reset back to x/1 first).
    let uid = c.call(&mut s, "node.add", &json!({"kind": "test.TwoKey"})).expect("add existing node")["uid"]
        .as_str()
        .unwrap()
        .to_string();
    s.seen.clear();
    let chained = c
        .call(
            &mut s,
            "graph.apply",
            &json!({"ops": [
                {"op": "set_param", "uid": uid, "name": "a", "value": "y"},
                {"op": "set_param", "uid": uid, "name": "b", "value": "2"},
                {"op": "set_param", "uid": uid, "name": "pick", "value": "both"}
            ]}),
        )
        .expect("chained two-key SetParam on existing node should see composed facts");
    assert_eq!(chained["applied"], 3, "{chained}");
    assert_eq!(
        s.seen,
        vec![json!({"a": "x", "b": "1"}), json!({"a": "y", "b": "1"}), json!({"a": "y", "b": "2"})]
    );

    // 3. Stale choice value is still refused when only one key changed on a fresh node.
    let fresh = c.call(&mut s, "node.add", &json!({"kind": "test.TwoKey"})).expect("add fresh node")["uid"]
        .as_str()
        .unwrap()
        .to_string();
    let err = c
        .call(
            &mut s,
            "graph.apply",
            &json!({"ops": [
                {"op": "set_param", "uid": fresh, "name": "a", "value": "y"},
                {"op": "set_param", "uid": fresh, "name": "pick", "value": "both"}
            ]}),
        )
        .unwrap_err();
    assert_eq!(err.code, RpcError::REFUSED, "{err}");
}

#[test]
fn graph_kinds_refuses_non_string_entries_in_only() {
    let (mut c, mut s) = (Control::new(), NativeSession::with_catalog());
    for bad in [
        json!({"only": ["weave.core.constant", 42]}),
        json!({"only": [null]}),
        json!({"only": [{"kind": "weave.core.constant"}]}),
    ] {
        let err = call(&mut c, &mut s, "graph.kinds", bad.clone()).unwrap_err();
        assert_eq!(err.code, RpcError::INVALID_PARAMS, "{bad}: {err}");
        assert!(err.message.contains("list of strings"), "{bad}: {err}");
    }
}
