// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

#![cfg(feature = "plugins")]

use serde_json::{Value as J, json};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::path::Path;
use std::time::{Duration, Instant};
use weave_control::Control;
use weave_control::native::NativeSession;
use weave_control::server::{Protocol, Server, TcpConfig};

const SCRIPT: &str = include_str!("../../weave-provider/tests/fixtures/m5-service.js");

fn set(root: &Path, name: &str, scope: &str, args: &str) {
    let path = root.join(name);
    std::fs::create_dir_all(&path).unwrap();
    std::fs::write(path.join("worker.js"), SCRIPT).unwrap();
    let manifest = format!(
        r#"
format = "weave-plugin 1.2"
[plugin]
publisher = "fixture"
id = "{name}"
rpc = "{name}"
version = "1.0.0"
weave = ">=0.3, <0.4"
{scope}
[[component]]
id = "{name}.kernels"
provider = "process"
path = "worker.js"
contract = "weave-node 2.0"
mode = "service"
args = ["{args}"]
"#
    );
    std::fs::write(path.join("weave-plugin.toml"), manifest).unwrap();
}

struct Client {
    reader: BufReader<TcpStream>,
    writer: TcpStream,
    next: u64,
    pending: BTreeMap<u64, J>,
}

impl Client {
    fn send(&mut self, message: J) {
        writeln!(self.writer, "{message}").unwrap();
    }

    fn start(&mut self, method: &str, params: J) -> u64 {
        self.next += 1;
        let id = self.next;
        self.send(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}));
        id
    }

    fn result(&mut self, id: u64) -> J {
        let deadline = Instant::now() + Duration::from_secs(8);
        while !self.pending.contains_key(&id) {
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "missing reply {id}");
            self.reader.get_ref().set_read_timeout(Some(left)).unwrap();
            let mut line = String::new();
            assert_ne!(self.reader.read_line(&mut line).unwrap(), 0, "missing reply {id}");
            let reply: J = serde_json::from_str(&line).unwrap();
            if let Some(reply_id) = reply["id"].as_u64() {
                self.pending.insert(reply_id, reply);
            }
        }
        self.pending.remove(&id).unwrap()
    }

    fn call(&mut self, method: &str, params: J) -> J {
        let id = self.start(method, params);
        let reply = self.result(id);
        assert!(reply.get("error").is_none(), "{method}: {reply}");
        reply["result"].clone()
    }

    fn until(&mut self, method: &str, params: J, ready: impl Fn(&J) -> bool) -> J {
        let deadline = Instant::now() + Duration::from_secs(4);
        loop {
            let value = self.call(method, params.clone());
            if ready(&value) {
                return value;
            }
            assert!(Instant::now() < deadline, "{method} never became ready: {value}");
        }
    }
}

/// A window has no server: it answers its plugins itself, on its own tick, by
/// the same grants.
#[test]
fn a_host_without_a_server_answers_its_plugins() {
    let root = std::env::temp_dir().join(format!("weave-m5-window-{}", std::process::id()));
    set(&root, "silk", "[capabilities]\ncontrol = [\"read\", \"edit\"]", "silk");
    let mut control = Control::new().with_drafts(true);
    let mut session = NativeSession::with_plugins(vec![root.clone()], None, true, None).unwrap();
    control.call(&mut session, "plugins.load", &json!({})).unwrap();
    let rpc = weave_control::Session::plugin_rpc(&session, "silk").expect("the set answers calls");
    let mut ask = |method: &str, params: J| {
        let (rpc, params) = (rpc.clone(), json!({"method": method, "params": params}));
        let asked = std::thread::spawn(move || {
            rpc("silk.control", &params, &std::sync::atomic::AtomicBool::new(false)).unwrap()
        });
        let deadline = Instant::now() + Duration::from_secs(8);
        while !asked.is_finished() {
            assert!(Instant::now() < deadline, "{method}: the plugin still waits");
            control.serve_plugins(&mut session);
            std::thread::sleep(Duration::from_millis(5));
        }
        asked.join().unwrap()
    };
    let added = ask("node.add", json!({"kind": "weave.core.constant"}));
    assert!(added["result"]["uid"].is_string(), "{added}");
    let refused = ask("node.trigger", json!({"uid": added["result"]["uid"]}));
    assert_eq!(refused["error"]["code"], -32001, "no plugin runs nodes: {refused}");
    drop(session);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn plugin_edits_are_undoable_and_a_slow_cross_plugin_query_keeps_traffic_flowing() {
    let root = std::env::temp_dir().join(format!("weave-m5-control-{}", std::process::id()));
    set(&root, "craie", "", "--rpc-only");
    set(&root, "silk", "calls = [\"craie\"]\n[capabilities]\ncontrol = [\"read\", \"edit\"]", "silk");
    let mut server = Server::new();
    let address = server
        .listen_tcp(
            TcpConfig {
                allow_plugins: true,
                allow_namespaces: vec!["silk".into(), "craie".into()],
                ..TcpConfig::loopback("127.0.0.1:0")
            },
            Protocol::Control,
        )
        .unwrap();
    let roots = vec![root.clone()];
    let worker = std::thread::spawn(move || {
        let mut session = NativeSession::with_plugins(roots, None, true, None).unwrap();
        server.serve(&mut Control::new().with_drafts(true), &mut session, Some(Duration::from_secs(12)));
    });
    let stream = TcpStream::connect(address).unwrap();
    let mut client = Client {
        reader: BufReader::new(stream.try_clone().unwrap()),
        writer: stream,
        next: 0,
        pending: BTreeMap::new(),
    };
    let loaded = client.call("plugins.load", json!({}));
    assert_eq!(loaded["loaded"], json!(["fixture/craie", "fixture/silk"]), "{loaded}");

    let added =
        client.call("silk.control", json!({"method":"node.add","params":{"kind":"weave.core.constant"}}));
    assert!(added["result"]["uid"].is_string(), "{added}");
    assert_eq!(client.call("history.state", json!({}))["undo_depth"], 1);
    client.call("history.undo", json!({}));
    let graph = client.call("graph.describe", json!({}));
    assert_eq!(graph["nodes"], json!([]), "{graph}");
    for method in ["plugins.pin", "unlisted.query"] {
        let denied = client.call("silk.control", json!({"method":method,"params":{}}));
        assert_eq!(denied["error"]["code"], -32001, "{method}: {denied}");
    }

    let subscription = client.call("silk.control", json!({"method":"events.subscribe","params":{}}));
    assert!(subscription["result"]["since"].is_number(), "{subscription}");
    let uid = client.call("node.add", json!({"kind":"M5Wait"}))["uid"].clone();
    client.call("graph.start", json!({"run":[uid]}));
    client.until("node.state", json!({"uid":uid}), |result| result["detached"] == true);

    let slow = client.start("silk.slow", json!({}));
    client.until("craie.status", json!({}), |result| result["waiting"] == 1);
    assert_eq!(client.call("silk.delta", json!({"text":"still streaming"})), 1);
    let edited = client.call("node.add", json!({"kind":"weave.core.constant"}))["uid"].clone();
    client.until("silk.events", json!({}), |result| {
        result.as_array().is_some_and(|events| {
            events.iter().any(|event| {
                event["kind"] == "node.live" && event["streams"][0]["value"] == "still streaming"
            }) && events.iter().any(|event| event["kind"] == "node_added" && event["uid"] == edited)
        })
    });
    assert_eq!(client.call("craie.status", json!({}))["waiting"], 1);
    client.send(json!({"jsonrpc":"2.0","method":"$/cancelRequest","params":{"id":slow}}));
    assert_eq!(client.result(slow)["error"]["code"], -32800);
    assert_eq!(client.until("craie.status", json!({}), |result| result["cancellations"] == 1)["waiting"], 0);
    let full_duration = client.start("silk.slow", json!({}));
    client.until("craie.status", json!({}), |result| result["waiting"] == 1);
    assert_eq!(client.call("silk.delta", json!({"text":"more text"})), 1);
    assert_eq!(client.result(full_duration)["result"]["result"], "wait complete");
    client.writer.shutdown(std::net::Shutdown::Both).unwrap();
    drop(client);
    worker.join().unwrap();
}
