// SPDX-License-Identifier: AGPL-3.0-only

//! The M7.2 acceptance gate (`docs/M7_COMPILER_PLAN.md` §4 M7.2, §9): a
//! compiled `--target app` crate is a standalone GPUI window -- no Python, no
//! Silk, and none of the sidecar crates (`ort`, `lbug`, `pyo3`, `rusqlite`,
//! `libsqlite3-sys`, `Qt`, `llama*`) in its tree. A graph whose kinds come
//! from a plugin set (Silk's among them) compiles into a window that carries
//! the set in `plugins/` beside it and loads it at start, linking none of
//! its code (OKFGRAPH_SESSION_AND_PLUGIN_PLAN §8.3 step 7).
//!
//! Two layers:
//!
//! * [`pure_compute_app_project_emits_without_silk_or_python`] and
//!   [`plugin_set_app_project_emits_with_a_plugin_host_and_no_set_code`] need
//!   only the compiler: they emit the project, hold its `Cargo.toml`, its
//!   embedded spec and its `cargo tree` to §8's and §4 M7.2's invariants.
//! * [`compiled_pure_compute_app_builds_and_describes`] and
//!   [`compiled_plugin_set_app_carries_its_sets_and_describes`] are the full
//!   gate: they build the real window and run `<exe> --describe` with Python
//!   off `PATH`.

use std::fs;
use std::path::Path;
use std::process::Command;

use serde_json::{Value as J, json};

use weave_dev::compile::{CompileOptions, CompileTarget, analyze};

mod common;

use common::{Graph, Node, TempDir, build_cache, cargo_tree, crates};

// --- a `.weave` file on disk ------------------------------------------------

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
/// the hook monitor. Every kind is the `silk` set's ([`silk_sets`]).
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

/// The kinds [`prompt_agent_chat`] uses.
const SILK_KINDS: &[&str] =
    &["silk.endpoint", "silk.model", "silk.agent", "silk.prompt", "silk.chat_display", "silk.hook_monitor"];

/// A `--plugin-root` holding a `silk` set (one service process serving
/// [`SILK_KINDS`], requiring `craie`) and the `craie` set.
fn silk_sets(tmp: &TempDir) -> std::path::PathBuf {
    let list = |items: &[&str]| items.iter().map(|s| format!("{s:?}")).collect::<Vec<_>>().join(", ");
    let set = |id: &str, nodes: &[&str], requires: &[&str]| {
        let manifest = format!(
            "format = \"weave-plugin 1.1\"\n\n[plugin]\npublisher = \"opticswolf\"\nid = \"{id}\"\n\
             version = \"0.7.0\"\nweave = \"{}\"\nrequires = [{}]\n\n[[component]]\nid = \"{id}.service\"\n\
             provider = \"process\"\npath = \"bin/{id}-weave-plugin\"\ncontract = \"weave-node 2.0\"\n\
             nodes = [{}]\n",
            weave_dev::weave_version_range(),
            list(requires),
            list(nodes),
        );
        let dir = tmp.join("sets").join(id);
        fs::create_dir_all(dir.join("bin")).expect("a set folder");
        fs::write(dir.join("weave-plugin.toml"), manifest).expect("the manifest");
        fs::write(dir.join("bin").join(format!("{id}-weave-plugin")), "#!binary").expect("the component");
    };
    set("silk", SILK_KINDS, &["opticswolf/craie >=0.1"]);
    set("craie", &["craie.search"], &[]);
    tmp.join("sets")
}

/// The options an M7.2 compile runs with: `--target app`, a debug build (so
/// the gate's full run is quick) and the shared cache.
fn app_options(graph: &Path) -> CompileOptions {
    CompileOptions {
        graph_path: graph.to_path_buf(),
        target: CompileTarget::App,
        debug: true,
        target_dir: Some(build_cache("weave-m7-2-test-target")),
        ..CompileOptions::default()
    }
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
    assert_eq!(spec["plugin_sets"], json!([]));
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

// --- 2. a plugin-set app project (runs everywhere) --------------------------

#[test]
fn plugin_set_app_project_emits_with_a_plugin_host_and_no_set_code() {
    let tmp = TempDir::new("emit-sets");
    let graph = tmp.write("prompt_agent_chat.weave", &prompt_agent_chat().text());
    let out = tmp.join("project");
    let opts = CompileOptions {
        auto_surface: true,
        emit_project: Some(out.clone()),
        plugin_roots: vec![silk_sets(&tmp)],
        ..app_options(&graph)
    };
    let plan = analyze(&opts).expect("the Silk graph compiles into an app that carries its sets");
    weave_dev::compile::codegen::emit_project(&plan, &out, &opts).expect("the project is emitted");

    let spec: J =
        serde_json::from_str(&fs::read_to_string(out.join("src/graph_spec.json")).expect("the spec"))
            .expect("the spec is JSON");
    assert_eq!(spec["target"], json!("app"));
    assert_eq!(spec["plugin_sets"], json!(["opticswolf/silk", "opticswolf/craie"]));
    // `--auto-surface` knows no set's kinds by name: what a person starts
    // from is what nothing feeds, and the readouts are what nothing reads.
    assert_eq!(
        surfaces_of(&spec),
        [
            ("n_endpoint".to_string(), "inputs".to_string(), 0),
            ("n_prompt".to_string(), "inputs".to_string(), 1),
            ("n_chat".to_string(), "outputs".to_string(), 1000),
            ("n_hooks".to_string(), "outputs".to_string(), 1001),
        ]
    );
    assert_eq!(spec["nodes"].as_array().map(|n| n.len()), Some(6), "the whole graph travels: {spec}");

    // The window gets a plugin host, and no plugin set's crate.
    let manifest = fs::read_to_string(out.join("Cargo.toml")).expect("the manifest");
    assert!(!manifest.contains("silk"), "{manifest}");
    let control = manifest
        .lines()
        .find(|line| line.starts_with("weave-control = "))
        .unwrap_or_else(|| panic!("a `weave-control` dependency:\n{manifest}"));
    assert!(control.contains("features = [\"plugins\"]"), "{control}");

    let main = fs::read_to_string(out.join("src/main.rs")).expect("the entry point");
    for wanted in ["plugins.list", "register_agent_ui", "run_app"] {
        assert!(main.contains(wanted), "`{wanted}` in the app's main:\n{main}");
    }

    // The tree resolves, and holds no `silk*` crate at all.
    let names = crates(&cargo_tree(&out));
    assert_no_forbidden(&names);
    assert!(!names.iter().any(|name| name.starts_with("silk")), "no `silk*` crate: {names:?}");
    for wanted in ["weave-gpui", "weave-plugin", "weave-agent-ui"] {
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
fn compiled_pure_compute_app_builds_and_describes() {
    let tmp = TempDir::new("build-plain");
    let graph = tmp.write("compute_app.weave", &compute_app().text());
    let opts = CompileOptions { out: Some(tmp.join("dist")), ..app_options(&graph) };
    let result = weave_dev::compile::compile(&opts).expect("the app builds");
    let exe = result.artifacts.first().expect("the packaged app").clone();

    let described = describe(&exe, &tmp);
    assert_eq!(described["format"], json!("weave-compiled-1"));
    assert_eq!(described["target"], json!("app"));
    assert_eq!(described["plugin_sets"], json!([]));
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
fn compiled_plugin_set_app_carries_its_sets_and_describes() {
    let tmp = TempDir::new("build-sets");
    let graph = tmp.write("prompt_agent_chat.weave", &prompt_agent_chat().text());
    let dist = tmp.join("dist");
    let opts = CompileOptions {
        auto_surface: true,
        out: Some(dist.clone()),
        plugin_roots: vec![silk_sets(&tmp)],
        ..app_options(&graph)
    };
    let result = weave_dev::compile::compile(&opts).expect("the app builds");
    assert_eq!(result.plugin_sets, ["opticswolf/silk", "opticswolf/craie"]);
    let exe = result.artifacts.first().expect("the packaged app").clone();

    // §8.3 step 7: the sets sit beside the window, where it loads them from.
    for (folder, component) in
        [("opticswolf__silk", "silk-weave-plugin"), ("opticswolf__craie", "craie-weave-plugin")]
    {
        let set = dist.join("plugins").join(folder);
        assert!(set.join("weave-plugin.toml").is_file(), "{} is carried", set.display());
        assert!(set.join("bin").join(component).is_file(), "{component} is carried");
    }

    let described = describe(&exe, &tmp);
    assert_eq!(described["target"], json!("app"));
    assert_eq!(described["plugin_sets"], json!(["opticswolf/silk", "opticswolf/craie"]));
    assert_eq!(described["license"], json!("AGPL-3.0-only"));
    assert_eq!(described["excluded_tools"], json!(["place_node", "connect", "node_dev_*"]));
    let surfaces: Vec<&str> = described["surfaces"]
        .as_array()
        .expect("the surfaces")
        .iter()
        .map(|s| s["uid"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(surfaces, ["n_endpoint", "n_prompt", "n_chat", "n_hooks"]);
}
