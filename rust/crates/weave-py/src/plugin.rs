// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The plugin host (manifest P2) from Python: `weave_rs.PluginHost`,
//! `weave_rs.plugin_manifest`, `weave_rs.contract_table`.
//!
//! The six load steps run in Rust (`weave_plugin::Host`). Native components
//! are started here: compiled-in ones from the kernel crates in this
//! module, and WASM components, native libraries and child processes by
//! `weave_provider::Components` (P4), whose kinds every document and engine
//! here can make ([`plugin_registry`]) and which reload in place. Python
//! components go to a Python object with four methods (the Python host in
//! `weave.plugin` is one):
//!
//! ```text
//! instantiate(set: dict, component: dict) -> str   # JSON text: declarations,
//!                                                  # or {"declarations", "types"}
//! register(set: dict, component: dict, kinds: list[str]) -> None
//! discard(set: dict, component: dict) -> None
//! reconcile(set: dict, kinds: list[str]) -> int    # nodes bound
//! ```
//!
//! An exception from one of them is the step's failure, with its text.
//! Grant requests go to `ask(set: dict, lines: list[str]) -> bool`.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use serde_json::{json, Value as J};
use weave_contracts::{Policy, TABLE};
use weave_core::declaration::Declaration;
use weave_plugin::{Asker, Capabilities, Component, Grants, Host, Manifest, Planned, Provider, ProviderKind, Started};

use crate::catalog;

/// The kinds the WASM, library and process components of every plugin host
/// in this process provide; a node factory for documents and engines.
pub fn plugin_registry() -> &'static weave_provider::Registry {
    static R: OnceLock<weave_provider::Registry> = OnceLock::new();
    R.get_or_init(weave_provider::Registry::default)
}

/// The providers this build starts: always `python` and `native`
/// (compiled-in crates and libraries), `process`, and `wasm` when built
/// with it.
pub fn providers() -> Vec<&'static str> {
    let mut p = vec!["python", "native", "process"];
    if cfg!(feature = "wasm") {
        p.push("wasm");
    }
    p
}

/// The kernel crates compiled into this module that plugin sets may name
/// (`crate = "..."` in a native component), with the catalog kinds each
/// provides. The host's own kernels (`weave-core`) are not among them:
/// they belong to the `weave` namespace.
pub fn native_crates() -> Vec<(&'static str, Vec<&'static str>)> {
    #[cfg(feature = "veil-kernels")]
    return vec![("veil-kernels", veil_kernels::KINDS.to_vec())];
    #[cfg(not(feature = "veil-kernels"))]
    Vec::new()
}

fn to_py<'py>(py: Python<'py>, value: &J) -> PyResult<Bound<'py, PyAny>> {
    let json = py.import("json")?;
    json.call_method1("loads", (value.to_string(),))
}

fn set_json(set: &Planned) -> J {
    let mut m = set.manifest.to_json();
    m["dir"] = J::String(set.dir.display().to_string());
    m
}

fn component_json(c: &Component) -> J {
    json!({
        "id": c.id, "provider": c.provider.as_str(), "crate": c.crate_name, "path": c.path,
        "module": c.module, "contract": c.contract.to_string(), "nodes": c.nodes,
    })
}

fn text_of(e: PyErr, py: Python<'_>) -> String {
    let text = e.value(py).str().map(|s| s.to_string()).unwrap_or_default();
    let name = e.get_type(py).name().map(|n| n.to_string()).unwrap_or_default();
    if text.is_empty() {
        name
    } else {
        format!("{name}: {text}")
    }
}

/// Native components here; everything else through the Python object.
struct Mixed<'py, 'c> {
    py: Python<'py>,
    python: Bound<'py, PyAny>,
    components: &'c mut weave_provider::Components,
    /// The first error a Python callback raised that is not a step failure
    /// (a bug in the host itself): re-raised after the load.
    fault: Option<PyErr>,
}

impl<'py> Mixed<'py, '_> {
    fn native_decls(&self, c: &Component) -> Result<Vec<Declaration>, String> {
        let krate = c.crate_name.as_deref().ok_or("a native library loads from P4 on")?;
        let (_, kinds) = native_crates()
            .into_iter()
            .find(|(name, _)| *name == krate)
            .ok_or_else(|| format!("the crate {krate:?} is not compiled in"))?;
        let cat = catalog();
        Ok(kinds
            .iter()
            .map(|k| {
                let entry = cat.get(k).expect("a compiled-in crate's kinds are in the catalog");
                let mut d = entry.declaration.clone();
                d.provider = "native".into();
                d
            })
            .collect())
    }

    fn call<A: pyo3::call::PyCallArgs<'py>>(&self, method: &str, args: A) -> Result<Bound<'py, PyAny>, String> {
        self.python.call_method1(method, args).map_err(|e| text_of(e, self.py))
    }
}

impl Provider for Mixed<'_, '_> {
    fn instantiate(&mut self, set: &Planned, c: &Component) -> Result<Started, String> {
        if weave_provider::serves(c) {
            return self.components.instantiate(set, c);
        }
        if c.provider == ProviderKind::Native {
            return self.native_decls(c).map(Started::from);
        }
        let py = self.py;
        let (s, comp) = (to_py(py, &set_json(set)).map_err(|e| text_of(e, py))?,
                         to_py(py, &component_json(c)).map_err(|e| text_of(e, py))?);
        let out = self.call("instantiate", (s, comp))?;
        let text: String = out.extract().map_err(|e| format!("instantiate returns JSON text: {}", text_of(e, py)))?;
        // A list of declarations, or {"declarations": [...], "types": [...]}.
        let value: J = serde_json::from_str(&text).map_err(|e| format!("instantiate: {e}"))?;
        let (decls, types) = match value {
            J::Object(mut o) => (o.remove("declarations").unwrap_or(J::Array(Vec::new())),
                                 o.remove("types").unwrap_or(J::Array(Vec::new()))),
            other => (other, J::Array(Vec::new())),
        };
        let declarations = weave_lint::parse_declarations(&decls.to_string())?;
        let types = serde_json::from_value(types).map_err(|e| format!("instantiate: types: {e}"))?;
        Ok(Started { declarations, types })
    }

    fn register(&mut self, set: &Planned, c: &Component, kinds: &[String]) -> Result<(), String> {
        if weave_provider::serves(c) {
            return self.components.register(set, c, kinds);
        }
        if c.provider == ProviderKind::Native {
            // Compiled-in kernels are in the catalog already; registering
            // them is the namespace claim.
            return Ok(());
        }
        let py = self.py;
        let (s, comp) = (to_py(py, &set_json(set)).map_err(|e| text_of(e, py))?,
                         to_py(py, &component_json(c)).map_err(|e| text_of(e, py))?);
        self.call("register", (s, comp, kinds.to_vec())).map(|_| ())
    }

    fn discard(&mut self, set: &Planned, c: &Component) {
        if weave_provider::serves(c) {
            return self.components.discard(set, c);
        }
        if c.provider == ProviderKind::Native {
            return;
        }
        let py = self.py;
        let args = to_py(py, &set_json(set)).and_then(|s| Ok((s, to_py(py, &component_json(c))?)));
        let result = args.and_then(|(s, comp)| self.python.call_method1("discard", (s, comp)));
        if let Err(e) = result {
            self.fault.get_or_insert(e);
        }
    }

    fn reconcile(&mut self, set: &Planned, kinds: &[String]) -> Result<usize, String> {
        let py = self.py;
        let s = to_py(py, &set_json(set)).map_err(|e| text_of(e, py))?;
        let out = self.call("reconcile", (s, kinds.to_vec()))?;
        out.extract::<usize>().map_err(|e| text_of(e, py))
    }
}

struct PyAsker<'py> {
    ask: Bound<'py, PyAny>,
    fault: Option<PyErr>,
}

impl Asker for PyAsker<'_> {
    fn ask(&mut self, set: &Manifest, new: &Capabilities, lines: &[String]) -> bool {
        let py = self.ask.py();
        let mut info = set.to_json();
        info["asked"] = new.to_json();
        let result = to_py(py, &info).and_then(|s| self.ask.call1((s, lines.to_vec()))).and_then(|r| r.is_truthy());
        match result {
            Ok(yes) => yes,
            Err(e) => {
                self.fault.get_or_insert(e);
                false
            }
        }
    }
}

fn provider_kind(name: &str) -> PyResult<ProviderKind> {
    ProviderKind::parse(name).ok_or_else(|| PyValueError::new_err(format!("{name:?} is not a provider")))
}

/// The plugin host.
///
/// `PluginHost(weave, providers=("python", "native"), grants=None,
/// drafts=None, known_types=None, host_kinds=(), project=None,
/// first_party=())`: *first_party* are the folders whose sets may name the
/// publisher `weave`; *weave* is this Weave's
/// version; *grants* the project's grants file (`None` keeps answers in
/// memory); *drafts* overrides `WEAVE_CONTRACT_DRAFTS`; *known_types* the
/// port types the registry knows (for the declaration lint); *host_kinds*
/// the kinds the host itself provides (namespace `weave`).
#[pyclass(name = "PluginHost", module = "weave_rs", unsendable)]
pub struct PluginHost {
    host: Host,
    components: weave_provider::Components,
}

#[pymethods]
impl PluginHost {
    #[new]
    #[allow(clippy::too_many_arguments)]
    #[pyo3(signature = (weave, providers=None, grants=None, drafts=None, known_types=None, host_kinds=Vec::new(),
                        project=None, first_party=Vec::new()))]
    fn new(
        weave: &str,
        providers: Option<Vec<String>>,
        grants: Option<PathBuf>,
        drafts: Option<bool>,
        known_types: Option<Vec<String>>,
        host_kinds: Vec<String>,
        project: Option<PathBuf>,
        first_party: Vec<PathBuf>,
    ) -> PyResult<Self> {
        let providers = providers.unwrap_or_else(|| self::providers().into_iter().map(str::to_string).collect());
        let providers: Vec<ProviderKind> = providers.iter().map(|p| provider_kind(p)).collect::<PyResult<_>>()?;
        let policy = match drafts {
            Some(d) => Policy { drafts: d },
            None => Policy::from_env(),
        };
        let crates: Vec<&str> = native_crates().into_iter().map(|(c, _)| c).collect();
        let mut info = weave_plugin::host_info(weave, &providers, &crates, policy).map_err(PyValueError::new_err)?;
        // Native libraries over the C ABI load from P4 on.
        info.libraries = providers.contains(&ProviderKind::Native);
        // Where sets may name the publisher `weave` (D1).
        info.first_party = first_party;
        let grants = match grants {
            Some(path) => Grants::open(&path).map_err(PyValueError::new_err)?,
            None => Grants::in_memory(),
        };
        let mut host = Host::new(info, grants);
        host.known_types = known_types.map(|k| k.into_iter().collect::<HashSet<_>>());
        host.claim_host_kinds(&host_kinds).map_err(|t| PyValueError::new_err(format!("{t:?}")))?;
        let mut components = weave_provider::Components::new(plugin_registry().clone());
        components.project = project;
        Ok(PluginHost { host, components })
    }

    /// Load every set under *roots* not loaded yet; returns the report
    /// (a dict: `sets`, `loaded`, `refused`, `grants_error`).
    fn load<'py>(
        &mut self,
        py: Python<'py>,
        roots: Vec<PathBuf>,
        provider: Bound<'py, PyAny>,
        ask: Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let mut mixed = Mixed { py, python: provider, components: &mut self.components, fault: None };
        let mut asker = PyAsker { ask, fault: None };
        let report = self.host.load(&roots, &mut mixed, &mut asker);
        if let Some(e) = mixed.fault.or(asker.fault) {
            return Err(e);
        }
        to_py(py, &report.to_json())
    }

    /// Steps 1 and 2 (static) without starting anything: the order sets
    /// would load in, and what would be refused.
    fn plan<'py>(&self, py: Python<'py>, roots: Vec<PathBuf>) -> PyResult<Bound<'py, PyAny>> {
        let res = self.host.plan(&roots);
        let out = json!({
            "order": res.order.iter().map(|p| json!({
                "id": p.manifest.full_id(), "short_id": p.manifest.id, "publisher": p.manifest.publisher,
                "version": p.manifest.version.to_string(), "dir": p.dir.display().to_string(),
                "components": p.components.iter().map(|c| c.id.clone()).collect::<Vec<_>>(),
                "findings": p.findings,
            })).collect::<Vec<_>>(),
            "refused": res.refused.iter().map(|(key, (dir, m, f))| json!({
                "id": m.as_ref().map(|m| m.id.clone()).unwrap_or_else(|| key.clone()),
                "dir": dir.display().to_string(), "findings": f,
            })).collect::<Vec<_>>(),
        });
        to_py(py, &out)
    }

    /// The host's state: loaded sets, their kinds, grants.
    fn state<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        to_py(py, &self.host.to_json())
    }

    /// The set that owns *kind* (bare, or `set:Kind`), or `None`.
    fn owner(&self, kind: &str) -> Option<String> {
        self.host.owner(kind).map(str::to_string)
    }

    /// `set:Kind` for a registered bare kind.
    fn qualified(&self, kind: &str) -> Option<String> {
        self.host.namespaces.qualified(kind)
    }

    /// The full id of the loaded set *id* names (full, or a unique short
    /// id); `ValueError` when none or several do.
    fn resolve_set(&self, id: &str) -> PyResult<String> {
        self.host.resolve_set(id).map_err(PyValueError::new_err)
    }

    /// Forget set *id* (full, or a unique short id; `plugins.unload`): its kinds leave the namespace
    /// and the registry, and its WASM, library and process components stop
    /// serving new nodes. Open nodes keep the build they run until a set
    /// that provides their kind loads again, which swaps them to its build.
    /// Returns the kinds released (bare names).
    fn unload(&mut self, id: &str) -> Vec<String> {
        let full = self.host.resolve_set(id).unwrap_or_else(|_| id.to_string());
        let mut kinds = self.host.unload(&full);
        plugin_registry().remove(&kinds);
        for k in self.components.forget(&full) {
            if !kinds.contains(&k) {
                kinds.push(k);
            }
        }
        kinds.sort();
        kinds
    }

    /// How many open nodes of *kinds* the attached engines hold.
    fn open_nodes(&self, kinds: Vec<String>) -> usize {
        self.components.open_nodes(&kinds)
    }

    /// Reloads swap the nodes of *engine* (a `weave_rs.Engine`) too.
    fn attach_engine(&mut self, engine: PyRef<'_, crate::Engine>) {
        let target: Arc<dyn weave_provider::SwapTarget> = engine.inner.clone();
        self.components.attach(target);
    }

    /// Reload component *component* of set *set* from its artefact as it
    /// is now (P4): stage the new build, lint it, swap every attached
    /// engine's nodes of its kinds to it (waiting for running evaluations
    /// of those kinds), or keep the running build. Not an undo step.
    /// Returns the report (`outcome`, `kinds`, `added`, `swapped`,
    /// `findings`, `millis`).
    fn reload<'py>(&mut self, py: Python<'py>, set: &str, component: &str) -> PyResult<Bound<'py, PyAny>> {
        let (host, components) = (&mut self.host, &mut self.components);
        let report = py.detach(|| host.reload(set, component, components));
        to_py(py, &report.to_json())
    }

    /// The started components whose artefact changed on disk since
    /// (`[(set, component)]`): what a watcher reloads.
    fn changed(&mut self) -> Vec<(String, String)> {
        self.components.changed()
    }

    /// The artefact component *component* runs from.
    fn artefact(&self, component: &str) -> Option<PathBuf> {
        self.components.artefact(component).map(|p| p.to_path_buf())
    }

    /// How long a reload waits for running evaluations of its kinds.
    #[getter]
    fn reload_wait(&self) -> f64 {
        self.components.wait.as_secs_f64()
    }

    #[setter]
    fn set_reload_wait(&mut self, seconds: f64) {
        self.components.wait = std::time::Duration::from_secs_f64(seconds.max(0.0));
    }

    /// Take back every grant to set *id* (it is asked again next load).
    fn revoke(&mut self, id: &str) -> PyResult<()> {
        // A loaded set by its full or short id; else the one set with
        // answers on record under that short id (a refused set is not loaded).
        let full = self.host.resolve_set(id).ok().or_else(|| {
            let recorded: Vec<String> = self.host.grants.sets.keys().cloned().collect();
            weave_plugin::resolve::requirement_target(id, recorded.iter()).ok().flatten()
        });
        self.host.grants.revoke(full.as_deref().unwrap_or(id));
        self.host.grants.save().map_err(PyValueError::new_err)
    }

    /// Pin the build *sha256* of the loaded set *set*'s WASM component
    /// *component* as approved for good (D3, "always approve this build"),
    /// in the project's grants. `ValueError` for a native or Python
    /// component, another digest than the build on disk, or no such set.
    /// Returns `{set, component, sha256, at, new}`.
    fn pin<'py>(&mut self, py: Python<'py>, set: &str, component: &str, sha256: &str) -> PyResult<Bound<'py, PyAny>> {
        let pin = self.host.pin(set, component, sha256, &weave_plugin::utc_now()).map_err(PyValueError::new_err)?;
        self.host.grants.save().map_err(PyValueError::new_err)?;
        to_py(py, &pin)
    }

    /// Take back pinned builds of *set*: of *component* and of the build
    /// *sha256* when given, else all of the set's. How many went.
    #[pyo3(signature = (set, component=None, sha256=None))]
    fn unpin(&mut self, set: &str, component: Option<&str>, sha256: Option<&str>) -> PyResult<usize> {
        let removed = self.host.unpin(set, component, sha256);
        self.host.grants.save().map_err(PyValueError::new_err)?;
        Ok(removed)
    }

    /// The pinned builds, of *set* or of all: `[{set, component, sha256, at}]`.
    #[pyo3(signature = (set=None))]
    fn pins<'py>(&self, py: Python<'py>, set: Option<&str>) -> PyResult<Bound<'py, PyAny>> {
        to_py(py, &J::Array(self.host.pins(set)))
    }

    #[getter]
    fn loaded(&self) -> Vec<String> {
        self.host.loaded.keys().cloned().collect()
    }
}

impl Drop for PluginHost {
    /// A host's kinds leave the process's registry with it (those another
    /// host registered since stay).
    fn drop(&mut self) {
        let registry = plugin_registry();
        let mine: Vec<String> = self
            .components
            .entries()
            .into_iter()
            .filter(|e| registry.get(&e.declaration.kind).is_some_and(|r| Arc::ptr_eq(&r, e)))
            .map(|e| e.declaration.kind.clone())
            .collect();
        registry.remove(&mine);
    }
}

/// Read a manifest's text: `(manifest dict or None, findings)`.
#[pyfunction]
#[pyo3(signature = (text, drafts=None))]
pub fn plugin_manifest<'py>(py: Python<'py>, text: &str, drafts: Option<bool>) -> PyResult<Bound<'py, PyAny>> {
    let policy = drafts.map(|d| Policy { drafts: d }).unwrap_or_else(Policy::from_env);
    let (m, findings) = weave_plugin::parse(text, policy);
    to_py(py, &json!([m.map(|m| m.to_json()), findings]))
}

/// The contract revision table: every revision, its status, binders and
/// digest.
#[pyfunction]
pub fn contract_table<'py>(py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
    let rows: Vec<J> = TABLE
        .iter()
        .map(|r| json!({
            "contract": r.contract, "revision": r.revision(), "name": r.name(), "status": r.status.as_str(),
            "binders": r.binders.iter().map(|b| b.as_str()).collect::<Vec<_>>(),
            "files": r.files.iter().map(|f| f.name).collect::<Vec<_>>(),
            "digest": r.digest(), "frozen": r.frozen, "summary": r.summary,
        }))
        .collect();
    to_py(py, &J::Array(rows))
}

/// Whether the named contract revision binds on this Weave: `None`, or the
/// finding (`{rule, message}`) that refuses it. A retiring revision binds
/// and comes back with its warning.
#[pyfunction]
#[pyo3(signature = (reference, drafts=None))]
pub fn contract_bind<'py>(py: Python<'py>, reference: &str, drafts: Option<bool>) -> PyResult<Bound<'py, PyAny>> {
    let policy = drafts.map(|d| Policy { drafts: d }).unwrap_or_else(Policy::from_env);
    let out = match weave_contracts::bind_str(reference, policy) {
        Ok(b) => match b.warning {
            None => J::Null,
            Some(w) => json!({"rule": w.rule, "message": w.message, "severity": "warning"}),
        },
        Err(e) => json!({"rule": e.rule, "message": e.message, "severity": "error"}),
    };
    to_py(py, &out)
}

/// The plugin kernel crates compiled into this module: `{crate: [class
/// names]}`. Their kinds belong to the sets that name the crate, not to
/// the host.
#[pyfunction]
pub fn native_crates_classes() -> std::collections::BTreeMap<String, Vec<String>> {
    let cat = catalog();
    native_crates()
        .into_iter()
        .map(|(krate, kinds)| {
            let classes = kinds.iter().filter_map(|k| cat.get(k)).map(|e| e.spec.class_name.clone()).collect();
            (krate.to_string(), classes)
        })
        .collect()
}

/// Python workers (a `process` component whose artefact is a `.py` file,
/// P5) run with *executable*, and *path* (`sys.path`) as their
/// `PYTHONPATH`, so they import this Weave.
#[pyfunction]
#[pyo3(signature = (executable, path=None))]
pub fn set_process_python(executable: std::path::PathBuf, path: Option<Vec<String>>) -> PyResult<()> {
    let joined = match path {
        Some(p) => Some(std::env::join_paths(p.iter().filter(|s| !s.is_empty())).map_err(|e| PyValueError::new_err(e.to_string()))?),
        None => None,
    };
    weave_provider::process::set_python(executable, joined);
    Ok(())
}

/// The providers this `weave_rs` starts (`python`, `native`, `process`,
/// and `wasm` when built with it).
#[pyfunction]
pub fn plugin_providers() -> Vec<&'static str> {
    providers()
}

/// The kinds started plugin components provide now, as declarations
/// (JSON text each).
#[pyfunction]
pub fn plugin_kinds() -> PyResult<Vec<(String, String)>> {
    plugin_registry()
        .declarations()
        .into_iter()
        .map(|d| Ok((d.kind.clone(), serde_json::to_string(&d).map_err(|e| PyValueError::new_err(e.to_string()))?)))
        .collect()
}

/// One node's kernel of a plugin kind (a WASM, library or process
/// component), driven from Python: what a canvas node of a kind with no
/// Python class computes with (`weave.plugin.component_kinds`). It follows
/// reloads: when the kind's component was reloaded since the last compute,
/// the next one runs on the new build, the node's state carried over
/// (`Kernel::adopt`).
#[pyclass(name = "PluginKernel", module = "weave_rs")]
pub struct PyPluginKernel {
    kind: String,
    entry: Arc<weave_provider::KindEntry>,
    // A Mutex only to make the class Sync; `&mut self` reaches it unlocked.
    kernel: std::sync::Mutex<Option<Box<dyn weave_core::node::Kernel>>>,
}

impl PyPluginKernel {
    /// Follow the registry to the kind's current build. A kind its set's
    /// unload took out of the registry keeps the build it has until a set
    /// provides it again (as engine nodes do).
    fn current(&mut self) -> PyResult<()> {
        let Some(entry) = plugin_registry().get(&self.kind) else {
            return Ok(());
        };
        if !Arc::ptr_eq(&entry, &self.entry) {
            let mut kernel = entry.kernel();
            let slot = self.kernel.get_mut().unwrap_or_else(|e| e.into_inner());
            if let Some(old) = slot.as_ref() {
                kernel.adopt(&old.get_state()).map_err(|e| PyValueError::new_err(e.message))?;
            }
            *slot = Some(kernel);
            self.entry = entry;
        }
        Ok(())
    }
}

#[pymethods]
impl PyPluginKernel {
    #[new]
    fn new(kind: &str) -> PyResult<Self> {
        let entry = plugin_registry()
            .get(kind)
            .ok_or_else(|| PyValueError::new_err(format!("the plugin kind {kind:?} is not loaded")))?;
        let kernel = std::sync::Mutex::new(Some(entry.kernel()));
        Ok(PyPluginKernel { kind: kind.to_string(), entry, kernel })
    }

    #[getter]
    fn kind(&self) -> &str {
        &self.kind
    }

    /// The kind's declaration (`weave-declaration-1`), as JSON text.
    #[getter]
    fn declaration(&self) -> PyResult<String> {
        serde_json::to_string(&self.entry.declaration).map_err(|e| PyValueError::new_err(e.to_string()))
    }

    /// One evaluation: *values* holds the inputs and parameters by name;
    /// the outputs come back by name. Runs with the GIL released; a
    /// failure raises `ValueError` with the kernel's message.
    fn compute<'py>(&mut self, py: Python<'py>, values: &Bound<'py, pyo3::types::PyDict>) -> PyResult<Bound<'py, pyo3::types::PyDict>> {
        use weave_core::node::{Context, KernelOutput};
        self.current()?;
        let mut map = weave_core::value::ValueMap::new();
        for (k, v) in values.iter() {
            map.insert(k.extract::<String>()?, crate::convert::deep_native(&v)?);
        }
        let outputs: Vec<String> = self.entry.spec.outputs.iter().map(|p| p.name.clone()).collect();
        let slot = self.kernel.get_mut().unwrap_or_else(|e| e.into_inner());
        let mut kernel = slot.take().ok_or_else(|| PyValueError::new_err("the kernel is busy"))?;
        let names = outputs.clone();
        let (kernel, result) = py.detach(move || {
            let mut ctx = Context::new(Arc::new(std::sync::atomic::AtomicBool::new(false)), names);
            let r = kernel.compute(&map, &mut ctx);
            (kernel, r)
        });
        *slot = Some(kernel);
        let out = result.map_err(|e| PyValueError::new_err(e.message))?;
        let map = match out {
            KernelOutput::Map(m) => m,
            KernelOutput::Scalar(v) => {
                let mut m = weave_core::value::ValueMap::new();
                if let Some(first) = outputs.first() {
                    m.insert(first.clone(), v);
                }
                m
            }
            KernelOutput::Nothing => weave_core::value::ValueMap::new(),
            // A run elsewhere has no outputs of its own: an embedded Python
            // node computes in line, and a detached run's ending is the
            // host's to apply.
            KernelOutput::Detached { .. } => weave_core::value::ValueMap::new(),
        };
        let dict = pyo3::types::PyDict::new(py);
        for (k, v) in map {
            dict.set_item(k, crate::convert::into_py(py, v)?)?;
        }
        Ok(dict)
    }

    /// The state the node saves (as the kernel holds it).
    fn get_state(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let slot = self.kernel.lock().unwrap_or_else(|e| e.into_inner());
        let state = slot.as_ref().map(|k| k.get_state()).unwrap_or_default();
        drop(slot);
        crate::convert::into_py(py, state)
    }

    /// Restore saved state.
    fn set_state(&mut self, state: &Bound<'_, PyAny>) -> PyResult<()> {
        let v = crate::convert::deep_native(state)?;
        if let Some(k) = self.kernel.get_mut().unwrap_or_else(|e| e.into_inner()).as_mut() {
            k.set_state(&v);
        }
        Ok(())
    }
}
