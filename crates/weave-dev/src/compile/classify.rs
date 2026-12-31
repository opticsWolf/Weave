// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Stages 1-4 of `weave-dev compile` (`docs/M7_COMPILER_PLAN.md` §5).
//!
//! 1. **Load & verify** ([`load`]): read the `.weave` JSON, take every
//!    node's saved ports, parameters and facts, and fill in what the file
//!    left out from the suite that carries the class -- a dynamic node's
//!    ports come from splicing its saved `facts` through its declaration's
//!    structure, so a `MultiFloat` has the ports it really has.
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
    AppSurfaceSpec, BoundaryPort, CompiledGraph, GraphEdge, GraphNode, IoManifest, KernelClass,
    PluginSetSpec, Schedule, StaticPluginSpec, Suite,
};
use super::{AnalyzeError, CompileOptions, CompilePlan, CompileTarget, DiagSeverity, Diagnostic};

// --- diagnostic codes (§6) ---------------------------------------------------

const WC_UNSUPPORTED: &str = "WC001";
const WC_EXTERNAL: &str = "WC002";
const WC_INTERACTIVE: &str = "WC003";
const WC_BOUNDARY: &str = "WC004";
const WC_MIRROR: &str = "WC005";
const WC_PARSE: &str = "WC_PARSE";
const WC_CYCLE: &str = "WC_CYCLE";
const WC_PRUNED: &str = "WC_PRUNED";
// --- the capability matrix (§3) ----------------------------------------------

/// Row 3: a display with no downstream consumer is pruned.
const DISPLAY_SINKS: &[&str] = &["GenericDisplay", "MarkdownDisplay", "CodeDisplay", "TableView"];

/// Row 4: `Action`-gated savers, allowed only on `exe` with
/// `--headless-actions`.
const SAVERS: &[&str] = &["TextFileWriter", "ExcelWriter", "CsvWriter", "WriteJson", "WriteChart"];

/// Row 4: wall-clock nodes, refused on every headless target.
const TIMERS: &[&str] = &["CountdownTimer"];

/// Row 2: in-process filesystem and table I/O.
const FILESYSTEM_KINDS: &[&str] = &[
    "TextFileReader",
    "ReadJson",
    "FindInFiles",
    "DocumentSearch",
    "FileTree",
    "FolderList",
    "LimitPermissions",
    "ExcelReader",
    "CsvReader",
];

/// The dynamic `weave-stdlib` classes whose structure `weave_stdlib::structure`
/// builds. `structure` panics on a kind it does not know, so a compile asks
/// for the shape of these only (and `tables_cover_every_dynamic_class` holds
/// the list to the declarations).
const STDLIB_SHAPE_KINDS: &[&str] = &[
    "PathOperations",
    "DetectType",
    "MultiFloat",
    "MultiInteger",
    "MultiText",
    "MultiBoolean",
    "Switch",
    "CodeDisplay",
    "CodeInput",
    "CodeEdit",
    "CodeDiff",
    "JoinLists",
    "MakeDictionary",
    "JoinText",
    "TextTemplate",
    "ButtonGallery",
    "IconButtonGallery",
];

/// The same for `weave_nodes_array::structure`.
const ARRAY_SHAPE_KINDS: &[&str] = &[
    "ArrayCreate",
    "ArrayRangeND",
    "ArraySlice",
    "JoinArrays",
    "LineChart",
    "OneWayAnova",
    "AxisStatistics",
    "IqrFilter",
    "MovingAverage",
    "CleanNaN",
    "NormalityTest",
    "RollingWindow",
    "SplitArray",
    "TTest",
    "UniqueValues",
    "ZScoreFilter",
];

/// The same for `weave_nodes_table::structure`.
const TABLE_SHAPE_KINDS: &[&str] =
    &["AppendTables", "FilterRows", "Group", "JoinTables", "RenameColumns", "SortRows"];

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
        for entry in weave_nodes_array::entries() {
            insert_class(&mut out, entry, Suite::Array);
        }
        for entry in weave_nodes_table::entries() {
            insert_class(&mut out, entry, Suite::Table);
        }
        for entry in weave_nodes_search::entries() {
            insert_class(&mut out, entry, Suite::Search);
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
        Suite::Array if ARRAY_SHAPE_KINDS.contains(&info.kind) => {
            weave_nodes_array::structure(info.kind, facts)
        }
        Suite::Table if TABLE_SHAPE_KINDS.contains(&info.kind) => {
            weave_nodes_table::structure(info.kind, facts)
        }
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
            if record.is_empty() { Json::Null } else { Json::Object(record) }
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
    /// The plugin set a compiled app carries for this node (`--target app`).
    plugin_set: Option<PluginSetSpec>,
}

impl Verdict {
    fn of(class: KernelClass) -> Verdict {
        Verdict { class, suite: None, action_to_fire: None, plugin: None, plugin_set: None }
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

    // Row 6: no nested WASM on any target.
    if class == "WasmFunction" {
        diags.push(
            at_node(raw, Diagnostic::error(WC_UNSUPPORTED, "nested WASM component loading is not supported"))
                .fixing("inline the component's Rust crate as a static plugin or run in `weave`"),
        );
        return Verdict::of(KernelClass::ExternalDynamic);
    }
    match info {
        Some(info) => classify_builtin(raw, info, opts, diags),
        // Every kind no suite carries -- `silk.*` and `brocart.*` included --
        // is a plugin set's, or unknown.
        None => classify_plugin(raw, opts, plugins, diags),
    }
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

/// Rows 5 and 6: not a built-in class. A plugin set under `--plugin-root`
/// may claim it -- with a Rust crate to link (`[build.static]`), with a
/// Python worker, which a compiled target never runs, or with a component
/// its plugin host runs (a native library, a WASM component, a process
/// such as the `silk` service), which only a compiled app can carry: the
/// set is copied next to the window and loaded at start. A kind no set
/// declares -- an old V6 class name among them -- is unknown.
fn classify_plugin(
    raw: &LoadedNode,
    opts: &CompileOptions,
    plugins: &mut PluginRoots<'_>,
    diags: &mut Vec<Diagnostic>,
) -> Verdict {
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
        Some(Claim::Hosted(set)) if opts.target == CompileTarget::App => {
            Verdict { plugin_set: Some(set), ..Verdict::of(KernelClass::PluginSet) }
        }
        Some(Claim::Hosted(set)) => {
            diags.push(
                at_node(
                    raw,
                    Diagnostic::error(
                        WC_EXTERNAL,
                        format!("node of plugin set `{}`, which only its plugin host runs", set.id),
                    ),
                )
                .fixing(
                    "compile with `--target app` (the set is copied next to the window), declare \
                     `[build.static]` for a Rust crate, or run the graph in `weave`",
                ),
            );
            Verdict::of(KernelClass::ExternalDynamic)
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
                .fixing(
                    "pass the `--plugin-root` holding the set that declares it, provide the crate path in \
                     `weave-plugin.toml` `[build.static]`, or run the graph in `weave`",
                ),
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
    /// A component the plugin host runs: the set travels with a compiled
    /// app (row 5), and is refused everywhere else.
    Hosted(PluginSetSpec),
}

/// The `weave-plugin.toml` files under `--plugin-roots`, read once and only
/// when the graph holds a class no suite carries.
struct PluginRoots<'a> {
    roots: &'a [PathBuf],
    manifests: Option<Vec<PluginManifest>>,
    errors: Vec<Diagnostic>,
}

impl<'a> PluginRoots<'a> {
    fn new(roots: &'a [PathBuf]) -> PluginRoots<'a> {
        PluginRoots { roots, manifests: None, errors: Vec::new() }
    }

    /// The set that claims *class*, and whether its crate can be linked.
    fn claim(&mut self, class: &str) -> Option<Claim> {
        if self.manifests.is_none() {
            let mut found = Vec::new();
            let mut errors = Vec::new();
            for root in self.roots {
                scan_root(root, &mut found, &mut errors);
            }
            self.manifests = Some(found);
            self.errors = errors;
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
                // A kernel crate to compile in, else the set as it is.
                let Some(crate_path) = manifest.static_crate.clone() else {
                    return Some(Claim::Hosted(manifest.spec(vec![class.to_string()])));
                };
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

    /// The set *id* names (`publisher/id`, or a bare `id`), as a requirement
    /// spells it.
    fn set(&self, id: &str) -> Option<&PluginManifest> {
        let manifests = self.manifests.as_deref().unwrap_or_default();
        manifests
            .iter()
            .find(|m| m.full_id == id)
            .or_else(|| (!id.contains('/')).then(|| manifests.iter().find(|m| m.set_id == id)).flatten())
    }
}

/// One plugin set, as far as a compile reads it (backed by
/// `weave_plugin::parse` and [`weave_plugin::StaticBuild`]).
struct PluginManifest {
    set_id: String,
    /// `publisher/id`.
    full_id: String,
    /// Parsed manifest version (checked against `requires` semver ranges).
    version: weave_plugin::Version,
    /// The folder holding its `weave-plugin.toml`.
    dir: PathBuf,
    /// The sets it needs loaded beside it (`requires`), with semver ranges.
    requires: Vec<String>,
    components: Vec<PluginComponent>,
    /// `[build.static] path`: the crate root, when it holds a `Cargo.toml`.
    static_crate: Option<PathBuf>,
    static_crate_name: Option<String>,
}

impl PluginManifest {
    /// The set as a compiled app carries it, serving *kinds*.
    fn spec(&self, kinds: Vec<String>) -> PluginSetSpec {
        PluginSetSpec {
            id: self.full_id.clone(),
            root: self.dir.clone(),
            kinds,
            requires: self.requires.clone(),
        }
    }
}

struct PluginComponent {
    provider: weave_plugin::ProviderKind,
    nodes: Vec<String>,
    crate_name: Option<String>,
}

/// Read `weave-plugin.toml` from *root* and from each folder directly under
/// it (a root is either a set's own folder or a folder of sets).
fn scan_root(root: &Path, out: &mut Vec<PluginManifest>, errors: &mut Vec<Diagnostic>) {
    read_manifest(root, out, errors);
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    let mut dirs: Vec<PathBuf> =
        entries.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.is_dir()).collect();
    dirs.sort();
    for dir in dirs {
        read_manifest(&dir, out, errors);
    }
}

fn read_manifest(dir: &Path, out: &mut Vec<PluginManifest>, errors: &mut Vec<Diagnostic>) {
    let path = dir.join(weave_plugin::FILE_NAME);
    let Ok(text) = fs::read_to_string(&path) else {
        return;
    };
    match parse_manifest(dir, &text) {
        Ok(manifest) => out.push(manifest),
        Err(mut diags) => errors.append(&mut diags),
    }
}

/// Read a plugin manifest through `weave_plugin::parse`, extracting the set
/// id, version, each component's provider and node list, `[build.static]`, and
/// surfacing any manifest errors as compile diagnostics.
fn parse_manifest(dir: &Path, text: &str) -> Result<PluginManifest, Vec<Diagnostic>> {
    let (manifest, findings) = weave_plugin::parse(text, weave_contracts::Policy::from_env());
    let Some(manifest) = manifest else {
        let diags: Vec<Diagnostic> = findings
            .into_iter()
            .filter(|f| f.severity == weave_lint::Severity::Error)
            .map(|f| {
                let mut d = Diagnostic::error(
                    WC_EXTERNAL,
                    format!("{}: {}: {}", dir.join(weave_plugin::FILE_NAME).display(), f.rule, f.message),
                );
                if let Some(fix) = f.fix {
                    d = d.fixing(fix);
                }
                d
            })
            .collect();
        return Err(diags);
    };
    let full_id = manifest.full_id();
    let (static_crate, static_crate_name) = match manifest.static_build {
        Some(sb) => {
            let raw = dir.join(&sb.path);
            // `path` names the crate's folder, or its `Cargo.toml` itself.
            let root = if raw.is_file() { raw.parent().map(Path::to_path_buf) } else { Some(raw) };
            (root.filter(|root| root.join("Cargo.toml").is_file()), sb.crate_name)
        }
        None => (None, None),
    };
    Ok(PluginManifest {
        full_id,
        set_id: manifest.id,
        version: manifest.version,
        dir: dir.to_path_buf(),
        requires: manifest.requires.into_iter().map(|r| format!("{} {}", r.id, r.versions)).collect(),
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
    if let Some(control) = classes().get(&node.class_name).and_then(|info| info.control(name))
        && let Some(datatype) = &control.datatype
    {
        return canonical_datatype(datatype);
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
/// person drives (top-level inputs, `Action` buttons, timers), `outputs`
/// what the graph shows (display sinks, wired nodes with no outputs, and
/// terminal nodes nothing consumes). A plugin set's node follows the same rules: the compiler
/// knows no set's kinds by name. Node order is the plan's, so two compiles
/// of one graph emit the same surfaces.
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
        let top_level = node.class != KernelClass::DisplaySink
            && !node.inputs.iter().any(|(port, _)| wired.contains(&(node.uid.as_str(), port.as_str())));
        let terminal = node.class != KernelClass::DisplaySink
            && !node.outputs.is_empty()
            && !node.outputs.iter().any(|(port, _)| consumed.contains(&(node.uid.as_str(), port.as_str())));
        // A wired node with no outputs is a readout (a plugin set's chat log,
        // say), unless it is a button a person presses.
        let readout = !top_level && node.outputs.is_empty() && !interactive(node);
        if node.class == KernelClass::DisplaySink || readout {
            outputs.push(AppSurfaceSpec {
                uid: node.uid.clone(),
                title: node.title.clone(),
                section: Some("outputs".into()),
                order: 1000 + outputs.len() as i32,
            });
            continue;
        }
        if top_level || interactive(node) {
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

    // Stage 2: capability check, every node in one pass.
    let mut diagnostics: Vec<Diagnostic> = Vec::new();
    let mut plugins = PluginRoots::new(&opts.plugin_roots);
    let (nodes, plugin_of, set_of) = classify_nodes(&loaded, opts, &mut plugins, &mut diagnostics);
    let mut diagnostics = refuse_on_error(diagnostics)?;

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
    let suites = crate_suites(&surviving);
    let needs_fs = needs_fs(&surviving);
    let static_plugins = static_plugins(&surviving, &plugin_of);
    let plugin_sets = plugin_sets(&surviving, &set_of, &plugins, &mut diagnostics);
    let diagnostics = refuse_on_error(diagnostics)?;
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
        plugin_sets,
        needs_fs,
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

/// The static plugin and the bundled plugin set each plugin-claimed node
/// needs, by uid.
type PluginsOf = (HashMap<String, StaticPluginSpec>, HashMap<String, PluginSetSpec>);

/// Every node through the capability check, with what each plugin-claimed
/// node needs from its set.
fn classify_nodes(
    loaded: &Loaded,
    opts: &CompileOptions,
    plugins: &mut PluginRoots<'_>,
    diags: &mut Vec<Diagnostic>,
) -> (Vec<GraphNode>, HashMap<String, StaticPluginSpec>, HashMap<String, PluginSetSpec>) {
    let mut nodes: Vec<GraphNode> = Vec::with_capacity(loaded.nodes.len());
    let (mut plugin_of, mut set_of): PluginsOf = Default::default();
    for raw in &loaded.nodes {
        let info = classes().get(&raw.class_name);
        let verdict = classify_node(raw, info, opts, plugins, diags);
        if let Some(spec) = &verdict.plugin {
            plugin_of.insert(raw.uid.clone(), spec.clone());
        }
        if let Some(set) = &verdict.plugin_set {
            set_of.insert(raw.uid.clone(), set.clone());
        }
        nodes.push(graph_node(raw, info, verdict));
    }
    diags.extend(plugins.errors.iter().cloned());
    (nodes, plugin_of, set_of)
}

/// The suites the surviving nodes need, Core always.
fn crate_suites(surviving: &[GraphNode]) -> BTreeSet<Suite> {
    let mut suites: BTreeSet<Suite> = BTreeSet::new();
    suites.insert(Suite::Core);
    suites.extend(surviving.iter().filter_map(|node| node.suite));
    suites
}

/// The plugin sets a compiled app carries (§8.3 step 7): one per set the
/// surviving nodes use, with every kind used from it, then each set's
/// `requires` in turn -- a set the host would refuse without its
/// requirement (WL306) is no use next to the window alone. A requirement
/// no `--plugin-root` holds is refused here, before a build.
fn plugin_sets(
    surviving: &[GraphNode],
    set_of: &HashMap<String, PluginSetSpec>,
    plugins: &PluginRoots<'_>,
    diags: &mut Vec<Diagnostic>,
) -> Vec<PluginSetSpec> {
    let mut sets: Vec<PluginSetSpec> = Vec::new();
    for spec in surviving.iter().filter_map(|node| set_of.get(&node.uid)) {
        let Some(existing) = sets.iter_mut().find(|s| s.id == spec.id) else {
            sets.push(spec.clone());
            continue;
        };
        for kind in &spec.kinds {
            if !existing.kinds.contains(kind) {
                existing.kinds.push(kind.clone());
            }
        }
    }
    let mut next = 0;
    while next < sets.len() {
        let (owner, requires) = (sets[next].id.clone(), sets[next].requires.clone());
        next += 1;
        for wanted in requires {
            let req = match weave_plugin::manifest::parse_requirement(&wanted) {
                Ok(req) => req,
                Err(why) => {
                    diags.push(Diagnostic::error(
                        WC_EXTERNAL,
                        format!("plugin set `{owner}` has invalid requirement `{wanted}`: {why}"),
                    ));
                    continue;
                }
            };
            let Some(found) = plugins.set(&req.id) else {
                diags.push(
                    Diagnostic::error(
                        WC_EXTERNAL,
                        format!("plugin set `{owner}` requires `{wanted}`, which no `--plugin-root` holds"),
                    )
                    .fixing(format!("pass the `--plugin-root` holding `{}` too", req.id)),
                );
                continue;
            };
            if !req.versions.matches(&found.version) {
                diags.push(
                    Diagnostic::error(
                        WC_EXTERNAL,
                        format!(
                            "plugin set `{owner}` requires `{wanted}`, but found `{}` version `{}`",
                            found.full_id, found.version
                        ),
                    )
                    .fixing(format!("supply a `{}` release matching `{}`", found.full_id, req.versions)),
                );
                continue;
            }
            if !sets.iter().any(|s| s.id == found.full_id) {
                sets.push(found.spec(Vec::new()));
            }
        }
    }
    sets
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
