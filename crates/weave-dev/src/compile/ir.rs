// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The compiled graph's IR: what a `.weave` file *is* to the compiler
//! (`docs/M7_COMPILER_PLAN.md` §5, stages 1-4).
//!
//! A [`GraphNode`] is a node reduced to what code generation needs: its
//! identity, the ports and parameters it runs with (the saved ones, or the
//! declaration's for a node that saved none), its class in the target
//! capability matrix (§3) and the crate suite it comes from. A
//! [`CompiledGraph`] is the surviving subgraph plus the boundary ports a
//! headless caller drives it through. The [`Schedule`] is the static
//! parallel plan: the topological order and the levels that may run at the
//! same time.

use std::path::PathBuf;

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;
use sha2::Digest;

/// What a node kind needs from the target, the rows of the plan's §3
/// capability matrix.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum KernelClass {
    /// In-process Rust with no side effect: always compiled in.
    PureCompute,
    /// In-process Rust that reads or writes the filesystem (`weave-stdlib`
    /// path/file nodes, `weave-nodes-table` Excel): compiled in, and its needs
    /// are declared for `--target wasm` (WASI preopens).
    FilesystemIo,
    /// A display with no downstream consumer: pruned from a headless build.
    DisplaySink,
    /// An `Action`-gated node (`TextFileWriter`): refused unless
    /// `--target exe --headless-actions` fires its button.
    InteractiveAction,
    /// A wall-clock node (`CountdownTimer`): refused on every headless
    /// target, `--headless-actions` or not.
    InteractiveTimer,
    /// A kind a plugin set's host component serves (a native library, a
    /// WASM component, a process such as the `silk` service): only a
    /// `--target app` carries it, with the set copied next to the window.
    PluginSet,
    /// A node whose code is not a static Rust crate: a Python worker, a
    /// nested WASM component, an external plugin without `[build.static]`.
    ExternalDynamic,
}

/// The kernel crate a node needs; the compiler links only the ones that
/// survive pruning.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Suite {
    Core,
    Stdlib,
    Array,
    Table,
    Search,
    Veil,
}

/// A third-party Rust plugin crate linked into the build (`weave-plugin.toml`
/// `[build.static]`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct StaticPluginSpec {
    /// The set's id (`veil`), for the diagnostic trail.
    pub set_id: String,
    /// The crate the kernels come from.
    pub crate_name: String,
    /// The crate's root, the folder holding its `Cargo.toml`.
    pub crate_path: PathBuf,
    /// The node classes it provides.
    pub kinds: Vec<String>,
}

/// A plugin set a compiled app carries next to its executable
/// (`<out>/plugins/<publisher>__<id>/`) and loads when it starts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PluginSetSpec {
    /// `publisher/id` (`opticswolf/silk`).
    pub id: String,
    /// The set's folder, holding its `weave-plugin.toml`.
    pub root: PathBuf,
    /// The kinds the graph uses from it; empty for a set carried only
    /// because another one requires it.
    pub kinds: Vec<String>,
    /// The sets it requires, as `id <semver-range>`.
    pub requires: Vec<String>,
}

impl PluginSetSpec {
    /// The folder name the set gets under `<out>/plugins/`.
    /// Uses `__` so hyphenated ids like `a/b-c` and `a-b/c` never collide.
    pub fn folder(&self) -> String {
        self.id.replace(['/', '\\'], "__")
    }
}

/// One node of the compiled graph, with the state it runs with embedded.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct GraphNode {
    pub uid: String,
    /// The class name the `.weave` file saved.
    pub class_name: String,
    /// The catalog kind, when the class is a built-in one; the class name
    /// otherwise.
    pub canonical_kind: String,
    pub title: String,
    /// The persisted parameters (`document.params`), in file order.
    pub params: IndexMap<String, Json>,
    /// The host's kernel record, `null` when the file carried none.
    pub kernel_state: Json,
    /// A dynamic node's saved facts, `null` when it has none.
    pub facts: Json,
    /// `(port, datatype)` of every input, in declaration order.
    pub inputs: Vec<(String, String)>,
    /// `(port, datatype)` of every output, in declaration order.
    pub outputs: Vec<(String, String)>,
    /// `NORMAL`, `PASSTHROUGH`, `DISABLED`, ...
    pub state: String,
    pub class: KernelClass,
    /// The suite that carries the kernel, `None` for a class no suite has.
    pub suite: Option<Suite>,
    /// The `Action` control to fire once per headless evaluation: the
    /// button of a Class 4 saver let through by `--headless-actions`.
    pub action_to_fire: Option<String>,
}

impl GraphNode {
    /// The node's input port of *name*.
    pub fn input(&self, name: &str) -> Option<&str> {
        self.inputs.iter().find(|(p, _)| p == name).map(|(_, t)| t.as_str())
    }

    /// The node's output port of *name*.
    pub fn output(&self, name: &str) -> Option<&str> {
        self.outputs.iter().find(|(p, _)| p == name).map(|(_, t)| t.as_str())
    }
}

/// One wire: `src.src_port` -> `dst.dst_port`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct GraphEdge {
    pub src: String,
    pub src_port: String,
    pub dst: String,
    pub dst_port: String,
}

/// A port the caller drives the compiled artifact through.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct BoundaryPort {
    /// The external name: unique, sanitized, stable.
    pub name: String,
    /// The node it lands on (an input) or is read from (an output).
    pub node_uid: String,
    /// The node's port or parameter name.
    pub port_name: String,
    /// The canonical datatype (`float`, `int`, `string`, `bool`,
    /// `ndarray`, `dataframe`, `any`, ...).
    pub datatype: String,
    /// An input's value when the caller passes none (the node's saved
    /// value, else the declaration's default).
    pub default_value: Option<Json>,
    /// `true` when it overrides a node parameter (or a `BIDIRECTIONAL`
    /// control), `false` when it injects a value into an input port.
    pub is_param: bool,
}

/// One line of `--io-manifest`, the explicit boundary mapping.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct IoEntry {
    /// The name the caller uses.
    pub name: String,
    /// The node's uid.
    pub node: String,
    /// Its port (or parameter) name.
    pub port: String,
    /// Its datatype; read from the node's declaration when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub datatype: Option<String>,
}

/// The `--io-manifest <file>` document.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct IoManifest {
    #[serde(default)]
    pub inputs: Vec<IoEntry>,
    #[serde(default)]
    pub outputs: Vec<IoEntry>,
}

/// One surface a `--target app` window shows: a mirrored control or display,
/// with the Lace section and order the mirror asked for (§4 M7.2).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct AppSurfaceSpec {
    /// The node the surface renders.
    pub uid: String,
    /// The surface's title: the mirror's, else the node's.
    pub title: String,
    /// The Lace section it belongs in (`inputs`, `outputs`, a dock name).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section: Option<String>,
    /// Its place within the section, ascending.
    #[serde(default)]
    pub order: i32,
}

/// The surviving graph: what code generation embeds and wires up.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct CompiledGraph {
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
    pub inputs: Vec<BoundaryPort>,
    pub outputs: Vec<BoundaryPort>,
    /// The nodes a mirror panel shows, in file order: what `--target app`
    /// renders and what the boundary was inferred from.
    pub mirrored_uids: Vec<String>,
    /// `--target app` only: the surfaces the window renders, in section and
    /// order -- the graph's mirrors, or the `--auto-surface` two-pane form.
    /// Empty for every headless target.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub app_surfaces: Vec<AppSurfaceSpec>,
}

/// The static parallel plan: `order` is a topological order of the
/// surviving uids, `levels` the batches that may run at the same time.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Schedule {
    pub order: Vec<String>,
    pub levels: Vec<Vec<String>>,
}

impl Schedule {
    /// The level *uid* runs in, for a code generator that emits one closure
    /// per batch.
    pub fn level_of(&self, uid: &str) -> Option<usize> {
        self.levels.iter().position(|level| level.iter().any(|u| u == uid))
    }
}

/// The build cache key of a compiled graph (plan §5.4): SHA-256 over the
/// graph's canonical JSON, so a recompile of an unchanged graph reuses the
/// target directory. The schedule is left out -- it is derived from the
/// nodes and edges -- and the `--target app` surfaces are in, because
/// moving a mirror changes the app the graph builds.
pub fn graph_digest(graph: &CompiledGraph) -> String {
    let body = serde_json::json!({
        "nodes": graph.nodes,
        "edges": graph.edges,
        "inputs": graph.inputs,
        "outputs": graph.outputs,
        "mirrored_uids": graph.mirrored_uids,
        "app_surfaces": graph.app_surfaces,
    });
    let text = canonical_json(&body);
    let mut hasher = sha2::Sha256::new();
    hasher.update(text.as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// *value* with object keys sorted at every depth, so two equal graphs
/// serialize to the same bytes (`serde_json`'s `preserve_order` keeps
/// insertion order otherwise).
fn canonical_json(value: &Json) -> String {
    sort_json(value).to_string()
}

fn sort_json(value: &Json) -> Json {
    match value {
        Json::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort_unstable();
            let mut out = serde_json::Map::new();
            for key in keys {
                out.insert(key.clone(), sort_json(&map[key]));
            }
            Json::Object(out)
        }
        Json::Array(items) => Json::Array(items.iter().map(sort_json).collect()),
        other => other.clone(),
    }
}
