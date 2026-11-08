// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `weave_rs.Document`, `weave_rs.Bindings`, `weave_rs.FenceToken`:
//! the undo history, the editable graph and the mirror core for Python.
//!
//! A `Document` wraps an existing `weave_rs.Engine` (it does not own it),
//! so `RustGraph` and a document can share one engine. The clock belongs
//! to the caller: pass `now` in milliseconds (`time.monotonic() * 1000`)
//! and call `tick(now)` from a 0 ms timer or a frame callback.
//!
//! Re-creating a removed Python node needs its kernel. `factory` is a
//! callable `factory(class_name)` returning `None` or the same tuple
//! `Engine.add_python_node` takes: `(kernel, inputs, outputs, params,
//! manual)`. It runs while the engine is locked, so it must not call the
//! engine. Native classes come from the catalog without it.

use std::sync::{Arc, Mutex, MutexGuard};

use pyo3::exceptions::{PyKeyError, PyRuntimeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::PyDict;
use weave_core::bindings::{
    BindingError, BindingEvent, Bindings as CoreBindings, ParamView, SurfaceId, SurfaceKind,
};
use weave_core::document::{DocError, Document as CoreDocument, NodeFactory, NodeMeta};
use weave_core::fence::FenceToken as CoreToken;
use weave_core::history::{Coalesce, HistoryConfig, HistoryEvent, Pushed};
use weave_core::node::{Kernel, NodeSpec, NodeState, PortSpec};

use crate::convert::{to_py, to_value};
use crate::{catalog, param_spec, Engine, PyKernel};

pub(crate) fn doc_err(e: DocError) -> PyErr {
    match e {
        DocError::NoNode(_) | DocError::NoGroup(_) => PyKeyError::new_err(e.to_string()),
        DocError::Engine(inner) => crate::err(inner),
        _ => PyValueError::new_err(e.to_string()),
    }
}

fn binding_err(e: BindingError) -> PyErr {
    match e {
        BindingError::Doc(d) => doc_err(d),
        BindingError::NoSurface(_) => PyKeyError::new_err(e.to_string()),
        _ => PyValueError::new_err(e.to_string()),
    }
}

// ── sessions (C1) ────────────────────────────────────────────────────

fn persist_err(e: weave_core::document::persist::PersistError) -> PyErr {
    PyValueError::new_err(e.to_string())
}

/// The document as session text; `sections` is the host's part as JSON.
pub(crate) fn save_session(
    doc: &mut CoreDocument,
    eng: &mut weave_core::engine::Engine,
    sections: &str,
) -> PyResult<String> {
    let sections: serde_json::Value = serde_json::from_str(sections)
        .map_err(|e| PyValueError::new_err(format!("sections are not JSON: {e}")))?;
    let session = doc.save(eng, sections).map_err(persist_err)?;
    Ok(weave_core::document::persist::to_text(&session))
}

pub(crate) fn load_session(
    doc: &mut CoreDocument,
    eng: &mut weave_core::engine::Engine,
    text: &str,
) -> PyResult<weave_core::document::persist::Loaded> {
    let session: serde_json::Value =
        serde_json::from_str(text).map_err(|e| PyValueError::new_err(format!("not a session file: {e}")))?;
    doc.load(eng, &session).map_err(persist_err)
}

pub(crate) fn loaded_dict<'py>(
    py: Python<'py>,
    loaded: weave_core::document::persist::Loaded,
) -> PyResult<Bound<'py, PyDict>> {
    let out = PyDict::new(py);
    let nodes = loaded
        .nodes
        .iter()
        .map(|n| {
            let d = PyDict::new(py);
            d.set_item("uid", &n.uid)?;
            d.set_item("class", &n.class_name)?;
            d.set_item("placeholder", n.placeholder)?;
            Ok(d)
        })
        .collect::<PyResult<Vec<_>>>()?;
    out.set_item("nodes", nodes)?;
    out.set_item("dropped_wires", loaded.dropped_wires)?;
    out.set_item("groups", loaded.groups)?;
    out.set_item("dropped_groups", loaded.dropped_groups)?;
    out.set_item("sections", loaded.sections.to_string())?;
    Ok(out)
}

pub(crate) fn pushed_name(p: Pushed) -> &'static str {
    match p {
        Pushed::Collected => "collected",
        Pushed::Merged => "merged",
        Pushed::Dropped => "dropped",
        Pushed::Deferred => "deferred",
    }
}

pub(crate) fn parse_coalesce(name: &str) -> PyResult<Coalesce> {
    match name {
        "window" => Ok(Coalesce::Window),
        "run" => Ok(Coalesce::Run),
        "run_break" => Ok(Coalesce::RunBreak),
        _ => Err(PyValueError::new_err(format!(
            "coalesce must be 'window', 'run' or 'run_break', not {name:?}"
        ))),
    }
}

fn parse_state(name: &str) -> PyResult<NodeState> {
    NodeState::parse(name).ok_or_else(|| PyValueError::new_err(format!("unknown state {name:?}")))
}

// ── the factory ──────────────────────────────────────────────────────

/// The native catalog first, then plugin components' kinds, then the
/// Python callable.
pub(crate) struct HostFactory {
    pub(crate) python: Option<Py<PyAny>>,
}

type Recipe = (Py<PyAny>, Vec<(String, String)>, Vec<(String, String)>, Vec<Py<PyAny>>, bool);
/// A dynamic node's recipe adds its structure keys and facts (R6).
type DynamicRecipe =
    (Py<PyAny>, Vec<(String, String)>, Vec<(String, String)>, Vec<Py<PyAny>>, bool, Vec<String>, Py<PyAny>);

impl NodeFactory for HostFactory {
    fn make(&self, class_name: &str) -> Option<(NodeSpec, Box<dyn Kernel>)> {
        if let Some(made) = catalog().make(class_name) {
            return Some(made);
        }
        // Kinds of the WASM, library and process components a plugin host
        // started (P4).
        if let Some(made) = weave_core::NodeFactory::make(crate::plugin::plugin_registry(), class_name) {
            return Some(made);
        }
        let factory = self.python.as_ref()?;
        Python::attach(|py| {
            let out = factory.call1(py, (class_name,)).ok()?;
            if out.is_none(py) {
                return None;
            }
            let (kernel, inputs, outputs, params, manual, keys, facts): DynamicRecipe =
                match out.extract::<Recipe>(py) {
                    Ok((k, i, o, p, m)) => (k, i, o, p, m, Vec::new(), py.None()),
                    Err(_) => out.extract(py).ok()?,
                };
            let mut spec = NodeSpec::new(class_name).manual(manual);
            spec.structure_keys = keys;
            spec.facts = crate::convert::deep_native(facts.bind(py)).ok()?;
            spec.inputs = inputs.into_iter().map(|(name, datatype)| PortSpec { name, datatype }).collect();
            spec.outputs = outputs.into_iter().map(|(name, datatype)| PortSpec { name, datatype }).collect();
            for item in params {
                spec.params.push(param_spec(item.bind(py)).ok()?);
            }
            Some((spec, Box::new(PyKernel { obj: kernel }) as Box<dyn Kernel>))
        })
    }
}

// ── fence tokens ─────────────────────────────────────────────────────

/// A hold on an engine's evaluation fence, for work the engine does not
/// run itself (a Qt worker, a subprocess). Released by `release()`, by
/// leaving a `with` block, or when collected.
#[pyclass(module = "weave_rs")]
pub struct FenceToken {
    inner: Mutex<Option<CoreToken>>,
}

#[pymethods]
impl FenceToken {
    fn release(&self) {
        self.inner.lock().unwrap().take();
    }

    fn __enter__(slf: PyRef<'_, Self>) -> PyRef<'_, Self> {
        slf
    }

    fn __exit__(&self, _a: Py<PyAny>, _b: Py<PyAny>, _c: Py<PyAny>) -> bool {
        self.release();
        false
    }
}

impl FenceToken {
    pub(crate) fn new(token: CoreToken) -> Self {
        FenceToken { inner: Mutex::new(Some(token)) }
    }
}

// ── the document ─────────────────────────────────────────────────────

/// The editable graph over an engine: recorded edits, undo/redo with
/// fence-aware macros, node layout (`weave_core::document`).
#[pyclass(module = "weave_rs")]
pub struct Document {
    engine: Py<Engine>,
    inner: Mutex<CoreDocument>,
}

impl Document {
    fn with<R>(
        &self,
        py: Python<'_>,
        f: impl FnOnce(&mut CoreDocument, &mut weave_core::engine::Engine) -> Result<R, DocError>,
    ) -> PyResult<R> {
        let engine = self.engine.borrow(py);
        let mut eng = engine.lock()?;
        let mut doc = self.doc()?;
        f(&mut doc, &mut eng).map_err(doc_err)
    }

    fn doc(&self) -> PyResult<MutexGuard<'_, CoreDocument>> {
        self.inner.try_lock().map_err(|_| PyRuntimeError::new_err("document busy"))
    }
}

/// `((x, y), (w, h) | None, minimized)`.
type MetaTuple = ((f64, f64), Option<(f64, f64)>, bool);

fn meta_tuple(m: &NodeMeta) -> MetaTuple {
    (m.pos, m.size, m.minimized)
}

#[pymethods]
impl Document {
    #[new]
    #[pyo3(signature = (engine, factory=None, max_steps=100, merge_window_ms=600, stable_ticks=2,
                        fence_budget_ms=10_000, fence_hard_limit_ms=120_000, min_busy_ticks=3))]
    #[allow(clippy::too_many_arguments)]
    fn new(
        engine: Py<Engine>,
        factory: Option<Py<PyAny>>,
        max_steps: usize,
        merge_window_ms: u64,
        stable_ticks: u32,
        fence_budget_ms: u64,
        fence_hard_limit_ms: u64,
        min_busy_ticks: u32,
    ) -> Self {
        let cfg = HistoryConfig {
            max_steps,
            merge_window_ms,
            stable_ticks,
            fence_budget_ms,
            fence_hard_limit_ms,
            min_busy_ticks,
        };
        let doc = CoreDocument::with_config(Arc::new(HostFactory { python: factory }), cfg);
        Document { engine, inner: Mutex::new(doc) }
    }

    #[getter]
    fn engine(&self, py: Python<'_>) -> Py<Engine> {
        self.engine.clone_ref(py)
    }

    /// The engine handle of `uid`.
    fn resolve(&self, py: Python<'_>, uid: &str) -> PyResult<u32> {
        self.with(py, |d, e| d.resolve(e, uid).map(|id| id.0))
    }

    /// `((x, y), (w, h) | None, minimized)`.
    fn meta(&self, uid: &str) -> PyResult<MetaTuple> {
        Ok(meta_tuple(&self.doc()?.meta(uid)))
    }

    // edits (each applied and recorded; `now` in ms)

    #[pyo3(signature = (class_name, pos=(0.0, 0.0), now=0))]
    fn add_node(&self, py: Python<'_>, class_name: &str, pos: (f64, f64), now: u64) -> PyResult<String> {
        self.with(py, |d, e| d.add_node(e, class_name, pos, now))
    }

    #[pyo3(signature = (uids, now=0))]
    fn remove_nodes(&self, py: Python<'_>, uids: Vec<String>, now: u64) -> PyResult<&'static str> {
        self.with(py, |d, e| d.remove_nodes(e, &uids, now)).map(pushed_name)
    }

    #[pyo3(signature = (src, output, dst, input, now=0))]
    fn connect(
        &self,
        py: Python<'_>,
        src: &str,
        output: &str,
        dst: &str,
        input: &str,
        now: u64,
    ) -> PyResult<&'static str> {
        self.with(py, |d, e| d.connect(e, src, output, dst, input, now)).map(pushed_name)
    }

    #[pyo3(signature = (dst, input, now=0))]
    fn disconnect(&self, py: Python<'_>, dst: &str, input: &str, now: u64) -> PyResult<&'static str> {
        self.with(py, |d, e| d.disconnect(e, dst, input, now)).map(pushed_name)
    }

    /// Returns what the history did, or `None` when the value was unchanged.
    #[pyo3(signature = (uid, name, value, coalesce="window", now=0))]
    fn set_param(
        &self,
        py: Python<'_>,
        uid: &str,
        name: &str,
        value: Bound<'_, PyAny>,
        coalesce: &str,
        now: u64,
    ) -> PyResult<Option<&'static str>> {
        let c = parse_coalesce(coalesce)?;
        let v = to_value(&value);
        self.with(py, |d, e| d.set_param(e, uid, name, v, c, now)).map(|p| p.map(pushed_name))
    }

    /// Press the action `name` of `uid` (C2): the handler's control edits
    /// are one undo step; returns what the history did, or `None` when
    /// the handler edited nothing. Re-raises what the handler raised.
    #[pyo3(signature = (uid, name, now=0))]
    fn press(&self, py: Python<'_>, uid: &str, name: &str, now: u64) -> PyResult<Option<&'static str>> {
        self.with(py, |d, e| d.press(e, uid, name, now)).map(|p| p.map(pushed_name))
    }

    /// Group nodes (C2): `spec` is the group's description
    /// (`GroupSpec.to_dict()`, with `uuid` and `members`). Returns its uid.
    #[pyo3(signature = (spec, now=0))]
    fn group_nodes(&self, py: Python<'_>, spec: Bound<'_, PyAny>, now: u64) -> PyResult<String> {
        let json = crate::history::group_of_py(&spec)?.spec;
        self.with(py, |d, e| d.group_nodes(e, json, now))
    }

    #[pyo3(signature = (uid, now=0))]
    fn ungroup(&self, py: Python<'_>, uid: &str, now: u64) -> PyResult<&'static str> {
        self.with(py, |d, e| d.ungroup(e, uid, now)).map(pushed_name)
    }

    /// The group specs, in the order they were made.
    fn groups(&self, py: Python<'_>) -> PyResult<Vec<Py<PyAny>>> {
        let specs: Vec<serde_json::Value> = self.doc()?.groups().map(|g| g.spec.clone()).collect();
        specs.iter().map(|s| crate::history::spec_py(py, s)).collect()
    }

    /// The uid of the group `member` is in, if any.
    fn group_of(&self, member: &str) -> PyResult<Option<String>> {
        Ok(self.doc()?.group_of(member).map(|g| g.uid.clone()))
    }

    #[pyo3(signature = (uid, title, now=0))]
    fn set_title(&self, py: Python<'_>, uid: &str, title: &str, now: u64) -> PyResult<&'static str> {
        self.with(py, |d, e| d.set_title(e, uid, title, now)).map(pushed_name)
    }

    #[pyo3(signature = (uid, state, now=0))]
    fn set_state(&self, py: Python<'_>, uid: &str, state: &str, now: u64) -> PyResult<&'static str> {
        let s = parse_state(state)?;
        self.with(py, |d, e| d.set_state(e, uid, s, now)).map(pushed_name)
    }

    #[pyo3(signature = (moves, now=0))]
    fn move_nodes(
        &self,
        py: Python<'_>,
        moves: Vec<(String, (f64, f64))>,
        now: u64,
    ) -> PyResult<&'static str> {
        self.with(py, |d, e| d.move_nodes(e, &moves, now)).map(pushed_name)
    }

    #[pyo3(signature = (uid, size, now=0))]
    fn resize_node(&self, py: Python<'_>, uid: &str, size: (f64, f64), now: u64) -> PyResult<&'static str> {
        self.with(py, |d, e| d.resize_node(e, uid, size, now)).map(pushed_name)
    }

    #[pyo3(signature = (uid, minimized, now=0))]
    fn set_minimized(&self, py: Python<'_>, uid: &str, minimized: bool, now: u64) -> PyResult<&'static str> {
        self.with(py, |d, e| d.set_minimized(e, uid, minimized, now)).map(pushed_name)
    }

    // history

    fn begin_macro(&self, label: &str) -> PyResult<()> {
        self.doc()?.begin_macro(label);
        Ok(())
    }

    fn end_macro(&self) -> PyResult<()> {
        self.doc()?.end_macro();
        Ok(())
    }

    /// The evaluations the history waits on now (scoped to the pending
    /// edits' cascade unless `set_scoped_fence(False)`).
    fn fence_count(&self, py: Python<'_>) -> PyResult<usize> {
        self.with(py, |d, e| Ok(d.fence_count(e)))
    }

    fn set_scoped_fence(&self, scoped: bool) -> PyResult<()> {
        self.doc()?.set_scoped_fence(scoped);
        Ok(())
    }

    /// Step the history: close settled macros, settle restores.
    /// `host_fence`: evaluations the host runs outside engine jobs.
    #[pyo3(signature = (now, host_fence=0))]
    fn tick(&self, py: Python<'_>, now: u64, host_fence: usize) -> PyResult<()> {
        self.with(py, |d, e| {
            d.tick_with(e, now, host_fence);
            Ok(())
        })
    }

    #[pyo3(signature = (now=0))]
    fn undo(&self, py: Python<'_>, now: u64) -> PyResult<bool> {
        self.with(py, |d, e| d.undo(e, now))
    }

    #[pyo3(signature = (now=0))]
    fn redo(&self, py: Python<'_>, now: u64) -> PyResult<bool> {
        self.with(py, |d, e| d.redo(e, now))
    }

    fn force_close_macro(&self) -> PyResult<()> {
        self.doc()?.history_mut().force_close_macro();
        Ok(())
    }

    #[getter]
    fn can_undo(&self) -> PyResult<bool> {
        Ok(self.doc()?.history().can_undo())
    }

    #[getter]
    fn can_redo(&self) -> PyResult<bool> {
        Ok(self.doc()?.history().can_redo())
    }

    #[getter]
    fn next_undo_label(&self) -> PyResult<Option<String>> {
        Ok(self.doc()?.history().next_undo_label().map(str::to_string))
    }

    #[getter]
    fn next_redo_label(&self) -> PyResult<Option<String>> {
        Ok(self.doc()?.history().next_redo_label().map(str::to_string))
    }

    #[getter]
    fn undo_depth(&self) -> PyResult<usize> {
        Ok(self.doc()?.history().undo_len())
    }

    #[getter]
    fn redo_depth(&self) -> PyResult<usize> {
        Ok(self.doc()?.history().redo_len())
    }

    /// How many changes the top undo entry holds (1, or a macro's size).
    #[getter]
    fn top_size(&self) -> PyResult<usize> {
        Ok(self.doc()?.history().top().map_or(0, |e| e.changes.len()))
    }

    #[getter]
    fn revision(&self) -> PyResult<i64> {
        Ok(self.doc()?.history().revision())
    }

    /// Goes up on every change of content and never comes back (C1):
    /// unlike the revision, it names one state.
    #[getter]
    fn generation(&self) -> PyResult<u64> {
        Ok(self.doc()?.history().generation())
    }

    #[getter]
    fn is_dirty(&self) -> PyResult<bool> {
        Ok(self.doc()?.history().is_dirty())
    }

    #[getter]
    fn in_macro(&self) -> PyResult<bool> {
        Ok(self.doc()?.history().in_macro())
    }

    #[getter]
    fn restoring(&self) -> PyResult<bool> {
        Ok(self.doc()?.history().restoring())
    }

    fn mark_clean(&self) -> PyResult<()> {
        self.doc()?.history_mut().mark_clean();
        Ok(())
    }

    fn mark_dirty(&self) -> PyResult<()> {
        self.doc()?.history_mut().mark_dirty();
        Ok(())
    }

    /// `[("changed", revision, dirty) | ("macro_closed", label, n, forced)
    /// | ("restore_settled", replayed, forced)]`.
    /// The document as a session file (C1); `sections` is the host's own
    /// part as JSON text. Returns the session's text.
    #[pyo3(signature = (sections="{}"))]
    fn save_session(&self, py: Python<'_>, sections: &str) -> PyResult<String> {
        let engine = self.engine.borrow(py);
        let mut eng = engine.lock()?;
        let mut d = self.doc()?;
        save_session(&mut d, &mut eng, sections)
    }

    /// Load a session file: `{"nodes": [...], "dropped_wires": [...],
    /// "sections": <JSON text>}`. The history is cleared and clean.
    fn load_session<'py>(&self, py: Python<'py>, text: &str) -> PyResult<Bound<'py, PyDict>> {
        let loaded = {
            let engine = self.engine.borrow(py);
            let mut eng = engine.lock()?;
            let mut d = self.doc()?;
            load_session(&mut d, &mut eng, text)?
        };
        loaded_dict(py, loaded)
    }

    /// The uids of the nodes standing in for a class this session lacks
    /// (ghosts), in engine order.
    fn placeholders(&self, py: Python<'_>) -> PyResult<Vec<String>> {
        let engine = self.engine.borrow(py);
        let eng = engine.lock()?;
        Ok(self.doc()?.placeholders(&eng))
    }

    /// Bind every ghost whose class the factory has now (P2, a plugin
    /// load's step 6), in place: `{"bound": [uid], "missing": [uid],
    /// "failed": ["uid: why"]}`. Not an undo step.
    fn reconcile<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        let done = {
            let engine = self.engine.borrow(py);
            let mut eng = engine.lock()?;
            let mut d = self.doc()?;
            d.reconcile(&mut eng).map_err(|e| PyValueError::new_err(e.to_string()))?
        };
        reconciled_dict(py, done)
    }

    fn take_events(&self, py: Python<'_>) -> PyResult<Vec<Py<PyAny>>> {
        let events = self.doc()?.take_events();
        events.into_iter().map(|e| history_event_py(py, e)).collect()
    }
}

pub(crate) fn reconciled_dict(py: Python<'_>, r: weave_core::document::persist::Reconciled) -> PyResult<Bound<'_, PyDict>> {
    let d = PyDict::new(py);
    d.set_item("bound", r.bound)?;
    d.set_item("missing", r.missing)?;
    d.set_item("failed", r.failed)?;
    Ok(d)
}

/// A history event as the tuple Python sees.
pub(crate) fn history_event_py(py: Python<'_>, e: HistoryEvent) -> PyResult<Py<PyAny>> {
    Ok(match e {
        HistoryEvent::Changed { revision, dirty } => {
            ("changed", revision, dirty).into_pyobject(py)?.into_any().unbind()
        }
        HistoryEvent::MacroClosed { label, changes, forced } => {
            ("macro_closed", label, changes, forced).into_pyobject(py)?.into_any().unbind()
        }
        HistoryEvent::RestoreSettled { replayed, forced } => {
            ("restore_settled", replayed, forced).into_pyobject(py)?.into_any().unbind()
        }
    })
}

// ── bindings ─────────────────────────────────────────────────────────

fn param_dict<'py>(py: Python<'py>, p: &ParamView) -> PyResult<Bound<'py, PyDict>> {
    let d = PyDict::new(py);
    d.set_item("name", &p.name)?;
    d.set_item("role", p.role.name())?;
    d.set_item("value", to_py(py, &p.value)?)?;
    d.set_item("visible", p.visible)?;
    d.set_item("enabled", p.enabled)?;
    Ok(d)
}

/// Parameter surfaces over a document: the mirror core
/// (`weave_core::bindings`). Events are dicts with a `"type"` key.
#[pyclass(module = "weave_rs")]
pub struct Bindings {
    inner: Mutex<CoreBindings>,
}

impl Bindings {
    fn b(&self) -> PyResult<MutexGuard<'_, CoreBindings>> {
        self.inner.try_lock().map_err(|_| PyRuntimeError::new_err("bindings busy"))
    }
}

/// Run `f` on the document a target holds: a `Document`, or a `History`
/// made with `History.on_engine` (the canvas's document, R5e).
pub(crate) fn with_target<R>(
    py: Python<'_>,
    target: &Bound<'_, PyAny>,
    f: impl FnOnce(&mut CoreDocument, &mut weave_core::engine::Engine) -> PyResult<R>,
) -> PyResult<R> {
    if let Ok(doc) = target.cast::<Document>() {
        let doc = doc.borrow();
        let engine = doc.engine.borrow(py);
        let mut eng = engine.lock()?;
        let mut d = doc.doc()?;
        return f(&mut d, &mut eng);
    }
    if let Ok(history) = target.cast::<crate::history::History>() {
        return history.borrow().with_document(py, f);
    }
    Err(PyValueError::new_err("bindings need a weave_rs.Document or a History made with on_engine"))
}

fn surface_kind(kind: &str) -> PyResult<SurfaceKind> {
    match kind {
        "node" => Ok(SurfaceKind::Node),
        "mirror" => Ok(SurfaceKind::Mirror),
        _ => Err(PyValueError::new_err("kind must be 'node' or 'mirror'")),
    }
}

#[pymethods]
impl Bindings {
    #[new]
    fn new() -> Self {
        Bindings { inner: Mutex::new(CoreBindings::new()) }
    }

    /// Open a surface (`kind` = "node" or "mirror") on `uid`; returns
    /// `(surface_id, [param dicts])`. `doc` is a `Document` or a history
    /// on an engine (`History.on_engine`).
    #[pyo3(signature = (doc, uid, kind="mirror"))]
    fn open<'py>(
        &self,
        py: Python<'py>,
        doc: &Bound<'py, PyAny>,
        uid: &str,
        kind: &str,
    ) -> PyResult<(u32, Vec<Bound<'py, PyDict>>)> {
        let k = surface_kind(kind)?;
        let (sid, params) =
            with_target(py, doc, |d, eng| self.b()?.open(d, eng, uid, k).map_err(binding_err))?;
        let views = params.iter().map(|p| param_dict(py, p)).collect::<PyResult<Vec<_>>>()?;
        Ok((sid.0, views))
    }

    fn close(&self, surface: u32) -> PyResult<()> {
        self.b()?.close(SurfaceId(surface));
        Ok(())
    }

    /// How many surfaces are open on `uid`.
    fn surface_count(&self, uid: &str) -> PyResult<usize> {
        Ok(self.b()?.surface_count(uid))
    }

    fn set_coalesce(&self, uid: &str, name: &str, coalesce: &str) -> PyResult<()> {
        self.b()?.set_coalesce(uid, name, parse_coalesce(coalesce)?);
        Ok(())
    }

    /// A user edit on `surface`; returns what the history did, or None
    /// when the value was unchanged.
    #[pyo3(signature = (doc, surface, name, value, now=0))]
    fn write(
        &self,
        py: Python<'_>,
        doc: &Bound<'_, PyAny>,
        surface: u32,
        name: &str,
        value: Bound<'_, PyAny>,
        now: u64,
    ) -> PyResult<Option<&'static str>> {
        let v = to_value(&value);
        let r = with_target(py, doc, |d, eng| {
            self.b()?.write(d, eng, SurfaceId(surface), name, v, now).map_err(binding_err)
        })?;
        Ok(r.map(pushed_name))
    }

    /// Whether a user edit of `name` on `surface` may go ahead, for a host
    /// that records the edit itself: raises for a display, an output or a
    /// disabled control; returns whether the engine holds the parameter.
    fn admit(&self, py: Python<'_>, doc: &Bound<'_, PyAny>, surface: u32, name: &str) -> PyResult<bool> {
        with_target(py, doc, |d, eng| {
            self.b()?.admit(d, eng, SurfaceId(surface), name).map(|(_, held)| held).map_err(binding_err)
        })
    }

    /// The host applied an admitted edit itself: show it on every other
    /// surface of the node.
    fn wrote(&self, surface: u32, name: &str, value: Bound<'_, PyAny>) -> PyResult<()> {
        self.b()?.wrote(SurfaceId(surface), name, to_value(&value)).map_err(binding_err)
    }

    /// The host changed `uid.name` itself: every surface shows it, unless
    /// it was shown already. Returns whether anything was sent.
    fn show(&self, uid: &str, name: &str, value: Bound<'_, PyAny>) -> PyResult<bool> {
        Ok(self.b()?.show(uid, name, to_value(&value)))
    }

    /// A display the host computed, to every surface of `uid`.
    fn push_display(&self, uid: &str, name: &str, value: Bound<'_, PyAny>) -> PyResult<()> {
        self.b()?.push_display(uid, name, to_value(&value));
        Ok(())
    }

    /// A streamed preview of `port`, to every surface of `uid`.
    fn push_stream(&self, uid: &str, port: &str, value: Bound<'_, PyAny>) -> PyResult<()> {
        self.b()?.push_stream(uid, port, to_value(&value));
        Ok(())
    }

    /// `(visible, enabled)` of a control, as the bindings hold them.
    fn ui(&self, uid: &str, name: &str) -> PyResult<(bool, bool)> {
        Ok(self.b()?.ui(uid, name))
    }

    fn invoke(&self, surface: u32, name: &str) -> PyResult<()> {
        self.b()?.invoke(SurfaceId(surface), name).map_err(binding_err)
    }

    /// A press on `surface` run by the engine (C2), for a front end with
    /// no runner of its own: refused for a disabled action; the handler's
    /// edits are one undo step. Returns what the history did, or `None`.
    #[pyo3(signature = (doc, surface, name, now=0))]
    fn press(
        &self,
        py: Python<'_>,
        doc: &Bound<'_, PyAny>,
        surface: u32,
        name: &str,
        now: u64,
    ) -> PyResult<Option<&'static str>> {
        let r = with_target(py, doc, |d, eng| {
            self.b()?.press(d, eng, SurfaceId(surface), name, now).map_err(binding_err)
        })?;
        Ok(r.map(pushed_name))
    }

    fn set_ui(&self, uid: &str, name: &str, visible: bool, enabled: bool) -> PyResult<()> {
        self.b()?.set_ui(uid, name, visible, enabled);
        Ok(())
    }

    fn structure_changed(&self, py: Python<'_>, doc: &Bound<'_, PyAny>, uid: &str) -> PyResult<()> {
        with_target(py, doc, |d, eng| self.b()?.structure_changed(d, eng, uid).map_err(binding_err))
    }

    /// Push values changed by undo/redo/loads to every surface; close
    /// surfaces whose node is gone. With `engine_events` (the default) it
    /// also routes displays and streams, taking the engine's recorded
    /// events (`Engine.record_events(True)`); a host that drains those
    /// itself (the canvas) passes `engine_events=False`.
    #[pyo3(signature = (doc, engine_events=true))]
    fn refresh(&self, py: Python<'_>, doc: &Bound<'_, PyAny>, engine_events: bool) -> PyResult<()> {
        with_target(py, doc, |d, eng| {
            let mut b = self.b()?;
            b.refresh(d, eng);
            if engine_events {
                let events = eng.take_events();
                b.on_engine_events(d, eng, &events);
            }
            Ok(())
        })
    }

    fn take_events<'py>(&self, py: Python<'py>) -> PyResult<Vec<Bound<'py, PyDict>>> {
        let events = self.b()?.take_events();
        events
            .into_iter()
            .map(|e| {
                let d = PyDict::new(py);
                match e {
                    BindingEvent::Value { surface, name, value, seq } => {
                        d.set_item("type", "value")?;
                        d.set_item("surface", surface.0)?;
                        d.set_item("name", name)?;
                        d.set_item("value", to_py(py, &value)?)?;
                        d.set_item("seq", seq)?;
                    }
                    BindingEvent::Display { surface, name, value } => {
                        d.set_item("type", "display")?;
                        d.set_item("surface", surface.0)?;
                        d.set_item("name", name)?;
                        d.set_item("value", to_py(py, &value)?)?;
                    }
                    BindingEvent::Stream { surface, port, value } => {
                        d.set_item("type", "stream")?;
                        d.set_item("surface", surface.0)?;
                        d.set_item("port", port)?;
                        d.set_item("value", to_py(py, &value)?)?;
                    }
                    BindingEvent::Ui { surface, name, visible, enabled } => {
                        d.set_item("type", "ui")?;
                        d.set_item("surface", surface.0)?;
                        d.set_item("name", name)?;
                        d.set_item("visible", visible)?;
                        d.set_item("enabled", enabled)?;
                    }
                    BindingEvent::Rebuild { surface, params } => {
                        d.set_item("type", "rebuild")?;
                        d.set_item("surface", surface.0)?;
                        let ps = params.iter().map(|p| param_dict(py, p)).collect::<PyResult<Vec<_>>>()?;
                        d.set_item("params", ps)?;
                    }
                    BindingEvent::Action { uid, name, origin } => {
                        d.set_item("type", "action")?;
                        d.set_item("uid", uid)?;
                        d.set_item("name", name)?;
                        d.set_item("origin", origin.0)?;
                    }
                    BindingEvent::Closed { surface } => {
                        d.set_item("type", "closed")?;
                        d.set_item("surface", surface.0)?;
                    }
                }
                Ok(d)
            })
            .collect()
    }
}
