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
//!   ([`methods`] lists what it answers, with a JSON Schema per method; the
//!   built-in handlers live in `handlers`, one per method family).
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
pub(crate) mod handlers;
pub mod live_channel;
pub mod mcp;
pub mod methods;
pub mod native;
#[cfg(feature = "plugins")]
mod native_plugins;
#[cfg(feature = "plugins")]
mod plugin_control;
#[cfg(feature = "plugins")]
pub use plugin_control::PluginControlSource;

/// Which interpreter the plugin host's Python workers run with: the app's
/// bundled runtime, one named on the command line, or `$WEAVE_PYTHON`.
#[cfg(feature = "plugins")]
pub mod python {
    pub use weave_provider::process::{bundled_python, python, set_python};
}
pub mod ops;
pub mod server;
pub mod table;
mod work;

use std::collections::{BTreeMap, VecDeque};

use serde_json::{Map, Value as J, json};
use weave_core::document::{DocError, Document, Group, NodeSnapshot, Op};
use weave_core::engine::{Engine, EngineError, Event, NodeId, new_uid};
use weave_core::history::{Coalesce, HistoryEvent, Kind};
use weave_core::node::{NodeState, Role};
use weave_core::value::Value;

pub use methods::{EventSpec, MethodSpec, draft_event_specs, draft_method_specs, method_specs};
use ops::{Fields, OP_KINDS, op_from_json, op_to_json};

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
/// A plugin namespace endpoint that can wait on a worker independent of the session.
pub type PluginRpc =
    std::sync::Arc<dyn Fn(&str, &J, &std::sync::atomic::AtomicBool) -> Result<J, RpcError> + Send + Sync>;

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

/// Undo (`back`) or redo one step of *session*'s history: the open macro is
/// closed first, so the step is the one change the user made, and the document
/// settles afterwards as it does after an edit.
fn history_step<S: Session + ?Sized>(session: &mut S, back: bool) -> Result<bool, RpcError> {
    let now = session.now();
    let mut done = false;
    session.graph(&mut |eng, doc| {
        doc.history_mut().force_close_macro();
        done = if back { doc.undo(eng, now)? } else { doc.redo(eng, now)? };
        Ok(())
    })?;
    session.settle()?;
    Ok(done)
}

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
        history_step(self, true)
    }

    fn redo(&mut self) -> Result<bool, RpcError> {
        history_step(self, false)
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
            if !eng.node(id)?.outputs().iter().any(|(n, _)| n == port) {
                return Err(RpcError::engine(EngineError::NoPort {
                    node: id,
                    port: port.into(),
                    kind: "output",
                }));
            }
            out = if evaluate { eng.request(id, port)? } else { eng.node(id)?.cached(port) };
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
    /// (`weave-declaration-2`).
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

    /// Whether kind *kind* can be placed now (`kind.describe`'s derived
    /// `availability`): `"available"` or `"unavailable: <why>"`. Native
    /// kinds are always available.
    fn kind_availability(&mut self, kind: &str) -> Result<String, RpcError> {
        let _ = kind;
        Ok("available".into())
    }

    /// A dynamic kind's spliced declaration for *facts* (`kind.preview`):
    /// ports and controls for those facts, without placing a node. `None`:
    /// this host cannot build the structure, and the declared ports and
    /// controls stand.
    fn kind_preview(&mut self, kind: &str, facts: &J) -> Result<Option<J>, RpcError> {
        let _ = (kind, facts);
        Ok(None)
    }

    /// The full spec of a new group `uid` of `members`: the canvas's pane
    /// layout. The default holds only what the document reads.
    fn group_spec(&mut self, uid: &str, members: &[String], title: Option<&str>) -> Result<J, RpcError> {
        Ok(json!({"uuid": uid, "members": members, "title": title.unwrap_or("Group")}))
    }

    /// The node icons plugins ship (`kind.icons`, 1.1-draft):
    /// `{"sets": [{"set", "kinds", "icons": {stem: svg}}]}`. A host without a
    /// plugin host has none.
    fn kind_icons(&mut self) -> Result<J, RpcError> {
        Ok(json!({"sets": []}))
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

    /// The `weave-agent-ui/1` surfaces and control kinds the front end draws
    /// natively: a shell that registered `weave-agent-ui` says so before
    /// [`Session::plugins_load`], so the load report names only the
    /// declarations it does not draw as fallbacks (WL328). Until then, every
    /// declared surface is a fallback. A host without a plugin host ignores
    /// it.
    fn set_native_ui(&mut self, surfaces: &[String], controls: &[String]) {
        let _ = (surfaces, controls);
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

    /// What a front end's plugins dialog shows: every set on disk under the
    /// host's roots (loaded, refused, or not loaded, with what it may do and
    /// what it still waits to be allowed), and the catalog's releases.
    ///
    /// Like [`Session::plugins_load_set`] and [`Session::plugins_installer`],
    /// this is no control method: only the program holding the session can
    /// call it, never a client of the API.
    fn plugins_overview(&mut self) -> Result<J, RpcError> {
        Err(no_plugins())
    }

    /// Load set *set* and what it requires, and no other. *allow* is a
    /// person's yes to every capability this one set asks for, recorded in
    /// the grants. It is why this is not a control method: the API never
    /// grants, a person at the window does.
    fn plugins_load_set(&mut self, set: &str, allow: bool) -> Result<J, RpcError> {
        let _ = (set, allow);
        Err(no_plugins())
    }

    /// The download of `plugins.install`, to run off the thread that owns
    /// the session.
    fn plugins_installer(&mut self, id: &str) -> Result<PluginInstall, RpcError> {
        let _ = id;
        Err(no_plugins())
    }

    /// Install a pinned release of the set into the user plugin directory.
    fn plugins_install(&mut self, id: &str) -> Result<J, RpcError> {
        let _ = id;
        Err(no_plugins())
    }

    /// Install the missing prerequisites of a candidate set.
    fn plugins_ensure(&mut self, set: &str) -> Result<J, RpcError> {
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
            for event in eng.events().take_events() {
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
            let uids: Vec<String> = eng
                .graph()
                .node_ids()
                .into_iter()
                .filter_map(|id| eng.node(id).map(|n| n.uid()).ok().map(str::to_string))
                .collect();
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

    fn plugin_rpc(&self, _prefix: &str) -> Option<PluginRpc> {
        None
    }

    #[cfg(feature = "plugins")]
    fn plugin_control_sources(&self) -> Vec<PluginControlSource> {
        Vec::new()
    }

    /// Names of custom namespaces registered on this session, sorted.
    fn namespaces(&self) -> Vec<String> {
        Vec::new()
    }
}

/// One plugin installation, ready to run on any thread
/// ([`Session::plugins_installer`]).
pub type PluginInstall = Box<dyn FnOnce() -> Result<J, RpcError> + Send>;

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
    let uid = |id: &NodeId| eng.node(*id).map(|n| n.uid()).map(str::to_string).ok();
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
    /// What the plugins of this session asked for and are still owed.
    #[cfg(feature = "plugins")]
    plugin_control: plugin_control::PluginControl,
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
            #[cfg(feature = "plugins")]
            plugin_control: Default::default(),
        }
    }

    /// Answer what the session's plugins asked of this host since the last
    /// time (graph edits, questions, calls to other plugins), each within what
    /// its set was granted. [`server::Server::serve`] does it on every tick; a
    /// host without a server (a window over its own session) calls this on
    /// its own, or its plugins wait for answers that never come.
    #[cfg(feature = "plugins")]
    pub fn serve_plugins(&mut self, s: &mut dyn Session) {
        let mut plugins = std::mem::take(&mut self.plugin_control);
        plugins.poll(self, s);
        self.plugin_control = plugins;
    }

    /// Whether `graph.start` has jobs computing now.
    pub fn evaluating(&self) -> bool {
        self.flight.busy()
    }

    pub(crate) fn has_live_work(&self) -> bool {
        self.flight.has_live_work()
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
            let mut event = json!({
                "kind": "node.live",
                "uid": u.uid,
                "run_gen": u.run_gen,
                "displays": displays,
                "progress": u.progress,
                "streams": streams,
            });
            // Chunks a port's cap refused, named by port and counted: out of
            // band, so a reader that needs every chunk knows its stream is
            // short without a marker inside the values themselves (C2), and
            // can show it (N2).
            if !u.truncations.is_empty() {
                let truncated: Vec<J> =
                    u.truncations.iter().map(|t| json!({"port": t.port, "dropped": t.dropped})).collect();
                event["truncated"] = J::Array(truncated);
            }
            self.log_event(event);
        }
    }

    /// Advance active background jobs by draining live updates and finishing
    /// completed jobs. Returns `true` if any live update, start, or finish
    /// occurred. A detached run keeps the flight ticking while it lasts: its
    /// live frames and its ending arrive on the same channel.
    pub fn tick(&mut self, s: &mut dyn Session) -> bool {
        if !self.has_live_work() {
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
        let never = std::sync::atomic::AtomicBool::new(false);
        self.call_cancellable(s, method, params, &never)
    }

    /// Call one method with a caller-owned cancellation token forwarded to
    /// plugin RPC handlers; what it changed joins the event log.
    pub fn call_cancellable(
        &mut self,
        s: &mut dyn Session,
        method: &str,
        params: &J,
        cancelled: &std::sync::atomic::AtomicBool,
    ) -> Result<J, RpcError> {
        s.begin();
        let result = self.dispatch_with_cancel(s, method, params, cancelled);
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

    /// One method call: what this server does not serve is refused, a custom
    /// `<prefix>.*` namespace the session holds answers first, and then the
    /// built-in method the registry holds runs -- after what every request
    /// does before it ([`Control::before`]).
    fn dispatch_with_cancel(
        &mut self,
        s: &mut dyn Session,
        method: &str,
        params: &J,
        cancelled: &std::sync::atomic::AtomicBool,
    ) -> Result<J, RpcError> {
        self.serves(method)?;
        if let Some((prefix, name)) = method.split_once('.')
            && !name.is_empty()
            && let Some(call) = s.plugin_rpc(prefix)
        {
            return call(method, params, cancelled);
        }
        if let Some(reply) = custom_namespace(s, method, params) {
            return reply;
        }
        let p = Fields::of(method, params)?;
        self.before(s, method, &p)?;
        match handlers::get(method) {
            Some(builtin) => (builtin.handler)(self, s, p),
            None => Err(no_method(method, &self.method_names())),
        }
    }

    /// Whether this server serves *method*: the draft revision's methods only
    /// with drafts on (`WEAVE_CONTRACT_DRAFTS=1`, or `Control::with_drafts`).
    fn serves(&self, method: &str) -> Result<(), RpcError> {
        if self.drafts || !handlers::is_draft(method) {
            return Ok(());
        }
        Err(RpcError::new(
            RpcError::METHOD_NOT_FOUND,
            format!(
                "{method} is in {CONTRACT} {DRAFT_REVISION}; this server serves drafts only with \
                 WEAVE_CONTRACT_DRAFTS=1"
            ),
        ))
    }

    /// What every request does before its handler runs. A blocking evaluation
    /// and the node calls wait for the jobs `graph.start` has out to land, and
    /// then for the runs computing elsewhere above the nodes they name, whose
    /// outputs would otherwise not be there yet. A load starts the flight over,
    /// because the graph it went with is gone; and any edit lets the nodes that
    /// failed in the background run again.
    fn before(&mut self, s: &mut dyn Session, method: &str, p: &Fields<'_>) -> Result<(), RpcError> {
        let pre = handlers::pre_dispatch(method);
        if pre.land {
            self.land(s)?;
        }
        if let Some(above) = pre.above {
            let uids = match above(p)? {
                handlers::WaitAbove::Everywhere => None,
                handlers::WaitAbove::Above(uids) => Some(uids),
            };
            self.await_detached(s, uids.as_deref(), method)?;
        }
        if pre.restart {
            self.flight.reset();
        }
        if method != "graph.start" && methods::is_mutating(method, self.drafts) {
            self.flight.edited();
        }
        Ok(())
    }
}

/// A `<prefix>.*` method a custom namespace the session registered answers
/// (`silk.decisions.list` to the handler registered for `silk`); `None` when
/// the prefix has none, and the built-in table is asked instead.
fn custom_namespace(s: &mut dyn Session, method: &str, params: &J) -> Option<Result<J, RpcError>> {
    let (prefix, submethod) = method.split_once('.')?;
    if submethod.is_empty() {
        return None;
    }
    let handler = s.namespace_handler(prefix)?;
    Some(handler(submethod, params))
}

/// No built-in method of that name: the error names the methods this server
/// serves, as it always has.
fn no_method(method: &str, served: &[&'static str]) -> RpcError {
    RpcError::new(RpcError::METHOD_NOT_FOUND, format!("no method {method:?}"))
        .with_data(json!({"methods": served}))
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

    #[test]
    fn call_cancellable_forwards_cancel_flag_to_plugin_rpc() {
        use std::sync::atomic::{AtomicBool, Ordering};

        struct RpcSession;
        impl Session for RpcSession {
            fn now(&self) -> u64 {
                0
            }
            fn graph(&mut self, f: &mut GraphFn<'_>) -> Result<(), RpcError> {
                let mut eng = Engine::new();
                let mut doc = Document::new(Arc::new(weave_core::kernels::Catalog::builtin()));
                f(&mut eng, &mut doc)
            }
            fn plugin_rpc(&self, prefix: &str) -> Option<PluginRpc> {
                (prefix == "demo").then(|| {
                    Arc::new(|method: &str, _params: &J, cancelled: &AtomicBool| {
                        Ok(json!({"method": method, "cancelled": cancelled.load(Ordering::Acquire)}))
                    }) as PluginRpc
                })
            }
        }

        let mut c = Control::new();
        let mut s = RpcSession;
        let flag = AtomicBool::new(false);
        let active = c.call_cancellable(&mut s, "demo.ping", &json!({}), &flag).unwrap();
        assert_eq!(active, json!({"method": "demo.ping", "cancelled": false}));
        flag.store(true, Ordering::Release);
        let cancelled = c.call_cancellable(&mut s, "demo.ping", &json!({}), &flag).unwrap();
        assert_eq!(cancelled, json!({"method": "demo.ping", "cancelled": true}));
    }
}
