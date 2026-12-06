// SPDX-License-Identifier: AGPL-3.0-only

//! The M7.2 acceptance gate (`docs/M7_COMPILER_PLAN.md` §4 M7.2, §9): a
//! compiled `--target app` crate is a standalone GPUI window -- no Python, no
//! Silk unless the feature is asked for, and none of the sidecar crates
//! (`ort`, `lbug`, `pyo3`, `rusqlite`, `libsqlite3-sys`, `Qt`, `llama*`) in
//! its tree -- and `--target app --features silk` links `weave-silk` and
//! `silk-gpui` into that window and nothing heavier.
//!
//! Two layers:
//!
//! * [`pure_compute_app_project_emits_without_silk_or_python`] and
//!   [`silk_app_project_emits_with_silk_gpui_and_no_forbidden_crates`] need
//!   only the compiler: they emit the project, hold its `Cargo.toml`, its
//!   embedded spec and its `cargo tree` to §8's and §4 M7.2's invariants.
//!   These two run everywhere.
//! * [`compiled_pure_compute_app_builds_and_describes`] and
//!   [`compiled_silk_app_builds_and_describes`] are the full gate: they build
//!   the real window and run `<exe> --describe` with Python off `PATH`. They
//!   need `weave_gpui::run_app` and `weave_silk::runtime::finish_compiled_session`
//!   (the sibling worker's `m72-app-shell` branch), so they are `#[ignore]`d
//!   on this branch and un-ignored as soon as the two branches merge.

use std::fs;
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
    panels: Vec<J>,
}

impl Graph {
    fn new() -> Graph {
        Graph { nodes: Vec::new(), wires: Vec::new(), panels: Vec::new() }
    }

    fn node(mut self, node: Node) -> Graph {
        self.nodes.push(node);
        self
    }

    fn wire(mut self, src: &str, src_port: &str, dst: &str, dst_port: &str) -> Graph {
        self.wires.push((src.into(), src_port.into(), dst.into(), dst_port.into()));
        self
    }

    /// Mirror *uid* into *section* at *order*, the way an M7.2 layout does.
    fn surface(mut self, uid: &str, title: &str, section: &str, order: i32) -> Graph {
        self.panels.push(json!({
            "node_uuid": uid,
            "title": title,
            "section": section,
            "order": order,
        }));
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
            "panels": {"dynamic": [], "static": self.panels},
            "groups": [],
            "nodes": nodes,
            "connections": connections,
        }))
        .expect("a graph serializes")
    }
}

/// A pure-compute app's graph: an input, the sum, the display that shows it,
/// and an `Action` saver -- Class 1, 3 and 4 in one window (§3).
fn compute_app() -> Graph {
    Graph::new()
        .node(Node::new("n_in", "FloatInputNode").titled("Value").param("internal_value", json!(2.0)))
        .node(
            Node::new("n_sum", "PythonArithmeticNode")
                .titled("Sum")
                .ports(&[("A", "float"), ("B", "float")], &[("result", "float")]),
        )
        .node(Node::new("n_show", "GenericDisplayNode").titled("Shown").ports(&[("data", "any")], &[]))
        .node(
            Node::new("n_save", "TextFileSaveNode")
                .titled("Save the total")
                .ports(&[("text", "string"), ("path", "string")], &[]),
        )
        .wire("n_in", "value", "n_sum", "A")
        .wire("n_sum", "result", "n_show", "data")
        .surface("n_in", "Value", "controls", 0)
        .surface("n_save", "Save the total", "actions", 5)
        .surface("n_show", "Shown", "outputs", 1000)
}

/// `prompt_agent_chat.weave`: endpoint -> model -> agent, a prompt pulsing
/// the agent's `run`, and the agent's `events` feeding the chat display and
/// the hook monitor.
fn prompt_agent_chat() -> Graph {
    Graph::new()
        .node(
            Node::new("n_endpoint", "silk.endpoint")
                .titled("Endpoint")
                .ports(
                    &[("provider", "string"), ("base_url", "string"), ("credential", "string")],
                    &[("endpoint", "endpoint")],
                )
                .param("provider", json!("lmstudio"))
                .param("base_url", json!("http://127.0.0.1:1234/v1"))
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
        let path = std::env::temp_dir().join(format!("weave-dev-m7-2-{}-{tag}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("a temp dir");
        TempDir { path }
    }

    fn join(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }

    fn write(&self, name: &str, text: &str) -> PathBuf {
        let path = self.path.join(name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("a temp subdir");
        }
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
            let dir = std::env::temp_dir().join("weave-m7-2-test-target");
            fs::create_dir_all(&dir).expect("the shared build cache");
            dir
        })
        .clone()
}

/// The options an M7.2 compile runs with: `--target app`, a debug build (so
/// the gate's full run is quick) and the shared cache.
fn app_options(graph: &Path) -> CompileOptions {
    CompileOptions {
        graph_path: graph.to_path_buf(),
        target: CompileTarget::App,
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

/// An emitted project's dependency tree, one crate per line.
///
/// `--offline` keeps the check off the network when the machine already holds
/// every crate Weave builds with; a host that has never resolved GPUI's tree
/// is asked to fetch it instead of failing the gate on a cold cache.
fn cargo_tree(project: &Path) -> String {
    let manifest = project.join("Cargo.toml");
    let run = |offline: bool| {
        let mut cmd = Command::new(env!("CARGO"));
        cmd.args(["tree", "--manifest-path"]).arg(&manifest).args(["--prefix", "none", "--no-dedupe"]);
        if offline {
            cmd.arg("--offline");
        }
        cmd.output().expect("cargo tree runs")
    };
    let first = run(true);
    if first.status.success() {
        return String::from_utf8_lossy(&first.stdout).into_owned();
    }
    let second = run(false);
    assert!(
        second.status.success(),
        "cargo tree failed:\n{}\n{}{}",
        String::from_utf8_lossy(&first.stderr),
        String::from_utf8_lossy(&second.stderr),
        String::from_utf8_lossy(&second.stdout)
    );
    String::from_utf8_lossy(&second.stdout).into_owned()
}

/// §9's dependency hygiene for every compiled target: no Python, no SQLite,
/// no ONNXRuntime, no `lbug`, no Qt and no `llama*` crate.
fn assert_no_forbidden(names: &[String]) {
    for banned in ["ort", "lbug", "pyo3", "rusqlite", "libsqlite3-sys"] {
        assert!(!names.iter().any(|name| name == banned), "`{banned}` is not a dependency: {names:?}");
    }
    for banned in ["qt", "llama"] {
        assert!(
            !names.iter().any(|name| name.starts_with(banned)),
            "no `{banned}*` crate is linked: {names:?}"
        );
    }
}

/// The surfaces a project was compiled with, by uid, section and order.
fn surfaces_of(spec: &J) -> Vec<(String, String, i32)> {
    spec["surfaces"]
        .as_array()
        .unwrap_or_else(|| panic!("the spec holds surfaces: {spec}"))
        .iter()
        .map(|s| {
            (
                s["uid"].as_str().unwrap_or_default().to_string(),
                s["section"].as_str().unwrap_or_default().to_string(),
                s["order"].as_i64().unwrap_or_default() as i32,
            )
        })
        .collect()
}

// --- 1. a pure-compute app project (runs everywhere) ------------------------

#[test]
fn pure_compute_app_project_emits_without_silk_or_python() {
    let tmp = TempDir::new("emit-plain");
    let graph = tmp.write("compute_app.weave", &compute_app().text());
    let out = tmp.join("project");
    let opts = CompileOptions { emit_project: Some(out.clone()), ..app_options(&graph) };
    let plan = analyze(&opts).expect("a mirrored compute graph compiles into an app");
    weave_dev::compile::codegen::emit_project(&plan, &out, &opts).expect("the project is emitted");

    // §4 M7.2: the app renders the mirror contract, with the layout hints the
    // mirrors carried.
    let spec: J =
        serde_json::from_str(&fs::read_to_string(out.join("src/graph_spec.json")).expect("the spec"))
            .expect("the spec is JSON");
    assert_eq!(spec["target"], json!("app"));
    assert_eq!(spec["silk"], json!(false));
    assert_eq!(
        surfaces_of(&spec),
        [
            ("n_in".to_string(), "controls".to_string(), 0),
            ("n_save".to_string(), "actions".to_string(), 5),
            ("n_show".to_string(), "outputs".to_string(), 1000),
        ]
    );
    assert_eq!(spec["nodes"].as_array().map(|n| n.len()), Some(4), "the whole graph travels: {spec}");

    // A window, not a CLI: one binary, and the client stack it runs on.
    let manifest = fs::read_to_string(out.join("Cargo.toml")).expect("the manifest");
    assert!(manifest.contains("\n[[bin]]\n"), "{manifest}");
    let gpui = manifest
        .lines()
        .find(|line| line.starts_with("weave-gpui = "))
        .unwrap_or_else(|| panic!("a `weave-gpui` dependency:\n{manifest}"));
    assert!(!gpui.contains("silk"), "a pure-compute window links no Silk: {gpui}");
    assert!(manifest.contains("weave-view = { path = "), "{manifest}");
    assert!(manifest.contains("weave-control = { path = "), "{manifest}");
    for absent in ["weave-silk", "silk-", "tokio", "gpui-kit ="] {
        assert!(!manifest.contains(absent), "`{absent}` is not a dependency of this app:\n{manifest}");
    }

    let main = fs::read_to_string(out.join("src/main.rs")).expect("the entry point");
    for wanted in ["--theme", "--describe", "run_app", "engine_run::app_config"] {
        assert!(main.contains(wanted), "`{wanted}` in the app's main:\n{main}");
    }
    assert!(!main.contains("weave_silk"), "a pure-compute app names no Silk:\n{main}");
    let runtime = fs::read_to_string(out.join("src/engine_run.rs")).expect("the runtime");
    for wanted in ["build_app_session", ".load(GRAPH_DOCUMENT)", "AppShellConfig"] {
        assert!(runtime.contains(wanted), "`{wanted}` in the runtime:\n{runtime}");
    }
    let document: J =
        serde_json::from_str(&fs::read_to_string(out.join("src/graph_document.json")).expect("the document"))
            .expect("the document is JSON");
    assert_eq!(document["format"], json!("weave-document-1"));
    assert_eq!(document["nodes"].as_array().map(|n| n.len()), Some(4), "{document}");

    // §9's dependency hygiene, over the window's own tree.
    let names = crates(&cargo_tree(&out));
    assert_no_forbidden(&names);
    assert!(!names.iter().any(|name| name.starts_with("silk")), "no `silk*` crate: {names:?}");
    assert!(!names.iter().any(|name| name == "weave-silk"), "no `weave-silk`: {names:?}");
    for wanted in ["weave-gpui", "weave-view", "weave-control"] {
        assert!(names.iter().any(|name| name == wanted), "`{wanted}` is linked: {names:?}");
    }
    assert!(names.iter().any(|name| name == "lace-gpui"), "the Lace window is drawn: {names:?}");
}

// --- 2. a Silk app project (runs everywhere) --------------------------------

#[test]
fn silk_app_project_emits_with_silk_gpui_and_no_forbidden_crates() {
    let tmp = TempDir::new("emit-silk");
    let graph = tmp.write("prompt_agent_chat.weave", &prompt_agent_chat().text());
    let out = tmp.join("project");
    let opts = CompileOptions {
        features: vec!["silk".into()],
        auto_surface: true,
        emit_project: Some(out.clone()),
        ..app_options(&graph)
    };
    let plan = analyze(&opts).expect("the Silk fixture compiles into an app");

    // §8.1: linking Silk says what the licence is, and the surfaces are the
    // two-pane form `--auto-surface` chose.
    let license =
        plan.diagnostics.iter().find(|d| d.code == "WC_LICENSE").expect("the AGPL notice is emitted");
    assert!(license.message.contains("AGPL-3.0-only"), "{}", license.message);
    weave_dev::compile::codegen::emit_project(&plan, &out, &opts).expect("the project is emitted");

    let spec: J =
        serde_json::from_str(&fs::read_to_string(out.join("src/graph_spec.json")).expect("the spec"))
            .expect("the spec is JSON");
    assert_eq!(spec["target"], json!("app"));
    assert_eq!(spec["silk"], json!(true));
    assert_eq!(
        surfaces_of(&spec),
        [
            ("n_endpoint".to_string(), "inputs".to_string(), 0),
            ("n_agent".to_string(), "inputs".to_string(), 1),
            ("n_prompt".to_string(), "inputs".to_string(), 2),
            ("n_chat".to_string(), "outputs".to_string(), 1000),
            ("n_hooks".to_string(), "outputs".to_string(), 1001),
        ]
    );
    assert_eq!(spec["nodes"].as_array().map(|n| n.len()), Some(6), "the whole graph travels: {spec}");

    // The window links Silk, and Silk's GPUI half: §4 M7.2's full in-process UI.
    let manifest = fs::read_to_string(out.join("Cargo.toml")).expect("the manifest");
    let gpui = manifest
        .lines()
        .find(|line| line.starts_with("weave-gpui = "))
        .unwrap_or_else(|| panic!("a `weave-gpui` dependency:\n{manifest}"));
    assert!(gpui.contains("features = [\"silk\"]"), "{gpui}");
    let silk = manifest
        .lines()
        .find(|line| line.starts_with("weave-silk = "))
        .unwrap_or_else(|| panic!("a `weave-silk` dependency:\n{manifest}"));
    assert!(silk.contains("features = [\"gpui\"]"), "{silk}");
    // The window's Silk is not the headless CLI's: no tokio of its own.
    assert!(!manifest.contains("tokio = {"), "a window brings no CLI runtime:\n{manifest}");

    let main = fs::read_to_string(out.join("src/main.rs")).expect("the entry point");
    for wanted in ["configure_sidecars_from_exe", "process_host", "default_extensions", "shutdown_attached"] {
        assert!(main.contains(wanted), "`{wanted}` in the app's main:\n{main}");
    }

    // The tree resolves, links Silk and its window half, and stays clean.
    let names = crates(&cargo_tree(&out));
    assert_no_forbidden(&names);
    for wanted in ["weave-gpui", "weave-silk", "silk-gpui", "silk-runtime"] {
        assert!(names.iter().any(|name| name == wanted), "`{wanted}` is linked: {names:?}");
    }
}

// --- 3. the full gates (need the m72-app-shell merge) -----------------------

/// Run *exe* with `--describe`, with Python off `PATH`: a compiled app must
/// answer without either.
fn describe(exe: &Path, tmp: &TempDir) -> J {
    let empty_path = tmp.join("empty-path");
    fs::create_dir_all(&empty_path).expect("an empty PATH dir");
    let run = Command::new(exe)
        .arg("--describe")
        .env("PATH", &empty_path)
        .env_remove("PYTHONHOME")
        .env_remove("PYTHONPATH")
        .output()
        .expect("the compiled app runs");
    assert!(
        run.status.success(),
        "--describe failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    serde_json::from_slice(&run.stdout).expect("--describe answers JSON")
}

#[test]
#[ignore = "requires m72-app-shell merge (WeaveWindow::open_app / run_app / finish_compiled_session)"]
fn compiled_pure_compute_app_builds_and_describes() {
    let tmp = TempDir::new("build-plain");
    let graph = tmp.write("compute_app.weave", &compute_app().text());
    let opts = CompileOptions { out: Some(tmp.join("dist")), ..app_options(&graph) };
    let result = weave_dev::compile::compile(&opts).expect("the app builds");
    let exe = result.artifacts.first().expect("the packaged app").clone();

    let described = describe(&exe, &tmp);
    assert_eq!(described["format"], json!("weave-compiled-1"));
    assert_eq!(described["target"], json!("app"));
    assert_eq!(described["silk"], json!(false));
    assert_eq!(described["license"], json!("AGPL-3.0-only"));
    let surfaces: Vec<&str> = described["surfaces"]
        .as_array()
        .expect("the surfaces")
        .iter()
        .map(|s| s["uid"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(surfaces, ["n_in", "n_save", "n_show"], "every mirrored surface is described");
    assert_eq!(described["surfaces"][0]["section"], json!("controls"));
    assert_eq!(described["surfaces"][2]["order"], json!(1000));
}

#[test]
#[ignore = "requires m72-app-shell merge (WeaveWindow::open_app / run_app / finish_compiled_session)"]
fn compiled_silk_app_builds_and_describes() {
    let tmp = TempDir::new("build-silk");
    let graph = tmp.write("prompt_agent_chat.weave", &prompt_agent_chat().text());
    let opts = CompileOptions {
        features: vec!["silk".into()],
        auto_surface: true,
        out: Some(tmp.join("dist")),
        ..app_options(&graph)
    };
    let result = weave_dev::compile::compile(&opts).expect("the Silk app builds");
    let exe = result.artifacts.first().expect("the packaged app").clone();

    let described = describe(&exe, &tmp);
    assert_eq!(described["target"], json!("app"));
    assert_eq!(described["silk"], json!(true));
    assert_eq!(described["license"], json!("AGPL-3.0-only"));
    assert_eq!(described["excluded_tools"], json!(["place_node", "connect", "node_dev_*"]));
    let surfaces: Vec<&str> = described["surfaces"]
        .as_array()
        .expect("the surfaces")
        .iter()
        .map(|s| s["uid"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(surfaces, ["n_endpoint", "n_agent", "n_prompt", "n_chat", "n_hooks"]);
}
