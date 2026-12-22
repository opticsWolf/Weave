// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Stage 5's first half: a [`CompilePlan`] turned into a standalone Cargo
//! project (`docs/M7_COMPILER_PLAN.md` §5, §7).
//!
//! The generated crate is self-contained: the surviving graph and its
//! static schedule are embedded as JSON (`src/graph_spec.json`), the runtime
//! that rebuilds and evaluates it is `src/engine_run.rs`, and the entry
//! point is whatever the target asks for -- a CLI for `exe`, a C-ABI static
//! library for `lib`, a `weave-node 2.0` plugin for `node` and `wasm`.
//!
//! Two invariants shape every line emitted here:
//!
//! * **Only what the graph needs.** A `weave-stdlib` + `weave-numpy` graph
//!   gets a `Cargo.toml` naming neither `weave-polars`, `veil-kernels`,
//!   Silk, GPUI nor Python (§9.5).
//! * **No `.weave` file at runtime.** Parameters, saved kernel state,
//!   dynamic facts and the node states all travel in `graph_spec.json`, so
//!   the artifact runs from a folder that holds nothing else.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use indexmap::IndexMap;
use serde::Serialize;
use serde_json::{Value as Json, json};
use weave_core::engine::Engine;
use weave_core::kernels::Catalog;
use weave_core::node::NodeState;
use weave_core::value::Value;

use super::ir::{Suite, graph_digest};
use super::{CompileOptions, CompilePlan, CompileTarget, WitContract};

/// A project written to disk, ready for `cargo build`.
#[derive(Clone, Debug, Serialize)]
pub struct EmittedProject {
    /// The crate's root.
    pub dir: PathBuf,
    /// `Cargo.toml`'s `[package] name`.
    pub crate_name: String,
    /// The identifier the C ABI and the plugin manifest use
    /// (`my_graph`: the crate name with underscores).
    pub lib_ident: String,
    /// SHA-256 over the compiled graph: the build cache key (§5.4).
    pub digest: String,
    /// Every file written, in write order.
    pub files: Vec<PathBuf>,
}

/// Weave's workspace root, as a path a generated `Cargo.toml` can
/// name: `WEAVE_RUST_WORKSPACE` when set, else this crate's `../..`.
///
/// Windows' `\\?\` prefix is stripped and separators normalised to `/`, so
/// the emitted path dependency reads the same on every host.
pub fn workspace_root() -> PathBuf {
    if let Some(dir) = std::env::var_os("WEAVE_RUST_WORKSPACE") {
        let path = PathBuf::from(dir);
        if path.join("Cargo.toml").is_file() {
            return PathBuf::from(normalize(&path));
        }
    }
    let here = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let canonical = here.canonicalize().unwrap_or(here);
    PathBuf::from(normalize(&canonical))
}

/// *path* as a `Cargo.toml` path dependency: forward slashes, no `\\?\`.
fn normalize(path: &Path) -> String {
    let text = path.to_string_lossy().trim_start_matches(r"\\?\").replace('\\', "/");
    // A trailing slash reads as an empty final segment in cargo's paths.
    text.trim_end_matches('/').to_string()
}

/// Where the C ABI's identifier comes from: a crate name as a C name.
pub fn lib_ident_of(crate_name: &str) -> String {
    crate_name.replace('-', "_")
}

/// Write *plan* into *dir*: `Cargo.toml`, the embedded graph, the runtime
/// and the target's entry point.
pub fn emit_project(plan: &CompilePlan, dir: &Path, opts: &CompileOptions) -> Result<EmittedProject, String> {
    let ws = workspace_root();
    let crate_name = plan.artifact_name.clone();
    let lib_ident = lib_ident_of(&crate_name);
    std::fs::create_dir_all(dir.join("src")).map_err(|e| format!("{}: {e}", dir.display()))?;

    let mut files: Vec<PathBuf> = Vec::new();
    fn write(files: &mut Vec<PathBuf>, path: PathBuf, text: &str) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
        files.push(path);
        Ok(())
    }

    write(&mut files, dir.join("Cargo.toml"), &cargo_toml(plan, &ws, &crate_name, &lib_ident))?;

    // The workspace's lock: cargo then resolves to the versions Weave itself
    // builds with, so a compile is reproducible (and offline-able).
    let lock = ws.join("Cargo.lock");
    if lock.is_file() {
        let text = std::fs::read(&lock).map_err(|e| format!("{}: {e}", lock.display()))?;
        let target = dir.join("Cargo.lock");
        std::fs::write(&target, text).map_err(|e| format!("{}: {e}", target.display()))?;
        files.push(target);
    }

    let spec = serde_json::to_string_pretty(&graph_spec(plan)).map_err(|e| e.to_string())?;
    write(&mut files, dir.join("src/graph_spec.json"), &spec)?;
    write(&mut files, dir.join("src/engine_run.rs"), &engine_run_source(plan))?;

    match (plan.target, plan.wit) {
        (CompileTarget::Exe, _) => write(&mut files, dir.join("src/main.rs"), &main_source(plan))?,
        (CompileTarget::Lib, _) => {
            write(&mut files, dir.join("src/lib.rs"), &lib_source(plan, &lib_ident))?;
            write(&mut files, dir.join(format!("{crate_name}.h")), &header_text(&crate_name, &lib_ident))?;
        }
        (CompileTarget::Node, _) | (CompileTarget::Wasm, WitContract::Node) => {
            write(&mut files, dir.join("src/lib.rs"), &node_source(plan))?;
        }
        (CompileTarget::Wasm, WitContract::Fn) => {
            let wit = ws.join("crates/weave-contracts/contracts/weave-fn/1.0/fn.wit");
            let text = std::fs::read_to_string(&wit).map_err(|e| format!("{}: {e}", wit.display()))?;
            write(&mut files, dir.join("wit/fn.wit"), &text)?;
            write(&mut files, dir.join("src/lib.rs"), &fn_source(plan, &lib_ident))?;
        }
        (CompileTarget::App, _) => {
            // The window's own runtime reads the graph back through
            // `session.load`, so the document travels with the crate.
            let document = serde_json::to_string_pretty(&app_document(plan)).map_err(|e| e.to_string())?;
            write(&mut files, dir.join("src/graph_document.json"), &document)?;
            write(&mut files, dir.join("src/main.rs"), &app_main_source(plan))?;
        }
    }

    // The node/wasm plugin's declaration travels with the crate: it is both
    // the kind it serves and a conformance document a host can read.
    if matches!(plan.target, CompileTarget::Node | CompileTarget::Wasm) {
        let text = serde_json::to_string_pretty(&declaration(plan)).map_err(|e| e.to_string())?;
        write(&mut files, dir.join("src/declaration.json"), &text)?;
    }

    if opts.debug {
        // A `--debug` build reuses the manifest as it is: the profile only
        // applies to `--release`, which a debug build never asks for.
    }
    Ok(EmittedProject {
        dir: dir.to_path_buf(),
        crate_name,
        lib_ident,
        digest: graph_digest(&plan.graph),
        files,
    })
}

/// The graph as the generated crate embeds it: nodes with their saved state,
/// the wires, the boundary ports, and -- for an app -- the surfaces it shows.
fn graph_spec(plan: &CompilePlan) -> Json {
    json!({
        "format": "weave-compile-graph-1",
        "artifact": plan.artifact_name,
        "kind": plan.kind_name,
        "target": plan.target.as_str(),
        "wit": plan.wit.as_str(),
        "needs_fs": plan.needs_fs,
        "silk": has_silk(plan),
        "silk_policy": plan.silk_policy.as_ref().map(|policy| policy.as_str()),
        "nodes": plan.graph.nodes,
        "edges": plan.graph.edges,
        "inputs": plan.graph.inputs,
        "outputs": plan.graph.outputs,
        "surfaces": plan.graph.app_surfaces,
        "schedule": plan.schedule,
    })
}

/// Whether this plan links Silk: the M7.1 `exe` target, and only with
/// `--features silk` (§3 row 5).
fn has_silk(plan: &CompilePlan) -> bool {
    plan.suites.contains(&Suite::Silk)
}

// --- Cargo.toml -------------------------------------------------------------

/// The generated `Cargo.toml`: the crate, the target's section, and the
/// minimal dependency set.
fn cargo_toml(plan: &CompilePlan, ws: &Path, crate_name: &str, lib_ident: &str) -> String {
    let mut out = String::new();
    out.push_str("[package]\n");
    out.push_str(&format!("name = \"{crate_name}\"\n"));
    // Generated crates intentionally stay on edition 2021 (rather than the
    // workspace's edition 2024): the emitted C-ABI templates use `extern "C"`
    // blocks without `unsafe extern "C"` and `#[no_mangle]`, and 2021 keeps
    // standalone generated crates compatible until those templates migrate.
    out.push_str("version = \"0.1.0\"\nedition = \"2021\"\nlicense = \"AGPL-3.0-only\"\npublish = false\n");
    // A TOML string is already quoted: `{:?}` writes the quotes.
    out.push_str(&format!(
        "description = {:?}\n",
        format!("compiled from `weave-dev compile`: {}", plan.kind_name)
    ));

    match plan.target {
        // A CLI and a window are both one binary named after the graph.
        CompileTarget::Exe | CompileTarget::App => {
            out.push_str(&format!("\n[[bin]]\nname = \"{crate_name}\"\npath = \"src/main.rs\"\n"));
        }
        CompileTarget::Lib => {
            out.push_str(&format!(
                "\n[lib]\nname = \"{lib_ident}\"\npath = \"src/lib.rs\"\ncrate-type = [\"staticlib\", \"rlib\"]\n"
            ));
        }
        CompileTarget::Node => {
            out.push_str(&format!(
                "\n[lib]\nname = \"{lib_ident}\"\npath = \"src/lib.rs\"\ncrate-type = [\"cdylib\", \"rlib\"]\n"
            ));
            // `weave_node::export!` writes the C exports under this feature.
            out.push_str("\n[features]\nlibrary = []\n");
        }
        CompileTarget::Wasm => {
            out.push_str(&format!(
                "\n[lib]\nname = \"{lib_ident}\"\npath = \"src/lib.rs\"\ncrate-type = [\"cdylib\"]\n"
            ));
            // Declared for both bindings: `export!` names it either way, and
            // an undeclared feature would warn on the one that never sets it.
            out.push_str("\n[features]\nlibrary = []\n");
        }
    }

    out.push_str("\n[dependencies]\n");
    out.push_str(&format!("weave-core = {{ path = \"{}/crates/weave-core\" }}\n", normalize_text(ws)));
    out.push_str("serde = { version = \"1\", features = [\"derive\"] }\n");
    out.push_str("serde_json = { version = \"1\", features = [\"preserve_order\"] }\n");
    out.push_str("indexmap = { version = \"2\", features = [\"serde\"] }\n");
    for (suite, line) in suite_deps(ws) {
        if plan.suites.contains(&suite) {
            out.push_str(&line);
            out.push('\n');
        }
    }
    if needs_node(plan) {
        out.push_str(&format!("weave-node = {{ path = \"{}/sdk/rust/weave-node\" }}\n", normalize_text(ws)));
    }
    if matches!((plan.target, plan.wit), (CompileTarget::Wasm, WitContract::Fn)) {
        out.push_str("wit-bindgen = \"0.46\"\n");
    }
    if plan.target == CompileTarget::App {
        // The window: `weave-view`'s in-process client over `weave-control`'s
        // native session, and the GPUI shell that draws the surfaces.
        // `weave-gpui`'s own default feature set is empty, so naming the
        // `silk` feature is the only way to link Silk into the window (§4
        // M7.2).
        out.push_str(&format!(
            "weave-control = {{ path = \"{ws}/crates/weave-control\", default-features = false }}\n",
            ws = normalize_text(ws)
        ));
        out.push_str(&format!(
            "weave-view = {{ path = \"{ws}/crates/weave-view\", default-features = false, features = [\"local\"] }}\n",
            ws = normalize_text(ws)
        ));
        if has_silk(plan) {
            out.push_str(&format!(
                "weave-gpui = {{ path = \"{ws}/apps/weave-gpui\", default-features = false, features = [\"silk\"] }}\n",
                ws = normalize_text(ws)
            ));
        } else {
            out.push_str(&format!(
                "weave-gpui = {{ path = \"{ws}/apps/weave-gpui\", default-features = false }}\n",
                ws = normalize_text(ws)
            ));
        }
    }
    if has_silk(plan) {
        if plan.target == CompileTarget::App {
            // Silk in the window: its bodies, controls and docks in the
            // registry `run_app` opens with.
            out.push_str(&format!(
                "weave-silk = {{ path = \"{}/crates/weave-silk\", features = [\"gpui\"] }}\n",
                normalize_text(ws)
            ));
        } else {
            // Headless by default: `weave-silk`'s own default feature set is
            // empty, so nothing here can reach GPUI or `lace` (§8.1).
            out.push_str(&format!(
                "weave-silk = {{ path = \"{}/crates/weave-silk\" }}\n",
                normalize_text(ws)
            ));
            // The runtime Silk detaches its runs onto: `rt` for the two executors,
            // `sync` for the actors, `time` for the bounded waits, `signal` for
            // the CLI's interrupt.
            out.push_str(
                "tokio = { version = \"1.53\", default-features = false, features = \
                 [\"rt\", \"rt-multi-thread\", \"sync\", \"time\", \"signal\"] }\n",
            );
        }
    }
    for plugin in &plan.static_plugins {
        let path = normalize(&plugin.crate_path);
        let ident = plugin.crate_name.replace('-', "_");
        if ident == plugin.crate_name {
            out.push_str(&format!("{ident} = {{ path = \"{path}\" }}\n"));
        } else {
            out.push_str(&format!(
                "{ident} = {{ package = \"{}\", path = \"{path}\" }}\n",
                plugin.crate_name
            ));
        }
    }

    if plan.target == CompileTarget::App {
        // A generated app is its own workspace, so it does not inherit
        // Weave's `[patch.crates-io]`. The window still needs Lace 0.5's
        // `patches/` from its own repository: `gpui-fast` at the
        // `gpui-fast-scene-perf` branch rev keeps the dots grid frame cost down,
        // `gpui-fast-windows` carries longbridge/gpui-fast#268 and `gpui-base`
        // carries Lace's inset scrollbar track and the `mordant` feature
        // `lace-markdown-gpui` asks for. Not `gpui-fast-d3d11`: Weave does not
        // use shared-texture.
        out.push_str(
            "\n[patch.crates-io]\ngpui-fast = { git = \"https://github.com/opticsWolf/Lace-gpui\", rev = \"4879c4b9e1f253550fd3405457e35899da291a9b\" }\ngpui-fast-windows = { git = \"https://github.com/opticsWolf/Lace-gpui\", tag = \"v0.5.0\" }\ngpui-base = { git = \"https://github.com/opticsWolf/Lace-gpui\", tag = \"v0.5.0\" }\n",
        );
    }

    out.push_str("\n[profile.release]\nlto = \"thin\"\ncodegen-units = 1\n");
    if plan.target == CompileTarget::Wasm {
        out.push_str("opt-level = \"s\"\n");
    }
    // The profile is stated even for a `--debug` build: it then simply is
    // not asked for, and the manifest still documents what a release build
    // does (thin LTO, one codegen unit, §5).
    out.push_str("\n# Its own workspace: never a member of Weave's.\n[workspace]\n");
    out
}

fn normalize_text(path: &Path) -> String {
    normalize(path)
}

/// Whether the target's bindings (or linked `[build.static]` plugins) speak
/// the plugin SDK: a C library, a `cdylib` node, a `weave:node@2.0` component,
/// or any graph linking a static `weave-node` plugin crate.
fn needs_node(plan: &CompilePlan) -> bool {
    !plan.static_plugins.is_empty()
        || matches!(
            (plan.target, plan.wit),
            (CompileTarget::Lib, _) | (CompileTarget::Node, _) | (CompileTarget::Wasm, WitContract::Node)
        )
}

/// The suite crates, by [`Suite`], as `Cargo.toml` dependency lines.
fn suite_deps(ws: &Path) -> Vec<(Suite, String)> {
    let ws = normalize_text(ws);
    vec![
        (Suite::Stdlib, format!("weave-stdlib = {{ path = \"{ws}/crates/weave-stdlib\" }}")),
        (Suite::Numpy, format!("weave-numpy = {{ path = \"{ws}/crates/weave-numpy\" }}")),
        (Suite::Polars, format!("weave-polars = {{ path = \"{ws}/plugins/weave-polars\" }}")),
        (Suite::Veil, format!("veil-kernels = {{ path = \"{ws}/plugins/veil-kernels\" }}")),
    ]
}

// --- engine_run.rs ----------------------------------------------------------

/// The static runtime every target shares: catalogue, engine, wiring,
/// evaluation, and the value conversions at the boundary.
fn engine_run_source(plan: &CompilePlan) -> String {
    let suites = &plan.suites;
    let mut catalog = String::from("    let mut catalog = Catalog::builtin();\n");
    if suites.contains(&Suite::Stdlib) {
        catalog.push_str("    for entry in weave_stdlib::entries() {\n        catalog.add(entry);\n    }\n");
    }
    if suites.contains(&Suite::Numpy) {
        catalog.push_str("    weave_numpy::register(&mut catalog);\n");
    }
    if suites.contains(&Suite::Polars) {
        catalog.push_str("    weave_polars::register(&mut catalog);\n");
    }
    if suites.contains(&Suite::Veil) {
        catalog.push_str("    for entry in veil_kernels::entries() {\n        catalog.add(entry);\n    }\n");
    }

    let mut plugin_tables = String::new();
    for plugin in &plan.static_plugins {
        plugin_tables.push_str(&format!("    {}::WEAVE_NODES.kinds,\n", plugin.crate_name.replace('-', "_")));
    }

    let mut types = String::new();
    if suites.contains(&Suite::Stdlib) {
        types.push_str("    weave_stdlib::register_types(&mut engine.types);\n");
    }
    let mut run = String::new();
    run.push_str("    #[cfg(not(target_arch = \"wasm32\"))]\n    engine.run_parallel(None, None);\n");
    run.push_str("    #[cfg(target_arch = \"wasm32\")]\n    engine.run(None);\n");

    let mut source = String::from(ENGINE_RUN);
    source = source.replace("{{CATALOG}}", &catalog);
    source = source.replace("{{TYPES}}", &types);
    source = source.replace("{{RUN}}", &run);
    if plan.suites.contains(&Suite::Polars) {
        source = source.replace("{{FRAME}}", FRAME_TYPED);
        source = source.replace("{{FRAME_FN}}", FRAME_FN_TYPED);
    } else {
        source = source.replace("{{FRAME}}", FRAME_PLAIN);
        source = source.replace("{{FRAME_FN}}", FRAME_FN_PLAIN);
    }
    if plan.static_plugins.is_empty() {
        source = source.replace("{{PLUGIN_LOOKUP}}", "");
        source = source.replace("{{ADAPTER}}", "");
    } else {
        source = source.replace("{{PLUGIN_LOOKUP}}", PLUGIN_LOOKUP);
        source = source.replace("{{ADAPTER}}", &PLUGIN_ADAPTER.replace("{{PLUGIN_TABLES}}", &plugin_tables));
    }
    if needs_node(plan) {
        source = source.replace("{{NODE_VALUES}}", NODE_VALUES);
    } else {
        source = source.replace("{{NODE_VALUES}}", "");
    }
    if has_silk(plan) && plan.target == CompileTarget::Exe {
        source = source.replace("{{SILK}}", SILK_RUN);
    } else {
        source = source.replace("{{SILK}}", "");
    }
    if plan.target == CompileTarget::App {
        source = source.replace("{{APP}}", &app_session_source(plan));
        source = source.replace("{{APP_DESCRIBE}}", APP_DESCRIBE);
    } else {
        source = source.replace("{{APP}}", "");
        source = source.replace("{{APP_DESCRIBE}}", "");
    }
    source
}

const ENGINE_RUN: &str = r#"// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The compiled graph's runtime, written by `weave-dev compile`.
//!
//! It rebuilds the graph the `.weave` file described -- the same catalogue
//! entries, the same saved parameters, dynamic facts and kernel state, the
//! same wires -- evaluates it on the static plan and reads the boundary
//! outputs. Nothing here reads a `.weave` file: `graph_spec.json` is
//! embedded.

#![allow(dead_code, unused_imports, unused_mut, unused_variables)]

use std::sync::OnceLock;

use indexmap::IndexMap;
use serde::Deserialize;
use serde_json::{json, Value as Json};
use weave_core::engine::{Engine, NodeId};
use weave_core::kernels::Catalog;
use weave_core::node::NodeState;
use weave_core::value::{Table, Value};

/// The embedded graph (`src/graph_spec.json`).
pub const GRAPH_SPEC: &str = include_str!("graph_spec.json");

#[derive(Clone, Debug, Deserialize)]
pub struct SpecNode {
    pub uid: String,
    pub class_name: String,
    pub canonical_kind: String,
    pub title: String,
    pub params: IndexMap<String, Json>,
    pub kernel_state: Json,
    pub facts: Json,
    pub state: String,
    #[serde(default)]
    pub action_to_fire: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct SpecEdge {
    pub src: String,
    pub src_port: String,
    pub dst: String,
    pub dst_port: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct SpecPort {
    pub name: String,
    pub node_uid: String,
    pub port_name: String,
    pub datatype: String,
    #[serde(default)]
    pub default_value: Option<Json>,
    pub is_param: bool,
}

#[derive(Clone, Debug, Deserialize)]
pub struct SpecSurface {
    pub uid: String,
    pub title: String,
    #[serde(default)]
    pub section: Option<String>,
    #[serde(default)]
    pub order: i32,
}

#[derive(Clone, Debug, Deserialize)]
pub struct GraphSpec {
    pub format: String,
    pub artifact: String,
    pub kind: String,
    pub target: String,
    pub wit: String,
    pub needs_fs: bool,
    #[serde(default)]
    pub silk: bool,
    #[serde(default)]
    pub silk_policy: Option<String>,
    pub nodes: Vec<SpecNode>,
    pub edges: Vec<SpecEdge>,
    pub inputs: Vec<SpecPort>,
    pub outputs: Vec<SpecPort>,
    /// `--target app`'s mirror contract: what the window renders, in order.
    #[serde(default)]
    pub surfaces: Vec<SpecSurface>,
    #[serde(default)]
    pub schedule: Json,
}

/// The embedded graph, parsed once.
pub fn spec() -> &'static GraphSpec {
    static SPEC: OnceLock<GraphSpec> = OnceLock::new();
    SPEC.get_or_init(|| serde_json::from_str(GRAPH_SPEC).expect("the embedded graph spec parses"))
}

/// The kernel crates this artifact links -- and no others.
pub fn catalog() -> Catalog {
{{CATALOG}}    catalog
}

/// An engine over that catalogue, with the linked suites' port types.
pub fn engine() -> Engine {
    let mut engine = Engine::new();
{{TYPES}}    engine
}

/// What a caller who passes nothing gets: the boundary inputs' saved
/// values, in the order the graph declares them.
pub fn default_inputs() -> IndexMap<String, Value> {
    let mut out: IndexMap<String, Value> = IndexMap::new();
    for port in &spec().inputs {
        if let Some(value) = &port.default_value {
            out.insert(port.name.clone(), Value::from_json(value));
        }
    }
    out
}

/// What this artifact takes and gives, for `--describe` and for an agent
/// that has only the binary.
pub fn describe() -> Json {
    let spec = spec();
    let mut value = json!({
        "format": "weave-compiled-1",
        "artifact": spec.artifact,
        "kind": spec.kind,
        "target": spec.target,
        "wit": spec.wit,
        "needs_fs": spec.needs_fs,
        "inputs": spec.inputs.iter().map(|p| json!({
            "name": p.name, "datatype": p.datatype, "node": p.node_uid,
            "port": p.port_name, "default": p.default_value,
        })).collect::<Vec<_>>(),
        "outputs": spec.outputs.iter().map(|p| json!({
            "name": p.name, "datatype": p.datatype, "node": p.node_uid, "port": p.port_name,
        })).collect::<Vec<_>>(),
    });
{{APP_DESCRIBE}}    value
}

/// Rebuild the graph, evaluate it, and read the boundary outputs.
///
/// Caller values land where the graph's boundary says they do: on the
/// parameter behind a `BIDIRECTIONAL` control, or on an input port with no
/// parameter (a `Constant` fed in instead).
pub fn evaluate(inputs: IndexMap<String, Value>) -> Result<IndexMap<String, Value>, String> {
    let graph = spec();
    let catalog = catalog();
    let mut engine = engine();
    let mut ids: IndexMap<String, NodeId> = IndexMap::new();
    for node in &graph.nodes {
        let (spec, kernel): (weave_core::node::NodeSpec, Box<dyn weave_core::node::Kernel>) =
{{PLUGIN_LOOKUP}}            {
                let entry = catalog
                    .for_class(&node.class_name)
                    .or_else(|| catalog.get(&node.canonical_kind))
                    .ok_or_else(|| format!("no kernel for `{}` ({})", node.class_name, node.canonical_kind))?;
                (entry.spec.clone(), (entry.make)())
            };
        let id = engine.add_node(&spec, kernel);
        engine.node_mut(id).map_err(|e| format!("{}: {e}", node.uid))?.set_uid(&node.uid);
        if !node.facts.is_null() {
            engine
                .restore_shape(id, Value::from_json(&node.facts))
                .map_err(|e| format!("{}: {e}", node.uid))?;
        }
        for (name, value) in &node.params {
            let _ = engine.node_mut(id).and_then(|mut n| n.set_param_quiet(name, Value::from_json(value)));
        }
        if !node.kernel_state.is_null() {
            engine.node_mut(id).map_err(|e| format!("{}: {e}", node.uid))?.set_kernel_state(&Value::from_json(&node.kernel_state));
        }
        if node.state != "NORMAL" {
            if let Some(state) = NodeState::parse(&node.state) {
                let _ = engine.node_mut(id).map(|mut n| n.set_state_quiet(state));
            }
        }
        ids.insert(node.uid.clone(), id);
    }
    for edge in &graph.edges {
        let (Some(&src), Some(&dst)) = (ids.get(&edge.src), ids.get(&edge.dst)) else {
            continue;
        };
        engine
            .connect(src, &edge.src_port, dst, &edge.dst_port, false)
            .map_err(|e| format!("{} -> {}: {e}", edge.src, edge.dst))?;
    }
    for port in &graph.inputs {
        let Some(value) = inputs.get(&port.name).cloned() else {
            continue;
        };
        let Some(&id) = ids.get(&port.node_uid) else {
            continue;
        };
        if port.is_param {
            engine.set_param(id, &port.port_name, value).map_err(|e| format!("{}: {e}", port.name))?;
        } else {
            let entry = catalog.for_class("Constant").ok_or("no Constant kernel to feed an input port")?;
            let out_port = entry
                .spec
                .outputs
                .first()
                .map(|p| p.name.clone())
                .ok_or("the Constant kernel has no output")?;
            let cid = engine.add_node(&entry.spec, (entry.make)());
            engine.node_mut(cid).map_err(|e| format!("{}: {e}", port.name))?.set_uid(&format!("__input_{}", port.name));
            engine.node_mut(cid).and_then(|mut n| n.set_param_quiet("value", value))
                .map_err(|e| format!("{}: {e}", port.name))?;
            engine
                .connect(cid, &out_port, id, &port.port_name, false)
                .map_err(|e| format!("{}: {e}", port.name))?;
        }
    }
{{RUN}}    for node in &graph.nodes {
        if let Some(&id) = ids.get(&node.uid) {
            if let Ok(Some(err)) = engine.node(id).map(|n| n.last_error()) {
                return Err(format!("{}: {err}", node.title));
            }
        }
    }
    for node in &graph.nodes {
        let Some(action) = &node.action_to_fire else { continue };
        let Some(&id) = ids.get(&node.uid) else { continue };
        engine.press(id, action).map_err(|e| format!("{}: {e}", node.title))?;
        if let Ok(Some(err)) = engine.node(id).map(|n| n.last_error()) {
            return Err(format!("{}: {err}", node.title));
        }
    }
    let mut out: IndexMap<String, Value> = IndexMap::new();
    for port in &graph.outputs {
        let Some(&id) = ids.get(&port.node_uid) else {
            continue;
        };
        let value = engine.request(id, &port.port_name).map_err(|e| format!("{}: {e}", port.name))?;
        out.insert(port.name.clone(), value);
    }
    Ok(out)
}

/// Parse a caller-supplied JSON value according to the boundary port's
/// canonical datatype: numeric arrays on an `ndarray` port become a real
/// `weave_core::array::Array` (float64) instead of a plain `Value::List`.
pub fn value_from_json_for_datatype(json: &Json, datatype: &str) -> Result<Value, String> {
    if datatype.eq_ignore_ascii_case("ndarray") {
        if let Some(arr) = json_to_f64_array(json)? {
            return Ok(Value::Array(std::sync::Arc::new(arr)));
        }
    }
    Ok(Value::from_json(json))
}

fn json_to_f64_array(json: &Json) -> Result<Option<weave_core::array::Array>, String> {
    fn infer_shape(v: &Json, shape: &mut Vec<usize>) -> Result<(), String> {
        let Some(items) = v.as_array() else {
            return Ok(());
        };
        shape.push(items.len());
        if let Some(first) = items.first() {
            infer_shape(first, shape)?;
        }
        Ok(())
    }
    fn flatten(v: &Json, dims: &[usize], out: &mut Vec<f64>) -> Result<(), String> {
        match dims.split_first() {
            None => {
                let n = v.as_f64().ok_or_else(|| format!("ndarray element is not a number: {v}"))?;
                out.push(n);
                Ok(())
            }
            Some((&expected, rest)) => {
                let items = v.as_array().ok_or_else(|| format!("expected array of length {expected}"))?;
                if items.len() != expected {
                    return Err(format!("ragged ndarray: expected length {expected}, got {}", items.len()));
                }
                for item in items {
                    flatten(item, rest, out)?;
                }
                Ok(())
            }
        }
    }
    let Json::Array(_) = json else {
        return Ok(None);
    };
    let mut shape = Vec::new();
    infer_shape(json, &mut shape)?;
    let count: usize = shape.iter().product();
    let mut data = Vec::with_capacity(count);
    flatten(json, &shape, &mut data)?;
    let arr = weave_core::array::Array::from_vec(data, shape).map_err(|e| e.0)?;
    Ok(Some(arr))
}

/// The graph's outputs as clean JSON: scalars, lists and maps as they are,
/// an `ndarray` as nested lists (`Array::to_json`, as `weave-control`
/// writes one), and an opaque table as its columns, types and cells.
pub fn value_to_json(v: &Value) -> Json {
    match v {
        Value::Opaque(o) => {
{{FRAME}}            match o.as_table() {
                Some(t) => table_to_json(t),
                None => Json::Null,
            }
        }
        other => other.to_json().unwrap_or(Json::Null),
    }
}

/// Any other table value as `{__weave_type, columns, dtypes, rows}`, its
/// cells as the table view shows them.
fn table_to_json(t: &dyn Table) -> Json {
    let rows = t.rows();
    let columns = t.columns();
    let dtypes = t.dtypes();
    let mut data: Vec<Json> = Vec::with_capacity(rows);
    for row in 0..rows {
        let mut cells: Vec<Json> = Vec::with_capacity(columns.len());
        for col in 0..columns.len() {
            cells.push(Json::String(t.cell_text(row, col)));
        }
        data.push(Json::Array(cells));
    }
    json!({
        "__weave_type": "dataframe",
        "columns": columns,
        "dtypes": dtypes,
        "rows": data,
    })
}
{{FRAME_FN}}{{NODE_VALUES}}{{ADAPTER}}{{SILK}}{{APP}}"#;

/// The M7.1 half of the runtime (`--features silk` only): the compiled
/// graph is driven through `weave_silk::compiled`, one Silk runtime per
/// process, shut down on every path out.
const SILK_RUN: &str = r#"

// --- M7.1: a compiled Silk run ---------------------------------------------

/// What a compiled Silk run produced: the boundary outputs (with each chat
/// display's log), the native tools this executable answers with, and
/// whether Silk shut down cleanly.
pub struct SilkRunOutput {
    pub outputs: IndexMap<String, Value>,
    pub native_tools: Vec<String>,
    pub shutdown_ok: bool,
}

/// The catalogue a Silk graph runs on: the linked suites, plus Silk's 53
/// kinds, with the runtime their constructors reach.
pub fn silk_catalog(runtime: &std::sync::Arc<weave_silk::SilkRuntime>) -> Catalog {
    let mut catalog = catalog();
    weave_silk::attach_to_catalog(&mut catalog, runtime.clone());
    catalog
}

/// An engine over [`silk_catalog`], with Silk's 23 port types registered.
pub fn silk_engine() -> Engine {
    let mut engine = engine();
    weave_silk::register_types(&mut engine.types);
    engine
}

/// A saved `silk.toolbox`'s canvas controls: a compiled executable has no
/// canvas and no `node_dev_*` tools, so they are disabled rather than
/// honoured (§8.5).
fn silence_canvas_tools(node: &SpecNode, params: &mut IndexMap<String, Json>) {
    if node.class_name != "silk.toolbox" {
        return;
    }
    if params.contains_key("placeable_nodes") {
        params.insert("placeable_nodes".into(), Json::Array(Vec::new()));
    }
    if params.contains_key("node_dev_promote_root") {
        params.insert("node_dev_promote_root".into(), Json::String(String::new()));
    }
}

/// The text a streamed chunk carries, whether it arrives as a plain string
/// delta (e.g. `silk.agent`'s `response` port) or inside a structured event
/// (top-level or nested under `body`): `--stream` prints it, and prints nothing
/// for a chunk that is not text.
fn delta_text(value: &Value) -> Option<String> {
    if let Value::Str(text) = value {
        if !text.is_empty() {
            return Some(text.to_string());
        }
        return None;
    }
    let json = value.to_json()?;
    if let Json::String(text) = &json {
        return (!text.is_empty()).then(|| text.clone());
    }
    for container in [Some(&json), json.get("body")] {
        let Some(obj) = container else { continue };
        for field in ["delta", "text", "content", "ai"] {
            if let Some(Json::String(text)) = obj.get(field) {
                if !text.is_empty() {
                    return Some(text.clone());
                }
            }
        }
    }
    None
}

/// Evaluate the graph with Silk in it: start the runtime under the
/// compile-time policy (or *policy_override*), rebuild the graph, drive it,
/// and shut the runtime down again -- on every path out.
pub fn evaluate_silk(
    inputs: IndexMap<String, Value>,
    prompt: Option<String>,
    policy_override: Option<String>,
    stream_to_stderr: bool,
) -> Result<SilkRunOutput, String> {
    weave_silk::compiled::configure_sidecars_from_exe();
    let text = policy_override
        .or_else(|| spec().silk_policy.clone())
        .unwrap_or_else(|| "deny-all".to_string());
    let policy = weave_silk::compiled::CompiledPolicy::parse(&text)?;
    let host = weave_silk::compiled::CompiledSilkHost::start(policy, None)?;
    // The runtime is shut down before the run's error is propagated: an
    // executable that fails still leaves no sidecar or thread behind.
    let result = run_silk(&host, inputs, prompt, stream_to_stderr);
    let shutdown = host.shutdown();
    let mut out = result?;
    out.shutdown_ok = shutdown.complete;
    Ok(out)
}

/// The run itself, between the runtime's start and its shutdown.
fn run_silk(
    host: &weave_silk::compiled::CompiledSilkHost,
    inputs: IndexMap<String, Value>,
    prompt: Option<String>,
    stream_to_stderr: bool,
) -> Result<SilkRunOutput, String> {
    use std::io::Write as _;

    let graph = spec();
    let catalog = silk_catalog(host.runtime());
    let mut engine = silk_engine();
    let mut ids: IndexMap<String, NodeId> = IndexMap::new();
    for node in &graph.nodes {
        let entry = catalog
            .for_class(&node.class_name)
            .or_else(|| catalog.get(&node.canonical_kind))
            .ok_or_else(|| format!("no kernel for `{}` ({})", node.class_name, node.canonical_kind))?;
        let id = engine.add_node(&entry.spec, (entry.make)());
        engine.node_mut(id).map_err(|e| format!("{}: {e}", node.uid))?.set_uid(&node.uid);
        if !node.facts.is_null() {
            engine
                .restore_shape(id, Value::from_json(&node.facts))
                .map_err(|e| format!("{}: {e}", node.uid))?;
        }
        let mut params = node.params.clone();
        silence_canvas_tools(node, &mut params);
        for (name, value) in &params {
            let _ = engine.node_mut(id).and_then(|mut n| n.set_param_quiet(name, Value::from_json(value)));
        }
        if !node.kernel_state.is_null() {
            engine.node_mut(id).map_err(|e| format!("{}: {e}", node.uid))?.set_kernel_state(&Value::from_json(&node.kernel_state));
        }
        if node.state != "NORMAL" {
            if let Some(state) = NodeState::parse(&node.state) {
                let _ = engine.node_mut(id).map(|mut n| n.set_state_quiet(state));
            }
        }
        ids.insert(node.uid.clone(), id);
    }
    for edge in &graph.edges {
        let (Some(&src), Some(&dst)) = (ids.get(&edge.src), ids.get(&edge.dst)) else {
            continue;
        };
        engine
            .connect(src, &edge.src_port, dst, &edge.dst_port, false)
            .map_err(|e| format!("{} -> {}: {e}", edge.src, edge.dst))?;
    }
    for port in &graph.inputs {
        let Some(value) = inputs.get(&port.name).cloned() else {
            continue;
        };
        let Some(&id) = ids.get(&port.node_uid) else {
            continue;
        };
        if port.is_param {
            engine.set_param(id, &port.port_name, value).map_err(|e| format!("{}: {e}", port.name))?;
        } else {
            let entry = catalog.for_class("Constant").ok_or("no Constant kernel to feed an input port")?;
            let out_port = entry
                .spec
                .outputs
                .first()
                .map(|p| p.name.clone())
                .ok_or("the Constant kernel has no output")?;
            let cid = engine.add_node(&entry.spec, (entry.make)());
            engine.node_mut(cid).map_err(|e| format!("{}: {e}", port.name))?.set_uid(&format!("__input_{}", port.name));
            engine.node_mut(cid).and_then(|mut n| n.set_param_quiet("value", value))
                .map_err(|e| format!("{}: {e}", port.name))?;
            engine
                .connect(cid, &out_port, id, &port.port_name, false)
                .map_err(|e| format!("{}: {e}", port.name))?;
        }
    }

    // The run: pulses become `Event::Execute`, and a detached agent's chunks
    // come back through `on_stream` so `--stream` prints them live (§4 M7.1).
    let mut stderr = std::io::stderr();
    weave_silk::compiled::drive_graph(
        &mut engine,
        host.runtime(),
        &weave_silk::compiled::DriveOptions { prompt, timeout: None },
        |_uid, _port, value| {
            if !stream_to_stderr {
                return;
            }
            if let Some(text) = delta_text(value) {
                let _ = write!(stderr, "{text}");
                let _ = stderr.flush();
            }
        },
    )?;

    let mut out: IndexMap<String, Value> = IndexMap::new();
    for port in &graph.outputs {
        let Some(&id) = ids.get(&port.node_uid) else {
            continue;
        };
        // An `exec` boundary port carries a control signal, not a value to
        // read back: nothing is written for it.
        if let Ok(value) = engine.request(id, &port.port_name) {
            out.insert(port.name.clone(), value);
        }
    }
    // A chat display has no output port: its log is the node's `display`
    // readout, so it is read off the engine and named after the node.
    for node in &graph.nodes {
        if node.class_name != "silk.chat_display" {
            continue;
        }
        let Some(&id) = ids.get(&node.uid) else {
            continue;
        };
        let Ok(displays) = engine.node(id).map(|n| n.displays()) else {
            continue;
        };
        let Some(value) = displays.get("display") else {
            continue;
        };
        let mut key = format!("{}.display", node.title);
        while out.contains_key(&key) {
            key.push('_');
        }
        out.insert(key, value.clone());
    }
    Ok(SilkRunOutput { outputs: out, native_tools: host.native_tool_names(), shutdown_ok: false })
}
"#;

/// The `weave-polars` hook in `value_to_json`: a frame keeps its cells'
/// types, so an output reads back bit for bit.
const FRAME_TYPED: &str = "            if let Some(frame) = weave_polars::frame::Frame::of(v) {
                return frame_json(frame);
            }
";

/// A plain table has no types to keep: `Table::cell_text` is what it shows.
const FRAME_PLAIN: &str = "";

/// `frame_json`: a `weave-polars` frame as `{__weave_type, columns, dtypes,
/// rows}` with its cells as their own values.
const FRAME_FN_TYPED: &str = r#"
/// A `weave-polars` frame as `{__weave_type, columns, dtypes, rows}`, each
/// cell as its own value -- a null cell as `null`.
fn frame_json(frame: &weave_polars::frame::Frame) -> Json {
    let rows = frame.height();
    let columns = frame.names().to_vec();
    let dtypes: Vec<String> = frame.columns().iter().map(|c| c.dtype().to_string()).collect();
    let mut data: Vec<Json> = Vec::with_capacity(rows);
    for row in 0..rows {
        let mut cells: Vec<Json> = Vec::with_capacity(columns.len());
        for column in frame.columns() {
            cells.push(column.value(row).to_json().unwrap_or(Json::Null));
        }
        data.push(Json::Array(cells));
    }
    json!({
        "__weave_type": "dataframe",
        "columns": columns,
        "dtypes": dtypes,
        "rows": data,
    })
}
"#;

/// Without `weave-polars` there is no frame to recognise.
const FRAME_FN_PLAIN: &str = "";

/// The conversions between the core's values and the plugin SDK's.
const NODE_VALUES: &str = r#"
/// A core value as the SDK's: an array without a copy.
pub fn core_to_node_value(v: &Value) -> weave_node::Value {
    use weave_node::Value as N;
    match v {
        Value::None => N::None,
        Value::Bool(b) => N::Bool(*b),
        Value::Int(i) => N::Int(*i),
        Value::Float(f) => N::Float(*f),
        Value::Str(s) => N::Text(s.to_string()),
        Value::Bytes(_) | Value::List(_) | Value::Map(_) | Value::Opaque(_) => N::Json(value_to_json(v)),
        Value::Array(a) => N::Array((**a).clone()),
    }
}

/// The SDK's value as the core's: an array without a copy.
pub fn node_to_core_value(v: &weave_node::Value) -> Value {
    use weave_node::Value as N;
    match v {
        N::None => Value::None,
        N::Bool(b) => Value::Bool(*b),
        N::Int(i) => Value::Int(*i),
        N::Float(f) => Value::Float(*f),
        N::Text(s) => Value::str(s),
        N::Array(a) => Value::Array(std::sync::Arc::new(a.clone())),
        N::Json(j) => Value::from_json(j),
    }
}
"#;

/// Check linked `[build.static]` plugin crates before consulting the built-in catalog.
const PLUGIN_LOOKUP: &str = "            if let Some(built) = make_static_plugin(&node.class_name) {
                built
            } else ";

/// A static Rust plugin crate's kinds, instantiated directly as `weave_core::node::Kernel`.
const PLUGIN_ADAPTER: &str = r#"
static STATIC_PLUGIN_TABLES: &[&[weave_node::Kind]] = &[
{{PLUGIN_TABLES}}];

/// Build `(NodeSpec, Box<dyn Kernel>)` for a class exported by a linked
/// `[build.static]` plugin crate, if any crate exports *class_name*.
fn make_static_plugin(
    class_name: &str,
) -> Option<(weave_core::node::NodeSpec, Box<dyn weave_core::node::Kernel>)> {
    for table in STATIC_PLUGIN_TABLES {
        for kind in *table {
            if kind.kind == class_name {
                let declaration: weave_core::declaration::Declaration =
                    serde_json::from_value((kind.declaration)()).ok()?;
                let mut spec = declaration.to_spec();
                spec.class_name = kind.kind.to_string();
                let input_names: Vec<String> =
                    declaration.inputs.iter().map(|p| p.name.clone()).collect();
                let param_names: Vec<String> = declaration
                    .controls
                    .iter()
                    .filter_map(|c| c.name.clone())
                    .collect();
                return Some((spec, Box::new(PluginKernel { kind, input_names, param_names })));
            }
        }
    }
    None
}

/// A static plugin's kind, computed directly through the `weave-node` SDK.
struct PluginKernel {
    kind: &'static weave_node::Kind,
    input_names: Vec<String>,
    param_names: Vec<String>,
}

impl weave_core::node::Kernel for PluginKernel {
    fn compute(
        &mut self,
        inputs: &weave_core::value::ValueMap,
        _ctx: &mut weave_core::node::Context,
    ) -> Result<weave_core::node::KernelOutput, weave_core::node::KernelError> {
        let mut ports = Vec::new();
        let mut params = serde_json::Map::new();
        for (k, v) in inputs {
            let is_input = self.input_names.iter().any(|n| n == k);
            let is_param = self.param_names.iter().any(|n| n == k);
            if is_input || !is_param {
                ports.push((k.clone(), core_to_node_value(v)));
            }
            if is_param || !is_input {
                if let Some(j) = v.to_json() {
                    params.insert(k.clone(), j);
                }
            }
        }
        let ins = weave_node::Inputs::new(ports, params);
        let mut host = weave_node::NoHost;
        let mut ctx = weave_node::Ctx::new(&mut host, None);
        let outs = (self.kind.compute)(&ins, &mut ctx).map_err(weave_core::node::KernelError::new)?;
        let mut map = weave_core::value::ValueMap::new();
        for (name, value) in outs.0 {
            map.insert(name, node_to_core_value(&value));
        }
        Ok(weave_core::node::KernelOutput::Map(map))
    }
}
"#;

// --- app (M7.2) -------------------------------------------------------------

/// The `--describe` fields only an app has: whether Silk is in the window,
/// the licence it carries, the surfaces it renders, and the authoring tools
/// a canvas-free build never offers (§4 M7.2).
const APP_DESCRIBE: &str = r#"    value["silk"] = json!(spec.silk);
    value["license"] = json!("AGPL-3.0-only");
    value["surfaces"] = json!(spec
        .surfaces
        .iter()
        .map(|s| json!({"uid": s.uid, "title": s.title, "section": s.section, "order": s.order}))
        .collect::<Vec<_>>());
    value["excluded_tools"] = json!(["place_node", "connect", "node_dev_*"]);
"#;

/// The app's half of the runtime: the document the window loads, the
/// surfaces it draws, and the session it drives them through.
const APP_SESSION: &str = r#"
// --- M7.2: the app's session ------------------------------------------------

/// The compiled graph as a `weave-document-1`: every node keeps the uid,
/// title, class, parameters, dynamic facts, kernel state and state the
/// `.weave` file saved, and every wire is rebuilt by the same loader a
/// `.weave` file goes through.
pub const GRAPH_DOCUMENT: &str = include_str!("graph_document.json");

/// The window's surfaces: the mirror contract `weave-dev compile` resolved.
pub fn surfaces() -> Vec<weave_gpui::AppSurface> {
    spec()
        .surfaces
        .iter()
        .map(|s| weave_gpui::AppSurface {
            uid: s.uid.clone(),
            title: s.title.clone(),
            section: s.section.clone(),
            order: s.order,
        })
        .collect()
}

/// The window's configuration: the app's title and what it shows.
pub fn app_config() -> weave_gpui::AppShellConfig {
    weave_gpui::AppShellConfig {
        title: spec().artifact.clone(),
        surfaces: surfaces(),
        show_ext_docks: {{DOCKS}},
    }
}

/// The session the window runs on: the linked suites' kernels, suite port
/// types, the compiled graph loaded into a native session, and -- in a Silk
/// build -- Silk's runtime, its port types and its `silk.*` namespace.
pub fn build_app_session({{SIG}}) -> Result<weave_view::Local, String> {
    let {{CATALOG_MUT}}catalog = catalog();
{{CATALOG}}    let declarations: Vec<weave_core::declaration::Declaration> = catalog
        .kinds()
        .into_iter()
        .filter_map(|kind| catalog.get(kind).map(|entry| entry.declaration.clone()))
        .collect();
    let {{SESSION_MUT}}session =
        weave_control::native::NativeSession::new(std::sync::Arc::new(catalog), declarations);
    {
        let mut engine = session.engine.lock().map_err(|_| "the session's engine is poisoned")?;
{{TYPES}}    }
{{FINISH}}    use weave_control::Session as _;
    session
        .load(GRAPH_DOCUMENT)
        .map_err(|e| format!("the compiled graph does not load: {}", e.message))?;
    let {{CLIENT_MUT}}client = weave_view::Local::with_session(Box::new(session));
{{EVALUATE}}    Ok(client)
}
"#;

/// The evaluation an app's session starts with: a pure-compute graph opens
/// on finished values, and a Silk graph waits for the person at the window
/// rather than spending an LLM call before the first frame (§4 M7.2).
const APP_EVALUATE: &str = r#"    use weave_view::Client as _;
    client
        .call("graph.evaluate", json!({"parallel": true}))
        .map_err(|e| format!("graph.evaluate: {}", e.message))?;
"#;

fn app_session_source(plan: &CompilePlan) -> String {
    let mut source = String::from(APP_SESSION);
    if has_silk(plan) {
        source = source.replace("{{SIG}}", "runtime: std::sync::Arc<weave_silk::SilkRuntime>");
        source = source.replace("{{CATALOG_MUT}}", "mut ");
        source = source
            .replace("{{CATALOG}}", "    weave_silk::attach_to_catalog(&mut catalog, runtime.clone());\n");
        source = source.replace("{{SESSION_MUT}}", "");
        source = source.replace(
            "{{FINISH}}",
            "    let mut session = weave_silk::runtime::finish_compiled_session(session, runtime)\n        .map_err(|e| format!(\"Silk session failed: {}\", e.message))?;\n",
        );
        source = source.replace("{{CLIENT_MUT}}", "");
        source = source.replace("{{EVALUATE}}", "");
        source = source.replace("{{DOCKS}}", "true");
    } else {
        source = source.replace("{{SIG}}", "");
        source = source.replace("{{CATALOG_MUT}}", "");
        source = source.replace("{{CATALOG}}", "");
        source = source.replace("{{SESSION_MUT}}", "mut ");
        source = source.replace("{{FINISH}}", "");
        source = source.replace("{{CLIENT_MUT}}", "mut ");
        source = source.replace("{{EVALUATE}}", APP_EVALUATE);
        source = source.replace("{{DOCKS}}", "false");
    }
    let mut types = String::new();
    if plan.suites.contains(&Suite::Stdlib) {
        types.push_str("        weave_stdlib::register_types(&mut engine.types);\n");
    } else {
        types.push_str("        let _ = &mut *engine;\n");
    }
    source.replace("{{TYPES}}", &types)
}

/// The app's entry point: `--theme`, `--describe` and `--help`, then the
/// window over the compiled graph.
const APP_MAIN: &str = r#"// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `{{CRATE}}`: a compiled Weave graph as a standalone desktop app.
//!
//! The window draws the graph's mirror contract -- the surfaces the `.weave`
//! file mirrored, or the two-pane form `--auto-surface` chose -- over the
//! same in-process `weave-control` session `weave.exe` drives: every node
//! keeps its uid, title, parameters and wires, and the ones no surface shows
//! run transparently behind the ones that do. There is no canvas, no node
//! palette and no Python.

use std::process::ExitCode;

mod engine_run;

const USAGE: &str = "usage: {{CRATE}} [--theme <NAME>] [--describe]

  --theme <NAME>  open the window in that Lace theme (default: the system's)
  --describe      print what this app renders as JSON, without opening a window
  -h, --help      print this
";

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{{CRATE}}: {message}");
            ExitCode::from(1)
        }
    }
}

fn run() -> Result<(), String> {
    let mut theme: Option<String> = None;
    let mut describe = false;
    let mut argv = std::env::args().skip(1);
    while let Some(arg) = argv.next() {
        match arg.as_str() {
            "--theme" => theme = Some(argv.next().ok_or("--theme needs a name")?),
            "--describe" => describe = true,
            "-h" | "--help" => {
                println!("{USAGE}");
                return Ok(());
            }
            other => return Err(format!("unknown argument {other:?}\n{USAGE}")),
        }
    }
    // `--describe` answers what the app shows without opening a window: a
    // smoke test can run it anywhere, on a host with no display and no Python.
    if describe {
        println!("{}", engine_run::describe());
        return Ok(());
    }
{{APP_RUN}}}
"#;

/// What `run()` does once the arguments are read: open the window over a
/// fresh session, and in a Silk build start the runtime the graph needs and
/// shut it down again when the window closes.
const APP_RUN_PLAIN: &str = r#"    let client = engine_run::build_app_session()?;
    weave_gpui::run_app(
        Box::new(client),
        engine_run::app_config(),
        theme,
        weave_gpui::weave_gpui_ext::ExtensionRegistry::default(),
    )
"#;

const APP_RUN_SILK: &str = r#"    // A `sidecars/` folder beside this executable is found before any path is
    // needed: local models stay separate binaries (Standing Rule 3).
    weave_silk::compiled::configure_sidecars_from_exe();
    let runtime = weave_silk::runtime::process_host().map_err(|e| e.to_string())?;
    let client = engine_run::build_app_session(runtime)?;
    let opened = weave_gpui::run_app(
        Box::new(client),
        engine_run::app_config(),
        theme,
        weave_gpui::default_extensions(),
    );
    // The window is gone: Silk's runtime, its actors and its sidecars go with
    // it, whether the run ended cleanly or not.
    let _ = weave_silk::runtime::shutdown_attached();
    opened
"#;

fn app_main_source(plan: &CompilePlan) -> String {
    let run = if has_silk(plan) { APP_RUN_SILK } else { APP_RUN_PLAIN };
    APP_MAIN.replace("{{CRATE}}", &plan.artifact_name).replace("{{APP_RUN}}", run)
}

/// The `weave-document-1` an app's window loads: the surviving graph with
/// the state the `.weave` file saved. `session.load` is the loader a canvas
/// session uses, so titles, uids, facts, parameters, kernel state, node
/// states and wires all arrive exactly as they were.
fn app_document(plan: &CompilePlan) -> Json {
    let ports = |ports: &[(String, String)]| -> Json {
        Json::Array(ports.iter().map(|(name, datatype)| json!([name, datatype])).collect())
    };
    let mut nodes: Vec<Json> = Vec::with_capacity(plan.graph.nodes.len());
    for node in &plan.graph.nodes {
        let recorded = !node.kernel_state.is_null();
        let mut entry = match &node.kernel_state {
            Json::Object(record) => record.clone(),
            _ => serde_json::Map::new(),
        };
        entry.insert("id".into(), Json::String(node.uid.clone()));
        entry.insert("class".into(), Json::String(node.class_name.clone()));
        let mut document = serde_json::Map::new();
        document.insert("uid".into(), Json::String(node.uid.clone()));
        document.insert("class".into(), Json::String(node.class_name.clone()));
        document.insert("title".into(), Json::String(node.title.clone()));
        document.insert("state".into(), Json::String(node.state.clone()));
        document.insert("recorded".into(), Json::Bool(recorded));
        document.insert("meta".into(), json!({}));
        document.insert("inputs".into(), ports(&node.inputs));
        document.insert("outputs".into(), ports(&node.outputs));
        let params: serde_json::Map<String, Json> = canvas_free_params(node).into_iter().collect();
        document.insert("params".into(), Json::Object(params));
        if !node.facts.is_null() {
            document.insert("facts".into(), node.facts.clone());
        }
        entry.insert("document".into(), Json::Object(document));
        nodes.push(Json::Object(entry));
    }
    let connections: Vec<Json> = plan
        .graph
        .edges
        .iter()
        .map(|edge| {
            json!({
                "source_node_id": edge.src,
                "target_node_id": edge.dst,
                "source_port_name": edge.src_port,
                "target_port_name": edge.dst_port,
                "type": "NodeTrace",
            })
        })
        .collect();
    json!({
        "format": "weave-document-1",
        "meta": {"version": "4.3", "compiled": plan.artifact_name},
        "groups": [],
        "nodes": nodes,
        "connections": connections,
    })
}

/// A node's parameters as a compiled app loads them: `silk.toolbox`'s
/// canvas authoring controls are emptied, because a compiled window has no
/// canvas and no `node_dev_*` tools (§4 M7.2).
fn canvas_free_params(node: &super::GraphNode) -> IndexMap<String, Json> {
    let mut params = node.params.clone();
    if node.class_name == "silk.toolbox" {
        if params.contains_key("placeable_nodes") {
            params.insert("placeable_nodes".into(), Json::Array(Vec::new()));
        }
        if params.contains_key("node_dev_promote_root") {
            params.insert("node_dev_promote_root".into(), Json::String(String::new()));
        }
    }
    params
}

// --- exe --------------------------------------------------------------------

const MAIN_SOURCE: &str = r#"// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `{{CRATE}}`: a compiled Weave graph. Reads its boundary inputs as a JSON
//! object (or its embedded defaults), writes its boundary outputs as one.

use std::io::{IsTerminal, Read, Write};
use std::process::ExitCode;

use indexmap::IndexMap;
use serde_json::Value as Json;
use weave_core::value::Value;

mod engine_run;

const USAGE: &str = "usage: {{CRATE}} [--input <PATH|->] [--output <PATH>] [--describe]

  --input <PATH|->  a JSON object of the graph's inputs (`-`: stdin)
  --output <PATH>   write the outputs there (default: stdout)
  --describe        print the graph's inputs and outputs as JSON
";

fn main() -> ExitCode {
    let mut argv = std::env::args().skip(1);
    let mut input: Option<String> = None;
    let mut output: Option<String> = None;
    let mut describe = false;
    while let Some(arg) = argv.next() {
        match arg.as_str() {
            "--input" => match argv.next() {
                Some(value) => input = Some(value),
                None => return fail("--input needs a value"),
            },
            "--output" => match argv.next() {
                Some(value) => output = Some(value),
                None => return fail("--output needs a value"),
            },
            "--describe" => describe = true,
            "-h" | "--help" => {
                println!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            other => return fail(&format!("unknown argument {other:?}")),
        }
    }
    if describe {
        println!("{}", engine_run::describe());
        return ExitCode::SUCCESS;
    }
    let text = match input.as_deref() {
        Some("-") => match read_stdin() {
            Ok(text) => text,
            Err(e) => return fail(&e),
        },
        Some(path) => match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) => return fail(&format!("{path}: {e}")),
        },
        None => {
            // A pipe is the caller's word; a terminal is nobody's.
            if std::io::stdin().is_terminal() {
                String::new()
            } else {
                match read_stdin() {
                    Ok(text) => text,
                    Err(e) => return fail(&e),
                }
            }
        }
    };
    let args = match arguments(&text) {
        Ok(args) => args,
        Err(e) => return fail(&e),
    };
    let out = match engine_run::evaluate(args) {
        Ok(out) => out,
        Err(e) => return fail(&e),
    };
    let mut object = serde_json::Map::new();
    for (name, value) in &out {
        object.insert(name.clone(), engine_run::value_to_json(value));
    }
    let text = serde_json::to_string_pretty(&Json::Object(object)).unwrap_or_else(|_| "{}".into());
    match output {
        Some(path) => {
            if let Err(e) = std::fs::write(&path, format!("{text}\n")) {
                return fail(&format!("{path}: {e}"));
            }
        }
        None => {
            println!("{text}");
        }
    }
    let _ = std::io::stdout().flush();
    ExitCode::SUCCESS
}

/// The caller's values: a JSON object of boundary input names, or -- with
/// nothing to read -- the graph's own defaults.
fn arguments(text: &str) -> Result<IndexMap<String, Value>, String> {
    let mut out = engine_run::default_inputs();
    let text = text.trim();
    if text.is_empty() {
        return Ok(out);
    }
    let parsed: Json = serde_json::from_str(text).map_err(|e| format!("--input is not JSON: {e}"))?;
    let Json::Object(map) = parsed else {
        return Err("--input is a JSON object of the graph's inputs".into());
    };
    let spec_inputs = &engine_run::spec().inputs;
    for (name, value) in map {
        let Some(port) = spec_inputs.iter().find(|p| p.name == name) else {
            let known: Vec<&str> = spec_inputs.iter().map(|p| p.name.as_str()).collect();
            return Err(format!("{name:?} is not an input of this graph; it has {known:?}"));
        };
        let converted = engine_run::value_from_json_for_datatype(&value, &port.datatype)?;
        out.insert(name, converted);
    }
    Ok(out)
}

fn read_stdin() -> Result<String, String> {
    let mut text = String::new();
    std::io::stdin().read_to_string(&mut text).map_err(|e| format!("stdin: {e}"))?;
    Ok(text)
}

fn fail(message: &str) -> ExitCode {
    let error = serde_json::json!({"ok": false, "error": message});
    eprintln!("{error}");
    eprintln!("{USAGE}");
    ExitCode::from(1)
}
"#;

/// The M7.1 `exe` entry point: the pure-compute CLI plus a prompt, a
/// decision policy and `--stream` (§4 M7.1, §7).
const MAIN_SILK_SOURCE: &str = r#"// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `{{CRATE}}`: a compiled Weave graph with Silk in it. Reads its boundary
//! inputs as a JSON object (or its embedded defaults), drives the graph
//! headlessly under a decision policy, and writes its boundary outputs as
//! one.

use std::io::{IsTerminal, Read, Write};
use std::process::ExitCode;

use indexmap::IndexMap;
use serde_json::Value as Json;
use weave_core::value::Value;

mod engine_run;

const USAGE: &str = "usage: {{CRATE}} [--prompt <TEXT>] [--policy <MODE>] [--stream]
       [--input <PATH|->] [--output <PATH>] [--describe] [<TEXT>]

  --prompt <TEXT>   the prompt to send to the graph's `silk.prompt` (or its agent)
  --policy <MODE>   deny-all | grants-file:<path> | stdio
                    (default: the policy this executable was compiled with)
  --stream          stream the run's deltas to stderr as they arrive
  --input <PATH|->  a JSON object of the graph's inputs (`-`: stdin)
  --output <PATH>   write the outputs there (default: stdout)
  --describe        print the graph's inputs, outputs, policy and native tools
";

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => fail(&message),
    }
}

fn run() -> Result<(), String> {
    let mut argv = std::env::args().skip(1);
    let mut input: Option<String> = None;
    let mut output: Option<String> = None;
    let mut prompt: Option<String> = None;
    let mut policy: Option<String> = None;
    let mut describe = false;
    let mut stream = false;
    while let Some(arg) = argv.next() {
        match arg.as_str() {
            "--input" => input = Some(argv.next().ok_or("--input needs a value")?),
            "--output" => output = Some(argv.next().ok_or("--output needs a value")?),
            "--prompt" => prompt = Some(argv.next().ok_or("--prompt needs a value")?),
            "--policy" => policy = Some(argv.next().ok_or("--policy needs a value")?),
            "--stream" => stream = true,
            "--describe" => describe = true,
            "-h" | "--help" => {
                println!("{USAGE}");
                return Ok(());
            }
            other if other.starts_with("--") => return Err(format!("unknown argument {other:?}")),
            // A bare word is the prompt, the way `silk-cli run` takes it.
            other => {
                prompt = Some(match prompt {
                    None => other.to_string(),
                    Some(existing) => format!("{existing} {other}"),
                });
            }
        }
    }
    // The policy this run answers under: `--policy`, else the one the
    // compile baked in.
    let effective_policy = policy
        .clone()
        .or_else(|| engine_run::spec().silk_policy.clone())
        .unwrap_or_else(|| "deny-all".to_string());
    if describe {
        weave_silk::compiled::configure_sidecars_from_exe();
        let parsed = weave_silk::compiled::CompiledPolicy::parse(&effective_policy)?;
        let host = weave_silk::compiled::CompiledSilkHost::start(parsed, None)?;
        let mut value = engine_run::describe();
        value["silk"] = serde_json::json!(true);
        value["policy"] = serde_json::json!(effective_policy);
        value["license"] = serde_json::json!("AGPL-3.0-only");
        value["excluded_tools"] = serde_json::json!(["place_node", "connect", "node_dev_*"]);
        value["native_tools"] = serde_json::json!(host.native_tool_names());
        println!("{value}");
        let _ = host.shutdown();
        return Ok(());
    }
    let text = match input.as_deref() {
        Some("-") => read_stdin()?,
        Some(path) => std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?,
        None => {
            // A pipe is the caller's word; a terminal is nobody's.
            if std::io::stdin().is_terminal() {
                String::new()
            } else {
                read_stdin()?
            }
        }
    };
    let args = arguments(&text)?;
    let out = engine_run::evaluate_silk(args, prompt, policy, stream)?;
    let mut object = serde_json::Map::new();
    for (name, value) in &out.outputs {
        object.insert(name.clone(), engine_run::value_to_json(value));
    }
    let text = serde_json::to_string_pretty(&Json::Object(object)).unwrap_or_else(|_| "{}".into());
    match output {
        Some(path) => {
            std::fs::write(&path, format!("{text}\n")).map_err(|e| format!("{path}: {e}"))?;
        }
        None => {
            println!("{text}");
        }
    }
    let _ = std::io::stdout().flush();
    eprintln!(
        "silk: {} native tool(s), shutdown {}",
        out.native_tools.len(),
        if out.shutdown_ok { "complete" } else { "incomplete" }
    );
    Ok(())
}

/// The caller's values: a JSON object of boundary input names, or -- with
/// nothing to read -- the graph's own defaults.
fn arguments(text: &str) -> Result<IndexMap<String, Value>, String> {
    let mut out = engine_run::default_inputs();
    let text = text.trim();
    if text.is_empty() {
        return Ok(out);
    }
    let parsed: Json = serde_json::from_str(text).map_err(|e| format!("--input is not JSON: {e}"))?;
    let Json::Object(map) = parsed else {
        return Err("--input is a JSON object of the graph's inputs".into());
    };
    let spec_inputs = &engine_run::spec().inputs;
    for (name, value) in map {
        let Some(port) = spec_inputs.iter().find(|p| p.name == name) else {
            let known: Vec<&str> = spec_inputs.iter().map(|p| p.name.as_str()).collect();
            return Err(format!("{name:?} is not an input of this graph; it has {known:?}"));
        };
        let converted = engine_run::value_from_json_for_datatype(&value, &port.datatype)?;
        out.insert(name, converted);
    }
    Ok(out)
}

fn read_stdin() -> Result<String, String> {
    let mut text = String::new();
    std::io::stdin().read_to_string(&mut text).map_err(|e| format!("stdin: {e}"))?;
    Ok(text)
}

fn fail(message: &str) -> ExitCode {
    let error = serde_json::json!({"ok": false, "error": message});
    eprintln!("{error}");
    eprintln!("{USAGE}");
    ExitCode::from(1)
}
"#;

fn main_source(plan: &CompilePlan) -> String {
    // An M7.1 executable also takes a prompt, a policy and `--stream`.
    let source = if has_silk(plan) { MAIN_SILK_SOURCE } else { MAIN_SOURCE };
    source.replace("{{CRATE}}", &plan.artifact_name)
}

// --- lib --------------------------------------------------------------------

const LIB_SOURCE: &str = r#"// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `{{CRATE}}`: a compiled Weave graph as a C-ABI static library and a Rust
//! crate.
//!
//! The C entry points take and give `weave_node.h`'s structs, so an array
//! crosses as Arrow C Data without a copy; the Rust entry point
//! (`evaluate`) takes the core's values.

#![allow(dead_code, unused_imports, unused_mut, unused_variables)]

use indexmap::IndexMap;
use weave_core::value::Value;
use weave_node::abi;

mod engine_run;

/// Run the graph over *inputs*, answering its boundary outputs.
pub fn evaluate(inputs: IndexMap<String, Value>) -> Result<IndexMap<String, Value>, String> {
    engine_run::evaluate(inputs)
}

/// The inputs' saved values: what a caller who passes nothing gets.
pub fn default_inputs() -> IndexMap<String, Value> {
    engine_run::default_inputs()
}

/// `{{LIB}}_evaluate`: the graph's C entry point.
///
/// # Safety
/// `inputs` must point to `count` valid `WeaveNamed`, and `out` to a
/// `WeaveResult` this library then owns until `{{LIB}}_release`.
#[no_mangle]
pub unsafe extern "C" fn {{LIB}}_evaluate(
    inputs: *mut abi::WeaveNamed,
    count: usize,
    out: *mut abi::WeaveResult,
) {
    evaluate_ffi(inputs, count, out)
}

/// `{{LIB}}_release`: free what an evaluation filled.
///
/// # Safety
/// `out` must be a result this library filled and not yet released.
#[no_mangle]
pub unsafe extern "C" fn {{LIB}}_release(out: *mut abi::WeaveResult) {
    abi::release(out)
}

/// `weave_graph_evaluate`: the same entry point under a name every compiled
/// graph answers to, so generic callers need one prototype.
///
/// # Safety
/// As `{{LIB}}_evaluate`.
#[no_mangle]
pub unsafe extern "C" fn weave_graph_evaluate(
    inputs: *mut abi::WeaveNamed,
    count: usize,
    out: *mut abi::WeaveResult,
) {
    evaluate_ffi(inputs, count, out)
}

/// `weave_graph_release`.
///
/// # Safety
/// As `{{LIB}}_release`.
#[no_mangle]
pub unsafe extern "C" fn weave_graph_release(out: *mut abi::WeaveResult) {
    abi::release(out)
}

/// # Safety
/// As `{{LIB}}_evaluate`.
unsafe fn evaluate_ffi(inputs: *mut abi::WeaveNamed, count: usize, out: *mut abi::WeaveResult) {
    // weave_node.h Rule #3: nothing unwinds across the C ABI boundary.
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut args: IndexMap<String, Value> = engine_run::default_inputs();
        for (name, value) in abi::take_all(inputs, count)? {
            args.insert(name, engine_run::node_to_core_value(&value));
        }
        let outputs = evaluate(args)?;
        let mut packed = abi::Packed::default();
        for (name, value) in &outputs {
            packed.push(name, &engine_run::core_to_node_value(value))?;
        }
        Ok::<abi::Packed, String>(packed)
    }))
    .unwrap_or_else(|payload| {
        let what = payload
            .downcast_ref::<&str>()
            .map(|s| (*s).to_string())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "a panic".into());
        Err(format!("panic: {what}"))
    });
    match result {
        Ok(packed) => abi::fill(out, true, packed, ""),
        Err(e) => abi::fill(out, false, abi::Packed::default(), &e),
    }
}
"#;

fn lib_source(plan: &CompilePlan, lib_ident: &str) -> String {
    LIB_SOURCE.replace("{{CRATE}}", &plan.artifact_name).replace("{{LIB}}", lib_ident)
}

/// The C header a `--target lib` build ships beside the archive: the
/// `weave_node.h` structs it speaks, and its own two prototypes.
fn header_text(crate_name: &str, lib_ident: &str) -> String {
    format!(
        r#"/* {crate_name}: a compiled Weave graph as a C library.
 *
 * Generated by `weave-dev compile` (`docs/M7_COMPILER_PLAN.md` §7). The
 * structs are `weave_node.h`'s (weave-node 2.0): an array crosses as Arrow
 * C Data, so a caller that already speaks that ABI links against this
 * header unchanged.
 *
 * Link: {static_lib} (or the .rlib for Rust callers).
 */
#ifndef {guard}_H
#define {guard}_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {{
#endif

/* Arrow C Data Interface (arrow/c/abi.h). */
typedef struct ArrowSchema {{
  const char* format;
  const char* name;
  const char* metadata;
  int64_t flags;
  int64_t n_children;
  struct ArrowSchema** children;
  struct ArrowSchema* dictionary;
  void (*release)(struct ArrowSchema*);
  void* private_data;
}} ArrowSchema;

typedef struct ArrowArray {{
  int64_t length;
  int64_t null_count;
  int64_t offset;
  int64_t n_buffers;
  int64_t n_children;
  const void** buffers;
  struct ArrowArray** children;
  struct ArrowArray* dictionary;
  void (*release)(struct ArrowArray*);
  void* private_data;
}} ArrowArray;

typedef struct WeaveBytes {{
  const uint8_t* ptr;
  size_t len;
}} WeaveBytes;

/* WeaveValue.tag */
#define WEAVE_NONE 0u
#define WEAVE_BOOL 1u
#define WEAVE_INT 2u
#define WEAVE_FLOAT 3u
#define WEAVE_TEXT 4u
#define WEAVE_JSON 5u
#define WEAVE_ARRAY 6u

typedef struct WeaveValue {{
  uint32_t tag;
  int64_t integer;
  double number;
  WeaveBytes text;
  struct ArrowSchema schema;
  struct ArrowArray array;
}} WeaveValue;

typedef struct WeaveNamed {{
  WeaveBytes name;
  WeaveValue value;
}} WeaveNamed;

typedef struct WeaveResult {{
  /* 1: success; 0: failure, the message in text. */
  int32_t ok;
  WeaveNamed* outputs;
  size_t count;
  WeaveBytes text;
  void* owner;
}} WeaveResult;

/* Run the graph: `inputs` is every boundary input the caller sets (the
 * rest keep the values the .weave file saved). Moving an array out of an
 * input leaves its `release` NULL. Free the answer with
 * {lib_ident}_release, whichever function filled it. */
void {lib_ident}_evaluate(WeaveNamed* inputs, size_t count, WeaveResult* out);
void {lib_ident}_release(WeaveResult* out);

/* The same pair under a name every compiled graph answers to. */
void weave_graph_evaluate(WeaveNamed* inputs, size_t count, WeaveResult* out);
void weave_graph_release(WeaveResult* out);

#ifdef __cplusplus
}}
#endif

#endif /* {guard}_H */
"#,
        static_lib = if cfg!(windows) { format!("{lib_ident}.lib") } else { format!("lib{lib_ident}.a") },
        guard = lib_ident.to_ascii_uppercase(),
    )
}

// --- node / wasm node -------------------------------------------------------

const NODE_SOURCE: &str = r#"// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `{{CRATE}}`: a whole Weave graph as one node (`{{KIND}}`).
//!
//! `weave_node::export!` gives it the four bindings the SDK has: a WASM
//! component (`weave:node@2.0`), a native library (`weave-node 2.0`), a
//! child process, and a compiled-in kernel. The graph runs through
//! `engine_run`, so the node's inputs and outputs are the graph's boundary
//! ports.

#![allow(dead_code, unused_imports, unused_mut, unused_variables)]

use indexmap::IndexMap;
use weave_node::prelude::*;
use weave_node::{Inputs, Outputs};

mod engine_run;

const DECLARATION: &str = include_str!("declaration.json");

/// {{KIND}}: the graph collapsed into one node.
#[derive(Default)]
pub struct {{KIND}} {
{{FIELDS}}}

impl {{KIND}} {
    /// The graph's outputs for *inputs*.
    fn run(&self) -> Result<IndexMap<String, weave_core::value::Value>, String> {
        let mut args: IndexMap<String, weave_core::value::Value> = IndexMap::new();
{{ARGS}}
        engine_run::evaluate(args)
    }
}

impl Compute for {{KIND}} {
    fn compute(&mut self, _ctx: &mut Ctx) -> Result<(), String> {
        let out = self.run()?;
{{SETS}}
        Ok(())
    }
}

impl Node for {{KIND}} {
    const KIND: &'static str = "{{KIND}}";
    const STATE_API: u32 = 2;

    fn declaration() -> Json {
        serde_json::from_str(DECLARATION).expect("the embedded declaration parses")
    }

    fn read(inputs: &Inputs) -> Result<Self, String> {
        let mut node = {{KIND}}::default();
{{READS}}
        Ok(node)
    }

    fn write(self, outputs: &mut Outputs) {
{{WRITES}}
    }

    fn migrate(from_api: u32, state: &str) -> Result<String, String> {
        weave_node::no_migration(Self::KIND, Self::STATE_API, from_api, state)
    }
}

weave_node::export!({{KIND}});
"#;

fn node_source(plan: &CompilePlan) -> String {
    let kind = &plan.kind_name;
    let inputs = &plan.graph.inputs;
    let outputs = &plan.graph.outputs;

    let fields: Vec<String> = inputs
        .iter()
        .map(|p| format!("    /// `{}` ({}).\n    {}: Value,", p.name, p.datatype, field_name(&p.name)))
        .chain(outputs.iter().map(|p| {
            format!("    /// Output `{}` ({}).\n    out_{}: Value,", p.name, p.datatype, field_name(&p.name))
        }))
        .collect();

    let args: Vec<String> = inputs
        .iter()
        .map(|p| {
            format!(
                "        args.insert({:?}.to_string(), engine_run::node_to_core_value(&self.{}));",
                p.name,
                field_name(&p.name)
            )
        })
        .collect();

    let sets: Vec<String> = outputs
        .iter()
        .map(|p| {
            let err_msg = format!("the graph gave no output {:?}", p.name);
            format!(
                "        self.out_{} = engine_run::core_to_node_value(\n            \
                 out.get({:?}).ok_or({err_msg:?})?,\n        );",
                field_name(&p.name),
                p.name,
            )
        })
        .collect();

    let reads: Vec<String> = inputs
        .iter()
        .map(|p| {
            format!(
                "        node.{} = inputs.bidirectional::<Value>({:?}, serde_json::json!({}))?;",
                field_name(&p.name),
                p.name,
                default_literal(p.default_value.as_ref())
            )
        })
        .collect();

    let writes: Vec<String> = outputs
        .iter()
        .map(|p| format!("        outputs.set({:?}, self.out_{});", p.name, field_name(&p.name)))
        .collect();

    NODE_SOURCE
        .replace("{{CRATE}}", &plan.artifact_name)
        .replace("{{KIND}}", kind)
        .replace("{{FIELDS}}", &fields.join("\n"))
        .replace("{{ARGS}}", &args.join("\n"))
        .replace("{{SETS}}", &sets.join("\n"))
        .replace("{{READS}}", &reads.join("\n"))
        .replace("{{WRITES}}", &writes.join("\n"))
}

/// A boundary input's name as a Rust field: an identifier, ASCII only.
fn field_name(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else {
            out.push('_');
        }
    }
    if out.chars().next().is_none_or(|c| c.is_ascii_digit()) {
        out.insert(0, 'f');
    }
    match out.as_str() {
        // A handful of names a field cannot take.
        "self" | "type" | "fn" | "let" | "mut" | "ref" | "box" | "move" | "in" | "as" | "impl" => {
            format!("{out}_v")
        }
        _ => out,
    }
}

/// *value* as a Rust JSON literal (`json!(<here>)`).
fn default_literal(value: Option<&Json>) -> String {
    match value {
        Some(value) => value.to_string(),
        None => "null".to_string(),
    }
}

// --- wasm fn ----------------------------------------------------------------

const FN_SOURCE: &str = r##"// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `{{CRATE}}`: a compiled Weave graph as a `weave:fn@1.0` component.
//!
//! One function, `{{LIB}}`, whose arguments are the graph's boundary
//! inputs and whose answer is its boundary outputs -- so the component
//! drops into a `WasmFunctionNode` and into Silk's `ToolLoader` alike.

#![allow(dead_code, unused_imports, unused_mut, unused_variables)]

use indexmap::IndexMap;
use serde_json::Value as Json;
use weave_core::value::Value;

mod engine_run;

wit_bindgen::generate!({ path: "wit", world: "tool-component" });

struct FnGuest;

/// The function's name inside the component.
const FUNCTION: &str = "{{LIB}}";

impl Guest for FnGuest {
    fn list_functions() -> Vec<FnDecl> {
        vec![FnDecl {
            name: FUNCTION.to_string(),
            description: "{{DESCRIPTION}}".to_string(),
            params_schema_json: PARAMS_SCHEMA.to_string(),
            returns_schema_json: RETURNS_SCHEMA.to_string(),
            side_effects: NEEDS_FS,
        }]
    }

    fn call(name: String, args_json: String) -> Result<String, String> {
        if name != FUNCTION {
            return Err(format!("{FUNCTION:?} is the only function this component has, not {name:?}"));
        }
        let args: Json = serde_json::from_str(&args_json).map_err(|e| format!("the arguments are not JSON: {e}"))?;
        let Json::Object(map) = args else {
            return Err("the arguments are a JSON object of the graph's inputs".into());
        };
        let spec_inputs = &engine_run::spec().inputs;
        let mut inputs: IndexMap<String, Value> = engine_run::default_inputs();
        for (name, value) in map {
            let Some(port) = spec_inputs.iter().find(|p| p.name == name) else {
                let known: Vec<&str> = spec_inputs.iter().map(|p| p.name.as_str()).collect();
                return Err(format!("{name:?} is not an input of this graph; it has {known:?}"));
            };
            inputs.insert(name, engine_run::value_from_json_for_datatype(&value, &port.datatype)?);
        }
        let out = engine_run::evaluate(inputs)?;
        let mut object = serde_json::Map::new();
        for (name, value) in &out {
            object.insert(name.clone(), engine_run::value_to_json(value));
        }
        Ok(Json::Object(object).to_string())
    }
}

/// `{{LIB}}`: a JSON Schema of the graph's inputs.
const PARAMS_SCHEMA: &str = r#"{{PARAMS}}"#;

/// A JSON Schema of the graph's outputs.
const RETURNS_SCHEMA: &str = r#"{{RETURNS}}"#;

/// Whether the graph touches the filesystem (a WASI preopen, granted by the
/// host, never ambient).
const NEEDS_FS: bool = {{NEEDS_FS}};

export!(FnGuest);
"##;

fn fn_source(plan: &CompilePlan, lib_ident: &str) -> String {
    let schemas = |ports: &[super::BoundaryPort]| -> String {
        let mut properties = serde_json::Map::new();
        for port in ports {
            properties.insert(port.name.clone(), json_schema_for(&port.datatype));
        }
        let required: Vec<Json> = ports.iter().map(|p| Json::String(p.name.clone())).collect();
        let mut schema = serde_json::Map::new();
        schema.insert("type".into(), Json::String("object".into()));
        schema.insert("properties".into(), Json::Object(properties));
        if !required.is_empty() {
            schema.insert("required".into(), Json::Array(required));
        }
        Json::Object(schema).to_string()
    };
    FN_SOURCE
        .replace("{{CRATE}}", &plan.artifact_name)
        .replace("{{LIB}}", lib_ident)
        .replace(
            "{{DESCRIPTION}}",
            &format!("The compiled Weave graph `{}`", plan.artifact_name).replace('"', "'"),
        )
        .replace("{{PARAMS}}", &schemas(&plan.graph.inputs))
        .replace("{{RETURNS}}", &schemas(&plan.graph.outputs))
        .replace("{{NEEDS_FS}}", if plan.needs_fs { "true" } else { "false" })
}

/// A JSON Schema type for a canonical Weave datatype.
fn json_schema_for(datatype: &str) -> Json {
    let (kind, items): (&str, Option<Json>) = match datatype.to_ascii_lowercase().as_str() {
        "float" | "number" => ("number", None),
        "int" | "integer" => ("integer", None),
        "bool" | "boolean" => ("boolean", None),
        "string" | "str" | "text" => ("string", None),
        "ndarray" | "array" | "list" => ("array", Some(json!({"type": "number"}))),
        "dataframe" | "table" => ("object", None),
        _ => ("object", None),
    };
    let mut schema = serde_json::Map::new();
    schema.insert("type".into(), Json::String(kind.into()));
    if let Some(items) = items {
        schema.insert("items".into(), items);
    }
    Json::Object(schema)
}

// --- the declaration -------------------------------------------------------

/// The `weave-declaration-2` a `node` / `wasm` build ships: the graph's
/// boundary as one node's ports and controls, plus one worked example.
fn declaration(plan: &CompilePlan) -> Json {
    let inputs: Vec<Json> = plan
        .graph
        .inputs
        .iter()
        .map(|p| json!({"name": p.name, "type": p.datatype, "description": ""}))
        .collect();
    let outputs: Vec<Json> = plan
        .graph
        .outputs
        .iter()
        .map(|p| json!({"name": p.name, "type": p.datatype, "description": ""}))
        .collect();
    let controls: Vec<Json> = plan
        .graph
        .inputs
        .iter()
        .filter(|p| scalar_datatype(&p.datatype))
        .map(|p| {
            json!({
                "kind": control_kind(&p.datatype),
                "name": p.name,
                "label": p.name,
                "role": "BIDIRECTIONAL",
                "datatype": p.datatype,
                "persisted": true,
                "default": p.default_value,
            })
        })
        .collect();
    let examples = example(plan).into_iter().collect::<Vec<_>>();
    let mut declaration = json!({
        "format": "weave-declaration-2",
        "kind": plan.kind_name,
        "module": plan.artifact_name,
        "language": "rust",
        "provider": "native",
        "execution": "threaded",
        "meta": {
            "name": plan.kind_name,
            "title": plan.kind_name,
            "class": "Compiled",
            "subclass": "Graph",
            "description": format!("The compiled Weave graph `{}`", plan.artifact_name),
            "tags": ["compiled", "m7", "graph"],
        },
        "ports": {"inputs": inputs, "outputs": outputs},
        "controls": controls,
        "structure": {"keys": [], "dynamic": false},
        "capabilities": if plan.needs_fs { json!(["fs"]) } else { json!([]) },
        "examples": examples,
        "native_kernel": Json::Null,
        "state": {"api": 2, "signature": ""},
    });
    // The signature is the shape of what the node saves, computed the way
    // every producer computes it, so `weave-dev check` and `conform` agree.
    if let Ok(parsed) = serde_json::from_value::<weave_core::declaration::Declaration>(declaration.clone()) {
        declaration["state"]["signature"] = Json::String(parsed.signature());
    }
    declaration
}

/// A scalar the node can be edited through (a `BIDIRECTIONAL` control).
fn scalar_datatype(datatype: &str) -> bool {
    matches!(
        datatype.to_ascii_lowercase().as_str(),
        "float" | "number" | "int" | "integer" | "bool" | "boolean" | "string" | "str" | "text"
    )
}

fn control_kind(datatype: &str) -> &'static str {
    match datatype.to_ascii_lowercase().as_str() {
        "float" | "number" => "float",
        "int" | "integer" => "int",
        "bool" | "boolean" => "bool",
        _ => "text",
    }
}

/// One conformance example: the graph evaluated once with its embedded
/// defaults, when the graph is pure compute (no host filesystem paths, no
/// side-effect savers, no external static plugins) and every output is JSON.
fn example(plan: &CompilePlan) -> Option<Json> {
    if plan.needs_fs
        || !plan.static_plugins.is_empty()
        || plan.graph.nodes.iter().any(|n| n.action_to_fire.is_some())
    {
        return None;
    }
    let inputs = evaluate_plan(plan, IndexMap::new()).ok()?;
    let mut given = serde_json::Map::new();
    for port in &plan.graph.inputs {
        given.insert(port.name.clone(), port.default_value.clone().unwrap_or(Json::Null));
    }
    let mut got = serde_json::Map::new();
    for port in &plan.graph.outputs {
        let value = inputs.get(&port.name)?;
        got.insert(port.name.clone(), value_to_json(value));
    }
    Some(json!({
        "inputs": given,
        "params": {},
        "outputs": got,
        "tolerance": 1e-12,
    }))
}

// --- in-process evaluation (examples, tests) --------------------------------

/// Evaluate *plan*'s graph in this process, exactly as the compiled artifact
/// does: the same catalogue, wiring, parameters and pulls.
pub fn evaluate_plan(
    plan: &CompilePlan,
    inputs: IndexMap<String, Value>,
) -> Result<IndexMap<String, Value>, String> {
    let catalog = catalog_for(plan);
    let mut engine = Engine::new();
    if plan.suites.contains(&Suite::Stdlib) {
        weave_stdlib::register_types(&mut engine.types);
    }
    let mut ids: std::collections::HashMap<String, weave_core::engine::NodeId> = Default::default();
    for node in &plan.graph.nodes {
        let entry = catalog
            .for_class(&node.class_name)
            .or_else(|| catalog.get(&node.canonical_kind))
            .ok_or_else(|| format!("no kernel for `{}` ({})", node.class_name, node.canonical_kind))?;
        let id = engine.add_node(&entry.spec, (entry.make)());
        engine.node_mut(id).map_err(|e| format!("{}: {e}", node.uid))?.set_uid(&node.uid);
        if !node.facts.is_null() {
            engine
                .restore_shape(id, Value::from_json(&node.facts))
                .map_err(|e| format!("{}: {e}", node.uid))?;
        }
        for (name, value) in &node.params {
            let _ = engine.node_mut(id).and_then(|mut n| n.set_param_quiet(name, Value::from_json(value)));
        }
        if !node.kernel_state.is_null() {
            engine
                .node_mut(id)
                .map_err(|e| format!("{}: {e}", node.uid))?
                .set_kernel_state(&Value::from_json(&node.kernel_state));
        }
        if node.state != "NORMAL"
            && let Some(state) = NodeState::parse(&node.state)
        {
            let _ = engine.node_mut(id).map(|mut n| n.set_state_quiet(state));
        }
        ids.insert(node.uid.clone(), id);
    }
    for edge in &plan.graph.edges {
        let (Some(&src), Some(&dst)) = (ids.get(&edge.src), ids.get(&edge.dst)) else {
            continue;
        };
        engine
            .connect(src, &edge.src_port, dst, &edge.dst_port, false)
            .map_err(|e| format!("{} -> {}: {e}", edge.src, edge.dst))?;
    }
    for port in &plan.graph.inputs {
        let Some(value) = inputs.get(&port.name).cloned() else {
            continue;
        };
        let Some(&id) = ids.get(&port.node_uid) else {
            continue;
        };
        if port.is_param {
            engine.set_param(id, &port.port_name, value).map_err(|e| format!("{}: {e}", port.name))?;
        } else {
            let entry = catalog.for_class("Constant").ok_or("no Constant kernel to feed an input port")?;
            let out_port = entry
                .spec
                .outputs
                .first()
                .map(|p| p.name.clone())
                .ok_or("the Constant kernel has no output")?;
            let cid = engine.add_node(&entry.spec, (entry.make)());
            engine
                .node_mut(cid)
                .map_err(|e| format!("{}: {e}", port.name))?
                .set_uid(&format!("__input_{}", port.name));
            engine
                .node_mut(cid)
                .and_then(|mut n| n.set_param_quiet("value", value))
                .map_err(|e| format!("{}: {e}", port.name))?;
            engine
                .connect(cid, &out_port, id, &port.port_name, false)
                .map_err(|e| format!("{}: {e}", port.name))?;
        }
    }
    engine.run_parallel(None, None);
    for node in &plan.graph.nodes {
        if let Some(&id) = ids.get(&node.uid)
            && let Ok(Some(err)) = engine.node(id).map(|n| n.last_error())
        {
            return Err(format!("{}: {err}", node.title));
        }
    }
    for node in &plan.graph.nodes {
        let Some(action) = &node.action_to_fire else { continue };
        let Some(&id) = ids.get(&node.uid) else { continue };
        engine.press(id, action).map_err(|e| format!("{}: {e}", node.title))?;
    }
    let mut out: IndexMap<String, Value> = IndexMap::new();
    for port in &plan.graph.outputs {
        let Some(&id) = ids.get(&port.node_uid) else {
            continue;
        };
        let value = engine.request(id, &port.port_name).map_err(|e| format!("{}: {e}", port.name))?;
        out.insert(port.name.clone(), value);
    }
    Ok(out)
}

/// [`evaluate_plan`]'s catalogue: only the suites the plan links.
pub fn catalog_for(plan: &CompilePlan) -> Catalog {
    let mut catalog = Catalog::builtin();
    let suites: &BTreeSet<Suite> = &plan.suites;
    if suites.contains(&Suite::Stdlib) {
        for entry in weave_stdlib::entries() {
            catalog.add(entry);
        }
    }
    if suites.contains(&Suite::Numpy) {
        weave_numpy::register(&mut catalog);
    }
    if suites.contains(&Suite::Polars) {
        weave_polars::register(&mut catalog);
    }
    if suites.contains(&Suite::Veil) {
        for entry in veil_kernels::entries() {
            catalog.add(entry);
        }
    }
    catalog
}

/// A value as the compiled artifacts write it (`engine_run::value_to_json`):
/// the reference a parity test compares against.
pub fn value_to_json(value: &Value) -> Json {
    match value {
        Value::Opaque(opaque) => {
            if let Some(frame) = weave_polars::frame::Frame::of(value) {
                return frame_json(frame);
            }
            match opaque.as_table() {
                Some(table) => table_json(table),
                None => Json::Null,
            }
        }
        other => other.to_json().unwrap_or(Json::Null),
    }
}

/// A `weave-polars` frame as `{__weave_type, columns, dtypes, rows}`, each
/// cell as its own value -- a null cell as `null`.
pub fn frame_json(frame: &weave_polars::frame::Frame) -> Json {
    let rows = frame.height();
    let columns = frame.names().to_vec();
    let dtypes: Vec<String> = frame.columns().iter().map(|c| c.dtype().to_string()).collect();
    let mut data: Vec<Json> = Vec::with_capacity(rows);
    for row in 0..rows {
        let mut cells: Vec<Json> = Vec::with_capacity(columns.len());
        for column in frame.columns() {
            cells.push(column.value(row).to_json().unwrap_or(Json::Null));
        }
        data.push(Json::Array(cells));
    }
    json!({
        "__weave_type": "dataframe",
        "columns": columns,
        "dtypes": dtypes,
        "rows": data,
    })
}

/// Any other table as `{__weave_type, columns, dtypes, rows}`, its cells as
/// the table view shows them.
pub fn table_json(table: &dyn weave_core::value::Table) -> Json {
    let rows = table.rows();
    let columns = table.columns();
    let dtypes = table.dtypes();
    let mut data: Vec<Json> = Vec::with_capacity(rows);
    for row in 0..rows {
        let mut cells: Vec<Json> = Vec::with_capacity(columns.len());
        for col in 0..columns.len() {
            cells.push(Json::String(table.cell_text(row, col)));
        }
        data.push(Json::Array(cells));
    }
    json!({
        "__weave_type": "dataframe",
        "columns": columns,
        "dtypes": dtypes,
        "rows": data,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lib_ident_is_a_c_name() {
        assert_eq!(lib_ident_of("my-graph"), "my_graph");
        assert_eq!(lib_ident_of("plain"), "plain");
    }

    #[test]
    fn a_field_name_is_an_identifier() {
        assert_eq!(field_name("gain"), "gain");
        assert_eq!(field_name("In Two"), "in_two");
        assert_eq!(field_name("2x"), "f2x");
        assert_eq!(field_name("type"), "type_v");
    }

    #[test]
    fn a_schema_follows_the_datatype() {
        assert_eq!(json_schema_for("float")["type"], json!("number"));
        assert_eq!(json_schema_for("int")["type"], json!("integer"));
        assert_eq!(json_schema_for("ndarray")["type"], json!("array"));
        assert_eq!(json_schema_for("weird")["type"], json!("object"));
    }

    #[test]
    fn a_workspace_root_is_a_posix_path() {
        let root = workspace_root();
        let text = root.to_string_lossy();
        assert!(!text.contains('\\'), "{text} uses forward slashes");
        assert!(root.join("crates/weave-core/Cargo.toml").is_file(), "{}", root.display());
    }
}
