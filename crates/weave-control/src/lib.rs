// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! # weave-control: the control API (manifest P3)
//!
//! Every client of a running Weave -- an agent harness (Silk), a script, a
//! second front end (GPUI), an MCP client -- reaches the graph through one
//! contract, `weave-control`: JSON-RPC 2.0 over the document's ops, queries
//! and events. An edit through it is the same undoable op a person's edit
//! is (`weave_core::document`), so an agent's change is one undo away.
//!
//! * [`ops`] -- the op schema (`weave-ops 1`): every document op as JSON.
//! * [`Control`] -- the dispatcher: one request in, one response out
//!   ([`methods`] lists what it answers, with a JSON Schema per method).
//! * [`Session`] -- what a request needs from its host: the graph to read
//!   and change, and the few things only a host knows (how to show an edit
//!   on its canvas, what its node kinds are, how to turn a host value into
//!   JSON). A host runs no request while it holds the engine: the
//!   dispatcher reads and writes through [`Session::graph`], one closure at
//!   a time, and calls every other hook outside it.
//! * [`native::NativeSession`] -- a session that owns its engine and
//!   document: a Rust-only host (GPUI, the `weave-control` binary).
//! * [`server`] -- transports: newline-delimited JSON-RPC over stdio or
//!   TCP, served from a queue so a GUI answers on its own thread
//!   ([`server::Server::poll`]); [`mcp`] -- the same methods as MCP tools.
//!
//! Revisions follow the manifest's rules: `1.0` is the first stable
//! revision; a minor revision only adds methods or optional parameters.
//! `1.1-draft` adds plugin loading and reloading, reconcile and node forms
//! ([`draft_method_specs`]); a server answers them only with drafts on
//! (`WEAVE_CONTRACT_DRAFTS=1`, or [`Control::with_drafts`]).
//! A client names the revision it was written against in
//! `weave.handshake`; a major revision the server does not serve is
//! refused (`REVISION`).

pub mod flight;
pub mod fs;
pub mod mcp;
pub mod methods;
pub mod native;
#[cfg(feature = "plugins")]
mod native_plugins;

/// Which interpreter the plugin host's Python workers run with: the app's
/// bundled runtime, one named on the command line, or `$WEAVE_PYTHON`.
#[cfg(feature = "plugins")]
pub mod python {
    pub use weave_provider::process::{bundled_python, python, set_python};
}
pub mod ops;
pub mod server;
pub mod table;

use std::collections::{BTreeMap, VecDeque};

use serde_json::{json, Map, Value as J};
use weave_core::document::{DocError, Document, Group, NodeSnapshot, Op};
use weave_core::engine::{new_uid, Engine, EngineError, Event, NodeId};
use weave_core::history::{Coalesce, HistoryEvent, Kind};
use weave_core::node::{NodeState, Role};
use weave_core::value::Value;

pub use methods::{draft_event_specs, draft_method_specs, method_specs, EventSpec, MethodSpec};
use ops::{op_from_json, op_to_json, Fields, OP_KINDS};

/// The contract this crate serves.
pub const CONTRACT: &str = "weave-control";
/// Its revision.
pub const REVISION: &str = "1.0";
/// The draft revision a server also serves when drafts are on: 1.0 plus
/// `plugins.list`, `plugins.load`, `plugins.reload`, `plugins.unload`, `plugins.pins`,
/// `plugins.pin`, `plugins.unpin`, `document.reconcile`,
/// `node.form`, `types.connects`, `node.timing`, `node.state`, `view.select`,
/// `view.focus` and `app.request_relaunch`.
pub const DRAFT_REVISION: &str = methods::DRAFT;
/// The op schema's name.
pub const OP_SCHEMA: &str = "weave-ops 1";

// ── errors ───────────────────────────────────────────────────────────────

/// A JSON-RPC error: code, message and, where it helps, data.
#[derive(Clone, Debug, PartialEq)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    pub data: Option<J>,
}

impl RpcError {
    pub const PARSE: i64 = -32700;
    pub const INVALID_REQUEST: i64 = -32600;
    pub const METHOD_NOT_FOUND: i64 = -32601;
    pub const INVALID_PARAMS: i64 = -32602;
    pub const INTERNAL: i64 = -32603;
    /// The document refused: no such node or group, a duplicate uid, a
    /// class nobody can build, a node already grouped.
    pub const DOCUMENT: i64 = -32000;
    /// The engine refused: no such port or parameter, a disabled control,
    /// ports whose types do not connect.
    pub const REFUSED: i64 = -32001;
    /// A node's own code raised (a compute, a button handler, a shape).
    pub const NODE: i64 = -32002;
    /// A contract revision this server does not serve.
    pub const REVISION: i64 = -32003;
    /// The host cannot do this (a canvas that does not save through the
    /// API, a session with no catalog).
    pub const UNSUPPORTED: i64 = -32004;
    /// A socket connection has not authenticated yet, presented the wrong
    /// token (compared in constant time), or asked for anything before its
    /// handshake. The server closes the connection after it.
    pub const UNAUTHORIZED: i64 = -32005;
    /// The connection's transport forbids what it asked for: a plugin set
    /// or a custom namespace over TCP, which the listener did not allow.
    /// Together with [`RpcError::UNAUTHORIZED`] it stays clear of
    /// `-32000..-32004`, and `weave-control 1.1-draft` documents both.
    pub const TRANSPORT_FORBIDDEN: i64 = -32006;

    pub fn new(code: i64, message: impl Into<String>) -> Self {
        RpcError { code, message: message.into(), data: None }
    }
    pub fn params(message: impl Into<String>) -> Self {
        Self::new(Self::INVALID_PARAMS, message)
    }
    pub fn unsupported(message: impl Into<String>) -> Self {
        Self::new(Self::UNSUPPORTED, message)
    }
    pub fn with_data(mut self, data: J) -> Self {
        self.data = Some(data);
        self
    }

    pub fn engine(e: EngineError) -> Self {
        match e {
            EngineError::Hook { name, error, .. } => {
                RpcError::new(Self::NODE, format!("{name} failed: {}", error.message))
                    .with_data(json!({"traceback": error.traceback}))
            }
            EngineError::NoNode(_) => RpcError::new(Self::DOCUMENT, e.to_string()),
            other => RpcError::new(Self::REFUSED, other.to_string()),
        }
    }

    pub fn doc(e: DocError) -> Self {
        match e {
            DocError::Engine(e) => Self::engine(e),
            other => RpcError::new(Self::DOCUMENT, other.to_string()),
        }
    }

    pub fn to_json(&self) -> J {
        let mut obj = json!({"code": self.code, "message": self.message});
        if let Some(data) = &self.data {
            obj["data"] = data.clone();
        }
        obj
    }
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", self.message, self.code)
    }
}

impl std::error::Error for RpcError {}

impl From<DocError> for RpcError {
    fn from(e: DocError) -> Self {
        RpcError::doc(e)
    }
}

impl From<EngineError> for RpcError {
    fn from(e: EngineError) -> Self {
        RpcError::engine(e)
    }
}

// ── extensible namespaces ────────────────────────────────────────────────

/// Handler for a custom `<prefix>.*` JSON-RPC namespace registered on a [`Session`].
/// Receives the sub-method after `<prefix>.` (e.g. `"decisions.list"` for
/// `"silk.decisions.list"`) and the JSON `params` value.
pub type NamespaceHandler = std::sync::Arc<dyn Fn(&str, &J) -> Result<J, RpcError> + Send + Sync>;

/// Whether *prefix* is a valid custom namespace prefix (`[a-z][a-z0-9_-]*`).
pub fn is_valid_namespace_prefix(prefix: &str) -> bool {
    !prefix.is_empty()
        && prefix.as_bytes()[0].is_ascii_lowercase()
        && prefix.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

/// Whether *prefix* collides with any built-in `weave-control` (`1.0` or
/// `1.1-draft`) or transport/MCP namespace.
pub fn is_builtin_namespace(prefix: &str) -> bool {
    methods::is_method_namespace(prefix) || matches!(prefix, "events" | "weave" | "notifications")
}

/// Registry of custom `<prefix>.*` namespace handlers held by a [`Session`].
#[derive(Default)]
pub struct NamespaceRegistry {
    handlers: std::collections::BTreeMap<String, NamespaceHandler>,
}

impl NamespaceRegistry {
    pub fn register(&mut self, prefix: &str, handler: NamespaceHandler) -> Result<(), RpcError> {
        if !is_valid_namespace_prefix(prefix) {
            return Err(RpcError::params(format!(
                "invalid namespace prefix {prefix:?}: expected [a-z][a-z0-9_-]* without '.'"
            )));
        }
        if is_builtin_namespace(prefix) {
            return Err(RpcError::new(
                RpcError::REFUSED,
                format!("cannot register built-in namespace {prefix:?}"),
            ));
        }
        if self.handlers.contains_key(prefix) {
            return Err(RpcError::new(
                RpcError::REFUSED,
                format!("namespace {prefix:?} is already registered"),
            ));
        }
        self.handlers.insert(prefix.to_string(), handler);
        Ok(())
    }

    pub fn get(&self, prefix: &str) -> Option<NamespaceHandler> {
        self.handlers.get(prefix).cloned()
    }

    pub fn prefixes(&self) -> Vec<String> {
        self.handlers.keys().cloned().collect()
    }
}

// ── the host ─────────────────────────────────────────────────────────────

/// The graph a closure reads or changes: run with the engine held.
pub type GraphFn<'a> = dyn FnMut(&mut Engine, &mut Document) -> Result<(), RpcError> + 'a;

/// What the dispatcher needs from its host.
///
/// Only [`Session::now`] and [`Session::graph`] are required: every other
/// hook has a default over them, which is right for a host whose document
/// is the whole truth (a headless or native Weave). A canvas overrides
/// [`Session::edit`], [`Session::undo`] and [`Session::redo`] so its scene
/// follows each op, and the evaluation hooks, because it evaluates itself.
///
/// No hook is called from inside [`Session::graph`], so a hook may take
/// the engine again (a canvas that shows an op reads the engine).
pub trait Session {
    /// The history's clock, in milliseconds.
    fn now(&self) -> u64;

    /// A request is about to be handled: a host whose views hold state the
    /// document has not seen yet (a canvas's widget values) brings it in.
    fn begin(&mut self) {}

    /// Run `f` on the engine and document, held for its duration.
    fn graph(&mut self, f: &mut GraphFn<'_>) -> Result<(), RpcError>;

    /// Apply `ops` and record them as one change.
    fn edit(&mut self, label: &str, kind: Kind, ops: Vec<Op>) -> Result<(), RpcError> {
        let now = self.now();
        let mut todo = Some((kind, ops));
        self.graph(&mut |eng, doc| {
            let (kind, ops) = todo.take().expect("once");
            doc.edit(eng, label, kind, ops, now)?;
            close_step(doc);
            Ok(())
        })?;
        self.settle()
    }

    fn undo(&mut self) -> Result<bool, RpcError> {
        let now = self.now();
        let mut done = false;
        self.graph(&mut |eng, doc| {
            doc.history_mut().force_close_macro();
            done = doc.undo(eng, now)?;
            Ok(())
        })?;
        self.settle()?;
        Ok(done)
    }

    fn redo(&mut self) -> Result<bool, RpcError> {
        let now = self.now();
        let mut done = false;
        self.graph(&mut |eng, doc| {
            doc.history_mut().force_close_macro();
            done = doc.redo(eng, now)?;
            Ok(())
        })?;
        self.settle()?;
        Ok(done)
    }

    /// Press the action `name` of `uid`; whether it recorded an edit.
    fn press(&mut self, uid: &str, name: &str) -> Result<bool, RpcError> {
        let now = self.now();
        let mut recorded = false;
        self.graph(&mut |eng, doc| {
            recorded = doc.press(eng, uid, name, now)?.is_some();
            close_step(doc);
            Ok(())
        })?;
        self.settle()?;
        Ok(recorded)
    }

    /// Whether `graph.start` may compute this host's jobs on other threads.
    /// A canvas that evaluates by itself (its nodes may touch its widgets)
    /// says no.
    fn runs_jobs(&mut self) -> bool {
        true
    }

    /// Wait a moment for background jobs, holding nothing they may need
    /// (a Python host lets go of the GIL).
    fn pause(&mut self) {
        std::thread::sleep(std::time::Duration::from_millis(1));
    }

    /// Evaluate every dirty node reachable from `roots` (all if `None`).
    fn evaluate(&mut self, roots: Option<&[String]>, parallel: bool) -> Result<(), RpcError> {
        self.graph(&mut |eng, doc| {
            let ids = match roots {
                None => None,
                Some(uids) => Some(uids.iter().map(|u| doc.resolve(eng, u)).collect::<Result<Vec<_>, _>>()?),
            };
            if parallel {
                eng.run_parallel(ids.as_deref(), None);
            } else {
                eng.run(ids.as_deref());
            }
            Ok(())
        })
    }

    /// The value of `uid.port`, evaluating upstream first when `evaluate`.
    fn request(&mut self, uid: &str, port: &str, evaluate: bool) -> Result<Value, RpcError> {
        let mut out = Value::None;
        self.graph(&mut |eng, doc| {
            let id = doc.resolve(eng, uid)?;
            if !eng.outputs(id)?.iter().any(|(n, _)| n == port) {
                return Err(RpcError::engine(EngineError::NoPort {
                    node: id,
                    port: port.into(),
                    kind: "output",
                }));
            }
            out = if evaluate { eng.request(id, port)? } else { eng.cached(id, port)? };
            Ok(())
        })?;
        Ok(out)
    }

    /// A value as JSON. The default gives a value with no JSON form as
    /// `{"$type": ..., "$repr": ...}`; a host knows its own objects better.
    fn value_json(&mut self, value: &Value) -> J {
        default_value_json(value)
    }

    /// The node kinds that can be placed: their declarations
    /// (`weave-declaration-1`).
    fn kinds(&mut self) -> Result<Vec<J>, RpcError> {
        Ok(Vec::new())
    }

    /// A dynamic node's control rows for *facts* (`node.describe`'s
    /// `"controls"`, weave-control 1.1-draft): its kind's declared rows
    /// with the `dynamic` marker replaced by what its `structure()` gives,
    /// in the declaration's row format. `None`: this host cannot say, and
    /// a front end shows the declared rows.
    fn controls(&mut self, kind: &str, facts: &J) -> Result<Option<Vec<J>>, RpcError> {
        let _ = (kind, facts);
        Ok(None)
    }

    /// The full spec of a new group `uid` of `members`: the canvas's pane
    /// layout. The default holds only what the document reads.
    fn group_spec(&mut self, uid: &str, members: &[String], title: Option<&str>) -> Result<J, RpcError> {
        Ok(json!({"uuid": uid, "members": members, "title": title.unwrap_or("Group")}))
    }

    /// The plugin sets loaded (`plugins.list`, weave-control 1.1-draft):
    /// `{"sets": [...], "providers": [...]}`. A host without a plugin host
    /// refuses (`UNSUPPORTED`).
    fn plugins_list(&mut self) -> Result<J, RpcError> {
        Err(no_plugins())
    }

    /// Load the sets under *roots* (`None`: the host's roots): the load
    /// report. The host's own asker answers new capabilities; the API
    /// never grants one.
    fn plugins_load(&mut self, roots: Option<Vec<String>>) -> Result<J, RpcError> {
        let _ = roots;
        Err(no_plugins())
    }

    /// Reload *set*'s *component*, or every changed component when both are
    /// `None`: `{"reports": [...]}`.
    fn plugins_reload(&mut self, set: Option<&str>, component: Option<&str>) -> Result<J, RpcError> {
        let _ = (set, component);
        Err(no_plugins())
    }

    /// Unload set *set* (`plugins.unload`, 1.1-draft): `{"set", "kinds",
    /// "open"}`, the kinds released and how many open nodes of them keep
    /// running the old build until a set provides the kind again.
    fn plugins_unload(&mut self, set: &str) -> Result<J, RpcError> {
        let _ = set;
        Err(no_plugins())
    }

    /// The pinned builds (`plugins.pins`, 1.1-draft, D3): `{"pins": [{set,
    /// component, sha256, at}]}`, of *set* or of all.
    fn plugins_pins(&mut self, set: Option<&str>) -> Result<J, RpcError> {
        let _ = set;
        Err(no_plugins())
    }

    /// Pin the build *sha256* of *set*'s WASM *component* (`plugins.pin`):
    /// `{"set", "component", "sha256", "at", "new"}`.
    fn plugins_pin(&mut self, set: &str, component: &str, sha256: &str) -> Result<J, RpcError> {
        let _ = (set, component, sha256);
        Err(no_plugins())
    }

    /// Take back *set*'s pins (`plugins.unpin`): `{"set", "removed"}`.
    fn plugins_unpin(
        &mut self,
        set: &str,
        component: Option<&str>,
        sha256: Option<&str>,
    ) -> Result<J, RpcError> {
        let _ = (set, component, sha256);
        Err(no_plugins())
    }

    /// Bind the ghosts whose kinds can be built now. The default binds the
    /// document's placeholders in place; a canvas binds its scene's too.
    fn reconcile(&mut self) -> Result<J, RpcError> {
        let mut out = J::Null;
        self.graph(&mut |eng, doc| {
            let r = doc.reconcile(eng).map_err(|e| RpcError::new(RpcError::DOCUMENT, e.to_string()))?;
            out = json!({"bound": r.bound, "missing": r.missing, "failed": r.failed});
            Ok(())
        })?;
        self.settle()?;
        Ok(out)
    }

    /// Step the history until the change just made has settled.
    fn settle(&mut self) -> Result<(), RpcError> {
        let now = self.now();
        self.graph(&mut |eng, doc| {
            for i in 0..8 {
                doc.tick(eng, now + i);
            }
            Ok(())
        })
    }

    /// Events since the last call: what the engine and history did.
    fn take_events(&mut self) -> Result<Vec<J>, RpcError> {
        let mut out = Vec::new();
        self.graph(&mut |eng, doc| {
            for event in eng.take_events() {
                out.push(event_json(eng, &event));
            }
            for event in doc.take_events() {
                out.push(history_event_json(&event));
            }
            Ok(())
        })?;
        Ok(out)
    }

    /// The session as text (`weave-document-1`), with the host's sections.
    fn save(&mut self, sections: J) -> Result<String, RpcError> {
        let mut text = String::new();
        self.graph(&mut |eng, doc| {
            let saved = doc
                .save(eng, sections.clone())
                .map_err(|e| RpcError::new(RpcError::DOCUMENT, e.to_string()))?;
            text = weave_core::document::persist::to_text(&saved);
            Ok(())
        })?;
        Ok(text)
    }

    /// Load a session file into the graph.
    fn load(&mut self, text: &str) -> Result<J, RpcError> {
        let session: J =
            serde_json::from_str(text).map_err(|e| RpcError::params(format!("not JSON: {e}")))?;
        let mut out = J::Null;
        self.graph(&mut |eng, doc| {
            let loaded = doc.load(eng, &session).map_err(|e| RpcError::new(RpcError::DOCUMENT, e.to_string()))?;
            out = json!({
                "nodes": loaded.nodes.iter().map(|n| json!({"uid": n.uid, "kind": n.class_name,
                                                             "placeholder": n.placeholder})).collect::<Vec<_>>(),
                "dropped_wires": loaded.dropped_wires,
                "groups": loaded.groups,
                "dropped_groups": loaded.dropped_groups,
                "sections": loaded.sections,
            });
            Ok(())
        })?;
        Ok(out)
    }

    /// Empty the graph for a new or another session (`session.clear`,
    /// 1.1-draft): every group and node goes, and the history starts empty
    /// and clean, as after a load. Returns how many nodes went.
    fn clear(&mut self) -> Result<J, RpcError> {
        let mut removed = 0;
        self.graph(&mut |eng, doc| {
            let groups: Vec<String> = doc.groups().map(|g| g.uid.clone()).collect();
            for uid in groups {
                doc.apply(eng, &Op::RemoveGroup { uid })?;
            }
            let uids: Vec<String> =
                eng.node_ids().into_iter().filter_map(|id| eng.uid(id).ok().map(str::to_string)).collect();
            for uid in &uids {
                doc.apply(eng, &Op::RemoveNode { uid: uid.clone() })?;
            }
            removed = uids.len();
            doc.history_mut().clear();
            doc.history_mut().mark_clean();
            Ok(())
        })?;
        self.settle()?;
        Ok(json!({"removed": removed}))
    }

    /// Register a custom `<prefix>.*` JSON-RPC namespace handler on this host.
    fn register_namespace(&mut self, prefix: &str, handler: NamespaceHandler) -> Result<(), RpcError> {
        let _ = (prefix, handler);
        Err(RpcError::unsupported("this host does not support custom namespaces"))
    }

    /// Look up a registered custom namespace handler by its prefix.
    fn namespace_handler(&self, prefix: &str) -> Option<NamespaceHandler> {
        let _ = prefix;
        None
    }

    /// Names of custom namespaces registered on this session, sorted.
    fn namespaces(&self) -> Vec<String> {
        Vec::new()
    }
}

fn no_plugins() -> RpcError {
    RpcError::unsupported("this host has no plugin host")
}

/// One control call is one undo step, unless the client opened a macro.
pub fn close_step(doc: &mut Document) {
    if !doc.history().awaiting_end_macro() {
        doc.history_mut().force_close_macro();
    }
}

/// `{"$type", "$repr"}` for a value with no JSON form.
pub fn default_value_json(value: &Value) -> J {
    match value.native().to_json() {
        Some(j) => j,
        None => json!({"$type": value.kind(), "$repr": format!("{value:?}")}),
    }
}

/// An engine event as JSON: `{"kind", "uid", "detail"}`.
pub fn event_json(eng: &Engine, event: &Event) -> J {
    let uid = |id: &NodeId| eng.uid(*id).map(str::to_string).ok();
    let (node, detail): (Option<String>, Option<String>) = match event {
        Event::Dirty(n) | Event::Evaluated(n) | Event::Failed(n) | Event::Title(n) | Event::Ports(n) => {
            (uid(n), None)
        }
        Event::NodeAdded(n)
        | Event::Activity(n)
        | Event::Execute(n)
        | Event::Shape(n)
        | Event::Rebound(n) => (uid(n), None),
        Event::Display(n, name) | Event::Param(n, name) | Event::Wire(n, name) | Event::Ui(n, name) => {
            (uid(n), Some(name.clone()))
        }
        Event::State(n, state) => (uid(n), Some(state.name().into())),
        Event::NodeRemoved(u) => (Some(u.clone()), None),
        Event::Group(u) => (None, Some(u.clone())),
    };
    json!({"kind": event.kind(), "uid": node, "detail": detail})
}

/// A history event as JSON.
pub fn history_event_json(event: &HistoryEvent) -> J {
    match event {
        HistoryEvent::Changed { revision, dirty } => {
            json!({"kind": "history", "revision": revision, "dirty": dirty})
        }
        HistoryEvent::MacroClosed { label, changes, .. } => {
            json!({"kind": "step", "label": label, "changes": changes})
        }
        HistoryEvent::RestoreSettled { replayed, .. } => json!({"kind": "settled", "replayed": replayed}),
    }
}

// ── reading the graph ────────────────────────────────────────────────────

/// Values with no JSON form met while a closure held the graph, resolved
/// through the session once it is released.
#[derive(Default)]
struct Pending(Vec<Value>);

impl Pending {
    fn put(&mut self, v: &Value) -> J {
        match v.to_json() {
            Some(j) => j,
            None => {
                self.0.push(v.clone());
                json!({"$pending": self.0.len() - 1})
            }
        }
    }

    fn resolve(self, out: &mut J, session: &mut dyn Session) {
        if self.0.is_empty() {
            return;
        }
        let values: Vec<J> = self.0.iter().map(|v| session.value_json(v)).collect();
        fn walk(j: &mut J, values: &[J]) {
            match j {
                J::Object(map) => {
                    if map.len() == 1 {
                        if let Some(i) = map.get("$pending").and_then(J::as_u64) {
                            *j = values[i as usize].clone();
                            return;
                        }
                    }
                    map.values_mut().for_each(|v| walk(v, values));
                }
                J::Array(items) => items.iter_mut().for_each(|v| walk(v, values)),
                _ => {}
            }
        }
        walk(out, &values);
    }
}

fn pair_json(p: (f64, f64)) -> J {
    json!([p.0, p.1])
}

/// Mark each named row of a `node.form` with `"visible"`, by the `show_when`
/// rule as Qt's `WidgetCore._apply_visibility_rules` applies it: a row with
/// a rule is shown only while its trigger holds one of the row's values.
/// The trigger's value is the node's current one, else the trigger row's
/// default; a row whose trigger has neither stays shown.
fn mark_visible(controls: &mut J, values: &Map<String, J>) {
    let Some(rows) = controls.as_array_mut() else { return };
    let defaults: BTreeMap<String, J> = rows
        .iter()
        .filter_map(|r| Some((r.get("name")?.as_str()?.to_string(), r.get("default")?.clone())))
        .collect();
    for row in rows.iter_mut() {
        if row.get("name").and_then(J::as_str).is_none() {
            continue;
        }
        let mut visible = true;
        if let (Some(trigger), Some(vals)) =
            (row["show_when"]["control"].as_str(), row["show_when"]["values"].as_array())
        {
            if let Some(current) = values.get(trigger).or_else(|| defaults.get(trigger)) {
                visible = vals.contains(current);
            }
        }
        row["visible"] = json!(visible);
    }
}

/// Under the draft, a node that failed in the background says it waits
/// (`"waiting": true`): it does not run again until an edit or a `run`.
/// Left out otherwise.
fn mark_waiting(node: &mut J, waiting: bool) {
    if waiting {
        node["waiting"] = json!(true);
    }
}

fn node_summary(eng: &Engine, doc: &Document, id: NodeId) -> Result<J, RpcError> {
    let uid = eng.uid(id)?.to_string();
    let meta = doc.meta(&uid);
    let inputs: Vec<J> = eng
        .inputs(id)?
        .into_iter()
        .map(|(name, datatype)| {
            let connected = eng.source_of(id, &name).is_some();
            json!({"name": name, "datatype": datatype, "connected": connected})
        })
        .collect();
    let outputs: Vec<J> = eng
        .outputs(id)?
        .into_iter()
        .map(|(name, datatype)| {
            let connected = !eng.targets_of(id, &name).unwrap_or_default().is_empty();
            json!({"name": name, "datatype": datatype, "connected": connected})
        })
        .collect();
    Ok(json!({
        "uid": uid,
        "kind": eng.class_name(id)?,
        "title": eng.title(id)?,
        // A job out (`graph.start`) shows as computing, as a Qt worker does;
        // so does a run computing elsewhere (`KernelOutput::Detached`).
        "state": match eng.state(id)? {
            NodeState::Normal if eng.is_computing(id)? => NodeState::Computing.name(),
            state => state.name(),
        },
        // Computing elsewhere, so no compute thread is held; and *inputs
        // changed* when an edit came in while it runs (the node offers
        // *stop and re-run*, the run is not cancelled).
        "detached": eng.is_detached(id)?,
        "inputs_changed": eng.inputs_changed(id)?,
        "dirty": eng.is_dirty(id)?,
        "pos": pair_json(meta.pos),
        "size": meta.size.map(pair_json),
        "minimized": meta.minimized,
        "ports_collapsed": meta.ports_collapsed,
        "color": meta.color,
        "inputs": inputs,
        "outputs": outputs,
        "group": doc.group_of(&uid).map(|g| g.uid.clone()),
    }))
}

/// The table displays of *kind*'s declaration, with their declared column
/// names (`format: "table"` display rows).
fn declared_tables(s: &mut dyn Session, kind: &str) -> Result<Vec<(String, Vec<String>)>, RpcError> {
    let Some(decl) = s.kinds()?.into_iter().find(|d| d["kind"].as_str() == Some(kind)) else {
        return Ok(Vec::new());
    };
    let rows = decl.get("controls").and_then(J::as_array).cloned().unwrap_or_default();
    Ok(rows
        .iter()
        .filter(|r| r["kind"] == "display" && r["format"] == "table")
        .filter_map(|r| {
            let names =
                r["columns"].as_array().map(|c| c.iter().map(table::json_text).collect()).unwrap_or_default();
            Some((r["name"].as_str()?.to_string(), names))
        })
        .collect())
}

/// `node.describe`'s displays once the graph is released: a display
/// holding an array (set aside in *arrays*) is described by its size only
/// when it is a table display; any other gets its value. A host object set
/// aside there is read now: a NumPy array in a table display is described
/// by its size too.
fn settle_array_displays(
    out: &mut J,
    arrays: Vec<(String, Value)>,
    s: &mut dyn Session,
) -> Result<(), RpcError> {
    if arrays.is_empty() {
        return Ok(());
    }
    let kind = out["kind"].as_str().unwrap_or_default().to_string();
    let tables = declared_tables(s, &kind)?;
    for (name, value) in arrays {
        let shown = if tables.iter().any(|(t, _)| *t == name) {
            let native = table::with_native_rows(&value);
            match table::table_array(native.as_ref().unwrap_or(&value)) {
                Some((a, columns)) => table::summary(a, &columns),
                None => s.value_json(&value),
            }
        } else {
            s.value_json(&value)
        };
        out["displays"][name.as_str()] = shown;
    }
    Ok(())
}

/// One node in full. With *arrays* (a client that may read `node.table`),
/// a display holding an array is described by its size and set aside
/// there, not sent whole.
fn node_detail(
    eng: &Engine,
    doc: &Document,
    id: NodeId,
    pending: &mut Pending,
    mut arrays: Option<&mut Vec<(String, Value)>>,
) -> Result<J, RpcError> {
    let mut out = node_summary(eng, doc, id)?;
    let uid = eng.uid(id)?;
    for input in out["inputs"].as_array_mut().into_iter().flatten() {
        let name = input["name"].as_str().unwrap_or("").to_string();
        input["source"] = match eng.source_of(id, &name) {
            Some((src, port)) => json!([eng.uid(src)?, port]),
            None => J::Null,
        };
    }
    for output in out["outputs"].as_array_mut().into_iter().flatten() {
        let name = output["name"].as_str().unwrap_or("").to_string();
        let targets: Vec<J> = eng
            .targets_of(id, &name)?
            .into_iter()
            .filter_map(|(dst, port)| Some(json!([eng.uid(dst).ok()?, port])))
            .collect();
        output["targets"] = J::Array(targets);
    }
    let params: Vec<J> = eng
        .params(id)?
        .iter()
        .map(|(name, p)| {
            let mut row = json!({"name": name, "role": p.role.name(), "value": pending.put(&p.value),
                   "default": pending.put(&p.default), "enabled": p.enabled,
                   "persisted": p.persist, "backs_input": p.role.backs_input()});
            // A path control with a history: its recent paths, newest first.
            if p.history > 0 {
                row["recent"] = json!(p.recent);
            }
            row
        })
        .collect();
    let mut displays = Map::new();
    for (k, v) in eng.displays(id)? {
        let shown = match (arrays.as_deref_mut(), table::table_array(v)) {
            // A native table (a DataFrame): by its size, read here.
            (Some(_), None) if table::native_table(v).is_some() => {
                table::table_summary(table::native_table(v).expect("checked"))
            }
            (Some(set_aside), Some((a, columns))) => {
                set_aside.push((k.clone(), v.clone()));
                table::summary(a, &columns)
            }
            // A host object that may be a NumPy array: read once the graph
            // is released (`settle_array_displays`).
            (Some(set_aside), None) if table::may_hold_host_array(v) => {
                set_aside.push((k.clone(), v.clone()));
                J::Null
            }
            _ => pending.put(v),
        };
        displays.insert(k.clone(), shown);
    }
    let error = eng.last_error(id)?.map(|e| json!({"message": e.message, "traceback": e.traceback}));
    out["params"] = J::Array(params);
    out["displays"] = J::Object(displays);
    out["error"] = error.unwrap_or(J::Null);
    out["manual"] = json!(eng.is_manual(id)?);
    out["dynamic"] = json!(eng.is_dynamic(id)?);
    out["facts"] = eng.facts(id)?.to_json().unwrap_or(J::Null);
    out["progress"] = json!(eng.progress(id)?);
    out["busy"] = json!(eng.activity(id)?);
    out["actions"] = json!(eng.actions(id)?);
    let _ = uid;
    Ok(out)
}

fn history_state(doc: &Document) -> J {
    let h = doc.history();
    json!({
        "can_undo": h.can_undo(), "can_redo": h.can_redo(),
        "undo_label": h.next_undo_label(), "redo_label": h.next_redo_label(),
        "undo_depth": h.undo_len(), "redo_depth": h.redo_len(),
        "revision": h.revision(), "generation": h.generation(),
        "dirty": h.is_dirty(), "in_macro": h.in_macro(), "restoring": h.restoring(),
    })
}

// ── the dispatcher ───────────────────────────────────────────────────────

/// One event kept for `events.take`.
#[derive(Clone, Debug)]
struct Logged {
    seq: u64,
    event: J,
}

/// The control API's dispatcher: JSON-RPC 2.0 messages in, responses out.
pub struct Control {
    log: VecDeque<Logged>,
    seq: u64,
    /// The oldest events are dropped beyond this many.
    pub log_limit: usize,
    /// Whether the draft revision's methods are served.
    pub drafts: bool,
    /// Evaluation in the background (`graph.start`).
    flight: flight::Flight,
    /// How long a blocking evaluation waits for a detached run above the
    /// node it asks for (`flight::DETACHED_WAIT` unless set).
    detached_wait: std::time::Duration,
}

impl Default for Control {
    fn default() -> Self {
        Self::new()
    }
}

impl Control {
    pub fn new() -> Self {
        Control {
            log: VecDeque::new(),
            seq: 0,
            log_limit: 10_000,
            drafts: weave_contracts::Policy::from_env().drafts,
            flight: flight::Flight::default(),
            detached_wait: flight::DETACHED_WAIT,
        }
    }

    /// Whether `graph.start` has jobs computing now.
    pub fn evaluating(&self) -> bool {
        self.flight.busy()
    }

    /// The uids whose kernel runs elsewhere now (`KernelOutput::Detached`):
    /// they hold no compute thread and no evaluation waits for them.
    pub fn detached(&self) -> Vec<String> {
        self.flight.detached_running()
    }

    /// How long a blocking evaluation waits for the detached runs above the
    /// node it asks for before it names them and refuses (see
    /// [`Control::await_detached`]).
    pub fn with_detached_wait(mut self, wait: std::time::Duration) -> Self {
        self.detached_wait = wait;
        self
    }

    /// Wait, at most `detached_wait`, for the runs computing elsewhere above
    /// the nodes in *uids* (`None`: every detached run) to end. A blocking
    /// evaluation of a node downstream of one would otherwise read inputs
    /// that are not settled yet; when they outlast the wait, the error names
    /// them, so the caller can stop a run instead of waiting for it.
    fn await_detached(
        &mut self,
        s: &mut dyn Session,
        uids: Option<&[String]>,
        method: &str,
    ) -> Result<(), RpcError> {
        if !s.runs_jobs() {
            // A host that evaluates by itself owns its own waiting.
            return Ok(());
        }
        let deadline = std::time::Instant::now() + self.detached_wait;
        loop {
            let mut blockers = Vec::new();
            if let Some(uids) = uids {
                let flight = &self.flight;
                s.graph(&mut |eng, doc| {
                    for uid in uids {
                        let id = doc.resolve(eng, uid)?;
                        blockers.extend(flight.detached_above(eng, id));
                    }
                    Ok(())
                })?;
            } else {
                blockers = self.flight.detached_running();
            }
            if blockers.is_empty() {
                return Ok(());
            }
            if std::time::Instant::now() >= deadline {
                blockers.sort();
                blockers.dedup();
                return Err(RpcError::new(
                    RpcError::REFUSED,
                    format!(
                        "{method}: the detached run of {} is still going; wait for it, or stop it, and try \
                         again",
                        blockers.join(", ")
                    ),
                ));
            }
            // Drain what the runs sent and apply their endings; the
            // blocking call itself decides what runs (a tick here would
            // start jobs it then has to wait for).
            self.drain_output(s)?;
            s.pause();
        }
    }

    /// Drain the live frames of the jobs and runs out and apply their
    /// endings, starting nothing.
    fn drain_output(&mut self, s: &mut dyn Session) -> Result<(), RpcError> {
        let mut drained = Vec::new();
        let flight = &mut self.flight;
        s.graph(&mut |eng, _doc| {
            drained = flight.collect_with_live(eng).1;
            Ok(())
        })?;
        self.log_live_updates(s, &drained);
        self.collect_events(s);
        Ok(())
    }

    /// Log an event of the control's own (not the engine's).
    fn log_event(&mut self, event: J) {
        self.seq += 1;
        self.log.push_back(Logged { seq: self.seq, event });
        if self.log.len() > self.log_limit {
            self.log.pop_front();
        }
    }

    /// Wait for the jobs `graph.start` has out (before a blocking
    /// evaluation or a load).
    fn land(&mut self, s: &mut dyn Session) -> Result<(), RpcError> {
        while self.flight.busy() {
            let mut live = Vec::new();
            let flight = &mut self.flight;
            s.graph(&mut |eng, _doc| {
                let (_, drained) = flight.collect_with_live(eng);
                live = drained;
                Ok(())
            })?;
            self.log_live_updates(s, &live);
            self.collect_events(s);
            if self.flight.busy() {
                s.pause();
            }
        }
        Ok(())
    }

    fn log_live_updates(&mut self, s: &mut dyn Session, live: &[flight::LiveUpdate]) {
        for u in live {
            let mut displays = Map::new();
            for (k, v) in &u.displays {
                displays.insert(k.clone(), s.value_json(v));
            }
            let streams: Vec<J> =
                u.streams.iter().map(|(port, v)| json!({"port": port, "value": s.value_json(v)})).collect();
            self.log_event(json!({
                "kind": "node.live",
                "uid": u.uid,
                "run_gen": u.run_gen,
                "displays": displays,
                "progress": u.progress,
                "streams": streams,
            }));
        }
    }

    /// Advance active background jobs by draining live updates and finishing
    /// completed jobs. Returns `true` if any live update, start, or finish
    /// occurred. A detached run keeps the flight ticking while it lasts: its
    /// live frames and its ending arrive on the same channel.
    pub fn tick(&mut self, s: &mut dyn Session) -> bool {
        if !self.flight.busy() && self.flight.detached_running().is_empty() {
            return false;
        }
        let mut step = flight::Step::default();
        let flight = &mut self.flight;
        if s.graph(&mut |eng, _doc| {
            step = flight.step(eng);
            Ok(())
        })
        .is_err()
        {
            return false;
        }
        self.log_live_updates(s, &step.live);
        for uid in &step.started {
            self.log_event(json!({"kind": "computing", "uid": uid}));
        }
        self.collect_events(s);
        !step.live.is_empty() || !step.started.is_empty() || !step.finished.is_empty()
    }

    /// Serve the draft revision's methods, or not (the default follows
    /// `WEAVE_CONTRACT_DRAFTS`).
    pub fn with_drafts(mut self, on: bool) -> Self {
        self.drafts = on;
        self
    }

    /// The methods this server answers: 1.0's, and the draft's when
    /// drafts are on.
    pub fn specs(&self) -> Vec<MethodSpec> {
        let mut specs = method_specs();
        if self.drafts {
            specs.extend(draft_method_specs());
        }
        specs
    }

    /// Their names.
    pub fn method_names(&self) -> Vec<&'static str> {
        self.specs().iter().map(|m| m.name).collect()
    }

    /// The sequence number of the newest event logged.
    pub fn last_seq(&self) -> u64 {
        self.seq
    }

    /// Events after `since`, oldest first.
    /// Whether events after `since` have left the log.
    pub fn dropped_since(&self, since: u64) -> bool {
        match self.log.front() {
            Some(first) => first.seq > since + 1,
            None => self.seq > since,
        }
    }

    pub fn events_since(&self, since: u64) -> Vec<J> {
        self.log
            .iter()
            .filter(|l| l.seq > since)
            .map(|l| {
                let mut e = l.event.clone();
                e["seq"] = json!(l.seq);
                e
            })
            .collect()
    }

    /// Pull the session's new events into the log.
    pub fn collect_events(&mut self, s: &mut dyn Session) {
        if let Ok(events) = s.take_events() {
            for event in events {
                self.seq += 1;
                self.log.push_back(Logged { seq: self.seq, event });
                if self.log.len() > self.log_limit {
                    self.log.pop_front();
                }
            }
        }
    }

    /// Handle one message as text; `None` when nothing is to be sent back
    /// (a notification, or a batch of them).
    pub fn handle_text(&mut self, s: &mut dyn Session, text: &str) -> Option<String> {
        let reply = match serde_json::from_str::<J>(text) {
            Ok(msg) => self.handle_value(s, &msg),
            Err(e) => {
                Some(error_response(J::Null, RpcError::new(RpcError::PARSE, format!("parse error: {e}"))))
            }
        };
        reply.map(|r| r.to_string())
    }

    /// Handle one message (a request, a notification or a batch).
    pub fn handle(&mut self, s: &mut dyn Session, msg: J) -> Option<J> {
        self.handle_value(s, &msg)
    }

    /// Handle one message already parsed: what a transport calls, so a line
    /// read from a socket or a pipe is parsed as JSON once, whatever it
    /// goes on to.
    pub fn handle_value(&mut self, s: &mut dyn Session, msg: &J) -> Option<J> {
        match msg {
            J::Array(items) => {
                if items.is_empty() {
                    return Some(error_response(
                        J::Null,
                        RpcError::new(RpcError::INVALID_REQUEST, "empty batch"),
                    ));
                }
                let replies: Vec<J> = items.iter().filter_map(|m| self.handle_one(s, m)).collect();
                (!replies.is_empty()).then_some(J::Array(replies))
            }
            other => self.handle_one(s, other),
        }
    }

    fn handle_one(&mut self, s: &mut dyn Session, msg: &J) -> Option<J> {
        let Some(obj) = msg.as_object() else {
            return Some(error_response(
                J::Null,
                RpcError::new(RpcError::INVALID_REQUEST, "a request is an object"),
            ));
        };
        let id = obj.get("id").cloned();
        let notification = id.is_none();
        let id = id.unwrap_or(J::Null);
        if obj.get("jsonrpc").and_then(J::as_str) != Some("2.0") {
            return Some(error_response(
                id,
                RpcError::new(RpcError::INVALID_REQUEST, "\"jsonrpc\" must be \"2.0\""),
            ));
        }
        let Some(method) = obj.get("method").and_then(J::as_str) else {
            return Some(error_response(id, RpcError::new(RpcError::INVALID_REQUEST, "no \"method\"")));
        };
        let params = obj.get("params").cloned().unwrap_or_else(|| json!({}));
        let result = self.call(s, method, &params);
        if notification {
            return None;
        }
        Some(match result {
            Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
            Err(e) => error_response(id, e),
        })
    }

    /// Call one method; what it changed joins the event log.
    pub fn call(&mut self, s: &mut dyn Session, method: &str, params: &J) -> Result<J, RpcError> {
        s.begin();
        let result = self.dispatch(s, method, params);
        if method != "events.take" {
            self.collect_events(s);
        }
        // An edit may stop a detached run (disabling, deleting, or stopping
        // its node): what is reported running afterwards is what runs.
        if methods::is_mutating(method, self.drafts) {
            let flight = &mut self.flight;
            let _ = s.graph(&mut |eng, _doc| {
                flight.forget_stopped(eng);
                Ok(())
            });
        }
        result
    }

    fn dispatch(&mut self, s: &mut dyn Session, method: &str, params: &J) -> Result<J, RpcError> {
        if !self.drafts && methods::is_draft(method) {
            return Err(RpcError::new(
                RpcError::METHOD_NOT_FOUND,
                format!(
                    "{method} is in {CONTRACT} {DRAFT_REVISION}; this server serves drafts only with \
                         WEAVE_CONTRACT_DRAFTS=1"
                ),
            ));
        }
        if let Some((prefix, submethod)) = method.split_once('.') {
            if !submethod.is_empty() {
                if let Some(handler) = s.namespace_handler(prefix) {
                    return handler(submethod, params);
                }
            }
        }
        let p = Fields::of(method, params)?;
        // Blocking evaluations and loads wait for the background's jobs; any
        // change lets nodes that failed there run again.
        if matches!(
            method,
            "graph.evaluate"
                | "node.request"
                | "node.trigger"
                | "node.press"
                | "session.load"
                | "session.clear"
        ) {
            self.land(s)?;
            // ... and, before reading a node's inputs, for the runs computing
            // elsewhere above it: a detached run's outputs are not there yet.
            // `Some(None)` waits for every run out (`graph.evaluate` of
            // everything, whose downstream nodes have no inputs yet); `None`
            // waits for nothing (a load replaces the graph).
            let waiting: Option<Option<Vec<String>>> = match method {
                "graph.evaluate" => Some(match p.get("roots") {
                    None | Some(J::Null) => None,
                    Some(_) => Some(uid_list_key(&p, "roots")?),
                }),
                "node.request" | "node.trigger" | "node.press" => Some(Some(vec![p.str("uid")?])),
                _ => None,
            };
            if let Some(waiting) = waiting {
                self.await_detached(s, waiting.as_deref(), method)?;
            }
        }
        if matches!(method, "session.load" | "session.clear") {
            self.flight.reset();
        }
        if method != "graph.start" && methods::is_mutating(method, self.drafts) {
            self.flight.edited();
        }
        match method {
            "graph.start" => {
                let run = match p.get("run") {
                    None | Some(J::Null) => Vec::new(),
                    Some(_) => uid_list_key(&p, "run")?,
                };
                if !s.runs_jobs() {
                    // A canvas evaluates by itself; what was asked to run
                    // runs now, as node.trigger does.
                    s.graph(&mut |eng, doc| {
                        for uid in &run {
                            let id = doc.resolve(eng, uid)?;
                            eng.trigger(id)?;
                        }
                        Ok(())
                    })?;
                    return Ok(json!({"started": [], "finished": [], "running": [], "host": true}));
                }
                let mut step = flight::Step::default();
                let flight = &mut self.flight;
                s.graph(&mut |eng, doc| {
                    let ids = run.iter().map(|u| doc.resolve(eng, u)).collect::<Result<Vec<_>, _>>()?;
                    for id in ids {
                        flight.run(eng, id);
                    }
                    step = flight.step(eng);
                    Ok(())
                })?;
                self.log_live_updates(s, &step.live);
                for uid in &step.started {
                    self.log_event(json!({"kind": "computing", "uid": uid}));
                }
                Ok(flight::report(&step, &self.flight))
            }

            // ── a node's state, the view, a relaunch (1.1-draft) ─────
            "node.state" => {
                let uid = p.str("uid")?;
                let mut out = J::Null;
                let flight = &self.flight;
                s.graph(&mut |eng, doc| {
                    let id = doc.resolve(eng, &uid)?;
                    let state = eng.state(id)?;
                    let computing = eng.is_computing(id)?;
                    // A job out, or a run computing elsewhere, is what an
                    // agent waiting on this node is waiting for.
                    let name = if state == NodeState::Normal && computing {
                        NodeState::Computing.name()
                    } else {
                        state.name()
                    };
                    let error = match eng.last_error(id)? {
                        Some(error) => json!({"message": &error.message, "traceback": &error.traceback}),
                        None => J::Null,
                    };
                    out = json!({
                        "uid": eng.uid(id)?,
                        "state": name,
                        "dirty": eng.is_dirty(id)?,
                        "computing": computing,
                        "detached": eng.is_detached(id)?,
                        "inputs_changed": eng.inputs_changed(id)?,
                        // Busy now, or failed in the background and waiting
                        // for an edit before it runs again.
                        "waiting": computing || flight.waits(id),
                        "error": error,
                    });
                    Ok(())
                })?;
                Ok(out)
            }
            "view.select" => {
                let uids = uid_list_key(&p, "uids")?;
                s.graph(&mut |eng, doc| {
                    for uid in &uids {
                        doc.resolve(eng, uid)?;
                    }
                    Ok(())
                })?;
                self.log_event(json!({"kind": "view.select", "uids": uids}));
                Ok(json!({"ok": true, "uids": uids}))
            }
            "view.focus" => {
                let uid = p.str("uid")?;
                s.graph(&mut |eng, doc| {
                    doc.resolve(eng, &uid)?;
                    Ok(())
                })?;
                self.log_event(json!({"kind": "view.focus", "uid": uid}));
                Ok(json!({"ok": true, "uid": uid}))
            }
            "app.request_relaunch" => {
                let reason = p.str("reason")?;
                if reason.trim().is_empty() {
                    return Err(RpcError::params(
                        "app.request_relaunch: \"reason\" must say why a restart is asked for",
                    ));
                }
                // Never restarts by itself (D79): the person answers the
                // banner the shell shows for this event.
                self.log_event(json!({"kind": "app.relaunch_requested", "reason": reason}));
                Ok(json!({"ok": true, "requested": true, "reason": reason}))
            }
            "weave.handshake" => {
                if let Some(rev) = p.opt_str("revision")? {
                    let major = rev.split('.').next().unwrap_or("");
                    if major != REVISION.split('.').next().unwrap_or("") {
                        return Err(RpcError::new(
                            RpcError::REVISION,
                            format!("this server serves {CONTRACT} {REVISION}, not {rev}"),
                        ));
                    }
                    if rev.ends_with("-draft") && !(self.drafts && rev == DRAFT_REVISION) {
                        let served = if self.drafts {
                            DRAFT_REVISION
                        } else {
                            "no draft (WEAVE_CONTRACT_DRAFTS=1 serves one)"
                        };
                        return Err(RpcError::new(
                            RpcError::REVISION,
                            format!("this server serves {CONTRACT} {REVISION} and {served}, not {rev}"),
                        ));
                    }
                }
                Ok(json!({
                    "contract": CONTRACT, "revision": REVISION, "op_schema": OP_SCHEMA,
                    "op_kinds": OP_KINDS, "server": "weave",
                    "drafts": if self.drafts { vec![DRAFT_REVISION] } else { Vec::new() },
                    "methods": self.method_names(),
                    "namespaces": s.namespaces(),
                    // Every contract revision this Weave binds (weave-contracts).
                    "contracts": weave_contracts::TABLE.iter().filter(|r| r.binds())
                        .map(|r| r.name()).collect::<Vec<_>>(),
                }))
            }
            "weave.methods" => {
                let mut out: Vec<J> = method_specs().iter().map(MethodSpec::to_json).collect();
                if self.drafts {
                    out.extend(draft_method_specs().iter().map(|m| {
                        let mut j = m.to_json();
                        j["revision"] = json!(DRAFT_REVISION);
                        j
                    }));
                }
                Ok(J::Array(out))
            }

            // ── plugins, reconcile, forms (1.1-draft) ────────────────
            "plugins.list" => s.plugins_list(),
            "plugins.load" => {
                let roots = match p.get("roots") {
                    None | Some(J::Null) => None,
                    Some(_) => Some(uid_list_key(&p, "roots")?),
                };
                s.plugins_load(roots)
            }
            "plugins.reload" => {
                let (set, component) = (p.opt_str("set")?, p.opt_str("component")?);
                if set.is_some() != component.is_some() {
                    return Err(RpcError::params(
                        "plugins.reload: give both \"set\" and \"component\", or neither",
                    ));
                }
                s.plugins_reload(set.as_deref(), component.as_deref())
            }
            "plugins.unload" => {
                let set = p
                    .opt_str("set")?
                    .ok_or_else(|| RpcError::params("plugins.unload: \"set\" is required"))?;
                s.plugins_unload(&set)
            }
            "plugins.pins" => s.plugins_pins(p.opt_str("set")?.as_deref()),
            "plugins.pin" => {
                let need = |k: &str| -> Result<String, RpcError> {
                    p.opt_str(k)?.ok_or_else(|| RpcError::params(format!("plugins.pin: \"{k}\" is required")))
                };
                let (set, component, sha256) = (need("set")?, need("component")?, need("sha256")?);
                s.plugins_pin(&set, &component, &sha256)
            }
            "plugins.unpin" => {
                let set = p
                    .opt_str("set")?
                    .ok_or_else(|| RpcError::params("plugins.unpin: \"set\" is required"))?;
                s.plugins_unpin(&set, p.opt_str("component")?.as_deref(), p.opt_str("sha256")?.as_deref())
            }
            "document.reconcile" => s.reconcile(),
            "types.connects" => {
                let mut out = J::Null;
                s.graph(&mut |eng, _doc| {
                    let ids = eng.types.ids();
                    let name = |id| eng.types.name(id).to_lowercase();
                    let names: Vec<String> = ids.iter().map(|&i| name(i)).collect();
                    let connects: Map<String, J> = ids
                        .iter()
                        .map(|&a| {
                            let to: Vec<String> = ids
                                .iter()
                                .filter(|&&b| eng.types.can_connect(a, b))
                                .map(|&b| name(b))
                                .collect();
                            (name(a), json!(to))
                        })
                        .collect();
                    out = json!({"types": names, "connects": connects, "generic": name(0)});
                    Ok(())
                })?;
                Ok(out)
            }
            "node.timing" => {
                let uid = p.str("uid")?;
                let reset = p.bool_or("reset", false)?;
                let mut out = J::Null;
                s.graph(&mut |eng, doc| {
                    let id = doc.resolve(eng, &uid)?;
                    let t = eng.timing(id)?;
                    let ms = |d: std::time::Duration| d.as_secs_f64() * 1e3;
                    out = json!({"uid": uid, "runs": t.runs, "last_ms": ms(t.last), "mean_ms": ms(t.mean()),
                                 "min_ms": ms(t.min), "total_ms": ms(t.total)});
                    if reset {
                        eng.reset_timing(id)?;
                    }
                    Ok(())
                })?;
                Ok(out)
            }
            "node.form" => {
                let (uid, kind) = (p.opt_str("uid")?, p.opt_str("kind")?);
                let mut values = Map::new();
                let mut enabled = Map::new();
                let mut kind_of = kind.clone();
                let mut dynamic = false;
                let mut pending = Pending::default();
                if let Some(uid) = &uid {
                    s.graph(&mut |eng, doc| {
                        let id = doc.resolve(eng, uid)?;
                        kind_of = Some(eng.class_name(id)?.to_string());
                        dynamic = eng.is_dynamic(id)?;
                        for (name, param) in eng.params(id)? {
                            values.insert(name.clone(), pending.put(&param.value));
                            enabled.insert(name.clone(), json!(param.enabled));
                        }
                        Ok(())
                    })?;
                }
                let Some(kind) = kind_of else {
                    return Err(RpcError::params("node.form: give \"uid\" or \"kind\""));
                };
                let decl = s.kinds()?.into_iter().find(|d| d["kind"].as_str() == Some(kind.as_str()));
                let Some(decl) = decl else {
                    return Err(RpcError::new(
                        RpcError::DOCUMENT,
                        format!("no declaration of {kind:?} (graph.kinds)"),
                    ));
                };
                let controls = decl.get("controls").cloned().unwrap_or_else(|| json!([]));
                if uid.is_none() {
                    for row in controls.as_array().into_iter().flatten() {
                        if let (Some(name), Some(default)) = (row["name"].as_str(), row.get("default")) {
                            values.insert(name.to_string(), default.clone());
                            enabled.insert(name.to_string(), json!(true));
                        }
                    }
                }
                let mut controls = controls;
                mark_visible(&mut controls, &values);
                let mut out = json!({"uid": uid, "kind": kind, "controls": controls,
                                     "values": values, "enabled": enabled, "dynamic": dynamic});
                pending.resolve(&mut out, s);
                Ok(out)
            }

            // ── reading ──────────────────────────────────────────────
            "graph.describe" => {
                let mut out = J::Null;
                let (flight, drafts) = (&self.flight, self.drafts);
                s.graph(&mut |eng, doc| {
                    let nodes = eng
                        .node_ids()
                        .into_iter()
                        .map(|id| {
                            let mut n = node_summary(eng, doc, id)?;
                            mark_waiting(&mut n, drafts && flight.waits(id));
                            Ok(n)
                        })
                        .collect::<Result<Vec<_>, RpcError>>()?;
                    let wires: Vec<J> = eng
                        .connections()
                        .into_iter()
                        .filter_map(|(s, o, d, i)| Some(json!([eng.uid(s).ok()?, o, eng.uid(d).ok()?, i])))
                        .collect();
                    let groups: Vec<J> = doc.groups().map(|g| g.spec.clone()).collect();
                    out = json!({"nodes": nodes, "wires": wires, "groups": groups, "history": history_state(doc)});
                    Ok(())
                })?;
                Ok(out)
            }
            "node.describe" => {
                let uid = p.str("uid")?;
                let mut out = J::Null;
                let mut pending = Pending::default();
                // Under the draft, an array table display is read by window
                // (`node.table`); a 1.0 client gets every display whole.
                let mut arrays = Vec::new();
                let drafts = self.drafts;
                let flight = &self.flight;
                s.graph(&mut |eng, doc| {
                    let id = doc.resolve(eng, &uid)?;
                    out = node_detail(eng, doc, id, &mut pending, drafts.then_some(&mut arrays))?;
                    mark_waiting(&mut out, drafts && flight.waits(id));
                    Ok(())
                })?;
                std::mem::take(&mut pending).resolve(&mut out, s);
                settle_array_displays(&mut out, arrays, s)?;
                // Under the draft, a dynamic node's current rows: the form
                // its shape has now, not its kind's `dynamic` marker. A
                // shape the host cannot build leaves the declared rows.
                if drafts && out["dynamic"] == json!(true) {
                    let kind = out["kind"].as_str().unwrap_or_default().to_string();
                    if let Ok(Some(rows)) = s.controls(&kind, &out["facts"]) {
                        out["controls"] = J::Array(rows);
                    }
                }
                Ok(out)
            }
            "node.table" => {
                let uid = p.str("uid")?;
                let name = p.str("name")?;
                let count = |key: &str| -> Result<Option<usize>, RpcError> {
                    match p.int(key)? {
                        Some(n) if n < 0 => {
                            Err(RpcError::params(format!("node.table: \"{key}\" must be ≥ 0")))
                        }
                        n => Ok(n.map(|n| n as usize)),
                    }
                };
                let (row, rows, col, cols) =
                    (count("row")?, count("rows")?, count("column")?, count("columns")?);
                let mut shown: Option<Value> = None;
                let mut kind = String::new();
                s.graph(&mut |eng, doc| {
                    let id = doc.resolve(eng, &uid)?;
                    kind = eng.class_name(id)?.to_string();
                    shown = eng.displays(id)?.get(&name).cloned();
                    Ok(())
                })?;
                let Some(shown) = shown else {
                    return Err(RpcError::params(format!("node.table: {uid} has no display {name:?}")));
                };
                let declared = declared_tables(s, &kind)?
                    .into_iter()
                    .find(|(t, _)| *t == name)
                    .map(|(_, c)| c)
                    .unwrap_or_default();
                let (row, col) = (row.unwrap_or(0), col.unwrap_or(0));
                if let Some(t) = table::native_table(&shown) {
                    return Ok(table::table_window(t, row, rows, col, cols));
                }
                let native = table::with_native_rows(&shown);
                Ok(match table::table_array(native.as_ref().unwrap_or(&shown)) {
                    Some((a, given)) => table::array_window(a, &given, &declared, row, rows, col, cols),
                    None => table::rows_window(&s.value_json(&shown), &declared, row, rows, col, cols),
                })
            }
            "graph.kinds" => {
                let mut kinds = s.kinds()?;
                if let Some(J::Array(only)) = p.get("only") {
                    let only: Vec<&str> = only.iter().filter_map(J::as_str).collect();
                    kinds.retain(|d| d["kind"].as_str().is_some_and(|k| only.contains(&k)));
                }
                Ok(json!({"kinds": kinds}))
            }
            "history.state" => {
                let mut out = J::Null;
                s.graph(&mut |_eng, doc| {
                    out = history_state(doc);
                    Ok(())
                })?;
                Ok(out)
            }
            "events.take" => {
                self.collect_events(s);
                let since = p.int("since")?.unwrap_or(0).max(0) as u64;
                // `dropped`: the log no longer holds every event after
                // `since` (it keeps the newest); a client reads the graph.
                Ok(json!({"events": self.events_since(since), "last": self.seq,
                          "dropped": self.dropped_since(since)}))
            }

            // ── editing ──────────────────────────────────────────────
            "graph.apply" => {
                // `origin` says which agent drove the step (`"silk:run-1"`),
                // so the undo menu reads "Undo Agent: place node" and a
                // person tells its edits from their own (D79, §17.3).
                let given = p.opt_str("label")?;
                let origin = p.opt_str("origin")?.filter(|o| !o.trim().is_empty());
                let agent = origin.as_deref().is_some_and(|o| o.starts_with("silk:"));
                let blank = given.as_deref().is_none_or(|l| l.trim().is_empty());
                let label = if agent {
                    match &given {
                        Some(label) if label.starts_with("Agent:") => label.clone(),
                        Some(label) if !blank => format!("Agent: {label}"),
                        _ => "Agent: edit".to_string(),
                    }
                } else {
                    given.unwrap_or_else(|| "Edit graph".into())
                };
                let ops = match p.get("ops") {
                    Some(J::Array(items)) => items.iter().map(op_from_json).collect::<Result<Vec<_>, _>>()?,
                    _ => return Err(RpcError::params("graph.apply: \"ops\" must be a list of ops")),
                };
                if ops.is_empty() {
                    return Err(RpcError::params("graph.apply: no ops"));
                }
                let created: Vec<String> = ops
                    .iter()
                    .filter_map(|op| match op {
                        Op::AddNode(snap) => Some(snap.uid.clone()),
                        _ => None,
                    })
                    .collect();
                let kind = if ops.iter().all(|op| {
                    matches!(
                        op,
                        Op::SetMeta { .. }
                            | Op::SetColor { .. }
                            | Op::SetTitle { .. }
                            | Op::AddGroup(_)
                            | Op::RemoveGroup { .. }
                    )
                }) {
                    Kind::Ui
                } else {
                    Kind::Structure
                };
                let applied = ops.len();
                s.edit(&label, kind, ops)?;
                let mut out = json!({"applied": applied, "created": created});
                if let Some(origin) = &origin {
                    out["origin"] = json!(origin);
                }
                Ok(out)
            }
            "node.add" => {
                let kind = p.str("kind")?;
                let pos = p.pair("pos")?.unwrap_or_default();
                let title = p.opt_str("title")?;
                let params: Vec<(String, Value)> = match p.get("params") {
                    None => Vec::new(),
                    Some(J::Object(m)) => m.iter().map(|(k, v)| (k.clone(), Value::from_json(v))).collect(),
                    Some(other) => {
                        return Err(RpcError::params(format!(
                            "node.add: \"params\" must be an object, got {other}"
                        )))
                    }
                };
                let mut snap: Option<NodeSnapshot> = None;
                s.graph(&mut |_eng, doc| {
                    snap = Some(doc.new_node(&kind, pos)?);
                    Ok(())
                })?;
                let mut snap = snap.expect("made");
                if let Some(title) = title {
                    snap.title = title;
                }
                let (uid, label) = (snap.uid.clone(), format!("Add {}", snap.title));
                let mut ops = vec![Op::AddNode(Box::new(snap))];
                ops.extend(params.into_iter().map(|(name, value)| Op::SetParam {
                    uid: uid.clone(),
                    name,
                    value,
                }));
                s.edit(&label, Kind::Structure, ops)?;
                Ok(json!({"uid": uid}))
            }
            "node.remove" => {
                let uids = uid_list(&p)?;
                let mut ops = Vec::new();
                s.graph(&mut |eng, doc| {
                    for uid in &uids {
                        doc.resolve(eng, uid)?;
                        if let Some(group) = doc.group_of(uid) {
                            let op_uid = group.uid.clone();
                            if !ops.iter().any(|o| matches!(o, Op::RemoveGroup { uid } if *uid == op_uid)) {
                                ops.push(Op::RemoveGroup { uid: op_uid });
                            }
                        }
                    }
                    Ok(())
                })?;
                ops.extend(uids.iter().map(|u| Op::RemoveNode { uid: u.clone() }));
                let label = if uids.len() == 1 {
                    "Remove node".to_string()
                } else {
                    format!("Remove {} nodes", uids.len())
                };
                s.edit(&label, Kind::Structure, ops)?;
                Ok(json!({"removed": uids}))
            }
            "wire.connect" => {
                let (src, output, dst, input) =
                    (p.str("src")?, p.str("output")?, p.str("dst")?, p.str("input")?);
                let check = p.bool_or("check_types", true)?;
                let replace = p.bool_or("replace", true)?;
                s.graph(&mut |eng, doc| {
                    let (sid, did) = (doc.resolve(eng, &src)?, doc.resolve(eng, &dst)?);
                    let out_ty = eng.outputs(sid)?.into_iter().find(|(n, _)| *n == output).map(|(_, t)| t);
                    let in_ty = eng.inputs(did)?.into_iter().find(|(n, _)| *n == input).map(|(_, t)| t);
                    let out_ty = out_ty.ok_or_else(|| EngineError::NoPort {
                        node: sid,
                        port: output.clone(),
                        kind: "output",
                    })?;
                    let in_ty = in_ty.ok_or_else(|| EngineError::NoPort {
                        node: did,
                        port: input.clone(),
                        kind: "input",
                    })?;
                    if check {
                        let (a, b) = (eng.types.resolve(&out_ty), eng.types.resolve(&in_ty));
                        if !eng.types.can_connect(a, b) {
                            return Err(RpcError::engine(EngineError::TypeMismatch {
                                source_type: out_ty,
                                target_type: in_ty,
                            }));
                        }
                    }
                    if !replace && eng.source_of(did, &input).is_some() {
                        return Err(RpcError::new(
                            RpcError::REFUSED,
                            format!("{dst}.{input} is already connected"),
                        ));
                    }
                    Ok(())
                })?;
                s.edit(
                    "Connect",
                    Kind::Structure,
                    vec![Op::Connect {
                        src: src.clone(),
                        output: output.clone(),
                        dst: dst.clone(),
                        input: input.clone(),
                    }],
                )?;
                Ok(json!({"wire": [src, output, dst, input]}))
            }
            "wire.disconnect" => {
                let (dst, input) = (p.str("dst")?, p.str("input")?);
                let mut source = J::Null;
                s.graph(&mut |eng, doc| {
                    let did = doc.resolve(eng, &dst)?;
                    if !eng.inputs(did)?.iter().any(|(n, _)| *n == input) {
                        return Err(RpcError::engine(EngineError::NoPort {
                            node: did,
                            port: input.clone(),
                            kind: "input",
                        }));
                    }
                    if let Some((src, port)) = eng.source_of(did, &input) {
                        source = json!([eng.uid(src)?, port]);
                    }
                    Ok(())
                })?;
                if source.is_null() {
                    return Ok(json!({"removed": J::Null}));
                }
                s.edit(
                    "Disconnect",
                    Kind::Structure,
                    vec![Op::Disconnect { dst: dst.clone(), input: input.clone() }],
                )?;
                Ok(json!({"removed": [source[0], source[1], dst, input]}))
            }
            "param.set" => {
                let (uid, name) = (p.str("uid")?, p.str("name")?);
                let value = p.value("value")?;
                let coalesce = match p.opt_str("coalesce")?.as_deref() {
                    None | Some("window") => Coalesce::Window,
                    Some("run") => Coalesce::Run,
                    Some("run_break") => Coalesce::RunBreak,
                    Some(other) => {
                        return Err(RpcError::params(format!("param.set: unknown coalesce {other:?}")))
                    }
                };
                let mut same = false;
                s.graph(&mut |eng, doc| {
                    let id = doc.resolve(eng, &uid)?;
                    let param = eng
                        .params(id)?
                        .get(&name)
                        .cloned()
                        .ok_or_else(|| EngineError::NoParam(id, name.clone()))?;
                    if matches!(param.role, Role::Display | Role::Output | Role::Action) {
                        return Err(RpcError::new(
                            RpcError::REFUSED,
                            format!(
                                "{name:?} is a {} control, not a value",
                                param.role.name().to_lowercase()
                            ),
                        ));
                    }
                    if !param.enabled {
                        return Err(RpcError::engine(EngineError::Disabled(id, name.clone())));
                    }
                    same = param.value == value;
                    Ok(())
                })?;
                if !same {
                    let kind = Kind::Value { node: uid.clone(), name: name.clone(), coalesce };
                    s.edit(
                        &format!("Change '{name}'"),
                        kind,
                        vec![Op::SetParam { uid: uid.clone(), name: name.clone(), value }],
                    )?;
                }
                // What the node holds now (a reshape or the node may have
                // normalised it).
                let mut now_value = Value::None;
                s.graph(&mut |eng, doc| {
                    let id = doc.resolve(eng, &uid)?;
                    now_value = eng.param(id, &name)?;
                    Ok(())
                })?;
                Ok(json!({"value": s.value_json(&now_value), "changed": !same}))
            }
            "param.remember" => {
                let (uid, name) = (p.str("uid")?, p.str("name")?);
                let path = p.opt_str("path")?;
                let mut recent = Vec::new();
                s.graph(&mut |eng, doc| {
                    let id = doc.resolve(eng, &uid)?;
                    let param =
                        eng.params(id)?.get(&name).ok_or_else(|| EngineError::NoParam(id, name.clone()))?;
                    if param.history == 0 {
                        return Err(RpcError::new(
                            RpcError::REFUSED,
                            format!("{name:?} keeps no history (Path(history=N))"),
                        ));
                    }
                    let picked = match (&path, &param.value) {
                        (Some(p), _) => p.clone(),
                        (None, Value::Str(v)) => v.to_string(),
                        (None, _) => String::new(),
                    };
                    eng.remember(id, &name, &picked)?;
                    recent = eng.params(id)?[name.as_str()].recent.clone();
                    Ok(())
                })?;
                Ok(json!({"recent": recent}))
            }
            "fs.list" => {
                let (uid, name, path) = (p.str("uid")?, p.str("name")?, p.str("path")?);
                let mut shown: Option<Value> = None;
                s.graph(&mut |eng, doc| {
                    let id = doc.resolve(eng, &uid)?;
                    shown = eng.displays(id)?.get(&name).cloned();
                    Ok(())
                })?;
                let roots = shown.map(|v| fs::scope_roots(&s.value_json(&v))).unwrap_or_default();
                fs::list(&roots, &path)
                    .map_err(|why| RpcError::new(RpcError::REFUSED, format!("fs.list: {why}")))
            }
            "node.rename" => {
                let (uid, title) = (p.str("uid")?, p.str("title")?);
                s.edit("Rename node", Kind::Ui, vec![Op::SetTitle { uid, title }])?;
                Ok(json!({}))
            }
            "node.set_state" => {
                let uid = p.str("uid")?;
                let state = p
                    .state("state")?
                    .ok_or_else(|| RpcError::params("node.set_state: \"state\" is missing"))?;
                if matches!(state, NodeState::Computing | NodeState::Error) {
                    return Err(RpcError::params(
                        "node.set_state: COMPUTING and ERROR are the engine's, not an edit",
                    ));
                }
                s.edit("Change node state", Kind::Structure, vec![Op::SetState { uid, state }])?;
                Ok(json!({}))
            }
            "node.move" => {
                let moves = match p.get("moves") {
                    Some(J::Object(m)) => m.clone(),
                    _ => return Err(RpcError::params("node.move: \"moves\" must be {uid: [x, y]}")),
                };
                let mut ops = Vec::new();
                s.graph(&mut |eng, doc| {
                    for (uid, pos) in &moves {
                        doc.resolve(eng, uid)?;
                        let pos = match pos.as_array().map(Vec::as_slice) {
                            Some([x, y]) if x.is_number() && y.is_number() => {
                                (x.as_f64().unwrap_or(0.0), y.as_f64().unwrap_or(0.0))
                            }
                            _ => {
                                return Err(RpcError::params(format!("node.move: {uid}: [x, y], got {pos}")))
                            }
                        };
                        let meta = doc.meta(uid);
                        ops.push(Op::SetMeta {
                            uid: uid.clone(),
                            meta: weave_core::document::NodeMeta { pos, ..meta },
                        });
                    }
                    Ok(())
                })?;
                s.edit("Move nodes", Kind::Ui, ops)?;
                Ok(json!({}))
            }
            "node.resize" | "node.minimize" => {
                let uid = p.str("uid")?;
                let size = p.pair("size")?;
                let minimized = p.get("minimized").and_then(J::as_bool);
                if method == "node.resize" && size.is_none() {
                    return Err(RpcError::params("node.resize: \"size\" is missing"));
                }
                let mut meta = None;
                s.graph(&mut |eng, doc| {
                    doc.resolve(eng, &uid)?;
                    let mut m = doc.meta(&uid);
                    if let Some(size) = size {
                        m.size = Some(size);
                    }
                    if let Some(min) = minimized {
                        m.minimized = min;
                    }
                    meta = Some(m);
                    Ok(())
                })?;
                let label = if method == "node.resize" { "Resize node" } else { "Toggle minimize" };
                s.edit(label, Kind::Ui, vec![Op::SetMeta { uid, meta: meta.expect("read") }])?;
                Ok(json!({}))
            }
            "node.collapse_ports" => {
                let uid = p.str("uid")?;
                let collapsed = p
                    .get("collapsed")
                    .and_then(J::as_bool)
                    .ok_or_else(|| RpcError::params("node.collapse_ports: \"collapsed\" is missing"))?;
                let minimized = p.get("minimized").and_then(J::as_bool);
                let mut meta = None;
                s.graph(&mut |eng, doc| {
                    doc.resolve(eng, &uid)?;
                    let mut m = doc.meta(&uid);
                    m.ports_collapsed = collapsed;
                    if let Some(min) = minimized {
                        m.minimized = min;
                    }
                    meta = Some(m);
                    Ok(())
                })?;
                // Qt's `CollapsePortsCommand`, or its "Expand node" macro.
                let label = match (minimized, collapsed) {
                    (Some(false), _) => "Expand node",
                    (Some(true), _) => "Toggle minimize",
                    (None, true) => "Collapse ports",
                    (None, false) => "Expand ports",
                };
                s.edit(label, Kind::Ui, vec![Op::SetMeta { uid, meta: meta.expect("read") }])?;
                Ok(json!({}))
            }
            "node.color" => {
                let uid = p.str("uid")?;
                let color = p.int("color")?;
                s.edit("Header colour", Kind::Ui, vec![Op::SetColor { uid, color }])?;
                Ok(json!({}))
            }
            "port.add" | "port.remove" => {
                let (uid, name) = (p.str("uid")?, p.str("name")?);
                let output = p.bool_or("output", false)?;
                let description = p.opt_str("description")?.unwrap_or_default();
                let op = if method == "port.add" {
                    let datatype = p.opt_str("datatype")?.unwrap_or_else(|| "any".into());
                    Op::AddPort { uid, name, datatype, output, description }
                } else {
                    Op::RemovePort { uid, name, output, description }
                };
                let label = if method == "port.add" { "Add port" } else { "Remove port" };
                s.edit(label, Kind::Structure, vec![op])?;
                Ok(json!({}))
            }
            "group.create" => {
                let members = uid_list(&p)?;
                if members.len() < 2 {
                    return Err(RpcError::params("group.create: a group needs at least two nodes"));
                }
                let title = p.opt_str("title")?;
                let uid = new_uid();
                let spec = s.group_spec(&uid, &members, title.as_deref())?;
                let group = Group::from_spec(spec)?;
                let label = format!("Group {} nodes", group.members.len());
                s.edit(&label, Kind::Ui, vec![Op::AddGroup(Box::new(group))])?;
                Ok(json!({"uid": uid}))
            }
            "group.remove" => {
                let uid = p.str("uid")?;
                s.edit("Ungroup", Kind::Ui, vec![Op::RemoveGroup { uid }])?;
                Ok(json!({}))
            }
            "group.update" => {
                let uid = p.str("uid")?;
                let title = p.opt_str("title")?;
                let members =
                    if p.get("members").is_some() { Some(uid_list_key(&p, "members")?) } else { None };
                let mut old = None;
                s.graph(&mut |_eng, doc| {
                    old = doc.group(&uid).map(|g| g.spec.clone());
                    Ok(())
                })?;
                let old = old.ok_or_else(|| RpcError::params(format!("group.update: no group {uid:?}")))?;
                let spec = updated_group_spec(&old, title.as_deref(), members.as_deref())?;
                if spec == old {
                    return Ok(json!({"changed": false}));
                }
                let group = Group::from_spec(spec)?;
                s.edit("Edit group", Kind::Ui, vec![Op::RemoveGroup { uid }, Op::AddGroup(Box::new(group))])?;
                Ok(json!({"changed": true}))
            }
            "node.press" => {
                let (uid, action) = (p.str("uid")?, p.str("action")?);
                let recorded = s.press(&uid, &action)?;
                Ok(json!({"recorded": recorded}))
            }

            // ── history ──────────────────────────────────────────────
            "history.undo" => Ok(json!({"done": s.undo()?})),
            "history.redo" => Ok(json!({"done": s.redo()?})),
            "history.begin" => {
                let label = p.opt_str("label")?.unwrap_or_else(|| "Edit".into());
                s.graph(&mut |_eng, doc| {
                    doc.begin_macro(&label);
                    Ok(())
                })?;
                Ok(json!({}))
            }
            "history.end" => {
                s.graph(&mut |_eng, doc| {
                    doc.end_macro();
                    doc.history_mut().force_close_macro();
                    Ok(())
                })?;
                s.settle()?;
                Ok(json!({}))
            }
            "history.mark_clean" => {
                s.graph(&mut |_eng, doc| {
                    doc.history_mut().mark_clean();
                    Ok(())
                })?;
                Ok(json!({}))
            }

            // ── evaluating ───────────────────────────────────────────
            "graph.evaluate" => {
                let roots = match p.get("roots") {
                    None => None,
                    Some(_) => Some(uid_list_key(&p, "roots")?),
                };
                let parallel = p.bool_or("parallel", false)?;
                s.evaluate(roots.as_deref(), parallel)?;
                let mut out = J::Null;
                s.graph(&mut |eng, _doc| {
                    let mut errors = Vec::new();
                    let mut dirty = Vec::new();
                    for id in eng.node_ids() {
                        let uid = eng.uid(id)?.to_string();
                        if eng.state(id)? == NodeState::Error {
                            let message = eng.last_error(id)?.map(|e| e.message.clone()).unwrap_or_default();
                            errors.push(json!({"uid": uid, "message": message}));
                        } else if eng.is_dirty(id)? {
                            dirty.push(J::String(uid));
                        }
                    }
                    out = json!({"errors": errors, "dirty": dirty});
                    Ok(())
                })?;
                Ok(out)
            }
            "node.request" | "node.cached" => {
                let (uid, port) = (p.str("uid")?, p.str("port")?);
                let value = s.request(&uid, &port, method == "node.request")?;
                let mut status = J::Null;
                s.graph(&mut |eng, doc| {
                    let id = doc.resolve(eng, &uid)?;
                    let error = eng.last_error(id)?.map(|e| e.message.clone());
                    status =
                        json!({"state": eng.state(id)?.name(), "dirty": eng.is_dirty(id)?, "error": error});
                    Ok(())
                })?;
                let mut out = status;
                out["value"] = s.value_json(&value);
                Ok(out)
            }
            "node.trigger" => {
                let uid = p.str("uid")?;
                s.graph(&mut |eng, doc| {
                    let id = doc.resolve(eng, &uid)?;
                    eng.trigger(id)?;
                    Ok(())
                })?;
                Ok(json!({}))
            }

            // ── sessions ─────────────────────────────────────────────
            "session.save" => {
                let sections = p.get("sections").cloned().unwrap_or(J::Null);
                Ok(json!({"text": s.save(sections)?}))
            }
            "session.load" => {
                let text = p.str("text")?;
                s.load(&text)
            }
            "session.clear" => s.clear(),
            "ops.normalize" => {
                // The op schema round trip: `ops` as the server reads them
                // (defaults filled in, a new node's uid chosen), nothing
                // applied. A check for clients that build ops.
                let ops = match p.get("ops") {
                    Some(J::Array(items)) => items.iter().map(op_from_json).collect::<Result<Vec<_>, _>>()?,
                    _ => return Err(RpcError::params("ops.normalize: \"ops\" must be a list")),
                };
                let mut pending = Pending::default();
                let mut out =
                    J::Array(ops.iter().map(|op| op_to_json(op, &mut |v| pending.put(v))).collect());
                pending.resolve(&mut out, s);
                Ok(json!({"ops": out}))
            }
            other => Err(RpcError::new(RpcError::METHOD_NOT_FOUND, format!("no method {other:?}"))
                .with_data(json!({"methods": self.method_names()}))),
        }
    }
}

/// A group's spec with a new *title* and/or only *members* (a subset of
/// its own, in their order; at least two). What the spec says of a member
/// that leaves goes with it: its exposed ports, its offset and its pane
/// (a split left with one pane is that pane), as the Qt canvas's
/// `restrict_spec` does.
fn updated_group_spec(old: &J, title: Option<&str>, members: Option<&[String]>) -> Result<J, RpcError> {
    let mut spec = old.clone();
    if let Some(title) = title {
        spec["title"] = json!(title);
    }
    let Some(keep) = members else { return Ok(spec) };
    let own: Vec<&str> = old["members"].as_array().into_iter().flatten().filter_map(J::as_str).collect();
    if let Some(stranger) = keep.iter().find(|m| !own.contains(&m.as_str())) {
        return Err(RpcError::params(format!("group.update: {stranger:?} is not a member")));
    }
    let kept: Vec<&str> = own.into_iter().filter(|m| keep.iter().any(|k| k == m)).collect();
    if kept.len() < 2 {
        return Err(RpcError::params(
            "group.update: a group keeps at least two members (group.remove dissolves it)",
        ));
    }
    spec["members"] = json!(kept);
    if let Some(ports) = spec.get_mut("ports").and_then(J::as_array_mut) {
        ports.retain(|e| e["member"].as_str().is_none_or(|m| kept.contains(&m)));
    }
    if let Some(offsets) = spec.get_mut("offsets").and_then(J::as_object_mut) {
        offsets.retain(|m, _| kept.contains(&m.as_str()));
    }
    if let Some(layout) = spec.get("layout").cloned() {
        match prune_split(&layout, &kept) {
            Some(l) => spec["layout"] = l,
            None => {
                spec.as_object_mut().map(|o| o.remove("layout"));
            }
        }
    }
    Ok(spec)
}

/// A split tree (`SplitNode.to_dict()`) without the panes of members not
/// in *kept*; `None` when none is left.
fn prune_split(node: &J, kept: &[&str]) -> Option<J> {
    if let Some(member) = node.get("member").and_then(J::as_str) {
        return kept.contains(&member).then(|| node.clone());
    }
    let children = node.get("children").and_then(J::as_array)?;
    let sizes = node.get("sizes").and_then(J::as_array);
    let mut left = Vec::new();
    let mut left_sizes = Vec::new();
    for (i, child) in children.iter().enumerate() {
        if let Some(c) = prune_split(child, kept) {
            left.push(c);
            if let Some(s) = sizes.and_then(|s| s.get(i)) {
                left_sizes.push(s.clone());
            }
        }
    }
    match left.len() {
        0 => None,
        1 => left.pop(),
        _ => {
            let mut out = node.clone();
            out["children"] = J::Array(left);
            if sizes.is_some() {
                out["sizes"] = J::Array(left_sizes);
            }
            Some(out)
        }
    }
}

fn uid_list(p: &Fields<'_>) -> Result<Vec<String>, RpcError> {
    if let Some(uid) = p.opt_str("uid")? {
        return Ok(vec![uid]);
    }
    uid_list_key(p, "uids")
}

fn uid_list_key(p: &Fields<'_>, key: &str) -> Result<Vec<String>, RpcError> {
    match p.get(key) {
        Some(J::Array(items)) => items
            .iter()
            .map(|v| {
                v.as_str()
                    .map(str::to_string)
                    .ok_or_else(|| RpcError::params(format!("\"{key}\" holds uids (strings)")))
            })
            .collect(),
        _ => Err(RpcError::params(format!("{}: \"{key}\" must be a list of uids", p.what))),
    }
}

fn error_response(id: J, e: RpcError) -> J {
    json!({"jsonrpc": "2.0", "id": id, "error": e.to_json()})
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::sync::Arc;

    use super::*;

    #[test]
    fn show_when_rows_follow_their_trigger_as_qt_does() {
        let form = |op: Option<&str>| {
            let mut rows = json!([
                {"name": "op", "kind": "choice", "default": "scale"},
                {"name": "slider", "show_when": {"control": "op", "values": ["scale"]}},
                {"name": "offset", "show_when": {"control": "op", "values": ["add", "sub"]}},
                {"name": "free"},
                {"name": "orphan", "show_when": {"control": "missing", "values": [1]}},
                {"kind": "separator"},
            ]);
            let mut values = Map::new();
            if let Some(op) = op {
                values.insert("op".into(), json!(op));
            }
            mark_visible(&mut rows, &values);
            rows
        };
        let shown = |rows: &J, name: &str| {
            rows.as_array().unwrap().iter().find(|r| r["name"] == name).unwrap()["visible"].as_bool().unwrap()
        };
        let scale = form(Some("scale"));
        assert!(shown(&scale, "slider") && !shown(&scale, "offset"));
        let add = form(Some("add"));
        assert!(!shown(&add, "slider") && shown(&add, "offset"));
        // A value no rule names still hides every row whose list lacks it.
        let other = form(Some("mul"));
        assert!(!shown(&other, "slider") && !shown(&other, "offset"));
        // No value yet: the trigger's default decides.
        let fresh = form(None);
        assert!(shown(&fresh, "slider") && !shown(&fresh, "offset"));
        // Rows without a rule, or whose trigger is unknown, stay shown;
        // layout rows get no flag.
        assert!(shown(&other, "free") && shown(&other, "orphan") && shown(&other, "op"));
        assert!(other[5].get("visible").is_none());
    }

    #[test]
    fn builtin_namespace_check_covers_contracts_and_transports() {
        let mut expected: BTreeSet<String> = methods::method_specs()
            .into_iter()
            .chain(methods::draft_method_specs())
            .filter_map(|m| m.name.split('.').next().map(str::to_string))
            .collect();
        expected.extend(["events".into(), "weave".into(), "notifications".into()]);
        assert!(expected.len() >= 16, "{expected:?}");
        for ns in &expected {
            assert!(is_builtin_namespace(ns), "missing built-in guard for {ns}");
        }
        assert!(!is_builtin_namespace("silk"));
        assert!(!is_builtin_namespace("x-vendor"));
    }

    #[test]
    fn namespace_registry_validates_prefixes_and_rejects_collisions() {
        let mut reg = NamespaceRegistry::default();
        let noop: NamespaceHandler = Arc::new(|_, _| Ok(json!({})));

        for bad in ["", " ", " a", "a ", "a.b", ".a", "a.", ".", "a/b", "1a", "-a", "_a", "Silk", "Node"] {
            let err = reg.register(bad, noop.clone()).unwrap_err();
            assert_eq!(err.code, RpcError::INVALID_PARAMS, "prefix {bad:?}: {err}");
        }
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
            let err = reg.register(builtin, noop.clone()).unwrap_err();
            assert_eq!(err.code, RpcError::REFUSED, "builtin {builtin:?}: {err}");
        }

        for good in ["silk", "x-vendor", "my_ns_2"] {
            reg.register(good, noop.clone()).unwrap();
        }
        assert_eq!(reg.prefixes(), vec!["my_ns_2", "silk", "x-vendor"]);
        let dup = reg.register("silk", noop).unwrap_err();
        assert_eq!(dup.code, RpcError::REFUSED);
    }

    struct MinimalSession;

    impl Session for MinimalSession {
        fn now(&self) -> u64 {
            0
        }
        fn graph(&mut self, f: &mut GraphFn<'_>) -> Result<(), RpcError> {
            let mut eng = Engine::new();
            let mut doc = Document::new(Arc::new(weave_core::kernels::Catalog::builtin()));
            f(&mut eng, &mut doc)
        }
    }

    #[test]
    fn default_session_impl_refuses_custom_namespaces() {
        let mut s = MinimalSession;
        let noop: NamespaceHandler = Arc::new(|_, _| Ok(json!({})));
        let err = s.register_namespace("silk", noop).unwrap_err();
        assert_eq!(err.code, RpcError::UNSUPPORTED);
        assert!(s.namespace_handler("silk").is_none());
        assert!(s.namespaces().is_empty());
    }
}
