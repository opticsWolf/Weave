// SPDX-License-Identifier: AGPL-3.0-only

//! The M7.1 acceptance gate (`docs/M7_COMPILER_PLAN.md` §9): a compiled
//! `--target exe --features silk` artifact is headless -- zero `gpui*`,
//! `lace*`, `ort`, `lbug`, `pyo3`, `rusqlite` or `llama*` in its tree -- and
//! drives `prompt_agent_chat.weave` under `--policy deny-all`, streams its
//! deltas, and shuts `SilkRuntime` down cleanly.
//!
//! Two layers:
//!
//! * [`an_m7_1_project_is_emitted_and_links_only_headless_silk`] needs only
//!   the compiler: it emits the project for a Silk graph and holds its
//!   `Cargo.toml`, its embedded spec and its `cargo tree` to §8's
//!   invariants. This one runs everywhere.
//! * [`prompt_agent_chat_streams_and_shuts_silk_down`] is the full gate: it
//!   builds and runs the executable against a scripted local OpenAI SSE
//!   server. It needs `weave_silk::compiled` (the sibling worker's
//!   `m71-weave-silk` branch), so it is `#[ignore]`d on this branch and is
//!   un-ignored as soon as the two branches are merged.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;

use serde_json::{json, Value as J};

use weave_dev::compile::{analyze, CompileOptions, CompileTarget};

// --- a `.weave` file on disk ------------------------------------------------

/// A node of a test graph, as a `.weave` file saves it under `document`.
struct Node {
    uid: String,
    class: String,
    title: String,
    inputs: Vec<(String, String)>,
    outputs: Vec<(String, String)>,
    params: Vec<(String, J)>,
}

impl Node {
    fn new(uid: &str, class: &str) -> Node {
        Node {
            uid: uid.into(),
            class: class.into(),
            title: class.into(),
            inputs: Vec::new(),
            outputs: Vec::new(),
            params: Vec::new(),
        }
    }

    fn titled(mut self, title: &str) -> Node {
        self.title = title.into();
        self
    }

    fn ports(mut self, inputs: &[(&str, &str)], outputs: &[(&str, &str)]) -> Node {
        self.inputs = inputs.iter().map(|(n, t)| ((*n).to_string(), (*t).to_string())).collect();
        self.outputs = outputs.iter().map(|(n, t)| ((*n).to_string(), (*t).to_string())).collect();
        self
    }

    fn param(mut self, name: &str, value: J) -> Node {
        self.params.push((name.into(), value));
        self
    }

    fn to_json(&self) -> J {
        json!({
            "id": self.uid,
            "class": self.class,
            "document": {
                "uid": self.uid,
                "class": self.class,
                "title": self.title,
                "state": "NORMAL",
                "recorded": false,
                "inputs": self.inputs,
                "outputs": self.outputs,
                "params": J::Object(self.params.iter().cloned().collect::<serde_json::Map<String, J>>()),
            },
        })
    }
}

/// A test graph, saved as `weave-document-1`.
struct Graph {
    nodes: Vec<Node>,
    wires: Vec<(String, String, String, String)>,
}

impl Graph {
    fn new() -> Graph {
        Graph { nodes: Vec::new(), wires: Vec::new() }
    }

    fn node(mut self, node: Node) -> Graph {
        self.nodes.push(node);
        self
    }

    fn wire(mut self, src: &str, src_port: &str, dst: &str, dst_port: &str) -> Graph {
        self.wires.push((src.into(), src_port.into(), dst.into(), dst_port.into()));
        self
    }

    fn text(&self) -> String {
        let nodes: Vec<J> = self.nodes.iter().map(Node::to_json).collect();
        let connections: Vec<J> = self
            .wires
            .iter()
            .map(|(src, src_port, dst, dst_port)| {
                json!({"source_node_id": src, "target_node_id": dst,
                       "source_port_name": src_port, "target_port_name": dst_port, "type": "NodeTrace"})
            })
            .collect();
        serde_json::to_string_pretty(&json!({
            "format": "weave-document-1",
            "meta": {"version": "4.3"},
            "groups": [],
            "nodes": nodes,
            "connections": connections,
        }))
        .expect("a graph serializes")
    }
}

/// `prompt_agent_chat.weave`: endpoint -> model -> agent, a prompt pulsing
/// the agent's `run`, and the agent's `events` feeding the chat display and
/// the hook monitor. *base_url* is the local server the run talks to.
fn prompt_agent_chat(base_url: &str) -> Graph {
    Graph::new()
        .node(
            Node::new("n_endpoint", "silk.endpoint")
                .titled("Endpoint")
                .ports(
                    &[("provider", "string"), ("base_url", "string"), ("credential", "string")],
                    &[("endpoint", "endpoint")],
                )
                .param("provider", json!("lmstudio"))
                .param("base_url", json!(base_url))
                .param("credential", json!("LMSTUDIO_API_KEY")),
        )
        .node(
            Node::new("n_model", "silk.model")
                .titled("Model")
                .ports(
                    &[
                        ("endpoint", "endpoint"),
                        ("model", "string"),
                        ("context_max", "int"),
                        ("context_length", "int"),
                        ("supports_tools", "bool"),
                    ],
                    &[("model_obj", "model_handle")],
                )
                .param("model", json!("qwen3-8b"))
                .param("context_max", json!(131072))
                .param("context_length", json!(8192))
                .param("supports_tools", json!(true)),
        )
        .node(
            Node::new("n_agent", "silk.agent")
                .titled("Agent")
                .ports(
                    &[
                        ("model_obj", "model_handle"),
                        ("toolset", "silk_toolset"),
                        ("role", "silk_role"),
                        ("system_prompt", "string"),
                        ("user_prompt", "string"),
                        ("inbox", "agent_message"),
                        ("run", "exec"),
                        ("permissions", "file_permissions"),
                        ("budget", "string"),
                        ("classifier", "silk_classifier"),
                    ],
                    &[
                        ("response", "string"),
                        ("outbox", "agent_message"),
                        ("events", "events"),
                        ("done", "exec"),
                    ],
                )
                .param("budget", json!("")),
        )
        .node(
            Node::new("n_prompt", "silk.prompt")
                .titled("Prompt")
                .ports(&[], &[("prompt", "string"), ("chat", "exec")]),
        )
        .node(Node::new("n_chat", "silk.chat_display").titled("Chat").ports(&[("event", "events")], &[]))
        .node(
            Node::new("n_hooks", "silk.hook_monitor")
                .titled("Hooks")
                .ports(&[("event", "events")], &[("counts", "dict")]),
        )
        .wire("n_endpoint", "endpoint", "n_model", "endpoint")
        .wire("n_model", "model_obj", "n_agent", "model_obj")
        .wire("n_prompt", "chat", "n_agent", "run")
        .wire("n_agent", "events", "n_chat", "event")
        .wire("n_agent", "events", "n_hooks", "event")
}

/// A temporary folder, removed when the test ends.
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> TempDir {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("weave-dev-m7-1-{}-{tag}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("a temp dir");
        TempDir { path }
    }

    fn join(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }

    fn write(&self, name: &str, text: &str) -> PathBuf {
        let path = self.path.join(name);
        fs::write(&path, text).expect("a temp file");
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// One target directory for every build this file makes.
fn build_cache() -> PathBuf {
    static CACHE: OnceLock<PathBuf> = OnceLock::new();
    CACHE
        .get_or_init(|| {
            let dir = std::env::temp_dir().join("weave-m7-1-test-target");
            fs::create_dir_all(&dir).expect("the shared build cache");
            dir
        })
        .clone()
}

/// The options an M7.1 compile runs with.
fn silk_options(graph: &Path) -> CompileOptions {
    CompileOptions {
        graph_path: graph.to_path_buf(),
        target: CompileTarget::Exe,
        features: vec!["silk".into()],
        policy: Some("deny-all".into()),
        debug: true,
        target_dir: Some(build_cache()),
        ..CompileOptions::default()
    }
}

/// Every crate name a `cargo tree --prefix none` lists, once each: the
/// dependency check compares names, not substrings (`dtoa-short` is not `ort`).
fn crates(tree: &str) -> Vec<String> {
    let mut names: Vec<String> = tree
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .filter(|name| !name.is_empty())
        .map(|name| name.to_string())
        .collect();
    names.sort();
    names.dedup();
    names
}

/// §8's and §9's dependency invariants, over an emitted project's tree.
fn assert_headless_silk(tree: &str) {
    let names = crates(tree);
    for wanted in ["weave-silk", "silk-runtime"] {
        assert!(names.iter().any(|name| name == wanted), "`{wanted}` is linked: {names:?}");
    }
    for banned in ["ort", "lbug", "pyo3", "rusqlite", "libsqlite3-sys"] {
        assert!(!names.iter().any(|name| name == banned), "`{banned}` is not a dependency");
    }
    for banned in ["gpui", "lace", "llama"] {
        assert!(
            !names.iter().any(|name| name.starts_with(banned)),
            "no `{banned}*` crate is linked: {names:?}"
        );
    }
}

/// The `cargo tree` of an emitted project, one crate per line.
fn cargo_tree(project: &Path) -> String {
    let run = Command::new(env!("CARGO"))
        .args(["tree", "--manifest-path"])
        .arg(project.join("Cargo.toml"))
        .args(["--offline", "--prefix", "none", "--no-dedupe"])
        .output()
        .expect("cargo tree runs");
    assert!(run.status.success(), "cargo tree failed:\n{}", String::from_utf8_lossy(&run.stderr));
    String::from_utf8_lossy(&run.stdout).into_owned()
}

// --- 1. the emitted project (runs everywhere) -------------------------------

#[test]
fn an_m7_1_project_is_emitted_and_links_only_headless_silk() {
    let tmp = TempDir::new("emit");
    let graph = tmp.write("prompt_agent_chat.weave", &prompt_agent_chat("http://127.0.0.1:1234/v1").text());
    let out = tmp.join("project");
    let opts = CompileOptions { emit_project: Some(out.clone()), ..silk_options(&graph) };
    let plan = analyze(&opts).expect("the fixture compiles with Silk");
    weave_dev::compile::codegen::emit_project(&plan, &out, &opts).expect("the project is emitted");

    // §8.1 / §8.4: Silk is linked headless -- no GPUI, no `lace`, and a lock
    // pinned to the same Silk tag Weave itself builds.
    let manifest = fs::read_to_string(out.join("Cargo.toml")).expect("the manifest");
    let silk = manifest
        .lines()
        .find(|line| line.starts_with("weave-silk"))
        .unwrap_or_else(|| panic!("a `weave-silk` dependency:\n{manifest}"));
    assert!(!silk.contains("features"), "default features only:\n{silk}");
    assert!(manifest.contains("tokio = { version = \"1.53\""), "{manifest}");
    assert!(manifest.contains("license = \"AGPL-3.0-only\""), "{manifest}");
    assert!(out.join("Cargo.lock").is_file(), "the workspace's lock travels");

    // The graph travels with its policy and all six nodes.
    let spec: J =
        serde_json::from_str(&fs::read_to_string(out.join("src/graph_spec.json")).expect("the spec"))
            .expect("the spec is JSON");
    assert_eq!(spec["silk_policy"], json!("deny-all"));
    assert_eq!(spec["target"], json!("exe"));
    assert_eq!(spec["nodes"].as_array().map(|n| n.len()), Some(6), "every node survives: {spec}");

    // The entry point is the Silk CLI: prompt, policy, stream, and --describe
    // naming what a canvas-free executable excludes (§8.5).
    let main = fs::read_to_string(out.join("src/main.rs")).expect("the entry point");
    for wanted in ["--prompt", "--policy", "--stream", "AGPL-3.0-only", "excluded_tools", "native_tools"] {
        assert!(main.contains(wanted), "`{wanted}` in the Silk CLI:\n{main}");
    }
    // The runtime drives the graph through the shared compiled helpers.
    let runtime = fs::read_to_string(out.join("src/engine_run.rs")).expect("the runtime");
    for wanted in ["evaluate_silk", "CompiledSilkHost", "drive_graph", "weave_silk::compiled"] {
        assert!(runtime.contains(wanted), "`{wanted}` in the runtime:\n{runtime}");
    }

    // §9's dependency hygiene: the tree resolves and stays headless.
    assert_headless_silk(&cargo_tree(&out));
}

// --- 2. the full gate (needs the sibling's `weave_silk::compiled`) ----------

/// A local OpenAI-compatible chat-completions server: one SSE stream per
/// request, the deltas *chunks* names, then `[DONE]`.
fn spawn_sse_server(chunks: &[&str], requests: usize) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a free port");
    let addr = listener.local_addr().expect("the bound address");
    let chunks: Vec<String> = chunks.iter().map(|c| (*c).to_string()).collect();
    std::thread::spawn(move || {
        for stream in listener.incoming().take(requests) {
            let Ok(mut socket) = stream else { break };
            // Read the request head, so the client's write completes.
            let mut head = Vec::new();
            let mut buf = [0u8; 2048];
            while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                match socket.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => head.extend_from_slice(&buf[..n]),
                }
            }
            let mut body = String::new();
            for chunk in &chunks {
                body.push_str(&format!("data: {chunk}\n\n"));
            }
            body.push_str("data: [DONE]\n\n");
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncache-control: no-cache\r\n\
                 connection: close\r\ncontent-length: {}\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(response.as_bytes());
            let _ = socket.flush();
        }
    });
    format!("http://127.0.0.1:{}/v1", addr.port())
}

/// One OpenAI `chat.completion.chunk` carrying *text*.
fn chunk(text: &str) -> String {
    json!({
        "id": "chatcmpl-test",
        "object": "chat.completion.chunk",
        "created": 0,
        "model": "qwen3-8b",
        "choices": [{"index": 0, "delta": {"content": text}, "finish_reason": null}],
    })
    .to_string()
}

#[test]
fn prompt_agent_chat_streams_and_shuts_silk_down() {
    let tmp = TempDir::new("gate");
    let hello = chunk("Hello");
    let world = chunk(", world");
    let base_url = spawn_sse_server(&[hello.as_str(), world.as_str()], 8);
    // Prefer the real repository fixture (`weave/plugins/silk/fixtures/v7/prompt_agent_chat.weave`)
    // when checked out, overriding `base_url` via `--input` JSON at runtime; fall
    // back to the identical inline graph when the submodule is absent.
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../weave/plugins/silk/fixtures/v7/prompt_agent_chat.weave");
    let (graph, input_override) = if fixture.is_file() {
        let override_path = tmp.write("override.json", &json!({"base_url": base_url}).to_string());
        (fixture, Some(override_path))
    } else {
        (tmp.write("prompt_agent_chat.weave", &prompt_agent_chat(&base_url).text()), None)
    };
    let opts = CompileOptions { out: Some(tmp.join("dist")), ..silk_options(&graph) };
    let result = weave_dev::compile::compile(&opts).expect("the M7.1 executable builds");
    let exe = result.artifacts.first().expect("the packaged executable").clone();
    let project = result.project_dir.clone().expect("emitted project dir");
    let state_dir = tmp.join("silk-state");
    let empty_path = tmp.join("empty-path");
    fs::create_dir_all(&empty_path).expect("empty PATH dir");

    // The run: a prompt, `deny-all`, isolated SILK_STATE_DIR, Python off PATH,
    // and deltas streamed as they arrive.
    let mut cmd = Command::new(&exe);
    cmd.args(["--prompt", "say hello", "--policy", "deny-all", "--stream"])
        .env("SILK_STATE_DIR", &state_dir)
        .env("PATH", &empty_path)
        .env_remove("PYTHONHOME")
        .env_remove("PYTHONPATH");
    if let Some(ref input_file) = input_override {
        cmd.arg("--input").arg(input_file);
    }
    let run = cmd.output().expect("the compiled executable runs");
    let stdout = String::from_utf8_lossy(&run.stdout);
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(run.status.success(), "the run succeeds:\nstdout: {stdout}\nstderr: {stderr}");
    // §9: the deltas reached stderr while the agent ran, and the response is
    // a boundary output.
    assert!(stderr.contains("Hello"), "the deltas stream:\n{stderr}");
    assert!(stderr.contains(", world"), "the whole response streams:\n{stderr}");
    let outputs: J = serde_json::from_str(stdout.trim()).expect("the outputs are JSON");
    assert_eq!(outputs["response"].as_str(), Some("Hello, world"), "exact streamed response:\n{stdout}");
    // The runtime shut down: complete, not merely attempted.
    assert!(stderr.contains("shutdown complete"), "Silk tore down cleanly:\n{stderr}");

    // --describe names the policy, the licence, and the excluded tools.
    let described = Command::new(&exe)
        .args(["--describe", "--policy", "deny-all"])
        .env("SILK_STATE_DIR", &state_dir)
        .output()
        .expect("--describe runs");
    assert!(described.status.success(), "{}", String::from_utf8_lossy(&described.stderr));
    let described: J =
        serde_json::from_str(String::from_utf8_lossy(&described.stdout).trim()).expect("describe JSON");
    assert_eq!(described["silk"], json!(true));
    assert_eq!(described["policy"], json!("deny-all"));
    assert_eq!(described["license"], json!("AGPL-3.0-only"));
    assert_eq!(described["excluded_tools"], json!(["place_node", "connect", "node_dev_*"]));
    let tools: Vec<&str> = described["native_tools"]
        .as_array()
        .expect("the native tool names")
        .iter()
        .filter_map(J::as_str)
        .collect();
    assert!(!tools.is_empty(), "the toolbox is not empty: {tools:?}");
    for excluded in [
        "place_node",
        "connect",
        "disconnect",
        "delete_node",
        "set_param",
        "move_node",
        "group_nodes",
        "ungroup_nodes",
        "load_suite",
        "reload_suite",
    ] {
        assert!(!tools.contains(&excluded), "`{excluded}` is excluded: {tools:?}");
    }
    assert!(
        !tools.iter().any(|tool| tool.starts_with("node_dev_")),
        "no `node_dev_*` tool is offered: {tools:?}"
    );

    // A policy the runtime cannot parse fails the run, exactly once.
    let refused = Command::new(&exe)
        .args(["--prompt", "x", "--policy", "bogus"])
        .env("SILK_STATE_DIR", &state_dir)
        .output()
        .expect("the executable runs");
    assert_eq!(refused.status.code(), Some(1), "a bad policy is a failed run");
    assert!(!refused.status.success());

    // §9's dependency hygiene, now over the project that was actually built.
    assert_headless_silk(&cargo_tree(&project));
}
