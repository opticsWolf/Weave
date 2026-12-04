// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! `weave_rs` -- the Rust engine core as a Python module.
//!
//! ```python
//! import weave_rs
//! eng = weave_rs.Engine()
//! a = eng.add_node("weave.core.constant")
//! m = eng.add_node("weave.math.arithmetic")
//! eng.set_param(a, "value", 21.0)
//! eng.set_param(m, "op", "Multiply (A * B)")
//! eng.set_param(m, "B", 2.0)
//! eng.connect(a, "out", m, "A")
//! assert eng.request(m, "result") == 42.0
//! ```
//!
//! Nodes are integer handles.  A node's kernel is native (a catalog
//! kind) or any Python object with `compute(inputs, ctx)`
//! ([`Engine::add_python_node`]); both run under the same engine rules.
//!
//! The GIL: a Python kernel holds it while it computes; a native kernel
//! never needs it.  `run_parallel` and `Job.run` release it, so native
//! kernels compute in parallel and Python kernels interleave with other
//! Python threads.
//!
//! An engine is used by one thread at a time; a call while another
//! thread is inside it (or from a kernel calling back into its own
//! engine) raises `RuntimeError("engine busy")` instead of deadlocking.

mod array;
mod budget;
mod control;
mod convert;
mod doc;
mod history;
mod lint;
mod plugin;
mod view;

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, MutexGuard};

use pyo3::exceptions::{PyKeyError, PyRuntimeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList};
use weave_core::engine::{
    CastHook, Engine as CoreEngine, EngineError, Event, Job as CoreJob, NodeId, NodeValues,
};
use weave_core::kernels::Catalog;
use weave_core::node::{
    Context, DisabledBehavior, Hooks, Kernel, KernelError, KernelOutput, NodeSpec, NodeState, ParamSpec,
    PortSpec, Role, Shape, Ui,
};
use weave_core::serial;
use weave_core::types::Cast;
use weave_core::value::{Value, ValueMap};

use convert::{deep_native, map_to_py, to_py, to_value};

#[cfg(feature = "mimalloc")]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn catalog() -> &'static Catalog {
    static CATALOG: std::sync::OnceLock<Catalog> = std::sync::OnceLock::new();
    CATALOG.get_or_init(|| {
        #[allow(unused_mut)]
        let mut c = Catalog::builtin();
        // Plugin kernel crates compiled in (manifest P2): their kinds join
        // the catalog, and `plugin::native_crates` names them to the host.
        #[cfg(feature = "veil-kernels")]
        for entry in veil_kernels::entries() {
            c.add(entry);
        }
        c
    })
}

/// Run the native kernel *kind* once on *inputs* (inputs and parameters,
/// by name) and return its outputs, by name. Python values are read as
/// native data first (NumPy arrays without a copy), the kernel runs with
/// the GIL released, and arrays come back as NumPy views of the kernel's
/// memory, writable while Python holds the only reference. This is how a
/// Python node hands its compute to a compiled-in kernel (Veil's Solve).
#[pyfunction]
fn run_kernel<'py>(py: Python<'py>, kind: &str, inputs: &Bound<'py, PyDict>) -> PyResult<Bound<'py, PyDict>> {
    let entry = catalog().get(kind).ok_or_else(|| PyKeyError::new_err(format!("no native kernel {kind:?}")))?;
    let mut values = ValueMap::new();
    for (k, v) in inputs.iter() {
        values.insert(k.extract::<String>()?, deep_native(&v)?);
    }
    let outputs: Vec<String> = entry.spec.outputs.iter().map(|p| p.name.clone()).collect();
    let make = entry.make;
    let result = py.detach(move || {
        let mut kernel = make();
        let mut ctx = Context::new(Arc::new(std::sync::atomic::AtomicBool::new(false)), outputs.clone());
        kernel.compute(&values, &mut ctx).map(|out| (out, outputs))
    });
    let (out, names) = result.map_err(|e| PyValueError::new_err(e.message))?;
    let map = match out {
        KernelOutput::Map(m) => m,
        KernelOutput::Scalar(v) => {
            let mut m = ValueMap::new();
            if let Some(first) = names.first() {
                m.insert(first.clone(), v);
            }
            m
        }
        KernelOutput::Nothing => ValueMap::new(),
        // A run elsewhere has no outputs to hand back here.
        KernelOutput::Detached { .. } => ValueMap::new(),
    };
    let dict = PyDict::new(py);
    for (k, v) in map {
        dict.set_item(k, convert::into_py(py, v)?)?;
    }
    Ok(dict)
}

fn err(e: EngineError) -> PyErr {
    match e {
        EngineError::NoNode(_) | EngineError::NoPort { .. } | EngineError::NoParam(..) => {
            PyKeyError::new_err(e.to_string())
        }
        EngineError::TypeMismatch { .. } => PyValueError::new_err(e.to_string()),
        EngineError::Disabled(..) => PyRuntimeError::new_err(e.to_string()),
        // A handler that raised: its own exception, as a direct call would.
        EngineError::Hook { error, .. } => Python::attach(|py| {
            let raised = error.payload.as_ref().and_then(|p| to_py(py, p).ok()).map(|p| p.into_bound(py));
            match raised {
                Some(exc) if exc.is_instance_of::<pyo3::exceptions::PyBaseException>() => {
                    PyErr::from_value(exc)
                }
                _ => PyRuntimeError::new_err(error.message),
            }
        }),
    }
}

/// A parameter declaration from Python: `(name, role, default, persist)`
/// or, with a start state for its enabled flag, `(..., enabled)`, and
/// then how many recent paths it keeps, `(..., enabled, history)`.
fn param_spec(item: &Bound<'_, PyAny>) -> PyResult<ParamSpec> {
    let tuple = item.cast::<pyo3::types::PyTuple>()?;
    let (enabled, history) = match tuple.len() {
        4 => (true, 0),
        5 => (tuple.get_item(4)?.extract()?, 0),
        6 => (tuple.get_item(4)?.extract()?, tuple.get_item(5)?.extract()?),
        n => return Err(PyValueError::new_err(format!("a parameter is 4 to 6 items, not {n}"))),
    };
    Ok(ParamSpec {
        name: tuple.get_item(0)?.extract()?,
        role: parse_role(&tuple.get_item(1)?.extract::<String>()?)?,
        default: to_value(&tuple.get_item(2)?),
        persist: tuple.get_item(3)?.extract()?,
        enabled,
        history,
    })
}

/// A shape from Python: `(inputs, outputs, params)` as `add_python_node`
/// takes them (R6).
type Ports = Vec<(String, String)>;

fn shape_spec(item: &Bound<'_, PyAny>) -> PyResult<Shape> {
    let (inputs, outputs, params): (Ports, Ports, Vec<Bound<'_, PyAny>>) = item.extract()?;
    Ok(Shape {
        inputs: inputs.into_iter().map(|(name, datatype)| PortSpec { name, datatype }).collect(),
        outputs: outputs.into_iter().map(|(name, datatype)| PortSpec { name, datatype }).collect(),
        params: params.iter().map(param_spec).collect::<PyResult<_>>()?,
    })
}

// ── the compute context a Python kernel gets ─────────────────────────

#[derive(Default)]
struct CtxBuf {
    displays: Vec<(String, Value)>,
    streams: Vec<(String, Value)>,
    progress: Option<i32>,
}

/// `ComputeContext` for a Python kernel: display / stream / progress /
/// is_cancelled, safe from any thread.
#[pyclass(name = "ComputeContext", module = "weave_rs")]
struct PyCtx {
    buf: Mutex<CtxBuf>,
    cancel: Arc<std::sync::atomic::AtomicBool>,
}

#[pymethods]
impl PyCtx {
    fn display(&self, name: String, value: Bound<'_, PyAny>) {
        self.buf.lock().unwrap().displays.push((name, to_value(&value)));
    }
    fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
    #[pyo3(signature = (port, value, throttle_ms=None))]
    fn stream(&self, port: String, value: Bound<'_, PyAny>, throttle_ms: Option<i64>) {
        let _ = throttle_ms;
        self.buf.lock().unwrap().streams.push((port, to_value(&value)));
    }
    fn progress(&self, percent: i32) {
        self.buf.lock().unwrap().progress = Some(percent);
    }
}

// ── the NodeUI a Python hook gets (C2) ───────────────────────────────

/// `NodeUI` for a Python hook (an `on_click` handler, `on_finished`): what
/// the node shows when the hook starts, and a record of what it asks,
/// which the engine applies once the hook returns. It never calls the
/// engine, so a hook runs while the engine is locked.
#[pyclass(name = "NodeUI", module = "weave_rs")]
struct PyUi {
    ui: Mutex<Ui>,
}

#[pymethods]
impl PyUi {
    fn execute(&self) {
        self.ui.lock().unwrap().execute();
    }
    fn display(&self, name: &str, value: Bound<'_, PyAny>) {
        self.ui.lock().unwrap().display(name, to_value(&value));
    }
    fn get(&self, py: Python<'_>, name: &str) -> PyResult<Py<PyAny>> {
        let value = self.ui.lock().unwrap().get(name);
        to_py(py, &value)
    }
    fn set(&self, name: &str, value: Bound<'_, PyAny>) {
        self.ui.lock().unwrap().set(name, to_value(&value));
    }
    fn set_enabled(&self, name: &str, enabled: bool) {
        self.ui.lock().unwrap().set_enabled(name, enabled);
    }
    fn set_label(&self, name: &str, text: Bound<'_, PyAny>) -> PyResult<()> {
        let text = text.str()?.to_string();
        self.ui.lock().unwrap().set_label(name, &text);
        Ok(())
    }
    fn set_busy(&self, busy: bool) {
        self.ui.lock().unwrap().set_busy(busy);
    }
    #[pyo3(signature = (port, payload=None))]
    fn pulse(&self, port: &str, payload: Option<Bound<'_, PyAny>>) {
        let payload = payload.map(|p| to_value(&p)).unwrap_or_default();
        self.ui.lock().unwrap().pulse(port, payload);
    }
    fn cached(&self, py: Python<'_>, port: &str) -> PyResult<Py<PyAny>> {
        let value = self.ui.lock().unwrap().cached(port);
        to_py(py, &value)
    }
}

/// A Python object's `on_action(name, ui)` / `on_finished(ui)`.
struct PyHooks {
    obj: Py<PyAny>,
    finished: bool,
}

impl PyHooks {
    fn call(&self, ui: &mut Ui, method: &str, name: Option<&str>) -> Result<(), KernelError> {
        Python::attach(|py| {
            let pyui =
                Py::new(py, PyUi { ui: Mutex::new(std::mem::take(ui)) }).map_err(|e| kernel_error(py, e))?;
            let result = match name {
                Some(n) => self.obj.call_method1(py, method, (n, pyui.clone_ref(py))),
                None => self.obj.call_method1(py, method, (pyui.clone_ref(py),)),
            };
            *ui = std::mem::take(&mut *pyui.borrow(py).ui.lock().unwrap());
            result.map(|_| ()).map_err(|e| kernel_error(py, e))
        })
    }
}

impl Hooks for PyHooks {
    fn on_action(&self, name: &str, ui: &mut Ui) -> Result<(), KernelError> {
        self.call(ui, "on_action", Some(name))
    }
    fn on_finished(&self, ui: &mut Ui) -> Result<(), KernelError> {
        self.call(ui, "on_finished", None)
    }
    fn wants_finished(&self) -> bool {
        self.finished
    }
    /// `obj.facts(values)`: plain JSON data.
    fn facts(&self, values: &ValueMap) -> Result<Value, KernelError> {
        Python::attach(|py| {
            let args = map_to_py(py, values).map_err(|e| kernel_error(py, e))?;
            let facts = self.obj.call_method1(py, "facts", (args,)).map_err(|e| kernel_error(py, e))?;
            deep_native(facts.bind(py)).map_err(|e| kernel_error(py, e))
        })
    }
    /// `obj.shape(facts)`: `(inputs, outputs, params)`.
    fn shape(&self, facts: &Value) -> Result<Shape, KernelError> {
        Python::attach(|py| {
            let facts = to_py(py, facts).map_err(|e| kernel_error(py, e))?;
            let shape = self.obj.call_method1(py, "shape", (facts,)).map_err(|e| kernel_error(py, e))?;
            shape_spec(shape.bind(py)).map_err(|e| kernel_error(py, e))
        })
    }
}

// ── Python kernels ───────────────────────────────────────────────────

/// A kernel whose `compute` is a Python object's.
struct PyKernel {
    obj: Py<PyAny>,
}

fn kernel_error(py: Python<'_>, e: PyErr) -> KernelError {
    let traceback = py
        .import("traceback")
        .and_then(|tb| tb.call_method1("format_exception", (e.value(py),)))
        .and_then(|lines| lines.extract::<Vec<String>>())
        .map(|lines| lines.concat())
        .ok();
    KernelError { message: e.value(py).to_string(), traceback, payload: Some(to_value(e.value(py).as_any())) }
}

impl Kernel for PyKernel {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        Python::attach(|py| {
            let pyctx = Py::new(py, PyCtx { buf: Mutex::new(CtxBuf::default()), cancel: ctx.cancel_flag() })
                .map_err(|e| kernel_error(py, e))?;
            let args = map_to_py(py, inputs).map_err(|e| kernel_error(py, e))?;
            let result = self.obj.call_method1(py, "compute", (args, pyctx.clone_ref(py)));
            // Effects stand whatever the outcome (as ctx.display does in Python).
            let buf = std::mem::take(&mut *pyctx.borrow(py).buf.lock().unwrap());
            for (name, value) in buf.displays {
                ctx.display(&name, value);
            }
            for (port, value) in buf.streams {
                ctx.stream(&port, value);
            }
            if let Some(p) = buf.progress {
                ctx.progress(p);
            }
            let result = result.map_err(|e| kernel_error(py, e))?;
            let result = result.bind(py);
            if result.is_none() {
                return Ok(KernelOutput::Nothing);
            }
            if let Ok(dict) = result.cast::<PyDict>() {
                let mut out = ValueMap::new();
                for (k, v) in dict.iter() {
                    out.insert(k.str().map(|s| s.to_string()).unwrap_or_default(), to_value(&v));
                }
                return Ok(KernelOutput::Map(out));
            }
            Ok(KernelOutput::Scalar(to_value(result)))
        })
    }

    fn get_state(&self) -> Value {
        Python::attach(|py| match self.obj.call_method0(py, "get_state") {
            Ok(state) if !state.is_none(py) => to_value(state.bind(py)),
            _ => Value::None,
        })
    }

    /// Hooks when the object has `on_action`, `on_finished` or, for a
    /// dynamic node, `facts` and `shape`; `on_finished` runs after each
    /// evaluation unless `wants_finished` is false.
    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Python::attach(|py| {
            let obj = self.obj.bind(py);
            let has = |name: &str| obj.hasattr(name).unwrap_or(false);
            if !has("on_action") && !has("on_finished") && !has("shape") {
                return None;
            }
            let finished = has("on_finished")
                && obj.getattr("wants_finished").ok().map_or(true, |w| w.is_truthy().unwrap_or(true));
            Some(Arc::new(PyHooks { obj: self.obj.clone_ref(py), finished }) as Arc<dyn Hooks>)
        })
    }

    fn set_state(&mut self, state: &Value) {
        Python::attach(|py| {
            if let Ok(s) = to_py(py, state) {
                let _ = self.obj.call_method1(py, "set_state", (s,));
            }
        })
    }
}

/// The engine's hook into Python converters (`convert_for_port`).
struct PyCastHook(Py<PyAny>);

impl CastHook for PyCastHook {
    fn cast(&self, value: &Value, source: &str, target: &str, site: &str) -> Result<Value, String> {
        Python::attach(|py| {
            let v = to_py(py, value).map_err(|e| e.to_string())?;
            self.0
                .call1(py, (v, source, target, site))
                .map(|r| to_value(r.bind(py)))
                .map_err(|e| e.value(py).to_string())
        })
    }
}

// ── jobs: one evaluation, computed anywhere ──────────────────────────

/// One evaluation taken out of the engine (`Engine.prepare`).  Call
/// `run()` on any thread -- it releases the GIL unless the kernel is
/// Python -- then hand it back with `Engine.finish(job)`.
#[pyclass(module = "weave_rs")]
struct Job {
    inner: Mutex<Option<CoreJob>>,
    node: u32,
}

#[pymethods]
impl Job {
    #[getter]
    fn node(&self) -> u32 {
        self.node
    }

    fn inputs<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        let guard = self.inner.lock().unwrap();
        let job = guard.as_ref().ok_or_else(|| PyRuntimeError::new_err("job already finished"))?;
        map_to_py(py, job.inputs())
    }

    /// `(message, traceback, exception)` if the job failed -- its gather
    /// (a cast) or its kernel -- else `None`.
    fn error(&self, py: Python<'_>) -> PyResult<Option<ErrorInfo>> {
        let guard = self.inner.lock().unwrap();
        let Some(job) = guard.as_ref() else { return Ok(None) };
        Ok(match job.error() {
            None => None,
            Some(e) => {
                let payload = match &e.payload {
                    Some(v) => to_py(py, v)?,
                    None => py.None(),
                };
                Some((e.message.clone(), e.traceback.clone(), payload))
            }
        })
    }

    fn run(&self, py: Python<'_>) -> PyResult<()> {
        let mut job = self
            .inner
            .lock()
            .unwrap()
            .take()
            .ok_or_else(|| PyRuntimeError::new_err("job already finished"))?;
        let job = py.detach(move || {
            job.run();
            job
        });
        *self.inner.lock().unwrap() = Some(job);
        Ok(())
    }
}

// ── the engine ───────────────────────────────────────────────────────

/// The Weave dataflow engine (`weave_core::Engine`).
#[pyclass(module = "weave_rs")]
struct Engine {
    /// Shared with a plugin host, whose reloads swap this engine's nodes.
    inner: Arc<Mutex<CoreEngine>>,
}

impl Engine {
    fn lock(&self) -> PyResult<MutexGuard<'_, CoreEngine>> {
        self.inner.try_lock().map_err(|_| PyRuntimeError::new_err("engine busy"))
    }
}

/// `(message, traceback, exception)`.
type ErrorInfo = (String, Option<String>, Py<PyAny>);

fn node_values(which: &str) -> PyResult<NodeValues> {
    NodeValues::parse(which)
        .ok_or_else(|| PyValueError::new_err(format!("unknown values {which:?} (last_valid, port_defaults)")))
}

fn node(id: u32) -> NodeId {
    NodeId(id)
}

fn parse_role(name: &str) -> PyResult<Role> {
    Role::parse(name).ok_or_else(|| PyValueError::new_err(format!("unknown role {name:?}")))
}

fn ids(roots: Option<Vec<u32>>) -> Option<Vec<NodeId>> {
    roots.map(|r| r.into_iter().map(NodeId).collect())
}

#[pymethods]
impl Engine {
    #[new]
    fn new() -> Self {
        Engine { inner: Arc::new(Mutex::new(CoreEngine::new())) }
    }

    /// Evaluations in flight: prepared jobs not yet finished or dropped,
    /// plus held tokens. What `Document.tick` waits on.
    fn fence_count(&self) -> PyResult<usize> {
        Ok(self.lock()?.fence().count())
    }

    /// Hold the fence for work the engine does not run itself
    /// (`with eng.hold_fence(): ...`).
    #[pyo3(signature = (owner=""))]
    fn hold_fence(&self, owner: &str) -> PyResult<doc::FenceToken> {
        Ok(doc::FenceToken::new(self.lock()?.fence().acquire_for(owner)))
    }

    /// `[(owner, seconds_held)]`, longest-held first.
    fn fence_holders(&self) -> PyResult<Vec<(String, f64)>> {
        Ok(self.lock()?.fence().holders().into_iter().map(|h| (h.owner, h.held_for.as_secs_f64())).collect())
    }

    /// `[(node_uid or None, owner, seconds_held)]`, longest-held first.
    fn fence_tokens(&self) -> PyResult<Vec<(Option<String>, String, f64)>> {
        Ok(self
            .lock()?
            .fence()
            .holders()
            .into_iter()
            .map(|h| (h.node, h.owner, h.held_for.as_secs_f64()))
            .collect())
    }

    /// The uids an edit of `uids` can set evaluating: themselves, their
    /// downstream cascade, and running upstream computes it waits on.
    fn cascade_of(&self, uids: Vec<String>) -> PyResult<Vec<String>> {
        let mut out: Vec<String> =
            self.lock()?.cascade_of(uids.iter().map(String::as_str)).into_iter().collect();
        out.sort();
        Ok(out)
    }

    /// Evaluations in flight that an edit of `uids` waits for (its
    /// cascade's jobs and every host token); unrelated computes excluded.
    fn fence_count_for(&self, uids: Vec<String>) -> PyResult<usize> {
        Ok(self.lock()?.fence_count_for(uids.iter().map(String::as_str)))
    }

    // ── building ────────────────────────────────────────────────────

    /// Add a node with a native kernel from the catalog (`kinds()`).
    #[pyo3(signature = (kind, title=None))]
    fn add_node(&self, kind: &str, title: Option<&str>) -> PyResult<u32> {
        let (spec, kernel) = match catalog().get(kind) {
            Some(entry) => (entry.spec.clone(), (entry.make)()),
            None => {
                let made = plugin::plugin_registry().get(kind)
                    .ok_or_else(|| PyKeyError::new_err(format!("no native kernel {kind:?}")))?;
                (made.spec.clone(), made.kernel())
            }
        };
        let mut eng = self.lock()?;
        let id = eng.add_node(&spec, kernel);
        if let Some(t) = title {
            eng.set_title(id, t).map_err(err)?;
        }
        Ok(id.0)
    }

    /// Add a node whose kernel is `kernel.compute(inputs, ctx)`.
    ///
    /// `inputs` / `outputs`: `[(name, datatype)]`; `params`:
    /// `[(name, role, default, persist[, enabled])]` with roles
    /// `BIDIRECTIONAL`, `INPUT`, `INTERNAL`, `DISPLAY`, `OUTPUT`, `ACTION`
    /// (a button; its default is its label).  `get_state()` /
    /// `set_state()` on the kernel, if present, are its saved state;
    /// `on_action(name, ui)` and `on_finished(ui)` are its hooks (C2).
    ///
    /// A dynamic node (R6) names its `structure_keys` and the `facts` its
    /// ports and params were built for; its kernel's `facts(values)` and
    /// `shape(facts)` (`(inputs, outputs, params)`) let the engine reshape
    /// it.
    #[pyo3(signature = (kernel, class_name, inputs, outputs, params, manual=false, title=None,
                        structure_keys=None, facts=None))]
    #[allow(clippy::too_many_arguments)]
    fn add_python_node(
        &self,
        kernel: Py<PyAny>,
        class_name: &str,
        inputs: Vec<(String, String)>,
        outputs: Vec<(String, String)>,
        params: Vec<Bound<'_, PyAny>>,
        manual: bool,
        title: Option<&str>,
        structure_keys: Option<Vec<String>>,
        facts: Option<Bound<'_, PyAny>>,
    ) -> PyResult<u32> {
        let mut spec = NodeSpec::new(class_name).manual(manual);
        spec.title = title.unwrap_or(class_name).to_string();
        spec.inputs = inputs.into_iter().map(|(name, datatype)| PortSpec { name, datatype }).collect();
        spec.outputs = outputs.into_iter().map(|(name, datatype)| PortSpec { name, datatype }).collect();
        spec.params = params.iter().map(param_spec).collect::<PyResult<_>>()?;
        spec.structure_keys = structure_keys.unwrap_or_default();
        spec.facts = facts.as_ref().map(deep_native).transpose()?.unwrap_or_default();
        Ok(self.lock()?.add_node(&spec, Box::new(PyKernel { obj: kernel })).0)
    }

    // ── dynamic shape (R6) ──────────────────────────────────────────

    fn structure_keys(&self, node_id: u32) -> PyResult<Vec<String>> {
        Ok(self.lock()?.structure_keys(node(node_id)).map_err(err)?.to_vec())
    }

    fn is_dynamic(&self, node_id: u32) -> PyResult<bool> {
        self.lock()?.is_dynamic(node(node_id)).map_err(err)
    }

    /// The facts the node's shape was built for (`None`: static).
    fn facts(&self, py: Python<'_>, node_id: u32) -> PyResult<Py<PyAny>> {
        let facts = self.lock()?.facts(node(node_id)).map_err(err)?.clone();
        to_py(py, &facts)
    }

    /// Record the facts a host built the node's shape for itself.
    fn set_facts_quiet(&self, node_id: u32, facts: Bound<'_, PyAny>) -> PyResult<()> {
        let facts = deep_native(&facts)?;
        self.lock()?.set_facts_quiet(node(node_id), facts).map_err(err)
    }

    /// Re-derive the facts; reshape if they moved. Returns whether it did.
    fn reshape(&self, node_id: u32) -> PyResult<bool> {
        self.lock()?.reshape(node(node_id)).map_err(err)
    }

    /// Give the node the shape of saved `facts` outright (a load).
    fn restore_shape(&self, node_id: u32, facts: Bound<'_, PyAny>) -> PyResult<()> {
        let facts = deep_native(&facts)?;
        self.lock()?.restore_shape(node(node_id), facts).map_err(err)
    }

    /// `[(output, port, peer, peer_port)]`: wires a shape change took away,
    /// kept for a shape that brings the port back.
    fn parked_wires(&self, node_id: u32) -> PyResult<Vec<(bool, String, u32, String)>> {
        Ok(self
            .lock()?
            .parked_wires(node(node_id))
            .map_err(err)?
            .iter()
            .map(|w| (w.output, w.port.clone(), w.peer.0, w.peer_port.clone()))
            .collect())
    }

    // ── actions and on_finished (C2) ────────────────────────────────

    /// Press the action `name`: its handler runs and what it asks is
    /// applied. Raises for a disabled action, and re-raises what the
    /// handler raised (after applying what it asked first).
    fn press(&self, node_id: u32, name: &str) -> PyResult<()> {
        self.lock()?.press(node(node_id), name).map_err(err)
    }

    /// The node's action names, in declaration order.
    fn actions(&self, node_id: u32) -> PyResult<Vec<String>> {
        self.lock()?.actions(node(node_id)).map_err(err)
    }

    fn is_enabled(&self, node_id: u32, name: &str) -> PyResult<bool> {
        self.lock()?.is_enabled(node(node_id), name).map_err(err)
    }

    fn set_enabled(&self, node_id: u32, name: &str, enabled: bool) -> PyResult<()> {
        self.lock()?.set_enabled(node(node_id), name, enabled).map_err(err)
    }

    /// The activity indicator a hook set (`ui.set_busy`).
    fn activity(&self, node_id: u32) -> PyResult<bool> {
        self.lock()?.activity(node(node_id)).map_err(err)
    }

    fn remove_node(&self, node_id: u32) -> PyResult<()> {
        self.lock()?.remove_node(node(node_id)).map_err(err)
    }

    /// Wire `src.output -> dst.input` (replacing what fed the input).
    /// `check_types` applies the canvas rule; headless wiring does not.
    #[pyo3(signature = (src, output, dst, input, check_types=false))]
    fn connect(&self, src: u32, output: &str, dst: u32, input: &str, check_types: bool) -> PyResult<()> {
        self.lock()?.connect(node(src), output, node(dst), input, check_types).map_err(err)
    }

    fn disconnect(&self, dst: u32, input: &str) -> PyResult<()> {
        self.lock()?.disconnect(node(dst), input).map_err(err)
    }

    fn source_of(&self, dst: u32, input: &str) -> PyResult<Option<(u32, String)>> {
        Ok(self.lock()?.source_of(node(dst), input).map(|(n, p)| (n.0, p)))
    }

    fn connections(&self) -> PyResult<Vec<(u32, String, u32, String)>> {
        Ok(self.lock()?.connections().into_iter().map(|(s, o, d, i)| (s.0, o, d.0, i)).collect())
    }

    fn node_ids(&self) -> PyResult<Vec<u32>> {
        Ok(self.lock()?.node_ids().into_iter().map(|n| n.0).collect())
    }

    // ── parameters, states ──────────────────────────────────────────

    /// Set a parameter as a user edit (the node and downstream go dirty).
    fn set_param(&self, node_id: u32, name: &str, value: Bound<'_, PyAny>) -> PyResult<()> {
        self.lock()?.set_param(node(node_id), name, to_value(&value)).map_err(err)
    }

    /// Set a parameter without dirtying (restoring saved values).
    fn set_param_quiet(&self, node_id: u32, name: &str, value: Bound<'_, PyAny>) -> PyResult<()> {
        self.lock()?.set_param_quiet(node(node_id), name, to_value(&value)).map_err(err)
    }

    fn param(&self, py: Python<'_>, node_id: u32, name: &str) -> PyResult<Py<PyAny>> {
        let v = self.lock()?.param(node(node_id), name).map_err(err)?;
        to_py(py, &v)
    }

    /// `{name: value}` of every parameter.
    fn params<'py>(&self, py: Python<'py>, node_id: u32) -> PyResult<Bound<'py, PyDict>> {
        let eng = self.lock()?;
        let dict = PyDict::new(py);
        for (name, p) in eng.params(node(node_id)).map_err(err)? {
            dict.set_item(name, to_py(py, &p.value)?)?;
        }
        Ok(dict)
    }

    fn state(&self, node_id: u32) -> PyResult<&'static str> {
        Ok(self.lock()?.state(node(node_id)).map_err(err)?.name())
    }

    /// `NORMAL`, `PASSTHROUGH` or `DISABLED`.
    fn set_state(&self, node_id: u32, state: &str) -> PyResult<()> {
        let s = NodeState::parse(state)
            .ok_or_else(|| PyValueError::new_err(format!("unknown state {state:?}")))?;
        self.lock()?.set_state(node(node_id), s).map_err(err)
    }

    /// `USE_LAST_VALID`, `USE_NONE`, `USE_DEFAULT` or `PROPAGATE_DISABLED`.
    fn set_disabled_behavior(&self, node_id: u32, behavior: &str) -> PyResult<()> {
        let b = DisabledBehavior::parse(behavior)
            .ok_or_else(|| PyValueError::new_err(format!("unknown behavior {behavior:?}")))?;
        self.lock()?.set_disabled_behavior(node(node_id), b).map_err(err)
    }

    fn set_port_default(&self, node_id: u32, port: &str, value: Bound<'_, PyAny>) -> PyResult<()> {
        self.lock()?.set_port_default(node(node_id), port, to_value(&value)).map_err(err)
    }

    fn is_dirty(&self, node_id: u32) -> PyResult<bool> {
        self.lock()?.is_dirty(node(node_id)).map_err(err)
    }

    fn set_dirty(&self, node_id: u32) -> PyResult<()> {
        let mut eng = self.lock()?;
        if !eng.contains(node(node_id)) {
            return Err(err(EngineError::NoNode(node(node_id))));
        }
        eng.set_dirty(node(node_id));
        Ok(())
    }

    #[pyo3(signature = (node_id, preserve_last_valid=true))]
    fn invalidate_cache(&self, node_id: u32, preserve_last_valid: bool) -> PyResult<()> {
        self.lock()?.invalidate_cache(node(node_id), preserve_last_valid).map_err(err)
    }

    /// Request cancellation of the node's running compute.  Safe to call
    /// while another thread runs the job.
    fn cancel(&self, node_id: u32) -> PyResult<()> {
        // Not through the engine lock: the engine may be busy running it.
        let flag = match self.inner.try_lock() {
            Ok(eng) => eng.cancel_flag(node(node_id)).map_err(err)?,
            Err(_) => return Err(PyRuntimeError::new_err("engine busy; cancel through Job")),
        };
        flag.store(true, Ordering::Relaxed);
        Ok(())
    }

    // ── evaluating ──────────────────────────────────────────────────

    /// The value of `node.port`, evaluating upstream as needed.
    fn request(&self, py: Python<'_>, node_id: u32, port: &str) -> PyResult<Py<PyAny>> {
        let v = self.lock()?.request(node(node_id), port).map_err(err)?;
        to_py(py, &v)
    }

    /// The cached value of an output, without evaluating.
    fn cached(&self, py: Python<'_>, node_id: u32, port: &str) -> PyResult<Py<PyAny>> {
        let v = self.lock()?.cached(node(node_id), port).map_err(err)?;
        to_py(py, &v)
    }

    fn evaluate(&self, node_id: u32) -> PyResult<()> {
        self.lock()?.evaluate(node(node_id)).map_err(err)
    }

    /// Evaluate now, even if clean or manual (`ui.execute`).
    fn trigger(&self, node_id: u32) -> PyResult<()> {
        self.lock()?.trigger(node(node_id)).map_err(err)
    }

    /// Evaluate every dirty, non-manual node reachable from `roots`
    /// (all nodes by default), upstream first (`run_graph`).
    #[pyo3(signature = (roots=None))]
    fn run(&self, roots: Option<Vec<u32>>) -> PyResult<()> {
        let roots = ids(roots);
        self.lock()?.run(roots.as_deref());
        Ok(())
    }

    /// As `run`, computing independent nodes in parallel on `threads`
    /// workers.  Releases the GIL for the whole run.
    #[pyo3(signature = (roots=None, threads=None))]
    fn run_parallel(&self, py: Python<'_>, roots: Option<Vec<u32>>, threads: Option<usize>) -> PyResult<()> {
        let roots = ids(roots);
        let mut eng = self.lock()?;
        let eng: &mut CoreEngine = &mut eng;
        py.detach(|| eng.run_parallel(roots.as_deref(), threads));
        Ok(())
    }

    /// Gather the node's inputs into a `Job` (or `None` if the node is
    /// disabled or already computing).  `job.run()` computes it on any
    /// thread; `finish(job)` applies the result.
    fn prepare(&self, node_id: u32) -> PyResult<Option<Job>> {
        Ok(self
            .lock()?
            .prepare(node(node_id))
            .map_err(err)?
            .map(|j| Job { node: node_id, inner: Mutex::new(Some(j)) }))
    }

    /// A job over inputs the host gathered (`{name: value}`); nothing is
    /// pulled. `None` if the node is disabled or already computing. Run it
    /// with `job.run()`, then `finish(job)` or `abandon(job)`.
    #[pyo3(signature = (node_id, inputs, label=None))]
    fn prepare_with(
        &self,
        node_id: u32,
        inputs: Bound<'_, PyDict>,
        label: Option<&str>,
    ) -> PyResult<Option<Job>> {
        let mut map = ValueMap::new();
        for (k, v) in inputs.iter() {
            map.insert(k.str()?.to_string(), to_value(&v));
        }
        Ok(self
            .lock()?
            .prepare_labelled(node(node_id), map, label)
            .map_err(err)?
            .map(|j| Job { node: node_id, inner: Mutex::new(Some(j)) }))
    }

    // -- host-owned dataflow state (R5c-3): written through, no events,
    // no propagation, no snapshot.

    fn set_dirty_flag(&self, node_id: u32, dirty: bool) -> PyResult<()> {
        self.lock()?.set_dirty_flag(node(node_id), dirty).map_err(err)
    }

    fn set_manual(&self, node_id: u32, manual: bool) -> PyResult<()> {
        self.lock()?.set_manual(node(node_id), manual).map_err(err)
    }

    fn is_manual(&self, node_id: u32) -> PyResult<bool> {
        self.lock()?.is_manual(node(node_id)).map_err(err)
    }

    /// The host computes the node outside an engine job: pulls skip it.
    fn set_busy(&self, node_id: u32, busy: bool) -> PyResult<()> {
        self.lock()?.set_busy(node(node_id), busy).map_err(err)
    }

    fn is_busy(&self, node_id: u32) -> PyResult<bool> {
        self.lock()?.is_busy(node(node_id)).map_err(err)
    }

    /// The state alone (`set_state` also snapshots and dirties downstream).
    fn set_state_quiet(&self, node_id: u32, state: &str) -> PyResult<()> {
        let s = NodeState::parse(state)
            .ok_or_else(|| PyValueError::new_err(format!("unknown state {state:?}")))?;
        self.lock()?.set_state_quiet(node(node_id), s).map_err(err)
    }

    fn disabled_behavior(&self, node_id: u32) -> PyResult<&'static str> {
        Ok(self.lock()?.disabled_behavior(node(node_id)).map_err(err)?.name())
    }

    /// `[(port, value)]` of `"last_valid"` or `"port_defaults"`.
    fn values(&self, py: Python<'_>, node_id: u32, which: &str) -> PyResult<Vec<(String, Py<PyAny>)>> {
        let which = node_values(which)?;
        let eng = self.lock()?;
        let map = eng.values(node(node_id), which).map_err(err)?;
        map.iter().map(|(k, v)| Ok((k.clone(), to_py(py, v)?))).collect()
    }

    fn set_value(&self, node_id: u32, which: &str, port: &str, value: Bound<'_, PyAny>) -> PyResult<()> {
        let which = node_values(which)?;
        self.lock()?.set_value(node(node_id), which, port, to_value(&value)).map_err(err)
    }

    /// True when `port` had a value.
    fn remove_value(&self, node_id: u32, which: &str, port: &str) -> PyResult<bool> {
        let which = node_values(which)?;
        Ok(self.lock()?.remove_value(node(node_id), which, port).map_err(err)?.is_some())
    }

    fn clear_values(&self, node_id: u32, which: &str) -> PyResult<()> {
        let which = node_values(which)?;
        self.lock()?.clear_values(node(node_id), which).map_err(err)
    }

    /// The node with this uid, if any (R5d-6).
    fn find_uid(&self, uid: &str) -> PyResult<Option<u32>> {
        Ok(self.lock()?.find_uid(uid).map(|n| n.0))
    }

    /// Give a node a new Python kernel: a view binding to a node the
    /// document made (R5d-6).
    fn set_python_kernel(&self, node_id: u32, kernel: Py<PyAny>) -> PyResult<()> {
        self.lock()?.set_kernel(node(node_id), Box::new(PyKernel { obj: kernel })).map_err(err)
    }

    /// Add one port at the end of its side (an edit; `Event::Ports`).
    #[pyo3(signature = (node_id, name, datatype, output=false))]
    fn add_port(&self, node_id: u32, name: &str, datatype: &str, output: bool) -> PyResult<()> {
        self.lock()?.add_port(node(node_id), name, datatype, output).map_err(err)
    }

    /// Remove one port and cut its wires (an edit; `Event::Ports`).
    #[pyo3(signature = (node_id, name, output=false))]
    fn remove_port(&self, node_id: u32, name: &str, output: bool) -> PyResult<()> {
        self.lock()?.remove_port(node(node_id), name, output).map_err(err)
    }

    /// The host pulls and evaluates the node itself: plans stop at it.
    fn set_opaque(&self, node_id: u32, opaque: bool) -> PyResult<()> {
        self.lock()?.set_opaque(node(node_id), opaque).map_err(err)
    }

    fn is_opaque(&self, node_id: u32) -> PyResult<bool> {
        self.lock()?.is_opaque(node(node_id)).map_err(err)
    }

    /// The downstream dirty walk from `node_id` (not marked itself):
    /// `[(node, turned_dirty)]` in the order `_mark_downstream_dirty`
    /// visits, each node marked dirty.
    fn walk_dirty(&self, node_id: u32) -> PyResult<Vec<(u32, bool)>> {
        Ok(self.lock()?.walk_dirty(node(node_id)).map_err(err)?.into_iter().map(|(n, t)| (n.0, t)).collect())
    }

    /// Whether a pull would evaluate the node now.
    fn is_pullable(&self, node_id: u32) -> PyResult<bool> {
        self.lock()?.is_pullable(node(node_id)).map_err(err)
    }

    /// The nodes a pull of `node_id` evaluates, upstream first, skipping
    /// `visited` -- the order Python's recursion would take, as a list.
    #[pyo3(signature = (node_id, visited=Vec::new()))]
    fn plan_pull(&self, node_id: u32, visited: Vec<u32>) -> PyResult<Vec<u32>> {
        let visited: Vec<NodeId> = visited.into_iter().map(node).collect();
        Ok(self.lock()?.plan_pull(node(node_id), &visited).map_err(err)?.into_iter().map(|n| n.0).collect())
    }

    /// Pulls never evaluate a dirty source; the host evaluates (the canvas).
    fn set_host_driven(&self, on: bool) -> PyResult<()> {
        self.lock()?.set_host_driven(on);
        Ok(())
    }

    /// A job gathered by the engine's rules (wires with casts, parameters
    /// backing unconnected inputs, `INTERNAL` parameters), except the
    /// ports in `overrides` (`{port: value}`, pulled by the host). A gather
    /// that fails comes back as a failed job (`job.error()`).
    #[pyo3(signature = (node_id, overrides, site="main", label=None))]
    fn prepare_host(
        &self,
        node_id: u32,
        overrides: Bound<'_, PyDict>,
        site: &str,
        label: Option<&str>,
    ) -> PyResult<Option<Job>> {
        let mut map = ValueMap::new();
        for (k, v) in overrides.iter() {
            map.insert(k.str()?.to_string(), to_value(&v));
        }
        Ok(self
            .lock()?
            .prepare_host(node(node_id), map, site, label)
            .map_err(err)?
            .map(|j| Job { node: node_id, inner: Mutex::new(Some(j)) }))
    }

    /// Replace the node's ports `[(name, datatype)]`, keeping the wires of
    /// names that remain.
    fn set_ports(
        &self,
        node_id: u32,
        inputs: Vec<(String, String)>,
        outputs: Vec<(String, String)>,
    ) -> PyResult<()> {
        self.lock()?.set_ports(node(node_id), inputs, outputs).map_err(err)
    }

    /// Replace the node's parameters `[(name, role, value)]`.
    fn set_params(&self, node_id: u32, params: Vec<(String, String, Bound<'_, PyAny>)>) -> PyResult<()> {
        let mut out = Vec::with_capacity(params.len());
        for (name, role, value) in params {
            out.push((name, parse_role(&role)?, to_value(&value)));
        }
        self.lock()?.set_params(node(node_id), out).map_err(err)
    }

    /// Give a job back without applying its result: the node stops
    /// computing and the job's fence token is released. A finished or
    /// abandoned job is ignored.
    fn abandon(&self, job: &Job) -> PyResult<()> {
        if let Some(j) = job.inner.lock().unwrap().take() {
            self.lock()?.abandon(j);
        }
        Ok(())
    }

    /// `[(port, value, valid)]` in output order.
    fn cache_entries(&self, py: Python<'_>, node_id: u32) -> PyResult<Vec<(String, Py<PyAny>, bool)>> {
        let entries = self.lock()?.cache_entries(node(node_id)).map_err(err)?;
        entries.into_iter().map(|(k, e)| Ok((k, to_py(py, &e.value)?, e.valid))).collect()
    }

    /// Replace the cache with `[(port, value, valid)]`.
    fn replace_cache(&self, node_id: u32, entries: Vec<(String, Bound<'_, PyAny>, bool)>) -> PyResult<()> {
        let entries = entries
            .into_iter()
            .map(|(k, v, valid)| (k, weave_core::engine::CacheEntry { value: to_value(&v), valid }))
            .collect();
        self.lock()?.replace_cache(node(node_id), entries).map_err(err)
    }

    fn set_cache_entry(
        &self,
        node_id: u32,
        port: &str,
        value: Bound<'_, PyAny>,
        valid: bool,
    ) -> PyResult<()> {
        let entry = weave_core::engine::CacheEntry { value: to_value(&value), valid };
        self.lock()?.set_cache_entry(node(node_id), port, entry).map_err(err)
    }

    fn remove_cache_entry(&self, node_id: u32, port: &str) -> PyResult<bool> {
        Ok(self.lock()?.remove_cache_entry(node(node_id), port).map_err(err)?.is_some())
    }

    fn set_cache_valid(&self, node_id: u32, port: &str, valid: bool) -> PyResult<()> {
        self.lock()?.set_cache_valid(node(node_id), port, valid).map_err(err)
    }

    fn finish(&self, job: &Job) -> PyResult<()> {
        let j = job
            .inner
            .lock()
            .unwrap()
            .take()
            .ok_or_else(|| PyRuntimeError::new_err("job already finished"))?;
        self.lock()?.finish(j);
        Ok(())
    }

    // ── results and effects ─────────────────────────────────────────

    /// `(message, traceback, exception)` of the last failed compute.
    fn last_error(&self, py: Python<'_>, node_id: u32) -> PyResult<Option<ErrorInfo>> {
        let eng = self.lock()?;
        Ok(match eng.last_error(node(node_id)).map_err(err)? {
            None => None,
            Some(e) => {
                let payload = match &e.payload {
                    Some(v) => to_py(py, v)?,
                    None => py.None(),
                };
                Some((e.message.clone(), e.traceback.clone(), payload))
            }
        })
    }

    /// What the node's display controls show.
    fn displays<'py>(&self, py: Python<'py>, node_id: u32) -> PyResult<Bound<'py, PyDict>> {
        let eng = self.lock()?;
        map_to_py(py, eng.displays(node(node_id)).map_err(err)?)
    }

    fn progress(&self, node_id: u32) -> PyResult<i32> {
        self.lock()?.progress(node(node_id)).map_err(err)
    }

    /// Streamed previews since the last call: `[(port, value)]`.
    fn take_streams(&self, py: Python<'_>, node_id: u32) -> PyResult<Vec<(String, Py<PyAny>)>> {
        let streams = self.lock()?.take_streams(node(node_id)).map_err(err)?;
        streams.into_iter().map(|(p, v)| Ok((p, to_py(py, &v)?))).collect()
    }

    /// Start or stop recording events for `take_events`.
    /// Record events; `kinds` keeps only those kinds (`"dirty"`,
    /// `"evaluated"`, `"failed"`, `"display"`, `"param"`, `"wire"`, `"title"`,
    /// `"state"`).
    #[pyo3(signature = (on, kinds=None))]
    fn record_events(&self, on: bool, kinds: Option<Vec<String>>) -> PyResult<()> {
        let kinds = match kinds {
            None => None,
            Some(names) => Some(
                names
                    .iter()
                    .map(|n| match n.as_str() {
                        "dirty" => Ok("dirty"),
                        "evaluated" => Ok("evaluated"),
                        "failed" => Ok("failed"),
                        "display" => Ok("display"),
                        "param" => Ok("param"),
                        "wire" => Ok("wire"),
                        "title" => Ok("title"),
                        "state" => Ok("state"),
                        "ports" => Ok("ports"),
                        "node_added" => Ok("node_added"),
                        "node_removed" => Ok("node_removed"),
                        "ui" => Ok("ui"),
                        "activity" => Ok("activity"),
                        "execute" => Ok("execute"),
                        "group" => Ok("group"),
                        "shape" => Ok("shape"),
                        other => Err(PyValueError::new_err(format!("unknown event kind {other:?}"))),
                    })
                    .collect::<PyResult<Vec<&'static str>>>()?,
            ),
        };
        let mut eng = self.lock()?;
        eng.record_events(on);
        eng.set_event_kinds(kinds);
        Ok(())
    }

    /// `[(kind, node, detail)]`: `dirty`, `evaluated`, `failed`, `display`,
    /// `param` (detail: the parameter's name), `wire` (detail: the input),
    /// `title`, `state` (detail: the state asked for).
    fn take_events(&self) -> PyResult<Vec<(&'static str, u32, Option<String>)>> {
        Ok(self
            .lock()?
            .take_events()
            .into_iter()
            .map(|e| match e {
                Event::Dirty(n) => ("dirty", n.0, None),
                Event::Evaluated(n) => ("evaluated", n.0, None),
                Event::Failed(n) => ("failed", n.0, None),
                Event::Display(n, name) => ("display", n.0, Some(name)),
                Event::Param(n, name) => ("param", n.0, Some(name)),
                Event::Wire(n, input) => ("wire", n.0, Some(input)),
                Event::Title(n) => ("title", n.0, None),
                Event::State(n, state) => ("state", n.0, Some(state.name().to_string())),
                Event::Ports(n) => ("ports", n.0, None),
                Event::NodeAdded(n) => ("node_added", n.0, None),
                // The node is gone: no id, its uid as the detail.
                Event::NodeRemoved(uid) => ("node_removed", u32::MAX, Some(uid)),
                Event::Ui(n, name) => ("ui", n.0, Some(name)),
                Event::Activity(n) => ("activity", n.0, None),
                Event::Execute(n) => ("execute", n.0, None),
                Event::Group(uid) => ("group", u32::MAX, Some(uid)),
                Event::Shape(n) => ("shape", n.0, None),
                Event::Rebound(n) => ("rebound", n.0, None),
            })
            .collect())
    }

    // ── identity ────────────────────────────────────────────────────

    fn uid(&self, node_id: u32) -> PyResult<String> {
        Ok(self.lock()?.uid(node(node_id)).map_err(err)?.to_string())
    }
    fn set_uid(&self, node_id: u32, uid: &str) -> PyResult<()> {
        self.lock()?.set_uid(node(node_id), uid).map_err(err)
    }
    fn class_name(&self, node_id: u32) -> PyResult<String> {
        Ok(self.lock()?.class_name(node(node_id)).map_err(err)?.to_string())
    }
    fn title(&self, node_id: u32) -> PyResult<String> {
        Ok(self.lock()?.title(node(node_id)).map_err(err)?.to_string())
    }
    fn set_title(&self, node_id: u32, title: &str) -> PyResult<()> {
        self.lock()?.set_title(node(node_id), title).map_err(err)
    }
    fn inputs(&self, node_id: u32) -> PyResult<Vec<(String, String)>> {
        self.lock()?.inputs(node(node_id)).map_err(err)
    }
    fn outputs(&self, node_id: u32) -> PyResult<Vec<(String, String)>> {
        self.lock()?.outputs(node(node_id)).map_err(err)
    }
    fn kernel_state(&self, py: Python<'_>, node_id: u32) -> PyResult<Py<PyAny>> {
        let v = self.lock()?.kernel_state(node(node_id)).map_err(err)?;
        to_py(py, &v)
    }
    fn set_kernel_state(&self, node_id: u32, state: Bound<'_, PyAny>) -> PyResult<()> {
        self.lock()?.set_kernel_state(node(node_id), &to_value(&state)).map_err(err)
    }

    // ── types ───────────────────────────────────────────────────────

    /// Convert values whose converter is Python through `hook(value,
    /// source_type, target_type, site)`; `None` removes it.
    fn set_cast_hook(&self, hook: Option<Py<PyAny>>) -> PyResult<()> {
        self.lock()?.set_cast_hook(hook.map(|h| Arc::new(PyCastHook(h)) as Arc<dyn CastHook>));
        Ok(())
    }

    fn set_casts_enabled(&self, enabled: bool) -> PyResult<()> {
        self.lock()?.set_casts_enabled(enabled);
        Ok(())
    }

    /// Register a port type (idempotent on the name).
    fn register_type(&self, name: &str, type_id: i32, base_type_id: i32) -> PyResult<i32> {
        Ok(self.lock()?.types.register(type_id, name, base_type_id))
    }

    /// Declare a cast: `"pass"` (allowed, unchanged) or `"host"` (the
    /// cast hook converts).
    fn set_cast(&self, source_id: i32, target_id: i32, kind: &str) -> PyResult<()> {
        let cast = match kind {
            "pass" => Cast::PassThrough,
            "host" => Cast::Host,
            other => return Err(PyValueError::new_err(format!("unknown cast kind {other:?}"))),
        };
        self.lock()?.types.set_cast(source_id, target_id, cast);
        Ok(())
    }

    fn can_connect(&self, source_type: &str, target_type: &str) -> PyResult<bool> {
        let eng = self.lock()?;
        Ok(eng.types.can_connect(eng.types.resolve(source_type), eng.types.resolve(target_type)))
    }

    // ── files ───────────────────────────────────────────────────────

    /// The graph as a `weave-headless-1.0` JSON string (parameters must
    /// be JSON-able; Python-backed nodes are saved by the Python side).
    #[pyo3(signature = (nodes=None))]
    fn save_json(&self, nodes: Option<Vec<u32>>) -> PyResult<String> {
        let nodes = ids(nodes);
        let eng = self.lock()?;
        let data = serial::save(&eng, nodes.as_deref()).map_err(|e| PyValueError::new_err(e.to_string()))?;
        Ok(data.to_string())
    }

    /// Load a graph of native kernels; returns `(node ids, warnings)`.
    fn load_json(&self, text: &str) -> PyResult<(Vec<u32>, Vec<String>)> {
        let data: serde_json::Value =
            serde_json::from_str(text).map_err(|e| PyValueError::new_err(e.to_string()))?;
        let mut eng = self.lock()?;
        let (ids, warnings) =
            serial::load(&mut eng, &data, catalog()).map_err(|e| PyValueError::new_err(e.to_string()))?;
        Ok((ids.into_iter().map(|n| n.0).collect(), warnings))
    }
}

/// `{kind: {"class": ..., "inputs": [...], "outputs": [...], "params":
/// [(name, role, default)]}}` for every native kernel.
#[pyfunction]
fn kernels<'py>(py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
    let out = PyDict::new(py);
    for kind in catalog().kinds() {
        let e = catalog().get(kind).expect("listed");
        let d = PyDict::new(py);
        d.set_item("class", &e.spec.class_name)?;
        d.set_item("title", &e.spec.title)?;
        let ports =
            |ps: &[PortSpec]| ps.iter().map(|p| (p.name.clone(), p.datatype.clone())).collect::<Vec<_>>();
        d.set_item("inputs", ports(&e.spec.inputs))?;
        d.set_item("outputs", ports(&e.spec.outputs))?;
        let params = PyList::empty(py);
        for p in &e.spec.params {
            params.append((p.name.as_str(), p.role.name(), to_py(py, &p.default)?))?;
        }
        d.set_item("params", params)?;
        out.set_item(kind, d)?;
    }
    Ok(out)
}

#[pymodule]
fn weave_rs(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_class::<Engine>()?;
    m.add_class::<Job>()?;
    m.add_class::<PyCtx>()?;
    m.add_class::<PyUi>()?;
    m.add_class::<doc::Document>()?;
    m.add_class::<doc::Bindings>()?;
    m.add_class::<doc::FenceToken>()?;
    m.add_class::<history::History>()?;
    m.add_class::<history::DocOp>()?;
    m.add_function(wrap_pyfunction!(kernels, m)?)?;
    m.add_function(wrap_pyfunction!(run_kernel, m)?)?;
    m.add_class::<control::ControlServer>()?;
    m.add("ControlError", m.py().get_type::<control::ControlError>())?;
    m.add_function(wrap_pyfunction!(lint::lint, m)?)?;
    m.add_function(wrap_pyfunction!(lint::lint_sarif, m)?)?;
    m.add_function(wrap_pyfunction!(lint::declaration_signature, m)?)?;
    m.add_function(wrap_pyfunction!(lint::native_declarations, m)?)?;
    m.add_function(wrap_pyfunction!(lint::update_state_manifest, m)?)?;
    m.add_class::<plugin::PluginHost>()?;
    m.add_class::<budget::ThreadReservation>()?;
    m.add_function(wrap_pyfunction!(budget::thread_budget, m)?)?;
    m.add_function(wrap_pyfunction!(budget::set_thread_budget, m)?)?;
    m.add_function(wrap_pyfunction!(budget::thread_budget_snapshot, m)?)?;
    m.add_function(wrap_pyfunction!(budget::reserve_threads, m)?)?;
    m.add_class::<array::PyArray>()?;
    m.add_function(wrap_pyfunction!(plugin::plugin_manifest, m)?)?;
    m.add_function(wrap_pyfunction!(plugin::plugin_providers, m)?)?;
    m.add_function(wrap_pyfunction!(plugin::set_process_python, m)?)?;
    m.add_class::<plugin::PyPluginKernel>()?;
    m.add_function(wrap_pyfunction!(plugin::plugin_kinds, m)?)?;
    m.add_function(wrap_pyfunction!(plugin::contract_table, m)?)?;
    m.add_function(wrap_pyfunction!(plugin::contract_bind, m)?)?;
    m.add_function(wrap_pyfunction!(plugin::native_crates_classes, m)?)?;
    m.add_function(wrap_pyfunction!(view::view_form, m)?)?;
    m.add_function(wrap_pyfunction!(view::view_form_rules, m)?)?;
    m.add_function(wrap_pyfunction!(view::view_group_spec, m)?)?;
    m.add("__version__", env!("CARGO_PKG_VERSION"))?;
    Ok(())
}
