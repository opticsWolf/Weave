// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Stages 1-4 of `weave-dev compile` (`docs/M7_COMPILER_PLAN.md` §5).
//!
//! 1. **Load & verify** ([`load`]): read the `.weave` JSON, take every
//!    node's saved ports, parameters and facts, and fill in what the file
//!    left out from the suite that carries the class -- a dynamic node's
//!    ports come from splicing its saved `facts` through its declaration's
//!    structure, so a `MultiFloatOutputNode` has the ports it really has.
//! 2. **Capability check** ([`classify_node`]): every node against the §3
//!    matrix, in one pass, collecting *all* refusals rather than the first.
//! 3. **Boundary & prune** ([`boundary`], [`prune`]): the ports the caller
//!    drives the artifact through (`--io-manifest`, else the graph's
//!    mirrors, else `exe`'s inferred ports), then the dead display sinks
//!    and everything the boundary does not reach are dropped.
//! 4. **Schedule & dep graph** ([`schedule`]): the topological order and
//!    its parallel levels, the minimal crate set, and whether the artifact
//!    touches the filesystem.
//!
//! No stage links `silk-*`, GPUI or Python: the whole of it is JSON over
//! the suite declarations, which is why a refusal costs no build (§9.4).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use indexmap::IndexMap;
use serde_json::Value as Json;
use weave_core::declaration::{ControlDecl, Declaration};
use weave_core::kernels::Catalog;
use weave_core::node::Role;

use super::ir::{
    AppSurfaceSpec, BoundaryPort, CompiledGraph, GraphEdge, GraphNode, IoManifest, KernelClass, Schedule,
    StaticPluginSpec, Suite,
};
use super::{
    AnalyzeError, CompileOptions, CompilePlan, CompileTarget, DecisionPolicy, DiagSeverity, Diagnostic,
};

// --- diagnostic codes (§6) ---------------------------------------------------

const WC_UNSUPPORTED: &str = "WC001";
const WC_EXTERNAL: &str = "WC002";
const WC_INTERACTIVE: &str = "WC003";
const WC_BOUNDARY: &str = "WC004";
const WC_MIRROR: &str = "WC005";
const WC_V6_SILK: &str = "WC006";
const WC_PARSE: &str = "WC_PARSE";
const WC_CYCLE: &str = "WC_CYCLE";
const WC_PRUNED: &str = "WC_PRUNED";
/// §8.1: a note, not a refusal: linking Silk makes the artifact AGPL.
const WC_LICENSE: &str = "WC_LICENSE";

/// The fix a `silk.*` refusal offers (§6, WC001).
const SILK_FIX: &str = "run with `weave` / `silk-cli` (or `--target exe --features silk` in M7.1 \
                        / `--target app --features silk` in M7.2)";

// --- the capability matrix (§3) ----------------------------------------------

/// The 40 V6 Silk class names and the `silk.*` kind that replaces each one
/// (`silk_nodes::LEGACY_V6_CLASSES`). Embedded rather than imported: a
/// compiled graph never links a `silk-*` crate.
pub const LEGACY_V6_SILK_CLASSES: &[(&str, &str)] = &[
    ("SilkAgentNode", "silk.agent"),
    ("SilkOrchestratorNode", "silk.orchestrator"),
    ("SilkWorkerNode", "silk.worker"),
    ("SilkPromptNode", "silk.prompt"),
    ("ChatDisplayNode", "silk.chat_display"),
    ("SilkToolBoxNode", "silk.toolbox"),
    ("SilkToolSetNode", "silk.toolset"),
    ("SilkRoleNode", "silk.role"),
    ("ToolchainNode", "silk.toolchain"),
    ("SilkTaskNode", "silk.task"),
    ("SilkTaskHubNode", "silk.task_hub"),
    ("SilkPlanViewerNode", "silk.plan_viewer"),
    ("SilkHookMonitorNode", "silk.hook_monitor"),
    ("GGUFLNode", "silk.gguf_loader"),
    ("PoolMonitorNode", "silk.pool_monitor"),
    ("AgentInferenceSettingsNode", "silk.inference_settings"),
    ("SilkEndpointNode", "silk.endpoint"),
    ("SilkModelNode", "silk.model"),
    ("SilkModelEndpointNode", "silk.model_endpoint"),
    ("SilkOpenCodeZenNode", "silk.opencode_zen"),
    ("SilkOpenCodeGoNode", "silk.opencode_go"),
    ("SilkModelFallbackNode", "silk.model_fallback"),
    ("SilkHFCacheNode", "silk.hf_cache"),
    ("SilkHFDownloadNode", "silk.hf_download"),
    ("EmbedderLoaderNode", "silk.embedder_loader"),
    ("RerankerLoaderNode", "silk.reranker_loader"),
    ("OnnxLoaderNode", "silk.onnx_loader"),
    ("SilkOnnxEmbedderNode", "silk.onnx_loader"),
    ("SilkOnnxRerankerNode", "silk.onnx_loader"),
    ("ClassifierLoaderNode", "silk.classifier_loader"),
    ("JevLoaderNode", "silk.jev_loader"),
    ("SilkClassifierNode", "silk.classifier"),
    ("SilkEnsembleNode", "silk.ensemble"),
    ("SilkKnowledgeGraphNode", "silk.knowledge_graph"),
    ("SilkMCPServerNode", "silk.mcp_server"),
    ("SilkMCPAggregatorNode", "silk.mcp_aggregator"),
    ("SilkDocumentConverterNode", "silk.document_converter"),
    ("SilkExcelConverterNode", "silk.excel_converter"),
    ("SilkJatsConverterNode", "silk.jats_converter"),
    ("SilkConverterSettingsNode", "silk.converter_settings"),
];

/// Row 3: a display with no downstream consumer is pruned.
const DISPLAY_SINKS: &[&str] = &[
    "GenericDisplayNode",
    "MarkdownDisplayNode",
    "CodeDisplayNode",
    "PolarsTableViewNode",
    "NumpyTableViewNode",
];

/// Row 4: `Action`-gated savers, allowed only on `exe` with
/// `--headless-actions`.
const SAVERS: &[&str] = &["TextFileSaveNode", "AdvancedTextSaverNode", "PolarsExcelWriterNode"];

/// Row 4: wall-clock nodes, refused on every headless target.
const TIMERS: &[&str] = &["CountdownTimerNode"];

/// Row 5's event sinks: the `silk.*` nodes an agent's `events` wire feeds.
/// A compiled executable has no canvas and no window, so these are kept only
/// because they are the graph's readout -- `silk.chat_display`'s log and a
/// monitor's counts -- and never as dead code (§4 M7.1).
const SILK_EVENT_SINKS: &[&str] =
    &["silk.chat_display", "silk.hook_monitor", "silk.plan_viewer", "silk.pool_monitor"];

/// Row 5's drivers: the nodes that run a Silk session, kept even when a
/// boundary inference would call them unreachable.
const SILK_DRIVERS: &[&str] = &["silk.agent", "silk.orchestrator", "silk.worker", "silk.knowledge_graph"];

/// The `--policy` a `--target exe --features silk` compile must carry.
const SILK_POLICY_FIX: &str = "pass `--policy deny-all`, `--policy grants-file:<path>` or `--policy stdio`";

/// Row 2: in-process filesystem and table I/O.
const FILESYSTEM_KINDS: &[&str] = &[
    "TextFileLoaderNode",
    "AdvancedTextLoaderNode",
    "FileKeywordSearchNode",
    "FileSelectorNode",
    "FolderListNode",
    "FilePermissionNode",
    "PolarsExcelReaderNode",
];

/// The dynamic `weave-stdlib` classes whose structure `weave_stdlib::structure`
/// builds. `structure` panics on a kind it does not know, so a compile asks
/// for the shape of these only (and `tables_cover_every_dynamic_class` holds
/// the list to the declarations).
const STDLIB_SHAPE_KINDS: &[&str] = &[
    "AdvancedPathNode",
    "TypeAdapterNode",
    "MultiFloatOutputNode",
    "MultiIntOutputNode",
    "MultiTextOutputNode",
    "MultiBoolOutputNode",
    "CodeDisplayNode",
    "CodeInputNode",
    "CodeEditInputNode",
    "CodeDiffNode",
];

/// The same for `weave_numpy::structure`.
const NUMPY_SHAPE_KINDS: &[&str] = &[
    "NumpyArrayNode",
    "NumpyRangeNDNode",
    "NumpyArraySlicerNode",
    "NumpyANOVANode",
    "NumpyAdvancedStatisticsNode",
    "NumpyIQRFilterNode",
    "NumpyMovingAverageNode",
    "NumpyNaNHandlerNode",
    "NumpyNormalityTestNode",
    "NumpyRollingAggregationNode",
    "NumpyTTestNode",
    "NumpyUniqueNode",
    "NumpyZScoreFilterNode",
];

// --- the class table ---------------------------------------------------------

/// A node's ports as `(name, datatype)` pairs, in declaration order.
type Ports = Vec<(String, String)>;

/// One parameter as its class declares it.
#[derive(Clone, Debug)]
struct ParamInfo {
    name: String,
    role: Role,
    default: Json,
    persisted: bool,
}

/// One built-in class: the kind it belongs to, its suite, and the ports and
/// parameters a node of it starts with.
#[derive(Clone, Debug)]
struct ClassInfo {
    kind: &'static str,
    suite: Suite,
    class_name: String,
    inputs: Ports,
    outputs: Ports,
    params: Vec<ParamInfo>,
    dynamic: bool,
    declaration: Arc<Declaration>,
}

impl ClassInfo {
    /// The `ACTION` control a Class 4 saver has, if it has one.
    fn action_control(&self) -> Option<String> {
        self.params.iter().find(|p| p.role == Role::Action).map(|p| p.name.clone())
    }

    /// The declaration's control called *name*.
    fn control(&self, name: &str) -> Option<&ControlDecl> {
        self.declaration.controls.iter().find(|c| c.name.as_deref() == Some(name))
    }
}

/// Every built-in class of the four kernel suites, by class name and by
/// kind (so a file that saved a kind such as `veil.solve` resolves too).
///
/// Built once: `weave-dev` runs a handful of compiles per process, and the
/// declarations are `include_str!` tables inside the suites anyway.
fn classes() -> &'static HashMap<String, ClassInfo> {
    static CLASSES: OnceLock<HashMap<String, ClassInfo>> = OnceLock::new();
    CLASSES.get_or_init(|| {
        let mut out: HashMap<String, ClassInfo> = HashMap::new();
        let core = Catalog::builtin();
        for kind in core.kinds() {
            if let Some(entry) = core.get(kind) {
                insert_class(&mut out, entry.clone(), Suite::Core);
            }
        }
        for entry in weave_stdlib::entries() {
            insert_class(&mut out, entry, Suite::Stdlib);
        }
        for entry in weave_numpy::entries() {
            insert_class(&mut out, entry, Suite::Numpy);
        }
        for entry in weave_polars::entries() {
            insert_class(&mut out, entry, Suite::Polars);
        }
        for entry in veil_kernels::entries() {
            insert_class(&mut out, entry, Suite::Veil);
        }
        out
    })
}

fn insert_class(out: &mut HashMap<String, ClassInfo>, entry: weave_core::kernels::Entry, suite: Suite) {
    let info = ClassInfo {
        kind: entry.kind,
        suite,
        class_name: entry.spec.class_name.clone(),
        inputs: entry.spec.inputs.iter().map(|p| (p.name.clone(), p.datatype.clone())).collect(),
        outputs: entry.spec.outputs.iter().map(|p| (p.name.clone(), p.datatype.clone())).collect(),
        params: entry
            .spec
            .params
            .iter()
            .map(|p| ParamInfo {
                name: p.name.clone(),
                role: p.role,
                default: p.default.to_json().unwrap_or(Json::Null),
                persisted: p.persist,
            })
            .collect(),
        dynamic: entry.declaration.structure.dynamic,
        declaration: Arc::new(entry.declaration.clone()),
    };
    let kind = info.kind.to_string();
    out.entry(info.class_name.clone()).or_insert_with(|| info.clone());
    out.entry(kind).or_insert(info);
}

/// A dynamic class's ports for *facts*, spliced from its declaration.
fn dynamic_ports(info: &ClassInfo, facts: &Json) -> Option<(Ports, Ports)> {
    let structure = match info.suite {
        Suite::Stdlib if STDLIB_SHAPE_KINDS.contains(&info.kind) => weave_stdlib::structure(info.kind, facts),
        Suite::Numpy if NUMPY_SHAPE_KINDS.contains(&info.kind) => weave_numpy::structure(info.kind, facts),
        _ => return None,
    };
    let shape = weave_stdlib::shape(info.declaration.as_ref(), &structure).ok()?;
    let ports = |list: &[weave_core::node::PortSpec]| {
        list.iter().map(|p| (p.name.clone(), p.datatype.clone())).collect::<Ports>()
    };
    Some((ports(&shape.inputs), ports(&shape.outputs)))
}

// --- stage 1: load and verify ------------------------------------------------

/// A node as the file saved it.
#[derive(Clone, Debug)]
struct LoadedNode {
    uid: String,
    class_name: String,
    title: String,
    state: String,
    params: IndexMap<String, Json>,
    kernel_state: Json,
    facts: Json,
    inputs: Ports,
    outputs: Ports,
}

/// A graph as the file saved it.
#[derive(Clone, Debug)]
struct Loaded {
    nodes: Vec<LoadedNode>,
    edges: Vec<GraphEdge>,
    mirrors: Vec<Mirror>,
}

/// One mirror panel entry: the node it shows and the layout hints it
/// carries (`section`, `order`), as `.weave` saves them.
#[derive(Clone, Debug)]
struct Mirror {
    /// The node the dock shows.
    uid: String,
    /// The dock's title, when the file saved one.
    title: Option<String>,
    section: Option<String>,
    /// The entry's place in the `static` list, used when it names none.
    index: i32,
    order: Option<i32>,
}

impl Mirror {
    fn uids(mirrors: &[Mirror]) -> Vec<String> {
        mirrors.iter().map(|m| m.uid.clone()).collect()
    }
}

/// Read and verify a `.weave` file: `weave-document-1` (the canvas's saved
/// session) or `weave-headless-1.0` (a headless graph).
fn load(path: &Path) -> Result<Loaded, AnalyzeError> {
    let text = fs::read_to_string(path).map_err(|e| AnalyzeError::Io(format!("{}: {e}", path.display())))?;
    let doc: Json =
        serde_json::from_str(&text).map_err(|e| malformed(path, format!("it is not JSON: {e}")))?;
    let list = doc
        .get("nodes")
        .and_then(Json::as_array)
        .ok_or_else(|| malformed(path, "the graph has no `nodes` array".into()))?;
    let mut nodes = Vec::with_capacity(list.len());
    for (i, entry) in list.iter().enumerate() {
        nodes.push(loaded_node(entry).ok_or_else(|| {
            malformed(
                path,
                format!("node {i} has no uid/class (neither `document` nor the entry names them)"),
            )
        })?);
    }
    let mut edges = Vec::new();
    for wire in
        doc.get("connections").or_else(|| doc.get("wires")).and_then(Json::as_array).into_iter().flatten()
    {
        let src = text_of(wire, &["source_node_id", "src", "source"]);
        let dst = text_of(wire, &["target_node_id", "dst", "target"]);
        let src_port = text_of(wire, &["source_port_name", "src_port", "source_port"]);
        let dst_port = text_of(wire, &["target_port_name", "dst_port", "target_port"]);
        if let (Some(src), Some(dst), Some(src_port), Some(dst_port)) = (src, dst, src_port, dst_port) {
            edges.push(GraphEdge {
                src: src.into(),
                src_port: src_port.into(),
                dst: dst.into(),
                dst_port: dst_port.into(),
            });
        }
    }
    let mirrors = mirrors(&doc);
    Ok(Loaded { nodes, edges, mirrors })
}

fn malformed(path: &Path, why: String) -> AnalyzeError {
    AnalyzeError::Unsupported {
        diagnostics: vec![Diagnostic::error(
            WC_PARSE,
            format!(
                "{}: {why}",
                path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
            ),
        )],
    }
}

fn text_of<'a>(value: &'a Json, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|k| value.get(k).and_then(Json::as_str))
}

/// One node entry: the document's own fields (`document`) or, for a file
/// that saves them at the top level, the entry's.
fn loaded_node(entry: &Json) -> Option<LoadedNode> {
    let doc = entry.get("document").filter(|d| d.is_object());
    let field = |keys: &[&str]| -> Option<&Json> {
        keys.iter().find_map(|k| doc.and_then(|d| d.get(k)).or_else(|| entry.get(k)))
    };
    let text = |keys: &[&str]| field(keys).and_then(Json::as_str);
    let uid = text(&["uid", "id"])?.to_string();
    let class_name = text(&["class", "kind", "class_name"])?.to_string();
    let title = text(&["title"]).unwrap_or(&class_name).to_string();
    let state = text(&["state", "node_state"]).unwrap_or("NORMAL").to_string();
    let params = field(&["params"])
        .and_then(Json::as_object)
        .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
        .unwrap_or_default();
    // A dynamic node's facts: the document's, else what a V6 record kept
    // under `structure.facts`.
    let facts = field(&["facts"])
        .or_else(|| entry.get("state").and_then(|s| s.get("structure")).and_then(|s| s.get("facts")))
        .cloned()
        .unwrap_or(Json::Null);
    // The host's record is the entry minus the document's own fields: what
    // a code generator embeds beside the graph (matches `persist::entry_of`).
    let kernel_state = match doc {
        Some(doc_obj) if doc_obj.get("recorded").and_then(Json::as_bool).unwrap_or(true) => {
            let mut record = entry.as_object().cloned().unwrap_or_default();
            for key in ["document", "id", "class", "uid", "kind"] {
                record.remove(key);
            }
            if record.is_empty() {
                Json::Null
            } else {
                Json::Object(record)
            }
        }
        _ => Json::Null,
    };
    // `document.inputs` is `[[name, datatype]]`; a V6 record's is a list of
    // port objects. Both are `[(name, datatype)]` here.
    let ports = |keys: &[&str]| -> Ports {
        let list = doc
            .and_then(|d| keys.iter().find_map(|k| d.get(k)).and_then(Json::as_array))
            .or_else(|| {
                entry.get("state").and_then(|s| keys.iter().find_map(|k| s.get(k)).and_then(Json::as_array))
            })
            .or_else(|| keys.iter().find_map(|k| entry.get(k)).and_then(Json::as_array));
        list.map(|items| items.iter().filter_map(port_of).collect()).unwrap_or_default()
    };
    Some(LoadedNode {
        inputs: ports(&["inputs"]),
        outputs: ports(&["outputs"]),
        uid,
        class_name,
        title,
        state,
        params,
        kernel_state,
        facts,
    })
}

/// A port as JSON saves it: `["name", "datatype"]` or `{name, datatype}`.
fn port_of(value: &Json) -> Option<(String, String)> {
    match value {
        Json::Array(pair) => {
            let name = pair.first()?.as_str()?.to_string();
            let datatype = pair.get(1).and_then(Json::as_str).unwrap_or("any").to_string();
            Some((name, datatype))
        }
        Json::Object(map) => {
            let name = map.get("name")?.as_str()?.to_string();
            let datatype = map.get("datatype").and_then(Json::as_str).unwrap_or("any").to_string();
            Some((name, datatype))
        }
        _ => None,
    }
}

/// The nodes a mirror panel shows, in file order and deduplicated.
///
/// A session layout replaces the save-time panels when it loads
/// (V6 `canvas/commands/layouts.py`), so the active layout's `static`
/// list is read first and the top-level `panels.static` is the fallback
/// for a file that has none. The layout entry is found by name, whether the
/// file saves `layouts` as a list of `{name, panels}` (what Weave writes)
/// or as a map keyed by name.
fn mirrors(doc: &Json) -> Vec<Mirror> {
    let panels = doc.get("panels");
    let active = panels
        .and_then(|p| p.get("active_layout"))
        .and_then(Json::as_str)
        .and_then(|name| panels.and_then(|p| p.get("layouts")).and_then(|l| layout_of(l, name)));
    if let Some(layout) = active {
        let list = static_panels(layout);
        if !list.is_empty() {
            return list;
        }
    }
    panels.map(static_panels).unwrap_or_default()
}

/// The `panels` a named session layout holds.
fn layout_of<'a>(layouts: &'a Json, name: &str) -> Option<&'a Json> {
    match layouts {
        Json::Array(items) => items
            .iter()
            .find(|entry| entry.get("name").and_then(Json::as_str) == Some(name))
            .and_then(|entry| entry.get("panels")),
        Json::Object(map) => map.get(name).and_then(|entry| entry.get("panels").or(Some(entry))),
        _ => None,
    }
}

/// The mirrors a panel state's `static` list shows, in order: a hidden dock
/// shows nothing, and a group entry names no node.
fn static_panels(panels: &Json) -> Vec<Mirror> {
    let mut out: Vec<Mirror> = Vec::new();
    for (index, entry) in panels.get("static").and_then(Json::as_array).into_iter().flatten().enumerate() {
        if entry.get("hidden").and_then(Json::as_bool).unwrap_or(false) {
            continue;
        }
        let Some(uid) = entry.get("node_uuid").and_then(Json::as_str) else {
            continue;
        };
        if out.iter().any(|m| m.uid == uid) {
            continue;
        }
        out.push(Mirror {
            uid: uid.to_string(),
            title: entry.get("title").and_then(Json::as_str).map(str::to_string),
            section: entry.get("section").and_then(Json::as_str).map(str::to_string),
            index: index as i32,
            order: entry.get("order").and_then(Json::as_i64).map(|n| n as i32),
        });
    }
    out
}

// --- stage 2: capability check ----------------------------------------------

/// What a node needs from the target, and how the check decided it.
#[derive(Clone, Debug)]
struct Verdict {
    class: KernelClass,
    suite: Option<Suite>,
    action_to_fire: Option<String>,
    plugin: Option<StaticPluginSpec>,
}

impl Verdict {
    fn of(class: KernelClass) -> Verdict {
        Verdict { class, suite: None, action_to_fire: None, plugin: None }
    }
}

/// *diag*, placed at node *raw*.
fn at_node(raw: &LoadedNode, diag: Diagnostic) -> Diagnostic {
    diag.at(&raw.uid, &raw.class_name, &raw.title)
}

/// Check one node against the §3 matrix, pushing every refusal it earns.
fn classify_node(
    raw: &LoadedNode,
    info: Option<&ClassInfo>,
    opts: &CompileOptions,
    plugins: &mut PluginRoots<'_>,
    diags: &mut Vec<Diagnostic>,
) -> Verdict {
    let class = raw.class_name.as_str();

    // Row 5, the V6 side: refused by name, with what to build instead.
    if let Some((_, replacement)) = LEGACY_V6_SILK_CLASSES.iter().find(|(c, _)| *c == class) {
        diags.push(
            at_node(
                raw,
                Diagnostic::error(WC_V6_SILK, format!("V6 Silk class; in v7 this node is `{replacement}`")),
            )
            .fixing("V6 Silk graphs are unsupported in v7; recreate the node using its `silk.*` replacement"),
        );
        return Verdict::of(KernelClass::LegacyV6Silk);
    }
    if class.starts_with("silk.") {
        return classify_silk(raw, opts, diags);
    }
    // Row 6: no nested WASM on any target.
    if class == "WasmFunctionNode" {
        diags.push(
            at_node(raw, Diagnostic::error(WC_UNSUPPORTED, "nested WASM component loading is not supported"))
                .fixing("inline the component's Rust crate as a static plugin or run in `weave`"),
        );
        return Verdict::of(KernelClass::ExternalDynamic);
    }
    match info {
        Some(info) => classify_builtin(raw, info, opts, diags),
        None => classify_plugin(raw, plugins, diags),
    }
}

/// Row 5: v7 Silk needs SilkRuntime and its sidecars. An M7.1
/// `--target exe --features silk` compile links them headlessly and an
/// M7.2 `--target app --features silk` compile links them in the window;
/// every other compile refuses the node.
fn classify_silk(raw: &LoadedNode, opts: &CompileOptions, diags: &mut Vec<Diagnostic>) -> Verdict {
    if opts.has_silk() && matches!(opts.target, CompileTarget::Exe | CompileTarget::App) {
        return Verdict {
            class: KernelClass::Silk,
            suite: Some(Suite::Silk),
            action_to_fire: None,
            plugin: None,
        };
    }
    diags.push(
        at_node(raw, Diagnostic::error(WC_UNSUPPORTED, "Silk nodes require SilkRuntime and native sidecars"))
            .fixing(SILK_FIX),
    );
    Verdict::of(KernelClass::Silk)
}

/// The §3 row a built-in class falls in.
fn builtin_row(canonical: &str) -> KernelClass {
    if DISPLAY_SINKS.contains(&canonical) {
        KernelClass::DisplaySink
    } else if TIMERS.contains(&canonical) {
        KernelClass::InteractiveTimer
    } else if SAVERS.contains(&canonical) {
        KernelClass::InteractiveAction
    } else if FILESYSTEM_KINDS.contains(&canonical) {
        KernelClass::FilesystemIo
    } else {
        KernelClass::PureCompute
    }
}

/// A class a suite carries: its row, and whether the target can run it.
fn classify_builtin(
    raw: &LoadedNode,
    info: &ClassInfo,
    opts: &CompileOptions,
    diags: &mut Vec<Diagnostic>,
) -> Verdict {
    let row = builtin_row(info.class_name.as_str());
    let mut verdict = Verdict { suite: Some(info.suite), ..Verdict::of(row) };
    match row {
        // A timer is wall clock: `--headless-actions` cannot start it.
        KernelClass::InteractiveTimer if opts.target.is_headless() => {
            diags.push(
                at_node(raw, Diagnostic::error(WC_INTERACTIVE, "wall-clock timer node in a headless target"))
                    .fixing(
                        "wire the dataflow that needs it to a graph output, or use `--target app`; \
                         `--headless-actions` does not run a timer",
                    ),
            );
        }
        KernelClass::InteractiveAction => verdict.action_to_fire = check_saver(raw, info, opts, diags),
        _ => {}
    }
    verdict
}

/// A saver is allowed only where its button can be pressed for it: the
/// action to fire on the caller's behalf, if any.
fn check_saver(
    raw: &LoadedNode,
    info: &ClassInfo,
    opts: &CompileOptions,
    diags: &mut Vec<Diagnostic>,
) -> Option<String> {
    match (opts.target, info.action_control()) {
        (CompileTarget::Exe, Some(action)) if opts.headless_actions => return Some(action),
        // M7.2: the mirrored `Action` control is the button, and a
        // person presses it -- nothing fires on their behalf.
        (CompileTarget::App, _) => {}
        (CompileTarget::Exe, None) => {
            diags.push(at_node(
                raw,
                Diagnostic::error(WC_INTERACTIVE, "interactive saver node with no `Action` control to fire"),
            ));
        }
        _ => {
            diags.push(
                at_node(
                    raw,
                    Diagnostic::error(
                        WC_INTERACTIVE,
                        "interactive `Action`-gated saver node in headless target",
                    ),
                )
                .fixing(
                    "wire data to a graph output, pass `--headless-actions` with `--target exe`, \
                     or use `--target app`",
                ),
            );
        }
    }
    None
}

/// Row 6: not a built-in class. A plugin set may claim it -- with a Rust
/// crate to link (`[build.static]`) or with a Python worker, which a
/// compiled target never runs.
fn classify_plugin(raw: &LoadedNode, plugins: &mut PluginRoots<'_>, diags: &mut Vec<Diagnostic>) -> Verdict {
    match plugins.claim(&raw.class_name) {
        Some(Claim::Python { set_id }) => {
            diags.push(
                at_node(
                    raw,
                    Diagnostic::error(WC_UNSUPPORTED, format!("Python worker node of plugin set `{set_id}`")),
                )
                .fixing(
                    "Python nodes do not run in a compiled target; port the kernels to Rust and declare \
                     `[build.static]`, or run the graph in `weave`",
                ),
            );
            Verdict::of(KernelClass::ExternalDynamic)
        }
        Some(Claim::Static(spec)) => {
            let mut verdict = Verdict::of(KernelClass::PureCompute);
            verdict.plugin = Some(spec);
            verdict
        }
        None => {
            diags.push(
                at_node(
                    raw,
                    Diagnostic::error(
                        WC_EXTERNAL,
                        "external plugin or unknown node class without `[build.static]` Rust crate source",
                    ),
                )
                .fixing("provide the crate path in `weave-plugin.toml` `[build.static]`, or run the graph in `weave`"),
            );
            Verdict::of(KernelClass::ExternalDynamic)
        }
    }
}

// --- plugin discovery --------------------------------------------------------

/// What a plugin set can offer a compile.
enum Claim {
    /// A Python worker: refused (WC001).
    Python { set_id: String },
    /// A Rust crate to link (row 1).
    Static(StaticPluginSpec),
}

/// The `weave-plugin.toml` files under `--plugin-roots`, read once and only
/// when the graph holds a class no suite carries.
struct PluginRoots<'a> {
    roots: &'a [PathBuf],
    manifests: Option<Vec<PluginManifest>>,
}

impl<'a> PluginRoots<'a> {
    fn new(roots: &'a [PathBuf]) -> PluginRoots<'a> {
        PluginRoots { roots, manifests: None }
    }

    /// The set that claims *class*, and whether its crate can be linked.
    fn claim(&mut self, class: &str) -> Option<Claim> {
        if self.manifests.is_none() {
            let mut found = Vec::new();
            for root in self.roots {
                scan_root(root, &mut found);
            }
            self.manifests = Some(found);
        }
        let manifests = self.manifests.as_deref().unwrap_or_default();
        for manifest in manifests {
            for component in &manifest.components {
                if !component.nodes.iter().any(|node| node == class) {
                    continue;
                }
                if component.provider == weave_plugin::ProviderKind::Python {
                    return Some(Claim::Python { set_id: manifest.set_id.clone() });
                }
                // A kernel crate to compile in, or nothing a build can use.
                let crate_path = manifest.static_crate.clone()?;
                return Some(Claim::Static(StaticPluginSpec {
                    set_id: manifest.set_id.clone(),
                    crate_name: manifest
                        .static_crate_name
                        .clone()
                        .or_else(|| component.crate_name.clone())
                        .unwrap_or_else(|| manifest.set_id.clone()),
                    crate_path,
                    kinds: component.nodes.clone(),
                }));
            }
        }
        None
    }
}

/// One plugin set, as far as a compile reads it (backed by
/// `weave_plugin::parse` and [`weave_plugin::StaticBuild`]).
struct PluginManifest {
    set_id: String,
    components: Vec<PluginComponent>,
    /// `[build.static] path`: the crate root, when it holds a `Cargo.toml`.
    static_crate: Option<PathBuf>,
    static_crate_name: Option<String>,
}

struct PluginComponent {
    provider: weave_plugin::ProviderKind,
    nodes: Vec<String>,
    crate_name: Option<String>,
}

/// Read `weave-plugin.toml` from *root* and from each folder directly under
/// it (a root is either a set's own folder or a folder of sets).
fn scan_root(root: &Path, out: &mut Vec<PluginManifest>) {
    read_manifest(root, out);
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    let mut dirs: Vec<PathBuf> =
        entries.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.is_dir()).collect();
    dirs.sort();
    for dir in dirs {
        read_manifest(&dir, out);
    }
}

fn read_manifest(dir: &Path, out: &mut Vec<PluginManifest>) {
    let path = dir.join(weave_plugin::FILE_NAME);
    let Ok(text) = fs::read_to_string(&path) else {
        return;
    };
    if let Some(manifest) = parse_manifest(dir, &text) {
        out.push(manifest);
    }
}

/// Read a plugin manifest through `weave_plugin::parse`, extracting the set
/// id, each component's provider and node list, and `[build.static]`.
fn parse_manifest(dir: &Path, text: &str) -> Option<PluginManifest> {
    let (manifest, _) = weave_plugin::parse(text, weave_contracts::Policy::default());
    let manifest = manifest?;
    let (static_crate, static_crate_name) = match manifest.static_build {
        Some(sb) => {
            let raw = dir.join(&sb.path);
            // `path` names the crate's folder, or its `Cargo.toml` itself.
            let root = if raw.is_file() { raw.parent().map(Path::to_path_buf) } else { Some(raw) };
            (root.filter(|root| root.join("Cargo.toml").is_file()), sb.crate_name)
        }
        None => (None, None),
    };
    Some(PluginManifest {
        set_id: manifest.id,
        components: manifest
            .components
            .into_iter()
            .map(|c| PluginComponent { provider: c.provider, nodes: c.nodes, crate_name: c.crate_name })
            .collect(),
        static_crate,
        static_crate_name,
    })
}

// --- the graph node ----------------------------------------------------------

/// The node, with the ports and parameters it runs with.
fn graph_node(raw: &LoadedNode, info: Option<&ClassInfo>, verdict: Verdict) -> GraphNode {
    let (inputs, outputs) = ports(raw, info);
    GraphNode {
        uid: raw.uid.clone(),
        class_name: raw.class_name.clone(),
        canonical_kind: info.map(|i| i.kind.to_string()).unwrap_or_else(|| raw.class_name.clone()),
        title: raw.title.clone(),
        params: effective_params(raw, info),
        kernel_state: raw.kernel_state.clone(),
        facts: raw.facts.clone(),
        inputs,
        outputs,
        state: raw.state.clone(),
        class: verdict.class,
        suite: verdict.suite,
        action_to_fire: verdict.action_to_fire,
    }
}

/// A node's ports: the ones the file saved, else the ones its class
/// declares -- spliced from its saved `facts` when it is dynamic.
fn ports(raw: &LoadedNode, info: Option<&ClassInfo>) -> (Ports, Ports) {
    let spliced = match info {
        Some(info) if info.dynamic && !raw.facts.is_null() => dynamic_ports(info, &raw.facts),
        _ => None,
    };
    let (declared_in, declared_out) = match (spliced, info) {
        (Some((inputs, outputs)), _) => (inputs, outputs),
        (None, Some(info)) => (info.inputs.clone(), info.outputs.clone()),
        (None, None) => (Vec::new(), Vec::new()),
    };
    let inputs = if raw.inputs.is_empty() { declared_in } else { raw.inputs.clone() };
    let outputs = if raw.outputs.is_empty() { declared_out } else { raw.outputs.clone() };
    (inputs, outputs)
}

/// A node's parameters: its class's saved defaults, overridden by what the
/// file saved. Actions, displays and produced values are not parameters.
fn effective_params(raw: &LoadedNode, info: Option<&ClassInfo>) -> IndexMap<String, Json> {
    let mut out: IndexMap<String, Json> = IndexMap::new();
    if let Some(info) = info {
        for param in &info.params {
            if param.persisted && matches!(param.role, Role::Bidirectional | Role::Input | Role::Internal) {
                out.insert(param.name.clone(), param.default.clone());
            }
        }
    }
    for (name, value) in &raw.params {
        let produced = info
            .and_then(|info| info.params.iter().find(|p| &p.name == name))
            .is_some_and(|p| matches!(p.role, Role::Display | Role::Output | Role::Action));
        if !produced {
            out.insert(name.clone(), value.clone());
        }
    }
    out
}

/// A port's datatype as the boundary contract names it (`float`, `string`,
/// `ndarray`, ...): the node's port first, then its declaration's control,
/// then what its saved value says.
fn datatype_for(node: &GraphNode, name: &str) -> String {
    if let Some(datatype) = node.input(name).or_else(|| node.output(name)) {
        return canonical_datatype(datatype);
    }
    if let Some(control) = classes().get(&node.class_name).and_then(|info| info.control(name)) {
        if let Some(datatype) = &control.datatype {
            return canonical_datatype(datatype);
        }
    }
    match node.params.get(name) {
        Some(Json::Bool(_)) => "bool",
        Some(Json::Number(n)) if n.is_i64() || n.is_u64() => "int",
        Some(Json::Number(_)) => "float",
        Some(Json::String(_)) => "string",
        Some(Json::Array(_)) => "list",
        _ => "any",
    }
    .to_string()
}

/// The boundary contract's spelling of a port type: the declaration's own
/// name, lower-cased, with the aliases a V6 file may carry resolved.
fn canonical_datatype(name: &str) -> String {
    match name.trim().to_ascii_lowercase().as_str() {
        "" => "any".into(),
        "str" | "text" => "string".into(),
        "double" | "f32" | "f64" | "float64" => "float".into(),
        "integer" | "i32" | "i64" | "int64" => "int".into(),
        "boolean" => "bool".into(),
        "array" | "nd" => "ndarray".into(),
        "frame" | "table" | "data_frame" => "dataframe".into(),
        "generic" | "none" | "void" => "any".into(),
        other => other.to_string(),
    }
}

// --- stage 3a: the app's surfaces (§4 M7.2) ---------------------------------

/// The `silk.*` nodes `--auto-surface` puts in the `inputs` pane: the ones a
/// person starts a run from.
const SILK_INPUT_SURFACES: &[&str] = &["silk.prompt", "silk.agent", "silk.orchestrator"];

/// The `silk.*` nodes `--auto-surface` puts in the `outputs` pane: the
/// readouts a run fills.
const SILK_OUTPUT_SURFACES: &[&str] = &["silk.chat_display", "silk.hook_monitor", "silk.plan_viewer"];

/// `--target app`'s surfaces: every mirror with the `section` and `order` it
/// asked for, or -- when the graph has none and `--auto-surface` was passed
/// -- the deterministic two-pane form. A graph with nothing to show is
/// refused with `WC005`, the way §6 spells the empty-mirror rule.
fn app_surfaces(
    nodes: &[GraphNode],
    edges: &[GraphEdge],
    mirrors: &[Mirror],
    opts: &CompileOptions,
    diags: &mut Vec<Diagnostic>,
) -> Vec<AppSurfaceSpec> {
    let mut out: Vec<AppSurfaceSpec> = Vec::new();
    for mirror in mirrors {
        // A mirror whose node the graph no longer holds shows nothing.
        let Some(node) = nodes.iter().find(|n| n.uid == mirror.uid) else {
            continue;
        };
        let title = mirror.title.as_deref().map(str::trim).filter(|t| !t.is_empty());
        out.push(AppSurfaceSpec {
            uid: node.uid.clone(),
            title: title.unwrap_or(&node.title).to_string(),
            section: mirror.section.clone(),
            order: mirror.order.unwrap_or(mirror.index),
        });
    }
    if !out.is_empty() {
        return out;
    }
    if nodes.is_empty() {
        diags.push(
            Diagnostic::error(WC_MIRROR, "the graph holds no nodes: there is nothing to surface")
                .fixing("add a node to the graph, or pass `--auto-surface` on a graph that has one"),
        );
        return out;
    }
    if !opts.auto_surface {
        diags.push(
            Diagnostic::error(WC_MIRROR, "no mirrored controls or displays found")
                .fixing("mirror at least one control or display in Weave, or pass `--auto-surface`"),
        );
        return out;
    }
    auto_surfaces(nodes, edges)
}

/// The two-pane form `--auto-surface` synthesizes: `inputs` holds what a
/// person drives (top-level inputs, `Action` buttons, timers, Silk's
/// prompts and drivers), `outputs` what the graph shows (display sinks,
/// Silk's readouts, and terminal compute nothing consumes). Node order is
/// the plan's, so two compiles of one graph emit the same surfaces.
fn auto_surfaces(nodes: &[GraphNode], edges: &[GraphEdge]) -> Vec<AppSurfaceSpec> {
    let wired: HashSet<(&str, &str)> = edges.iter().map(|e| (e.dst.as_str(), e.dst_port.as_str())).collect();
    let consumed: HashSet<(&str, &str)> =
        edges.iter().map(|e| (e.src.as_str(), e.src_port.as_str())).collect();
    let interactive = |node: &GraphNode| {
        matches!(node.class, KernelClass::InteractiveAction | KernelClass::InteractiveTimer)
    };
    let mut inputs: Vec<AppSurfaceSpec> = Vec::new();
    let mut outputs: Vec<AppSurfaceSpec> = Vec::new();
    for node in nodes {
        let silk_input = SILK_INPUT_SURFACES.contains(&node.class_name.as_str());
        let silk_output = SILK_OUTPUT_SURFACES.contains(&node.class_name.as_str());
        let top_level = node.class != KernelClass::DisplaySink
            && !node.inputs.iter().any(|(port, _)| wired.contains(&(node.uid.as_str(), port.as_str())));
        let terminal = node.class != KernelClass::DisplaySink
            && node.class != KernelClass::Silk
            && !node.outputs.is_empty()
            && !node.outputs.iter().any(|(port, _)| consumed.contains(&(node.uid.as_str(), port.as_str())));
        if node.class == KernelClass::DisplaySink || silk_output {
            outputs.push(AppSurfaceSpec {
                uid: node.uid.clone(),
                title: node.title.clone(),
                section: Some("outputs".into()),
                order: 1000 + outputs.len() as i32,
            });
            continue;
        }
        if top_level || interactive(node) || silk_input {
            inputs.push(AppSurfaceSpec {
                uid: node.uid.clone(),
                title: node.title.clone(),
                section: Some("inputs".into()),
                order: inputs.len() as i32,
            });
            continue;
        }
        if terminal {
            outputs.push(AppSurfaceSpec {
                uid: node.uid.clone(),
                title: node.title.clone(),
                section: Some("outputs".into()),
                order: 1000 + outputs.len() as i32,
            });
        }
    }
    inputs.append(&mut outputs);
    // Stable, so two compiles of one graph emit byte-identical surfaces.
    inputs.sort_by_key(|surface| surface.order);
    inputs
}

// --- stage 3: boundary & prune ----------------------------------------------

/// The ports the caller drives the artifact through. A `--target app` window
/// drives the graph through its surfaces, so its boundary is what the mirrors
/// imply and no `WC004` is ever raised for it (§4 M7.2).
fn boundary(
    nodes: &[GraphNode],
    edges: &[GraphEdge],
    mirrors: &[Mirror],
    opts: &CompileOptions,
    diags: &mut Vec<Diagnostic>,
) -> (Vec<BoundaryPort>, Vec<BoundaryPort>) {
    if let Some(path) = &opts.io_manifest {
        return from_manifest(path, nodes, diags);
    }
    let mirrored = Mirror::uids(mirrors);
    if !mirrored.is_empty() {
        let (inputs, outputs) = from_mirrors(nodes, edges, &mirrored);
        let fired = nodes.iter().any(|n| n.action_to_fire.is_some());
        if outputs.is_empty() && !fired && opts.target != CompileTarget::App {
            diags.push(
                Diagnostic::error(
                    WC_BOUNDARY,
                    format!("the {} mirrored node(s) expose no output", mirrored.len()),
                )
                .fixing("mirror a display, or a node whose output nothing consumes, or supply `--io-manifest <file>`"),
            );
        }
        return (inputs, outputs);
    }
    if matches!(opts.target, CompileTarget::Exe | CompileTarget::App) {
        return inferred(nodes, edges);
    }
    diags.push(
        Diagnostic::error(
            WC_BOUNDARY,
            format!("`--target {}` requires explicit boundary ports", opts.target.as_str()),
        )
        .fixing("mirror the graph's inputs and outputs in Weave, or supply `--io-manifest <file>`"),
    );
    (Vec::new(), Vec::new())
}

/// The boundary an `--io-manifest` file names.
fn from_manifest(
    path: &Path,
    nodes: &[GraphNode],
    diags: &mut Vec<Diagnostic>,
) -> (Vec<BoundaryPort>, Vec<BoundaryPort>) {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) => {
            diags.push(Diagnostic::error(
                WC_BOUNDARY,
                format!("cannot read `--io-manifest {}`: {e}", path.display()),
            ));
            return (Vec::new(), Vec::new());
        }
    };
    let manifest: IoManifest = match serde_json::from_str(&text) {
        Ok(manifest) => manifest,
        Err(e) => {
            diags.push(Diagnostic::error(
                WC_BOUNDARY,
                format!("`--io-manifest {}` is not an io-manifest: {e}", path.display()),
            ));
            return (Vec::new(), Vec::new());
        }
    };
    let mut inputs: Vec<BoundaryPort> = Vec::new();
    let mut outputs: Vec<BoundaryPort> = Vec::new();
    for entry in &manifest.inputs {
        if inputs.iter().any(|p| p.name == entry.name) {
            diags.push(Diagnostic::error(
                WC_BOUNDARY,
                format!("`--io-manifest` names input `{}` twice", entry.name),
            ));
            continue;
        }
        let Some(node) = nodes.iter().find(|n| n.uid == entry.node) else {
            diags.push(Diagnostic::error(
                WC_BOUNDARY,
                format!(
                    "`--io-manifest` input `{}` names node `{}`, which the graph does not hold",
                    entry.name, entry.node
                ),
            ));
            continue;
        };
        // A parameter is what a caller drives a control through; an input
        // port is a value the caller injects.
        let is_param = node.params.contains_key(&entry.port);
        if !is_param && node.input(&entry.port).is_none() {
            diags.push(Diagnostic::error(
                WC_BOUNDARY,
                format!(
                    "`--io-manifest` input `{}` names `{}.{}`, which is neither a parameter nor an input port",
                    entry.name, entry.node, entry.port
                ),
            ));
            continue;
        }
        inputs.push(BoundaryPort {
            name: entry.name.clone(),
            node_uid: node.uid.clone(),
            port_name: entry.port.clone(),
            datatype: entry
                .datatype
                .as_deref()
                .map(canonical_datatype)
                .unwrap_or_else(|| datatype_for(node, &entry.port)),
            default_value: if is_param { node.params.get(&entry.port).cloned() } else { None },
            is_param,
        });
    }
    for entry in &manifest.outputs {
        if outputs.iter().any(|p| p.name == entry.name) {
            diags.push(Diagnostic::error(
                WC_BOUNDARY,
                format!("`--io-manifest` names output `{}` twice", entry.name),
            ));
            continue;
        }
        let Some(node) = nodes.iter().find(|n| n.uid == entry.node) else {
            diags.push(Diagnostic::error(
                WC_BOUNDARY,
                format!(
                    "`--io-manifest` output `{}` names node `{}`, which the graph does not hold",
                    entry.name, entry.node
                ),
            ));
            continue;
        };
        if node.output(&entry.port).is_none() {
            diags.push(Diagnostic::error(
                WC_BOUNDARY,
                format!(
                    "`--io-manifest` output `{}` names `{}.{}`, which is not an output port",
                    entry.name, entry.node, entry.port
                ),
            ));
            continue;
        }
        outputs.push(BoundaryPort {
            name: entry.name.clone(),
            node_uid: node.uid.clone(),
            port_name: entry.port.clone(),
            datatype: entry
                .datatype
                .as_deref()
                .map(canonical_datatype)
                .unwrap_or_else(|| datatype_for(node, &entry.port)),
            default_value: None,
            is_param: false,
        });
    }
    // A manifest that names no output at all: an entry that was refused has
    // already said why it is not usable.
    if manifest.outputs.is_empty() {
        diags.push(
            Diagnostic::error(WC_BOUNDARY, format!("`--io-manifest {}` names no output", path.display()))
                .fixing("an output is what the compiled artifact produces: name at least one output port"),
        );
    }
    (inputs, outputs)
}

/// The boundary the graph's mirrored nodes imply: a mirrored display shows
/// what its wire carries (that upstream output becomes the boundary
/// output, so the display itself can be pruned), a mirrored source or
/// config node exposes its values as inputs, and a mirrored node's
/// unconsumed output is an output.
fn from_mirrors(
    nodes: &[GraphNode],
    edges: &[GraphEdge],
    mirrored: &[String],
) -> (Vec<BoundaryPort>, Vec<BoundaryPort>) {
    let unmirrored_sinks: HashSet<&str> = nodes
        .iter()
        .filter(|n| n.class == KernelClass::DisplaySink && !mirrored.iter().any(|u| u == &n.uid))
        .map(|n| n.uid.as_str())
        .collect();
    let mut inputs: Vec<BoundaryPort> = Vec::new();
    let mut outputs: Vec<BoundaryPort> = Vec::new();
    let mut taken: Vec<String> = Vec::new();
    for uid in mirrored {
        let Some(node) = nodes.iter().find(|n| &n.uid == uid) else {
            continue;
        };
        let incoming: Vec<&GraphEdge> = edges.iter().filter(|e| &e.dst == uid).collect();
        if node.class == KernelClass::DisplaySink {
            let Some(wire) = incoming.first() else {
                continue;
            };
            let Some(source) = nodes.iter().find(|n| n.uid == wire.src) else {
                continue;
            };
            let name = unique_name(&mut taken, &node.title, &node.uid);
            outputs.push(BoundaryPort {
                name,
                datatype: canonical_datatype(source.output(&wire.src_port).unwrap_or("any")),
                node_uid: source.uid.clone(),
                port_name: wire.src_port.clone(),
                default_value: None,
                is_param: false,
            });
            continue;
        }
        if node.inputs.is_empty() {
            // A source or config node: its values are the graph's inputs.
            for (name, value) in &node.params {
                let port = unique_name(&mut taken, name, &node.title);
                inputs.push(BoundaryPort {
                    name: port,
                    node_uid: node.uid.clone(),
                    port_name: name.clone(),
                    datatype: datatype_for(node, name),
                    default_value: Some(value.clone()),
                    is_param: true,
                });
            }
        } else {
            for (port, datatype) in &node.inputs {
                if incoming.iter().any(|e| &e.dst_port == port) {
                    continue;
                }
                let name = unique_name(&mut taken, port, &node.title);
                inputs.push(BoundaryPort {
                    name,
                    node_uid: node.uid.clone(),
                    port_name: port.clone(),
                    datatype: canonical_datatype(datatype),
                    default_value: node.params.get(port).cloned(),
                    is_param: node.params.contains_key(port),
                });
            }
        }
        // An output nothing (except an un-mirrored display sink that will be
        // pruned) consumes is the graph's output.
        for (port, datatype) in &node.outputs {
            if edges
                .iter()
                .any(|e| &e.src == uid && &e.src_port == port && !unmirrored_sinks.contains(e.dst.as_str()))
            {
                continue;
            }
            let name = unique_name(&mut taken, port, &node.title);
            outputs.push(BoundaryPort {
                name,
                node_uid: node.uid.clone(),
                port_name: port.clone(),
                datatype: canonical_datatype(datatype),
                default_value: None,
                is_param: false,
            });
        }
    }
    (inputs, outputs)
}

/// The boundary an `exe` gets when the graph has no mirrors: top-level input
/// and constant nodes become inputs, and every output nothing (outside a
/// pruned display) consumes becomes an output.
fn inferred(nodes: &[GraphNode], edges: &[GraphEdge]) -> (Vec<BoundaryPort>, Vec<BoundaryPort>) {
    // A wire into a display sink is not a consumer: the sink is pruned, so
    // what it showed has to come out as a boundary output instead.
    let sinks: HashSet<&str> =
        nodes.iter().filter(|n| n.class == KernelClass::DisplaySink).map(|n| n.uid.as_str()).collect();
    let consumed: HashSet<(&str, &str)> = edges
        .iter()
        .filter(|e| !sinks.contains(e.dst.as_str()))
        .map(|e| (e.src.as_str(), e.src_port.as_str()))
        .collect();
    let wired: HashSet<(&str, &str)> = edges.iter().map(|e| (e.dst.as_str(), e.dst_port.as_str())).collect();
    let mut inputs: Vec<BoundaryPort> = Vec::new();
    let mut outputs: Vec<BoundaryPort> = Vec::new();
    let mut taken: Vec<String> = Vec::new();
    for node in nodes {
        if node.class == KernelClass::DisplaySink {
            continue;
        }
        if node.inputs.is_empty() {
            for (name, value) in &node.params {
                let port = unique_name(&mut taken, name, &node.title);
                inputs.push(BoundaryPort {
                    name: port,
                    node_uid: node.uid.clone(),
                    port_name: name.clone(),
                    datatype: datatype_for(node, name),
                    default_value: Some(value.clone()),
                    is_param: true,
                });
            }
        } else {
            for (port, datatype) in &node.inputs {
                if wired.contains(&(node.uid.as_str(), port.as_str())) {
                    continue;
                }
                let name = unique_name(&mut taken, port, &node.title);
                inputs.push(BoundaryPort {
                    name,
                    node_uid: node.uid.clone(),
                    port_name: port.clone(),
                    datatype: canonical_datatype(datatype),
                    default_value: node.params.get(port).cloned(),
                    is_param: node.params.contains_key(port),
                });
            }
        }
        for (port, datatype) in &node.outputs {
            if consumed.contains(&(node.uid.as_str(), port.as_str())) {
                continue;
            }
            let name = unique_name(&mut taken, port, &node.title);
            outputs.push(BoundaryPort {
                name,
                node_uid: node.uid.clone(),
                port_name: port.clone(),
                datatype: canonical_datatype(datatype),
                default_value: None,
                is_param: false,
            });
        }
    }
    (inputs, outputs)
}

/// A unique, sanitized port name: *preferred*, else `<owner>_<preferred>`,
/// else a numeric suffix.
fn unique_name(taken: &mut Vec<String>, preferred: &str, owner: &str) -> String {
    let base = sanitize_ident(preferred);
    if !taken.contains(&base) {
        taken.push(base.clone());
        return base;
    }
    let qualified = sanitize_ident(&format!("{owner}_{preferred}"));
    if !taken.contains(&qualified) {
        taken.push(qualified.clone());
        return qualified;
    }
    let mut n = 2;
    loop {
        let candidate = format!("{qualified}_{n}");
        if !taken.contains(&candidate) {
            taken.push(candidate.clone());
            return candidate;
        }
        n += 1;
    }
}

/// An identifier a generated port name may be: lower case, `[a-z0-9_]`,
/// no leading digit, never empty.
fn sanitize_ident(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('_') {
            out.push('_');
        }
    }
    let out = out.trim_matches('_').to_string();
    match out.chars().next() {
        None => "port".into(),
        Some(c) if c.is_ascii_digit() => format!("n_{out}"),
        Some(_) => out,
    }
}

/// Drop the dead display sinks, then everything the boundary and the
/// `--headless-actions` savers do not reach.
fn prune(
    nodes: &[GraphNode],
    edges: &[GraphEdge],
    inputs: &[BoundaryPort],
    outputs: &[BoundaryPort],
    targeted: &HashSet<String>,
    diags: &mut Vec<Diagnostic>,
) -> (Vec<GraphNode>, Vec<GraphEdge>) {
    let mut pruned: HashSet<&str> = HashSet::new();
    for node in nodes {
        if node.class != KernelClass::DisplaySink || targeted.contains(&node.uid) {
            continue;
        }
        if edges.iter().any(|e| e.src == node.uid) {
            continue;
        }
        pruned.insert(node.uid.as_str());
        diags.push(Diagnostic::new(WC_PRUNED, DiagSeverity::Info, "display sink pruned as dead code").at(
            &node.uid,
            &node.class_name,
            &node.title,
        ));
    }
    let mut parents: HashMap<&str, Vec<&str>> = HashMap::new();
    for edge in edges {
        if pruned.contains(edge.src.as_str()) {
            continue;
        }
        parents.entry(edge.dst.as_str()).or_default().push(edge.src.as_str());
    }
    let mut keep: HashSet<&str> = HashSet::new();
    let mut stack: Vec<&str> = outputs.iter().map(|p| p.node_uid.as_str()).collect();
    stack.extend(inputs.iter().map(|p| p.node_uid.as_str()));
    stack.extend(nodes.iter().filter(|n| n.action_to_fire.is_some()).map(|n| n.uid.as_str()));
    // A Silk run is a boundary of its own: an agent, its prompt and the event
    // sinks its `events` port feeds are what the executable is for, so a
    // graph reachable only through them keeps them (§4 M7.1).
    stack.extend(silk_seeds(nodes, edges));
    while let Some(uid) = stack.pop() {
        if !keep.insert(uid) {
            continue;
        }
        if let Some(upstream) = parents.get(uid) {
            stack.extend(upstream.iter().copied());
        }
    }
    let surviving: Vec<GraphNode> = nodes.iter().filter(|n| keep.contains(n.uid.as_str())).cloned().collect();
    let surviving_edges: Vec<GraphEdge> = edges
        .iter()
        .filter(|e| keep.contains(e.src.as_str()) && keep.contains(e.dst.as_str()))
        .cloned()
        .collect();
    (surviving, surviving_edges)
}

/// The `silk.*` nodes a Silk compile always keeps: the drivers, the event
/// sinks an `events` wire feeds, and the prompts wired into a driver's `run`
/// port -- what a run is made of, whether or not it is on the way to a
/// boundary port (§4 M7.1).
fn silk_seeds<'a>(nodes: &'a [GraphNode], edges: &'a [GraphEdge]) -> Vec<&'a str> {
    let is = |uid: &str, classes: &[&str]| {
        nodes.iter().find(|n| n.uid == uid).is_some_and(|n| classes.contains(&n.class_name.as_str()))
    };
    let mut seeds: Vec<&str> = nodes
        .iter()
        .filter(|n| SILK_DRIVERS.contains(&n.class_name.as_str()))
        .map(|n| n.uid.as_str())
        .collect();
    for edge in edges {
        if edge.src_port == "events" && is(&edge.dst, SILK_EVENT_SINKS) {
            seeds.push(edge.dst.as_str());
        }
        if edge.dst_port == "run" && is(&edge.src, &["silk.prompt"]) && is(&edge.dst, SILK_DRIVERS) {
            seeds.push(edge.src.as_str());
        }
    }
    seeds
}

// --- stage 4: schedule & dep graph ------------------------------------------

/// The static parallel plan of *nodes* and *edges*, or `WC_CYCLE` when the
/// graph has a feedback loop.
fn schedule(nodes: &[GraphNode], edges: &[GraphEdge]) -> Result<Schedule, Box<Diagnostic>> {
    let uids: Vec<&str> = nodes.iter().map(|n| n.uid.as_str()).collect();
    let mut successors: HashMap<&str, Vec<&str>> = HashMap::new();
    for edge in edges {
        successors.entry(edge.src.as_str()).or_default().push(edge.dst.as_str());
    }
    let next = |n: &str| successors.get(n).cloned().unwrap_or_default();
    let (order, cyclic) = weave_core::topo::topological_order(&uids, next);
    if cyclic {
        return Err(Box::new(
            Diagnostic::error(WC_CYCLE, "the graph has a cycle: its nodes cannot be put in dependency order")
                .fixing("remove the feedback wire that closes the loop"),
        ));
    }
    let levels = weave_core::topo::levels(&order, next);
    Ok(Schedule {
        order: order.iter().map(|u| (*u).to_string()).collect(),
        levels: levels.iter().map(|level| level.iter().map(|u| (*u).to_string()).collect()).collect(),
    })
}

// --- the pipeline ------------------------------------------------------------

pub fn analyze(opts: &CompileOptions) -> Result<CompilePlan, AnalyzeError> {
    // Stage 1: load and verify.
    let loaded = load(&opts.graph_path)?;

    // Stage 2: capability check, every node in one pass. Target and feature
    // gates come before the nodes: without them every node below would be
    // reported for the wrong reason.
    let mut diagnostics: Vec<Diagnostic> = Vec::new();
    let (silk_policy, silk_licensed) = check_features(opts, &mut diagnostics);
    check_policy_flag(opts, &mut diagnostics);
    let (nodes, plugin_of) = classify_nodes(&loaded, opts, &mut diagnostics);
    let mut diagnostics = refuse_on_error(diagnostics)?;
    if silk_licensed {
        diagnostics.push(Diagnostic::new(
            WC_LICENSE,
            DiagSeverity::Info,
            "statically linking silk-* places the compiled executable under AGPL-3.0-only",
        ));
    }

    // Stage 3: the app's surfaces, then boundary and prune.
    let app_surfaces = if opts.target == CompileTarget::App {
        app_surfaces(&nodes, &loaded.edges, &loaded.mirrors, opts, &mut diagnostics)
    } else {
        Vec::new()
    };
    // A graph with nothing to show, or a boundary it cannot answer, is the
    // end of the pass: without ports there is nothing to prune, schedule or
    // generate.
    let mut diagnostics = refuse_on_error(diagnostics)?;
    let (inputs, outputs) = boundary(&nodes, &loaded.edges, &loaded.mirrors, opts, &mut diagnostics);
    let mut diagnostics = refuse_on_error(diagnostics)?;
    let targeted: HashSet<String> = match &opts.io_manifest {
        Some(_) => outputs.iter().map(|p| p.node_uid.clone()).collect(),
        None => HashSet::new(),
    };
    // An app keeps the whole graph: every node either renders as a surface or
    // runs transparently behind one, and a display a mirror is not showing
    // right now can be opened in the window (§4 M7.2).
    let (surviving, surviving_edges) = if opts.target == CompileTarget::App {
        (nodes.clone(), loaded.edges.clone())
    } else {
        prune(&nodes, &loaded.edges, &inputs, &outputs, &targeted, &mut diagnostics)
    };

    // Stage 4: schedule and the minimal crate set.
    let schedule = match schedule(&surviving, &surviving_edges) {
        Ok(schedule) => schedule,
        Err(diag) => {
            diagnostics.push(*diag);
            return Err(AnalyzeError::Unsupported { diagnostics });
        }
    };
    if surviving.is_empty() {
        diagnostics.push(
            Diagnostic::error(WC_BOUNDARY, "no node survives the boundary: there is nothing to compile")
                .fixing("mirror or wire at least one node that produces an output"),
        );
        return Err(AnalyzeError::Unsupported { diagnostics });
    }
    let suites = crate_suites(&surviving, opts);
    let needs_fs = needs_fs(&surviving);
    let static_plugins = static_plugins(&surviving, &plugin_of);
    let artifact_name = artifact_name(opts);
    let kind_name = crate::struct_name(&artifact_name);
    Ok(CompilePlan {
        artifact_name,
        kind_name,
        target: opts.target,
        wit: opts.wit,
        graph: CompiledGraph {
            nodes: surviving,
            edges: surviving_edges,
            inputs,
            outputs,
            mirrored_uids: Mirror::uids(&loaded.mirrors),
            app_surfaces,
        },
        schedule,
        suites,
        static_plugins,
        needs_fs,
        silk_policy,
        diagnostics,
    })
}

/// *diagnostics* back, unless one is an error: then the pass ends with them.
fn refuse_on_error(diagnostics: Vec<Diagnostic>) -> Result<Vec<Diagnostic>, AnalyzeError> {
    if diagnostics.iter().any(|d| d.severity == DiagSeverity::Error) {
        return Err(AnalyzeError::Unsupported { diagnostics });
    }
    Ok(diagnostics)
}

/// Check `--features`: the Silk decision policy an `exe` runs with, and
/// whether Silk is linked (§8.1's notice is for a graph that compiles: a
/// refusal lists only what stands in its way).
fn check_features(opts: &CompileOptions, diags: &mut Vec<Diagnostic>) -> (Option<DecisionPolicy>, bool) {
    let mut silk_policy: Option<DecisionPolicy> = None;
    let mut silk_licensed = false;
    for feature in &opts.features {
        let name = feature.trim();
        if name.is_empty() {
            continue;
        }
        if !name.eq_ignore_ascii_case("silk") {
            diags.push(
                Diagnostic::error(WC_UNSUPPORTED, format!("unknown `--features` value `{name}`"))
                    .fixing("omit `--features` for pure-compute M7 v1 compiles"),
            );
            continue;
        }
        let (policy, licensed) = check_silk_feature(opts, diags);
        if policy.is_some() {
            silk_policy = policy;
        }
        silk_licensed |= licensed;
    }
    (silk_policy, silk_licensed)
}

/// `--features silk` against the target: the policy it parsed (an `exe`),
/// and whether the target links Silk.
fn check_silk_feature(opts: &CompileOptions, diags: &mut Vec<Diagnostic>) -> (Option<DecisionPolicy>, bool) {
    match opts.target {
        // M7.1: an `exe` links Silk, and cannot run a tool call without a
        // decision policy.
        CompileTarget::Exe => {
            let Some(text) = opts.policy.as_deref() else {
                diags.push(
                    Diagnostic::error(
                        WC_UNSUPPORTED,
                        "`--target exe --features silk` requires \
                         `--policy <deny-all|grants-file:<path>|stdio>`",
                    )
                    .fixing(SILK_POLICY_FIX),
                );
                return (None, false);
            };
            match DecisionPolicy::parse(text) {
                Ok(policy) => (Some(policy), true),
                Err(why) => {
                    diags.push(
                        Diagnostic::error(WC_UNSUPPORTED, format!("{why} for `--features silk`"))
                            .fixing(SILK_POLICY_FIX),
                    );
                    (None, false)
                }
            }
        }
        // §3 row 5: only `exe` (M7.1) and `app` (M7.2) link Silk. A
        // window answers its own tool calls, so no policy is asked for.
        CompileTarget::App => (None, true),
        other => {
            diags.push(
                Diagnostic::error(
                    WC_UNSUPPORTED,
                    format!(
                        "`--features silk` is only supported for `--target exe` (M7.1) and \
                         `--target app` (M7.2), not `--target {}`",
                        other.as_str()
                    ),
                )
                .fixing("compile without `--features silk`, or use `--target exe`"),
            );
            (None, false)
        }
    }
}

/// `--policy` is for the headless Silk `exe` alone.
fn check_policy_flag(opts: &CompileOptions, diags: &mut Vec<Diagnostic>) {
    if opts.policy.is_some() && !opts.has_silk() {
        diags.push(
            Diagnostic::error(WC_UNSUPPORTED, "`--policy` is only meaningful with `--features silk`")
                .fixing("omit `--policy`, or compile with `--target exe --features silk`"),
        );
    }
    // An app's decisions are answered in the window (`DecisionStrip`,
    // `DecisionInboxDock`), so a headless policy has nothing to do there.
    if opts.policy.is_some() && opts.target == CompileTarget::App {
        diags.push(
            Diagnostic::error(
                WC_UNSUPPORTED,
                "`--policy` is only for the headless `--target exe --features silk` build",
            )
            .fixing("omit `--policy`: a compiled app answers its decisions in the window"),
        );
    }
}

/// Every node through the capability check, with the static plugin each
/// plugin-claimed node links, by uid.
fn classify_nodes(
    loaded: &Loaded,
    opts: &CompileOptions,
    diags: &mut Vec<Diagnostic>,
) -> (Vec<GraphNode>, HashMap<String, StaticPluginSpec>) {
    let mut plugins = PluginRoots::new(&opts.plugin_roots);
    let mut nodes: Vec<GraphNode> = Vec::with_capacity(loaded.nodes.len());
    let mut plugin_of: HashMap<String, StaticPluginSpec> = HashMap::new();
    for raw in &loaded.nodes {
        let info = classes().get(&raw.class_name);
        let verdict = classify_node(raw, info, opts, &mut plugins, diags);
        if let Some(spec) = &verdict.plugin {
            plugin_of.insert(raw.uid.clone(), spec.clone());
        }
        nodes.push(graph_node(raw, info, verdict));
    }
    (nodes, plugin_of)
}

/// The suites the surviving nodes need, Core always.
fn crate_suites(surviving: &[GraphNode], opts: &CompileOptions) -> BTreeSet<Suite> {
    let mut suites: BTreeSet<Suite> = BTreeSet::new();
    suites.insert(Suite::Core);
    suites.extend(surviving.iter().filter_map(|node| node.suite));
    // An `--features silk` compile links the runtime even when the surviving
    // graph holds no `silk.*` node: the generated `main` drives Silk's
    // decision policy either way (§4 M7.1).
    if opts.has_silk() {
        suites.insert(Suite::Silk);
    }
    suites
}

/// A saver is a filesystem write wherever its button is: the caller's
/// `--headless-actions` on `exe`, the person at a compiled app's window.
fn needs_fs(surviving: &[GraphNode]) -> bool {
    surviving.iter().any(|n| {
        n.class == KernelClass::FilesystemIo
            || n.class == KernelClass::InteractiveAction
            || n.action_to_fire.is_some()
    })
}

/// The static plugins the surviving nodes link, one per crate, with every
/// kind used from it.
fn static_plugins(
    surviving: &[GraphNode],
    plugin_of: &HashMap<String, StaticPluginSpec>,
) -> Vec<StaticPluginSpec> {
    let mut static_plugins: Vec<StaticPluginSpec> = Vec::new();
    for spec in surviving.iter().filter_map(|node| plugin_of.get(&node.uid)) {
        let Some(existing) = static_plugins.iter_mut().find(|p| p.crate_path == spec.crate_path) else {
            static_plugins.push(spec.clone());
            continue;
        };
        for kind in &spec.kinds {
            if !existing.kinds.contains(kind) {
                existing.kinds.push(kind.clone());
            }
        }
    }
    static_plugins
}

/// The crate/artifact name: `--name`, else the graph file's stem, under the
/// crate naming rules (`My Graph` -> `my-graph`).
fn artifact_name(opts: &CompileOptions) -> String {
    let raw = match opts.name.as_deref().map(str::trim).filter(|name| !name.is_empty()) {
        Some(name) => name.to_string(),
        None => opts.graph_path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(),
    };
    crate::crate_name(Path::new(&raw))
}

#[cfg(test)]
mod tests;
