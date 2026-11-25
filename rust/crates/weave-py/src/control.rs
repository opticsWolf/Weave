// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The control API (`weave-control`, manifest P3) served from Python:
//! `weave_rs.ControlServer(target, host=None)`.
//!
//! The dispatcher, the op schema and the transports are the Rust crate's;
//! this module only lends it a session over a `weave_rs.Document` (a
//! headless Weave) or a canvas history (`History.on_engine`), and the host
//! object's hooks for what only Python knows. Every hook is optional:
//!
//! * `now() -> int` -- the history clock, in milliseconds;
//! * `begin()` -- before each request (a canvas brings its widget values
//!   into the engine);
//! * `kinds() -> [declaration]` -- what can be placed;
//! * `value_json(value) -> json` -- a Python value as JSON;
//! * `group_spec(uid, members, title) -> dict` -- a group's pane layout;
//! * `edit(label, ops, kind)`, `undo()`, `redo()`, `press(uid, name)`,
//!   `settle()` -- a host that shows every op (the Qt canvas) applies and
//!   records them itself (`ops` are `weave_rs.DocOp`s; `kind` is
//!   `("value", uid, name, coalesce)`, `("structure",)` or `("ui",)`);
//! * `evaluate(roots, parallel)`, `request(uid, port, evaluate)` -- a host
//!   that evaluates itself;
//! * `take_events() -> [dict]`, `save(sections) -> str`, `load(text) -> dict`;
//! * `plugins_list()`, `plugins_load(roots)`, `plugins_reload(set,
//!   component)`, `plugins_unload(set)`, `plugins_pins(set)`, `plugins_pin(set, component,
//!   sha256)`, `plugins_unpin(set, component, sha256)`, `reconcile()` -- weave-control 1.1-draft (a host with a
//!   plugin host; without the first three, those methods are unsupported,
//!   and reconcile binds the document's placeholders).
//!
//! Hooks run with the engine released, so they may use the engine.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use pyo3::exceptions::PyRuntimeError;
use pyo3::prelude::*;
use pyo3::types::PyTuple;
use serde_json::Value as J;
use weave_control::server::{Protocol, Server};
use weave_control::{Control, GraphFn, RpcError, Session};
use weave_core::document::Op;
use weave_core::history::{Coalesce, Kind};
use weave_core::value::Value;

use crate::convert::to_py;
use crate::doc::with_target;
use crate::history::DocOp;

pyo3::create_exception!(weave_rs, ControlError, PyRuntimeError, "A control API call was refused.");

/// Python data as JSON (through `json.dumps`, which knows Python's types).
fn py_json(py: Python<'_>, obj: &Bound<'_, PyAny>) -> PyResult<J> {
    let text: String = py.import("json")?.call_method1("dumps", (obj,))?.extract()?;
    serde_json::from_str(&text).map_err(|e| PyRuntimeError::new_err(e.to_string()))
}

fn json_py(py: Python<'_>, value: &J) -> PyResult<Py<PyAny>> {
    Ok(py.import("json")?.call_method1("loads", (value.to_string(),))?.unbind())
}

fn rpc_err(py: Python<'_>, e: PyErr) -> RpcError {
    // A hook that raised ControlError(code, message) refuses with that code.
    let value = e.value(py);
    if value.is_instance_of::<ControlError>() {
        if let Ok((code, message)) = value.getattr("args").and_then(|a| a.extract::<(i64, String)>()) {
            return RpcError::new(code, message);
        }
    }
    // So does any exception with an integer `code` and a `message`
    // (`weave.control.ControlError`).
    if let (Ok(code), Ok(message)) = (
        value.getattr("code").and_then(|c| c.extract::<i64>()),
        value.getattr("message").and_then(|m| m.extract::<String>()),
    ) {
        return RpcError::new(code, message);
    }
    RpcError::new(RpcError::NODE, value.to_string())
}

struct PySession {
    target: Py<PyAny>,
    host: Option<Py<PyAny>>,
    started: Instant,
}

impl PySession {
    /// The host's hook `name`, if it has one.
    fn hook<'py>(&self, py: Python<'py>, name: &str) -> Option<Bound<'py, PyAny>> {
        let host = self.host.as_ref()?.bind(py);
        host.getattr(name).ok().filter(|h| h.is_callable())
    }

    fn call_hook(
        &self,
        name: &str,
        args: impl for<'py> FnOnce(Python<'py>) -> PyResult<Bound<'py, PyTuple>>,
    ) -> Option<Result<J, RpcError>> {
        Python::attach(|py| {
            let hook = self.hook(py, name)?;
            Some((|| {
                let args = args(py).map_err(|e| rpc_err(py, e))?;
                let out = hook.call1(args).map_err(|e| rpc_err(py, e))?;
                py_json(py, &out).map_err(|e| rpc_err(py, e))
            })())
        })
    }
}

fn kind_py<'py>(py: Python<'py>, kind: &Kind) -> PyResult<Bound<'py, PyTuple>> {
    match kind {
        Kind::Value { node, name, coalesce } => {
            let c = match coalesce {
                Coalesce::Window => "window",
                Coalesce::Run => "run",
                Coalesce::RunBreak => "run_break",
            };
            PyTuple::new(py, ["value", node.as_str(), name.as_str(), c])
        }
        Kind::Structure => PyTuple::new(py, ["structure"]),
        Kind::Ui => PyTuple::new(py, ["ui"]),
    }
}

impl Session for PySession {
    fn now(&self) -> u64 {
        if let Some(Ok(J::Number(n))) = self.call_hook("now", |py| Ok(PyTuple::empty(py))) {
            return n.as_u64().unwrap_or(0);
        }
        self.started.elapsed().as_millis() as u64
    }

    fn begin(&mut self) {
        let _ = self.call_hook("begin", |py| Ok(PyTuple::empty(py)));
    }

    fn graph(&mut self, f: &mut GraphFn<'_>) -> Result<(), RpcError> {
        Python::attach(|py| {
            let mut out = Ok(());
            let target = self.target.bind(py);
            with_target(py, target, |doc, eng| {
                out = f(eng, doc);
                Ok(())
            })
            .map_err(|e| rpc_err(py, e))?;
            out
        })
    }

    fn edit(&mut self, label: &str, kind: Kind, ops: Vec<Op>) -> Result<(), RpcError> {
        let has = Python::attach(|py| self.hook(py, "edit").is_some());
        if !has {
            let now = self.now();
            let mut todo = Some((kind, ops));
            self.graph(&mut |eng, doc| {
                let (kind, ops) = todo.take().expect("once");
                doc.edit(eng, label, kind, ops, now)?;
                weave_control::close_step(doc);
                Ok(())
            })?;
            return self.settle();
        }
        self.call_hook("edit", |py| {
            let ops =
                ops.iter().map(|op| Py::new(py, DocOp { op: op.clone() })).collect::<PyResult<Vec<_>>>()?;
            PyTuple::new(
                py,
                [
                    label.into_pyobject(py)?.into_any(),
                    ops.into_pyobject(py)?.into_any(),
                    kind_py(py, &kind)?.into_any(),
                ],
            )
        })
        .expect("checked")
        .map(|_| ())
    }

    fn undo(&mut self) -> Result<bool, RpcError> {
        match self.call_hook("undo", |py| Ok(PyTuple::empty(py))) {
            Some(r) => r.map(|v| v.as_bool().unwrap_or(false)),
            None => default_undo(self, true),
        }
    }

    fn redo(&mut self) -> Result<bool, RpcError> {
        match self.call_hook("redo", |py| Ok(PyTuple::empty(py))) {
            Some(r) => r.map(|v| v.as_bool().unwrap_or(false)),
            None => default_undo(self, false),
        }
    }

    fn press(&mut self, uid: &str, name: &str) -> Result<bool, RpcError> {
        match self.call_hook("press", |py| PyTuple::new(py, [uid, name])) {
            Some(r) => r.map(|v| v.as_bool().unwrap_or(false)),
            None => {
                let now = self.now();
                let mut recorded = false;
                self.graph(&mut |eng, doc| {
                    recorded = doc.press(eng, uid, name, now)?.is_some();
                    weave_control::close_step(doc);
                    Ok(())
                })?;
                self.settle()?;
                Ok(recorded)
            }
        }
    }

    fn runs_jobs(&mut self) -> bool {
        // A Qt canvas evaluates by itself, on its own workers.
        Python::attach(|py| self.hook(py, "evaluate").is_none())
    }

    fn pause(&mut self) {
        Python::attach(|py| py.detach(|| std::thread::sleep(Duration::from_millis(1))));
    }

    fn evaluate(&mut self, roots: Option<&[String]>, parallel: bool) -> Result<(), RpcError> {
        let hooked = self.call_hook("evaluate", |py| {
            let roots = roots.map(|r| r.to_vec());
            PyTuple::new(
                py,
                [roots.into_pyobject(py)?.into_any(), parallel.into_pyobject(py)?.to_owned().into_any()],
            )
        });
        if let Some(r) = hooked {
            return r.map(|_| ());
        }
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

    fn request(&mut self, uid: &str, port: &str, evaluate: bool) -> Result<Value, RpcError> {
        let hooked = Python::attach(|py| -> Option<Result<Value, RpcError>> {
            let hook = self.hook(py, "request")?;
            Some(
                hook.call1((uid, port, evaluate))
                    .map(|v| crate::convert::to_value(&v))
                    .map_err(|e| rpc_err(py, e)),
            )
        });
        if let Some(r) = hooked {
            return r;
        }
        let mut out = Value::None;
        self.graph(&mut |eng, doc| {
            let id = doc.resolve(eng, uid)?;
            if !eng.outputs(id)?.iter().any(|(n, _)| n == port) {
                return Err(RpcError::engine(weave_core::engine::EngineError::NoPort {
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

    fn value_json(&mut self, value: &Value) -> J {
        let hooked = Python::attach(|py| -> Option<J> {
            let hook = self.hook(py, "value_json")?;
            let obj = to_py(py, value).ok()?;
            let out = hook.call1((obj,)).ok()?;
            py_json(py, &out).ok()
        });
        hooked.unwrap_or_else(|| weave_control::default_value_json(value))
    }

    fn kinds(&mut self) -> Result<Vec<J>, RpcError> {
        match self.call_hook("kinds", |py| Ok(PyTuple::empty(py))) {
            Some(r) => r.map(|v| match v {
                J::Array(items) => items,
                _ => Vec::new(),
            }),
            None => Ok(Vec::new()),
        }
    }

    fn controls(&mut self, kind: &str, facts: &J) -> Result<Option<Vec<J>>, RpcError> {
        let hooked = self.call_hook("controls", |py| {
            PyTuple::new(py, [kind.into_pyobject(py)?.into_any().unbind(), json_py(py, facts)?])
        });
        match hooked {
            Some(r) => r.map(|v| match v {
                J::Array(rows) => Some(rows),
                _ => None,
            }),
            None => Ok(None),
        }
    }

    fn plugins_list(&mut self) -> Result<J, RpcError> {
        self.call_hook("plugins_list", |py| Ok(PyTuple::empty(py)))
            .unwrap_or_else(|| Err(RpcError::unsupported("this host has no plugin host")))
    }

    fn plugins_load(&mut self, roots: Option<Vec<String>>) -> Result<J, RpcError> {
        self.call_hook("plugins_load", |py| PyTuple::new(py, [roots.into_pyobject(py)?.into_any()]))
            .unwrap_or_else(|| Err(RpcError::unsupported("this host has no plugin host")))
    }

    fn plugins_reload(&mut self, set: Option<&str>, component: Option<&str>) -> Result<J, RpcError> {
        self.call_hook("plugins_reload", |py| {
            PyTuple::new(py, [set.into_pyobject(py)?.into_any(), component.into_pyobject(py)?.into_any()])
        })
        .unwrap_or_else(|| Err(RpcError::unsupported("this host has no plugin host")))
    }

    fn plugins_unload(&mut self, set: &str) -> Result<J, RpcError> {
        self.call_hook("plugins_unload", |py| PyTuple::new(py, [set.into_pyobject(py)?.into_any()]))
            .unwrap_or_else(|| Err(RpcError::unsupported("this host has no plugin host")))
    }

    fn plugins_pins(&mut self, set: Option<&str>) -> Result<J, RpcError> {
        self.call_hook("plugins_pins", |py| PyTuple::new(py, [set.into_pyobject(py)?.into_any()]))
            .unwrap_or_else(|| Err(RpcError::unsupported("this host has no plugin host")))
    }

    fn plugins_pin(&mut self, set: &str, component: &str, sha256: &str) -> Result<J, RpcError> {
        self.call_hook("plugins_pin", |py| {
            PyTuple::new(py, [set.into_pyobject(py)?.into_any(), component.into_pyobject(py)?.into_any(),
                              sha256.into_pyobject(py)?.into_any()])
        })
        .unwrap_or_else(|| Err(RpcError::unsupported("this host has no plugin host")))
    }

    fn plugins_unpin(&mut self, set: &str, component: Option<&str>, sha256: Option<&str>) -> Result<J, RpcError> {
        self.call_hook("plugins_unpin", |py| {
            PyTuple::new(py, [set.into_pyobject(py)?.into_any(), component.into_pyobject(py)?.into_any(),
                              sha256.into_pyobject(py)?.into_any()])
        })
        .unwrap_or_else(|| Err(RpcError::unsupported("this host has no plugin host")))
    }

    fn reconcile(&mut self) -> Result<J, RpcError> {
        if let Some(r) = self.call_hook("reconcile", |py| Ok(PyTuple::empty(py))) {
            return r;
        }
        let mut out = J::Null;
        self.graph(&mut |eng, doc| {
            let r = doc.reconcile(eng).map_err(|e| RpcError::new(RpcError::DOCUMENT, e.to_string()))?;
            out = serde_json::json!({"bound": r.bound, "missing": r.missing, "failed": r.failed});
            Ok(())
        })?;
        self.settle()?;
        Ok(out)
    }

    fn group_spec(&mut self, uid: &str, members: &[String], title: Option<&str>) -> Result<J, RpcError> {
        let hooked = self.call_hook("group_spec", |py| {
            PyTuple::new(
                py,
                [
                    uid.into_pyobject(py)?.into_any(),
                    members.to_vec().into_pyobject(py)?.into_any(),
                    title.into_pyobject(py)?.into_any(),
                ],
            )
        });
        match hooked {
            Some(r) => r,
            None => {
                Ok(serde_json::json!({"uuid": uid, "members": members, "title": title.unwrap_or("Group")}))
            }
        }
    }

    fn settle(&mut self) -> Result<(), RpcError> {
        if let Some(r) = self.call_hook("settle", |py| Ok(PyTuple::empty(py))) {
            return r.map(|_| ());
        }
        let now = self.now();
        self.graph(&mut |eng, doc| {
            for i in 0..8 {
                doc.tick(eng, now + i);
            }
            Ok(())
        })
    }

    fn take_events(&mut self) -> Result<Vec<J>, RpcError> {
        if let Some(r) = self.call_hook("take_events", |py| Ok(PyTuple::empty(py))) {
            return r.map(|v| match v {
                J::Array(items) => items,
                _ => Vec::new(),
            });
        }
        let mut out = Vec::new();
        self.graph(&mut |eng, doc| {
            for event in eng.take_events() {
                out.push(weave_control::event_json(eng, &event));
            }
            for event in doc.take_events() {
                out.push(weave_control::history_event_json(&event));
            }
            Ok(())
        })?;
        Ok(out)
    }

    fn save(&mut self, sections: J) -> Result<String, RpcError> {
        let hooked = self.call_hook("save", |py| PyTuple::new(py, [json_py(py, &sections)?]));
        match hooked {
            Some(r) => r.map(|v| v.as_str().unwrap_or_default().to_string()),
            None => {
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
        }
    }

    fn load(&mut self, text: &str) -> Result<J, RpcError> {
        match self.call_hook("load", |py| PyTuple::new(py, [text])) {
            Some(r) => r,
            None => {
                let session: J =
                    serde_json::from_str(text).map_err(|e| RpcError::params(format!("not JSON: {e}")))?;
                let mut out = J::Null;
                self.graph(&mut |eng, doc| {
                    let loaded = doc.load(eng, &session).map_err(|e| RpcError::new(RpcError::DOCUMENT, e.to_string()))?;
                    out = serde_json::json!({
                        "nodes": loaded.nodes.iter().map(|n| serde_json::json!({"uid": n.uid, "kind": n.class_name,
                            "placeholder": n.placeholder})).collect::<Vec<_>>(),
                        "dropped_wires": loaded.dropped_wires, "groups": loaded.groups,
                        "dropped_groups": loaded.dropped_groups, "sections": loaded.sections,
                    });
                    Ok(())
                })?;
                Ok(out)
            }
        }
    }
}

fn default_undo(s: &mut PySession, undo: bool) -> Result<bool, RpcError> {
    let now = s.now();
    let mut done = false;
    s.graph(&mut |eng, doc| {
        doc.history_mut().force_close_macro();
        done = if undo { doc.undo(eng, now)? } else { doc.redo(eng, now)? };
        Ok(())
    })?;
    s.settle()?;
    Ok(done)
}

struct Inner {
    control: Control,
    server: Server,
    session: PySession,
}

/// The control API over a document (or a canvas history), with transports.
///
/// ```python
/// server = weave_rs.ControlServer(doc._doc, host)
/// server.call("node.add", {"kind": "PythonArithmeticNode"})
/// server.listen_tcp("127.0.0.1:0")      # then poll() from a timer
/// server.attach_stdio(); server.serve()  # a headless Weave
/// ```
#[pyclass(module = "weave_rs")]
pub struct ControlServer {
    inner: Mutex<Inner>,
}

impl ControlServer {
    fn lock(&self) -> PyResult<std::sync::MutexGuard<'_, Inner>> {
        self.inner.try_lock().map_err(|_| PyRuntimeError::new_err("control server busy"))
    }
}

fn protocol(mcp: bool) -> Protocol {
    if mcp {
        Protocol::Mcp
    } else {
        Protocol::Control
    }
}

#[pymethods]
impl ControlServer {
    /// *drafts*: serve the draft revision's methods (`weave-control
    /// 1.1-draft`); `None` follows `WEAVE_CONTRACT_DRAFTS`.
    #[new]
    #[pyo3(signature = (target, host=None, drafts=None))]
    fn new(target: Py<PyAny>, host: Option<Py<PyAny>>, drafts: Option<bool>) -> Self {
        let session = PySession { target, host, started: Instant::now() };
        let mut control = Control::new();
        if let Some(on) = drafts {
            control = control.with_drafts(on);
        }
        ControlServer { inner: Mutex::new(Inner { control, server: Server::new(), session }) }
    }

    /// Whether this server answers the draft revision's methods.
    #[getter]
    fn drafts(&self) -> PyResult<bool> {
        Ok(self.lock()?.control.drafts)
    }

    /// Call one method in this process; raises `ControlError(code, message)`.
    #[pyo3(signature = (method, params=None))]
    fn call(&self, py: Python<'_>, method: &str, params: Option<Bound<'_, PyAny>>) -> PyResult<Py<PyAny>> {
        let params = match params {
            Some(p) => py_json(py, &p)?,
            None => J::Object(Default::default()),
        };
        let mut inner = self.lock()?;
        let Inner { control, session, .. } = &mut *inner;
        match control.call(session, method, &params) {
            Ok(result) => json_py(py, &result),
            Err(e) => {
                let err = ControlError::new_err((e.code, e.message.clone()));
                if let Some(data) = &e.data {
                    err.value(py).setattr("data", json_py(py, data)?)?;
                }
                Err(err)
            }
        }
    }

    /// One JSON-RPC message (or batch) as text; `None` for notifications.
    fn handle(&self, text: &str) -> PyResult<Option<String>> {
        let mut inner = self.lock()?;
        let Inner { control, session, .. } = &mut *inner;
        Ok(control.handle_text(session, text))
    }

    /// One MCP message as text; `None` for notifications.
    fn handle_mcp(&self, text: &str) -> PyResult<Option<String>> {
        let msg: J = serde_json::from_str(text).map_err(|e| PyRuntimeError::new_err(e.to_string()))?;
        let mut inner = self.lock()?;
        let Inner { control, session, .. } = &mut *inner;
        Ok(weave_control::mcp::handle(control, session, &msg).map(|r| r.to_string()))
    }

    /// Accept connections on `addr`; returns `(host, port)`. Requests wait
    /// for `poll()` or `serve()`.
    #[pyo3(signature = (addr="127.0.0.1:0", mcp=false))]
    fn listen_tcp(&self, addr: &str, mcp: bool) -> PyResult<(String, u16)> {
        let local = self
            .lock()?
            .server
            .listen_tcp(addr, protocol(mcp))
            .map_err(|e| PyRuntimeError::new_err(e.to_string()))?;
        Ok((local.ip().to_string(), local.port()))
    }

    /// Serve standard input and output (a headless Weave run as a child).
    #[pyo3(signature = (mcp=false))]
    fn attach_stdio(&self, mcp: bool) -> PyResult<()> {
        self.lock()?.server.attach_stdio(protocol(mcp));
        Ok(())
    }

    /// Handle every request waiting, on this thread. Returns how many.
    fn poll(&self) -> PyResult<usize> {
        let mut inner = self.lock()?;
        let Inner { control, server, session } = &mut *inner;
        Ok(server.poll(control, session))
    }

    /// Handle requests until every connection has closed (or nothing came
    /// for `idle` seconds). Other Python threads run while it waits.
    #[pyo3(signature = (idle=None))]
    fn serve(&self, py: Python<'_>, idle: Option<f64>) -> PyResult<()> {
        let deadline_gap = idle.map(Duration::from_secs_f64);
        let mut quiet = Instant::now();
        loop {
            let handled = self.poll()?;
            let open = self.lock()?.server.connections();
            if handled > 0 {
                quiet = Instant::now();
            }
            if open == 0 && self.lock()?.server.served() {
                return Ok(());
            }
            if let Some(gap) = deadline_gap {
                if quiet.elapsed() >= gap {
                    return Ok(());
                }
            }
            py.detach(|| std::thread::sleep(Duration::from_millis(1)));
            py.check_signals()?;
        }
    }

    /// Connections open now.
    fn connections(&self) -> PyResult<usize> {
        Ok(self.lock()?.server.connections())
    }

    /// Every method with its parameter schema (with *drafts*, the draft
    /// revision's too).
    #[staticmethod]
    #[pyo3(signature = (drafts=false))]
    fn methods(py: Python<'_>, drafts: bool) -> PyResult<Py<PyAny>> {
        let specs = Control::new().with_drafts(drafts).specs();
        json_py(py, &J::Array(specs.iter().map(|m| m.to_json()).collect()))
    }

    /// `(contract, revision)`.
    #[staticmethod]
    fn contract() -> (&'static str, &'static str) {
        (weave_control::CONTRACT, weave_control::REVISION)
    }
}
