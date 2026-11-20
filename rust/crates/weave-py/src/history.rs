// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `weave_rs.History`: the undo state machine of `weave_core::history`
//! over Python command objects -- and, on an engine, over the
//! document's native ops as well (R5d).
//!
//! This is the bridge for R5: the Qt canvas keeps its `UndoCommand`
//! classes (they act on `QGraphicsItem`s), while *when* a macro closes,
//! what merges, what is dropped or deferred during a restore and what the
//! revision is are decided here. A recorded command is both the forward
//! and the inverse operation of its change; the caller knows from the
//! direction whether to call `.undo()` or `.redo()` on what `undo()` /
//! `redo()` hand back.
//!
//! When two changes merge (a slider drag inside the window, a coalescing
//! run), the change keeps the *first* command as its inverse and takes
//! the *latest* one as its forward operation. `entries()` reports both,
//! so a host can show one command per change (`inverse.mergeWith(forward)`
//! is what the Python manager did in place).

//! **On an engine** (`History.on_engine(engine)`, R5d) the history is the
//! history of a `weave_core::document::Document` over that engine, and an
//! entry can mix the host's commands with native ops: the document's
//! `Op`s, handed to Python as `DocOp` handles and applied with
//! `history.apply(op)`. A Python command is an `Op::Host` either way.

use std::ops::{Deref, DerefMut};
use std::sync::{Arc, Mutex, MutexGuard};

use pyo3::exceptions::{PyRuntimeError, PyValueError};
use pyo3::prelude::*;
use weave_core::document::{Document as CoreDocument, Group, HostOp, NodeMeta, NodeSnapshot, Op};
use weave_core::history::{Change, Entry, History as CoreHistory, HistoryConfig, Kind};
use weave_core::node::NodeState;
use weave_core::value::Value;

use crate::convert::{to_py, to_value};
use crate::doc::{doc_err, history_event_py, parse_coalesce, pushed_name, HostFactory};
use crate::Engine;

fn parse_kind(kind: &str, node: Option<String>, name: Option<String>, coalesce: &str) -> PyResult<Kind> {
    match kind {
        "value" => {
            let (Some(node), Some(name)) = (node, name) else {
                return Err(PyValueError::new_err("a 'value' change needs node and name"));
            };
            Ok(Kind::Value { node, name, coalesce: parse_coalesce(coalesce)? })
        }
        "structure" => Ok(Kind::Structure),
        "ui" => Ok(Kind::Ui),
        other => {
            Err(PyValueError::new_err(format!("kind must be 'value', 'structure' or 'ui', not {other:?}")))
        }
    }
}

/// A host command as a change: one `Op::Host` pair over the same object.
fn change(py: Python<'_>, cmd: Py<PyAny>, label: String, kind: Kind) -> Change<Op> {
    let (forward, inverse) = HostOp::pair(to_value(cmd.bind(py)), Vec::new());
    Change { label, kind, forward: vec![forward], inverse: vec![inverse] }
}

/// An op as Python sees it: a host command is its own object, a native op
/// a [`DocOp`] handle.
fn op_py(py: Python<'_>, op: &Op) -> PyResult<Py<PyAny>> {
    match op {
        Op::Host(host) => to_py(py, &host.payload),
        native => Ok(Py::new(py, DocOp { op: native.clone() })?.into_any()),
    }
}

fn ops_py(py: Python<'_>, ops: Vec<Op>) -> PyResult<Vec<Py<PyAny>>> {
    ops.iter().map(|o| op_py(py, o)).collect()
}

type EntryView = (String, Vec<(Py<PyAny>, Py<PyAny>)>);

/// `((x, y), (w, h) | None, minimized)`.
type MetaTuple = ((f64, f64), Option<(f64, f64)>, bool);

/// One `(inverse, forward)` pair per change: a host change as its command
/// (both ops are that one object), a native change as two lists holding
/// every op of the change, so a view can describe all of it.
fn entry_py(py: Python<'_>, e: &Entry<Op>) -> PyResult<EntryView> {
    let mut pairs = Vec::new();
    for c in &e.changes {
        let (Some(inv), Some(fwd)) = (c.inverse.first(), c.forward.first()) else { continue };
        if matches!(fwd, Op::Host(_)) {
            pairs.push((op_py(py, inv)?, op_py(py, fwd)?));
        } else {
            let inverse = pyo3::types::PyList::new(py, ops_py(py, c.inverse.clone())?)?;
            let forward = pyo3::types::PyList::new(py, ops_py(py, c.forward.clone())?)?;
            pairs.push((inverse.into_any().unbind(), forward.into_any().unbind()));
        }
    }
    Ok((e.label.clone(), pairs))
}

/// A native document op, as the host's undo loop sees it (R5d).
/// A group from a Python spec (a `GroupSpec.to_dict()` dict).
pub(crate) fn group_of_py(spec: &Bound<'_, PyAny>) -> PyResult<Group> {
    let json = crate::convert::deep_native(spec)?
        .to_json()
        .ok_or_else(|| PyValueError::new_err("a group spec must be plain JSON data"))?;
    Group::from_spec(json).map_err(doc_err)
}

/// A group spec as a Python dict.
pub(crate) fn spec_py(py: Python<'_>, spec: &serde_json::Value) -> PyResult<Py<PyAny>> {
    to_py(py, &Value::from_json(spec))
}

#[pyclass(module = "weave_rs", frozen)]
pub struct DocOp {
    pub(crate) op: Op,
}

#[pymethods]
impl DocOp {
    /// `"add_node"`, `"remove_node"`, `"connect"`, `"disconnect"`,
    /// `"set_param"`, `"set_title"`, `"set_state"`, `"set_meta"`,
    /// `"set_color"`, `"add_port"` or `"remove_port"`.
    #[getter]
    fn kind(&self) -> &'static str {
        match &self.op {
            Op::AddNode(_) => "add_node",
            Op::RemoveNode { .. } => "remove_node",
            Op::Connect { .. } => "connect",
            Op::Disconnect { .. } => "disconnect",
            Op::SetParam { .. } => "set_param",
            Op::SetTitle { .. } => "set_title",
            Op::SetState { .. } => "set_state",
            Op::SetMeta { .. } => "set_meta",
            Op::SetColor { .. } => "set_color",
            Op::AddPort { .. } => "add_port",
            Op::RemovePort { .. } => "remove_port",
            Op::AddGroup(_) => "add_group",
            Op::RemoveGroup { .. } => "remove_group",
            Op::Host(_) => "host",
        }
    }

    /// Set parameter `name` of node `uid` to `value`.
    #[staticmethod]
    fn set_param(uid: String, name: String, value: Bound<'_, PyAny>) -> Self {
        DocOp { op: Op::SetParam { uid, name, value: to_value(&value) } }
    }

    /// Wire `src.output` into `dst.input`.
    #[staticmethod]
    fn connect(src: String, output: String, dst: String, input: String) -> Self {
        DocOp { op: Op::Connect { src, output, dst, input } }
    }

    /// Cut the wire into `dst.input`.
    #[staticmethod]
    fn disconnect(dst: String, input: String) -> Self {
        DocOp { op: Op::Disconnect { dst, input } }
    }

    #[staticmethod]
    fn set_title(uid: String, title: String) -> Self {
        DocOp { op: Op::SetTitle { uid, title } }
    }

    /// `state`: `"NORMAL"`, `"PASSTHROUGH"`, `"DISABLED"`, ...
    #[staticmethod]
    fn set_state(uid: String, state: &str) -> PyResult<Self> {
        let state = NodeState::parse(state)
            .ok_or_else(|| PyValueError::new_err(format!("unknown state {state:?}")))?;
        Ok(DocOp { op: Op::SetState { uid, state } })
    }

    /// The node's whole layout: position, size (`None`: leave it) and
    /// whether it is minimized.
    #[staticmethod]
    #[pyo3(signature = (uid, pos, size=None, minimized=false))]
    fn set_meta(uid: String, pos: (f64, f64), size: Option<(f64, f64)>, minimized: bool) -> Self {
        // The colour is not layout: the document keeps the node's.
        DocOp { op: Op::SetMeta { uid, meta: NodeMeta { pos, size, minimized, color: None, ..Default::default() } } }
    }

    /// The node's header colour: a palette position, or `None` for the
    /// theme's default (R5d-7).
    #[staticmethod]
    #[pyo3(signature = (uid, color=None))]
    fn set_color(uid: String, color: Option<i64>) -> Self {
        DocOp { op: Op::SetColor { uid, color } }
    }

    /// The colour a `set_color` op sets, or an `add_node` op carries.
    #[getter]
    fn color(&self) -> Option<i64> {
        match &self.op {
            Op::SetColor { color, .. } => *color,
            Op::AddNode(snap) => snap.meta.color,
            _ => None,
        }
    }

    /// `(src, output, dst, input)` of a `connect` op; `(None, None, dst,
    /// input)` of a `disconnect` op.
    #[getter]
    fn connection(&self) -> Option<(Option<String>, Option<String>, String, String)> {
        match &self.op {
            Op::Connect { src, output, dst, input } => {
                Some((Some(src.clone()), Some(output.clone()), dst.clone(), input.clone()))
            }
            Op::Disconnect { dst, input } => Some((None, None, dst.clone(), input.clone())),
            _ => None,
        }
    }

    /// A node of `class_name` with uid `uid`, as a snapshot: the host's
    /// own `state` (opaque to the document, handed back to the factory's
    /// kernel), its title, layout and node state (R5d-6).
    #[staticmethod]
    #[pyo3(signature = (uid, class_name, title=String::new(), state=None, pos=(0.0, 0.0), size=None,
                        minimized=false, node_state="NORMAL", color=None))]
    #[allow(clippy::too_many_arguments)]
    fn add_node(
        py: Python<'_>,
        uid: String,
        class_name: String,
        title: String,
        state: Option<Py<PyAny>>,
        pos: (f64, f64),
        size: Option<(f64, f64)>,
        minimized: bool,
        node_state: &str,
        color: Option<i64>,
    ) -> PyResult<Self> {
        let node_state = NodeState::parse(node_state)
            .ok_or_else(|| PyValueError::new_err(format!("unknown state {node_state:?}")))?;
        let kernel_state = state.map(|s| to_value(s.bind(py))).unwrap_or(Value::None);
        Ok(DocOp {
            op: Op::AddNode(Box::new(NodeSnapshot {
                uid,
                class_name,
                title,
                params: Vec::new(),
                kernel_state,
                state: node_state,
                meta: NodeMeta { pos, size, minimized, color, ..Default::default() },
                facts: Value::None,
            })),
        })
    }

    #[staticmethod]
    fn remove_node(uid: String) -> Self {
        DocOp { op: Op::RemoveNode { uid } }
    }

    /// A group made from its spec (`GroupSpec.to_dict()`), C2.
    #[staticmethod]
    fn add_group(spec: Bound<'_, PyAny>) -> PyResult<Self> {
        Ok(DocOp { op: Op::AddGroup(Box::new(group_of_py(&spec)?)) })
    }

    /// The group `uid` dissolved.
    #[staticmethod]
    fn remove_group(uid: String) -> Self {
        DocOp { op: Op::RemoveGroup { uid } }
    }

    /// The spec an `add_group` op makes (a dict).
    #[getter]
    fn spec(&self, py: Python<'_>) -> PyResult<Option<Py<PyAny>>> {
        match &self.op {
            Op::AddGroup(group) => Ok(Some(spec_py(py, &group.spec)?)),
            _ => Ok(None),
        }
    }

    /// The class an `add_node` op makes.
    #[getter]
    fn class_name(&self) -> Option<String> {
        match &self.op {
            Op::AddNode(snap) => Some(snap.class_name.clone()),
            _ => None,
        }
    }

    /// The host's state an `add_node` op carries.
    #[getter]
    fn node_state(&self, py: Python<'_>) -> PyResult<Option<Py<PyAny>>> {
        match &self.op {
            Op::AddNode(snap) => Ok(Some(to_py(py, &snap.kernel_state)?)),
            _ => Ok(None),
        }
    }

    /// Add a port at the end of its side.
    #[staticmethod]
    #[pyo3(signature = (uid, name, datatype, output=false, description=String::new()))]
    fn add_port(uid: String, name: String, datatype: String, output: bool, description: String) -> Self {
        DocOp { op: Op::AddPort { uid, name, datatype, output, description } }
    }

    /// Remove a port and its wires.
    #[staticmethod]
    #[pyo3(signature = (uid, name, output=false, description=String::new()))]
    fn remove_port(uid: String, name: String, output: bool, description: String) -> Self {
        DocOp { op: Op::RemovePort { uid, name, output, description } }
    }

    /// `(name, datatype | None, output, description)` of a port op.
    #[getter]
    fn port(&self) -> Option<(String, Option<String>, bool, String)> {
        match &self.op {
            Op::AddPort { name, datatype, output, description, .. } => {
                Some((name.clone(), Some(datatype.clone()), *output, description.clone()))
            }
            Op::RemovePort { name, output, description, .. } => {
                Some((name.clone(), None, *output, description.clone()))
            }
            _ => None,
        }
    }

    /// The title a `set_title` op sets, or an `add_node` op's node has.
    #[getter]
    fn title(&self) -> Option<String> {
        match &self.op {
            Op::SetTitle { title, .. } => Some(title.clone()),
            Op::AddNode(snap) => Some(snap.title.clone()),
            _ => None,
        }
    }

    /// The state a `set_state` op sets, by name.
    #[getter]
    fn state(&self) -> Option<&'static str> {
        match &self.op {
            Op::SetState { state, .. } => Some(state.name()),
            _ => None,
        }
    }

    /// `((x, y), (w, h) | None, minimized)` of a `set_meta` op.
    #[getter]
    fn meta(&self) -> Option<MetaTuple> {
        match &self.op {
            Op::SetMeta { meta, .. } => Some((meta.pos, meta.size, meta.minimized)),
            Op::AddNode(snap) => Some((snap.meta.pos, snap.meta.size, snap.meta.minimized)),
            _ => None,
        }
    }

    /// The node of a parameter, title or state op (`None` otherwise).
    #[getter]
    fn uid(&self) -> Option<String> {
        match &self.op {
            Op::SetParam { uid, .. }
            | Op::SetTitle { uid, .. }
            | Op::SetState { uid, .. }
            | Op::SetMeta { uid, .. }
            | Op::SetColor { uid, .. }
            | Op::AddPort { uid, .. }
            | Op::RemovePort { uid, .. }
            | Op::RemoveNode { uid }
            | Op::RemoveGroup { uid } => Some(uid.clone()),
            Op::AddNode(snap) => Some(snap.uid.clone()),
            Op::AddGroup(group) => Some(group.uid.clone()),
            _ => None,
        }
    }

    /// The parameter a `set_param` op sets.
    #[getter]
    fn name(&self) -> Option<String> {
        match &self.op {
            Op::SetParam { name, .. } => Some(name.clone()),
            _ => None,
        }
    }

    /// The value a `set_param` op sets.
    #[getter]
    fn value(&self, py: Python<'_>) -> PyResult<Option<Py<PyAny>>> {
        match &self.op {
            Op::SetParam { value, .. } => Ok(Some(to_py(py, value)?)),
            _ => Ok(None),
        }
    }

    /// The nodes the op touches (what a scoped fence waits for).
    fn get_affected_node_uuids(&self) -> std::collections::HashSet<String> {
        self.op.node_uids().into_iter().map(str::to_string).collect()
    }

    fn __repr__(&self) -> String {
        format!("DocOp({:?})", self.op)
    }
}

/// Where the history lives: on its own, or as a document's over an engine.
enum Store {
    Plain(Box<CoreHistory<Op>>),
    Document { doc: Box<CoreDocument>, engine: Py<Engine> },
}

/// The history, whichever store holds it.
struct HistoryGuard<'a>(MutexGuard<'a, Store>);

impl Deref for HistoryGuard<'_> {
    type Target = CoreHistory<Op>;
    fn deref(&self) -> &CoreHistory<Op> {
        match &*self.0 {
            Store::Plain(h) => h,
            Store::Document { doc, .. } => doc.history(),
        }
    }
}

impl DerefMut for HistoryGuard<'_> {
    fn deref_mut(&mut self) -> &mut CoreHistory<Op> {
        match &mut *self.0 {
            Store::Plain(h) => h,
            Store::Document { doc, .. } => doc.history_mut(),
        }
    }
}

fn config(
    max_steps: usize,
    merge_window_ms: u64,
    stable_ticks: u32,
    fence_budget_ms: u64,
    fence_hard_limit_ms: u64,
    min_busy_ticks: u32,
) -> HistoryConfig {
    HistoryConfig {
        max_steps,
        merge_window_ms,
        stable_ticks,
        fence_budget_ms,
        fence_hard_limit_ms,
        min_busy_ticks,
    }
}

/// The undo history of a host that applies its own commands.
#[pyclass(module = "weave_rs")]
pub struct History {
    inner: Mutex<Store>,
}

impl History {
    /// Run `f` on the document this history is on.
    fn document_mut<R>(&self, f: impl FnOnce(&mut CoreDocument) -> R) -> PyResult<R> {
        let mut store = self.inner.lock().map_err(|_| PyRuntimeError::new_err("history poisoned"))?;
        let Store::Document { doc, .. } = &mut *store else {
            return Err(PyRuntimeError::new_err("groups need a history on an engine"));
        };
        Ok(f(doc))
    }

    fn h(&self) -> PyResult<HistoryGuard<'_>> {
        self.inner.lock().map(HistoryGuard).map_err(|_| PyRuntimeError::new_err("history poisoned"))
    }

    /// Run `f` on this history's document and its engine (both locked):
    /// what `weave_rs.Bindings` needs to serve surfaces on a canvas
    /// whose document lives here (R5e).
    pub(crate) fn with_document<R>(
        &self,
        py: Python<'_>,
        f: impl FnOnce(&mut CoreDocument, &mut weave_core::engine::Engine) -> PyResult<R>,
    ) -> PyResult<R> {
        let mut store = self.inner.lock().map_err(|_| PyRuntimeError::new_err("history poisoned"))?;
        let Store::Document { doc, engine } = &mut *store else {
            return Err(PyRuntimeError::new_err("bindings need a history on an engine"));
        };
        let engine = engine.clone_ref(py);
        let engine = engine.borrow(py);
        let mut eng = engine.lock()?;
        f(doc, &mut eng)
    }
}

#[pymethods]
impl History {
    #[new]
    #[pyo3(signature = (max_steps=100, merge_window_ms=600, stable_ticks=2, fence_budget_ms=10_000,
                        fence_hard_limit_ms=120_000, min_busy_ticks=3))]
    fn new(
        max_steps: usize,
        merge_window_ms: u64,
        stable_ticks: u32,
        fence_budget_ms: u64,
        fence_hard_limit_ms: u64,
        min_busy_ticks: u32,
    ) -> Self {
        let cfg = config(
            max_steps,
            merge_window_ms,
            stable_ticks,
            fence_budget_ms,
            fence_hard_limit_ms,
            min_busy_ticks,
        );
        History { inner: Mutex::new(Store::Plain(Box::new(CoreHistory::new(cfg)))) }
    }

    /// A history that is the document history of `engine` (R5d): entries
    /// can hold native ops, which `apply` applies there. `factory` builds
    /// a removed node's kernel again, as for `Document`.
    #[staticmethod]
    #[pyo3(signature = (engine, factory=None, max_steps=100, merge_window_ms=600, stable_ticks=2,
                        fence_budget_ms=10_000, fence_hard_limit_ms=120_000, min_busy_ticks=3))]
    #[allow(clippy::too_many_arguments)]
    fn on_engine(
        engine: Py<Engine>,
        factory: Option<Py<PyAny>>,
        max_steps: usize,
        merge_window_ms: u64,
        stable_ticks: u32,
        fence_budget_ms: u64,
        fence_hard_limit_ms: u64,
        min_busy_ticks: u32,
    ) -> Self {
        let cfg = config(
            max_steps,
            merge_window_ms,
            stable_ticks,
            fence_budget_ms,
            fence_hard_limit_ms,
            min_busy_ticks,
        );
        let doc = CoreDocument::with_config(Arc::new(HostFactory { python: factory }), cfg);
        History { inner: Mutex::new(Store::Document { doc: Box::new(doc), engine }) }
    }

    /// Tell the document where a node is, without recording it: the layout
    /// before an edit the host is about to record (R5d-4).
    #[pyo3(signature = (uid, pos, size=None, minimized=false))]
    fn set_meta_quiet(
        &self,
        uid: &str,
        pos: (f64, f64),
        size: Option<(f64, f64)>,
        minimized: bool,
    ) -> PyResult<()> {
        let mut store = self.inner.lock().map_err(|_| PyRuntimeError::new_err("history poisoned"))?;
        let Store::Document { doc, .. } = &mut *store else {
            return Err(PyRuntimeError::new_err("layout needs a history on an engine"));
        };
        doc.set_meta_quiet(uid, NodeMeta { pos, size, minimized, color: None, ..Default::default() });
        Ok(())
    }

    /// Tell the document a node's header colour, without recording it
    /// (before a colour edit the host records, or a save).
    #[pyo3(signature = (uid, color=None))]
    fn set_color_quiet(&self, uid: &str, color: Option<i64>) -> PyResult<()> {
        let mut store = self.inner.lock().map_err(|_| PyRuntimeError::new_err("history poisoned"))?;
        let Store::Document { doc, .. } = &mut *store else {
            return Err(PyRuntimeError::new_err("layout needs a history on an engine"));
        };
        doc.set_color_quiet(uid, color);
        Ok(())
    }

    /// Put a group's current spec in the document without recording it
    /// (before a save, or before recording a change of it), C2.
    fn set_group_quiet(&self, spec: Bound<'_, PyAny>) -> PyResult<()> {
        let group = group_of_py(&spec)?;
        self.document_mut(|doc| doc.set_group_quiet(group))
    }

    /// Forget a group without recording it.
    fn drop_group_quiet(&self, uid: &str) -> PyResult<bool> {
        self.document_mut(|doc| doc.drop_group_quiet(uid).is_some())
    }

    /// Make the document's groups exactly these specs, without recording
    /// it (a host syncing what it shows before a save).
    fn set_groups_quiet(&self, specs: Vec<Bound<'_, PyAny>>) -> PyResult<()> {
        let groups = specs.iter().map(group_of_py).collect::<PyResult<Vec<_>>>()?;
        self.document_mut(|doc| doc.set_groups_quiet(groups))
    }

    /// The document's group specs, in the order they were made.
    fn groups(&self, py: Python<'_>) -> PyResult<Vec<Py<PyAny>>> {
        let specs: Vec<serde_json::Value> =
            self.document_mut(|doc| doc.groups().map(|g| g.spec.clone()).collect())?;
        specs.iter().map(|s| spec_py(py, s)).collect()
    }

    /// The document as a session file (C1): `sections` is the host's own
    /// part as JSON text. Returns the session's text.
    #[pyo3(signature = (sections="{}"))]
    fn save_session(&self, py: Python<'_>, sections: &str) -> PyResult<String> {
        self.with_document(py, |doc, eng| crate::doc::save_session(doc, eng, sections))
    }

    /// Load a session file into this history's engine: engine nodes first,
    /// through the factory (the canvas then binds its views by uid). The
    /// history is cleared and clean. Returns `{"nodes": [{"uid", "class",
    /// "placeholder"}], "dropped_wires": [...], "sections": <JSON text>}`.
    fn load_session<'py>(&self, py: Python<'py>, text: &str) -> PyResult<Bound<'py, pyo3::types::PyDict>> {
        let loaded = self.with_document(py, |doc, eng| crate::doc::load_session(doc, eng, text))?;
        crate::doc::loaded_dict(py, loaded)
    }

    /// The uids of the document's ghosts (nodes standing in for a class
    /// the session lacks), in engine order.
    fn placeholders(&self, py: Python<'_>) -> PyResult<Vec<String>> {
        self.with_document(py, |doc, eng| Ok(doc.placeholders(eng)))
    }

    /// Bind every ghost whose class the factory has now (P2), in place:
    /// `{"bound", "missing", "failed"}`. Not an undo step. The canvas then
    /// rebuilds those nodes' views from their records.
    fn reconcile<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, pyo3::types::PyDict>> {
        let done = self.with_document(py, |doc, eng| {
            doc.reconcile(eng).map_err(|e| PyValueError::new_err(e.to_string()))
        })?;
        crate::doc::reconciled_dict(py, done)
    }

    /// Whether this history is a document's, over an engine.
    #[getter]
    fn on_document(&self) -> PyResult<bool> {
        let store = self.inner.lock().map_err(|_| PyRuntimeError::new_err("history poisoned"))?;
        Ok(matches!(&*store, Store::Document { .. }))
    }

    /// Apply a native op handed back by `undo()` / `redo()` (R5d). The
    /// engine is locked for this op only: host commands run between ops,
    /// never under the lock.
    fn apply(&self, py: Python<'_>, op: &DocOp) -> PyResult<()> {
        let mut store = self.inner.lock().map_err(|_| PyRuntimeError::new_err("history poisoned"))?;
        let Store::Document { doc, engine } = &mut *store else {
            return Err(PyRuntimeError::new_err("a native op needs a history on an engine"));
        };
        let engine = engine.clone_ref(py);
        let engine = engine.borrow(py);
        let mut eng = engine.lock()?;
        doc.apply_native(&mut eng, &op.op).map_err(doc_err)
    }

    /// Apply a native op and return the ops that undo it (a host that
    /// applies an edit op by op, showing each, then records it with
    /// `record`).
    fn apply_inverse(&self, py: Python<'_>, op: &DocOp) -> PyResult<Vec<DocOp>> {
        let mut store = self.inner.lock().map_err(|_| PyRuntimeError::new_err("history poisoned"))?;
        let Store::Document { doc, engine } = &mut *store else {
            return Err(PyRuntimeError::new_err("a native op needs a history on an engine"));
        };
        let engine = engine.clone_ref(py);
        let engine = engine.borrow(py);
        let mut eng = engine.lock()?;
        let inverse = doc.apply(&mut eng, &op.op).map_err(doc_err)?;
        Ok(inverse.into_iter().map(|op| DocOp { op }).collect())
    }

    /// Record a change the host has already made, with both directions
    /// given (R5d-6): `forward` redoes it, `inverse` undoes it. Nothing is
    /// applied. For an edit the host made itself and can describe fully --
    /// adding or removing a canvas node -- instead of rewinding the engine.
    #[pyo3(signature = (forward, inverse, label, kind="structure", node=None, name=None,
                        coalesce="window", now=0))]
    #[allow(clippy::too_many_arguments)]
    fn record(
        &self,
        forward: Vec<PyRef<'_, DocOp>>,
        inverse: Vec<PyRef<'_, DocOp>>,
        label: String,
        kind: &str,
        node: Option<String>,
        name: Option<String>,
        coalesce: &str,
        now: u64,
    ) -> PyResult<&'static str> {
        let kind = parse_kind(kind, node, name, coalesce)?;
        let change = Change {
            label,
            kind,
            forward: forward.iter().map(|o| o.op.clone()).collect(),
            inverse: inverse.iter().map(|o| o.op.clone()).collect(),
        };
        Ok(pushed_name(self.h()?.push(change, now)))
    }

    /// Apply native ops and record them as one change (R5d): what a
    /// command that has moved to the document does instead of `push`.
    /// Ops are built with the `DocOp` constructors.
    #[pyo3(signature = (ops, label, kind="structure", node=None, name=None, coalesce="window", now=0))]
    #[allow(clippy::too_many_arguments)]
    fn edit(
        &self,
        py: Python<'_>,
        ops: Vec<PyRef<'_, DocOp>>,
        label: String,
        kind: &str,
        node: Option<String>,
        name: Option<String>,
        coalesce: &str,
        now: u64,
    ) -> PyResult<&'static str> {
        let kind = parse_kind(kind, node, name, coalesce)?;
        let ops: Vec<Op> = ops.iter().map(|o| o.op.clone()).collect();
        let mut store = self.inner.lock().map_err(|_| PyRuntimeError::new_err("history poisoned"))?;
        let Store::Document { doc, engine } = &mut *store else {
            return Err(PyRuntimeError::new_err("native ops need a history on an engine"));
        };
        let engine = engine.clone_ref(py);
        let engine = engine.borrow(py);
        let mut eng = engine.lock()?;
        let pushed = doc.edit(&mut eng, &label, kind, ops, now).map_err(doc_err)?;
        Ok(pushed_name(pushed))
    }

    /// Record an applied command. `kind` is `"value"` (with `node`,
    /// `name` and `coalesce`: `"window"`, `"run"` or `"run_break"`),
    /// `"structure"` or `"ui"` (cannot start an evaluation). Returns
    /// `"collected"`, `"merged"`, `"dropped"` or `"deferred"`.
    #[pyo3(signature = (cmd, label, kind="structure", node=None, name=None, coalesce="window", now=0))]
    #[allow(clippy::too_many_arguments)]
    fn push(
        &self,
        cmd: Py<PyAny>,
        label: String,
        kind: &str,
        node: Option<String>,
        name: Option<String>,
        coalesce: &str,
        now: u64,
    ) -> PyResult<&'static str> {
        let kind = parse_kind(kind, node, name, coalesce)?;
        let c = Python::attach(|py| change(py, cmd, label, kind));
        Ok(pushed_name(self.h()?.push(c, now)))
    }

    /// Put an already-applied command on top of the undo stack without a
    /// new revision (seeding a stack; the legacy `_undo_stack.append`).
    #[pyo3(signature = (cmd, label, kind="structure", node=None, name=None, coalesce="window"))]
    fn inject(
        &self,
        cmd: Py<PyAny>,
        label: String,
        kind: &str,
        node: Option<String>,
        name: Option<String>,
        coalesce: &str,
    ) -> PyResult<()> {
        let kind = parse_kind(kind, node, name, coalesce)?;
        let c = Python::attach(|py| change(py, cmd, label.clone(), kind));
        self.h()?.inject(Entry { label, changes: vec![c] });
        Ok(())
    }

    fn begin_macro(&self, label: &str) -> PyResult<()> {
        self.h()?.begin_macro(label);
        Ok(())
    }

    fn end_macro(&self) -> PyResult<()> {
        self.h()?.end_macro();
        Ok(())
    }

    fn force_close_macro(&self) -> PyResult<()> {
        self.h()?.force_close_macro();
        Ok(())
    }

    fn close_merge_window(&self) -> PyResult<()> {
        self.h()?.close_merge_window();
        Ok(())
    }

    /// One step of the clock: `fence` evaluations are in flight.
    #[pyo3(signature = (now, fence=0))]
    fn tick(&self, now: u64, fence: usize) -> PyResult<()> {
        self.h()?.tick(now, fence);
        Ok(())
    }

    /// The commands to call `.undo()` on, in order; `None` if there is
    /// nothing to undo. Call `undo_failed()` if applying them fails.
    #[pyo3(signature = (now=0))]
    fn undo(&self, py: Python<'_>, now: u64) -> PyResult<Option<Vec<Py<PyAny>>>> {
        let ops = self.h()?.undo(now);
        ops.map(|ops| ops_py(py, ops)).transpose()
    }

    /// The commands to call `.redo()` on, in order.
    #[pyo3(signature = (now=0))]
    fn redo(&self, py: Python<'_>, now: u64) -> PyResult<Option<Vec<Py<PyAny>>>> {
        let ops = self.h()?.redo(now);
        ops.map(|ops| ops_py(py, ops)).transpose()
    }

    fn undo_failed(&self) -> PyResult<()> {
        self.h()?.undo_failed();
        Ok(())
    }

    fn redo_failed(&self) -> PyResult<()> {
        self.h()?.redo_failed();
        Ok(())
    }

    /// Undo (or redo) entries, oldest first: `(label, [(inverse, forward)])`
    /// with one pair per change.
    #[pyo3(signature = (redo=false))]
    fn entries(&self, py: Python<'_>, redo: bool) -> PyResult<Vec<EntryView>> {
        let h = self.h()?;
        if redo {
            h.redo_entries().map(|e| entry_py(py, e)).collect()
        } else {
            h.undo_entries().map(|e| entry_py(py, e)).collect()
        }
    }

    /// Every command the history is waiting on the fence for: the open
    /// macro's and the one being undone or redone (to scope the fence).
    fn pending_ops(&self, py: Python<'_>) -> PyResult<Vec<Py<PyAny>>> {
        let h = self.h()?;
        let mut out: Vec<Py<PyAny>> = Vec::new();
        for op in h.pending_ops() {
            let obj = op_py(py, op)?;
            // A host command is both ops of its change: list it once.
            if !out.iter().any(|o| o.is(&obj)) {
                out.push(obj);
            }
        }
        Ok(out)
    }

    /// Structural commands waiting for a restore to settle.
    fn deferred(&self, py: Python<'_>) -> PyResult<Vec<Py<PyAny>>> {
        let h = self.h()?;
        h.deferred().iter().filter_map(|c| c.forward.first()).map(|op| op_py(py, op)).collect()
    }

    fn mark_clean(&self) -> PyResult<()> {
        self.h()?.mark_clean();
        Ok(())
    }

    fn mark_dirty(&self) -> PyResult<()> {
        self.h()?.mark_dirty();
        Ok(())
    }

    fn clear(&self) -> PyResult<()> {
        self.h()?.clear();
        Ok(())
    }

    /// `[("changed", revision, dirty) | ("macro_closed", label, n, forced)
    /// | ("restore_settled", replayed, forced)]`.
    fn take_events(&self, py: Python<'_>) -> PyResult<Vec<Py<PyAny>>> {
        let events = self.h()?.take_events();
        events.into_iter().map(|e| history_event_py(py, e)).collect()
    }

    #[getter]
    fn fence_budget_ms(&self) -> PyResult<u64> {
        Ok(self.h()?.config().fence_budget_ms)
    }

    #[setter]
    fn set_fence_budget_ms(&self, ms: u64) -> PyResult<()> {
        self.h()?.set_fence_budget_ms(ms);
        Ok(())
    }

    #[getter]
    fn fence_hard_limit_ms(&self) -> PyResult<u64> {
        Ok(self.h()?.config().fence_hard_limit_ms)
    }

    #[getter]
    fn max_steps(&self) -> PyResult<usize> {
        Ok(self.h()?.config().max_steps)
    }

    #[getter]
    fn can_undo(&self) -> PyResult<bool> {
        Ok(self.h()?.can_undo())
    }

    #[getter]
    fn can_redo(&self) -> PyResult<bool> {
        Ok(self.h()?.can_redo())
    }

    #[getter]
    fn undo_len(&self) -> PyResult<usize> {
        Ok(self.h()?.undo_len())
    }

    #[getter]
    fn redo_len(&self) -> PyResult<usize> {
        Ok(self.h()?.redo_len())
    }

    #[getter]
    fn macro_len(&self) -> PyResult<usize> {
        Ok(self.h()?.macro_len())
    }

    #[getter]
    fn next_undo_label(&self) -> PyResult<String> {
        Ok(self.h()?.next_undo_label().unwrap_or("").to_string())
    }

    #[getter]
    fn next_redo_label(&self) -> PyResult<String> {
        Ok(self.h()?.next_redo_label().unwrap_or("").to_string())
    }

    #[getter]
    fn in_macro(&self) -> PyResult<bool> {
        Ok(self.h()?.in_macro())
    }

    /// An explicit macro waits for `end_macro()`; ticking cannot close it.
    #[getter]
    fn awaiting_end_macro(&self) -> PyResult<bool> {
        Ok(self.h()?.awaiting_end_macro())
    }

    #[getter]
    fn restoring(&self) -> PyResult<bool> {
        Ok(self.h()?.restoring())
    }

    #[getter]
    fn merge_window_open(&self) -> PyResult<bool> {
        Ok(self.h()?.merge_window_open())
    }

    #[getter]
    fn revision(&self) -> PyResult<i64> {
        Ok(self.h()?.revision())
    }

    /// Goes up on every change of content and never comes back (C1):
    /// unlike the revision, it names one state.
    #[getter]
    fn generation(&self) -> PyResult<u64> {
        Ok(self.h()?.generation())
    }

    #[getter]
    fn is_dirty(&self) -> PyResult<bool> {
        Ok(self.h()?.is_dirty())
    }
}
