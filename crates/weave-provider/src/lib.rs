// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! # weave-provider: kernels from outside Weave's build (manifest P4)
//!
//! Three providers start a plugin component and run its kinds' kernels:
//!
//! | provider | artefact | isolation | one kernel on many cores | reload |
//! |---|---|---|---|---|
//! | `wasm` ([`wasm`]) | a `weave:node` component | sandboxed | no (one core per instance) | yes |
//! | `native` with `path` ([`library`]) | a library exporting `weave_node.h` | none | yes, within its allowance | yes |
//! | `process` ([`process`]) | an executable speaking `process.md` | crash-safe | yes, within its allowance | yes (a restart) |
//! | `python` in a worker ([`Components::python_workers`]) | the set's `module`, served by `weave_node.worker` | crash-safe | no (the GIL) | yes (a restart) |
//!
//! A `python` component is the Python host's where there is one; a host
//! without Python in its process (the Rust-only Weave) runs it in
//! workers instead, which serve its `NodeDef` and `@node` nodes.
//!
//! Each is a [`Backend`]; every kind of a started component becomes a
//! [`KindEntry`] in a [`Registry`], which builds nodes for documents
//! (a [`weave_core::NodeFactory`]) with a [`PluginKernel`] each.
//! [`Components`] is the plugin host's [`weave_plugin::Provider`] for
//! them, including **hot reload**: the new build starts beside the old
//! one, is linted, and every open node of its kinds is swapped to it at a
//! quiet point with its state migrated ([`swap_engine`]); a failure at any
//! step keeps the old build and every node as it was.

pub mod backend;
pub mod conform;
#[cfg(feature = "wasm")]
pub mod function;
pub mod kernel;
pub mod library;
pub mod net;
pub mod process;
pub mod prove;
#[cfg(feature = "wasm")]
pub mod wasm;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock, Weak};
use std::time::{Duration, Instant, SystemTime};

use weave_contracts::{Binder, ContractRef};
use weave_core::declaration::Declaration;
use weave_core::node::{Kernel, NodeSpec};
use weave_core::{Engine, NodeFactory, Swap, SwapError};
use weave_plugin::{Component, Planned, Provider, ProviderKind, Started};

/// A kernel maker, per kind.
type Make = Box<dyn Fn() -> Box<dyn Kernel>>;

pub use backend::Backend;
pub use kernel::PluginKernel;

/// One kind of a started component.
pub struct KindEntry {
    pub declaration: Declaration,
    pub spec: NodeSpec,
    pub backend: Arc<dyn Backend>,
    initial: Option<Declaration>,
}

impl KindEntry {
    pub fn new(declaration: Declaration, backend: Arc<dyn Backend>) -> KindEntry {
        let mut spec = declaration.to_spec();
        let mut initial = None;
        if declaration.structure.dynamic && backend.supports_hooks() {
            let key_vals: Vec<(String, weave_protocol::Value)> = declaration
                .structure
                .keys
                .iter()
                .map(|key| {
                    let ctrl = declaration.controls.iter().find(|c| c.name.as_deref() == Some(key.as_str()));
                    let json = ctrl
                        .and_then(|c| {
                            c.default.clone().filter(|d| !d.is_null()).or_else(|| {
                                if c.kind == "choice" {
                                    c.options.as_deref().and_then(|o| o.first()).map(|o| o.value.clone())
                                } else {
                                    None
                                }
                            })
                        })
                        .unwrap_or(serde_json::Value::Null);
                    (key.clone(), weave_protocol::Value::from_json(json))
                })
                .collect();
            if let Ok(facts_json) = backend.facts(&declaration.kind, key_vals, None)
                && let Ok(struct_json) = backend.structure(&declaration.kind, &facts_json, None)
                && let Ok(merged) = kernel::splice_structure(&declaration, &struct_json)
            {
                spec = merged.to_spec();
                spec.facts = weave_core::Value::from_json(&facts_json);
                initial = Some(merged);
            }
        }
        KindEntry { declaration, spec, backend, initial }
    }

    /// A kernel for one node of this kind.
    pub fn kernel(&self) -> Box<dyn Kernel> {
        Box::new(PluginKernel::from_declarations(
            self.backend.clone(),
            Arc::new(self.declaration.clone()),
            self.initial.as_ref(),
        ))
    }
}

/// The kinds plugin components provide, by class name: a node factory.
#[derive(Clone, Default)]
pub struct Registry {
    kinds: Arc<RwLock<HashMap<String, Arc<KindEntry>>>>,
}

impl Registry {
    pub fn get(&self, class: &str) -> Option<Arc<KindEntry>> {
        self.kinds.read().unwrap().get(class).cloned()
    }

    pub fn insert(&self, entries: &[Arc<KindEntry>]) {
        let mut k = self.kinds.write().unwrap();
        for e in entries {
            k.insert(e.declaration.kind.clone(), e.clone());
        }
    }

    pub fn remove(&self, classes: &[String]) {
        let mut k = self.kinds.write().unwrap();
        for c in classes {
            k.remove(c);
        }
    }

    pub fn classes(&self) -> Vec<String> {
        let mut c: Vec<String> = self.kinds.read().unwrap().keys().cloned().collect();
        c.sort();
        c
    }

    /// Every kind's declaration.
    pub fn declarations(&self) -> Vec<Declaration> {
        let k = self.kinds.read().unwrap();
        let mut out: Vec<Declaration> = k.values().map(|e| e.declaration.clone()).collect();
        out.sort_by(|a, b| a.kind.cmp(&b.kind));
        out
    }
}

impl NodeFactory for Registry {
    fn make(&self, class_name: &str) -> Option<(NodeSpec, Box<dyn Kernel>)> {
        let e = self.get(class_name)?;
        Some((e.spec.clone(), e.kernel()))
    }
}

/// The binder a provider needs.
fn binder_of(provider: ProviderKind) -> Option<Binder> {
    match provider {
        ProviderKind::Wasm => Some(Binder::Component),
        ProviderKind::Native => Some(Binder::Library),
        ProviderKind::Process => Some(Binder::Process),
        ProviderKind::Python => None,
    }
}

/// Whether this crate starts *component* (the others are the Python
/// host's, or compiled in).
pub fn serves(component: &Component) -> bool {
    match component.provider {
        ProviderKind::Wasm | ProviderKind::Process => true,
        ProviderKind::Native => component.crate_name.is_none() && component.path.is_some(),
        ProviderKind::Python => false,
    }
}

/// The file a `python` component's *module* (dotted, relative to *set_dir*)
/// is: `<module>/__init__.py` for a package, else `<module>.py`.
/// When *set_dir*'s own folder name equals the module's top-level segment
/// (matching `weave_plugin::python_package_dir`), resolves inside *set_dir*
/// directly before checking `<set_dir>/<module>`.
pub fn python_entry(set_dir: &Path, module: &str) -> Result<PathBuf, String> {
    let parts: Vec<&str> = module.split('.').filter(|s| !s.is_empty()).collect();
    if parts.is_empty() {
        return Err(format!("empty Python module name in {}", set_dir.display()));
    }
    if set_dir.file_name().is_some_and(|n| n == parts[0]) {
        let sub_rel: PathBuf = parts[1..].iter().collect();
        let package = if sub_rel.as_os_str().is_empty() {
            set_dir.join("__init__.py")
        } else {
            set_dir.join(&sub_rel).join("__init__.py")
        };
        if package.is_file() {
            return Ok(package);
        }
        if !sub_rel.as_os_str().is_empty() {
            let file = set_dir.join(&sub_rel).with_extension("py");
            if file.is_file() {
                return Ok(file);
            }
        }
    }
    let rel: PathBuf = parts.iter().collect();
    let package = set_dir.join(&rel).join("__init__.py");
    if package.is_file() {
        return Ok(package);
    }
    let file = set_dir.join(&rel).with_extension("py");
    if file.is_file() {
        return Ok(file);
    }
    Err(format!("no Python module {module:?} in {} (a package or a .py file)", set_dir.display()))
}

/// The file a component starts from: its `path`, or a `python`
/// component's module.
fn artefact_of(set_dir: &Path, component: &Component) -> Result<PathBuf, String> {
    match (component.provider, component.module.as_deref()) {
        (ProviderKind::Python, Some(module)) => python_entry(set_dir, module),
        (ProviderKind::Python, None) => Err(format!("{} names no module", component.id)),
        _ => component
            .path
            .as_deref()
            .map(|p| set_dir.join(p))
            .ok_or_else(|| format!("{} has no artefact path", component.id)),
    }
}

/// The source files a change to which is a change to *artefact*: a
/// package's every `.py` file (its `__init__.py` names it), else the file.
fn sources(artefact: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                if p.file_name().is_some_and(|n| n != "__pycache__") {
                    walk(&p, out);
                }
            } else if p.extension().is_some_and(|x| x == "py") {
                out.push(p);
            }
        }
    }
    if artefact.file_name().is_some_and(|n| n == "__init__.py") {
        let mut out = Vec::new();
        if let Some(dir) = artefact.parent() {
            walk(dir, &mut out);
        }
        out.sort();
        out
    } else {
        vec![artefact.to_path_buf()]
    }
}

/// The digest of *artefact*'s sources (one file's own digest).
fn source_digest(artefact: &Path) -> Result<String, String> {
    let files = sources(artefact);
    if files.len() == 1 && files[0] == artefact {
        return backend::file_digest(artefact);
    }
    let mut all = String::new();
    for f in &files {
        all.push_str(&f.to_string_lossy());
        all.push('\0');
        all.push_str(&backend::file_digest(f)?);
        all.push('\n');
    }
    use sha2::Digest;
    Ok(sha2::Sha256::digest(all.as_bytes()).iter().map(|b| format!("{b:02x}")).collect())
}

/// When *artefact*'s sources last changed.
fn source_modified(artefact: &Path) -> Option<SystemTime> {
    sources(artefact).iter().filter_map(|f| std::fs::metadata(f).and_then(|m| m.modified()).ok()).max()
}

/// Where a component runs: its set's folder and capabilities, the project.
#[derive(Clone, Debug, Default)]
pub struct Place {
    pub set_dir: PathBuf,
    pub set_id: String,
    pub capabilities: weave_plugin::Capabilities,
    pub project: Option<PathBuf>,
    /// Sent to a process service as a background RPC when its child starts
    /// (initial load, reload or a crash restart); the answer is ignored.
    pub startup_rpc: Option<(String, serde_json::Value)>,
}

pub(crate) fn home_dir() -> Option<PathBuf> {
    home_dir_from(std::env::var_os("HOME"), std::env::var_os("USERPROFILE"))
}

pub(crate) fn home_dir_from(
    home: Option<std::ffi::OsString>,
    userprofile: Option<std::ffi::OsString>,
) -> Option<PathBuf> {
    home.filter(|v| !v.is_empty()).or_else(|| userprofile.filter(|v| !v.is_empty())).map(PathBuf::from)
}

impl Place {
    /// `$PLUGIN_DATA`: `~/.weave/plugins/<set>/data`, made on first use.
    pub fn plugin_data(&self) -> Option<PathBuf> {
        self.plugin_data_under(home_dir().as_deref())
    }

    pub(crate) fn plugin_data_under(&self, home: Option<&Path>) -> Option<PathBuf> {
        let dir = home?.join(".weave").join("plugins").join(&self.set_id).join("data");
        std::fs::create_dir_all(&dir).ok()?;
        Some(dir)
    }
}

/// Start *component*'s artefact in *place*, binding the revision its
/// manifest entry names, with a thread allowance of *threads*.
pub fn open(place: &Place, component: &Component, threads: usize) -> Result<Arc<dyn Backend>, String> {
    open_paired(place, component, threads, None)
}

fn open_paired(
    place: &Place,
    component: &Component,
    threads: usize,
    pairing: Option<&weave_plugin::provision::Release>,
) -> Result<Arc<dyn Backend>, String> {
    let path = artefact_of(&place.set_dir, component)?;
    if component.provider == ProviderKind::Python {
        // The worker speaks weave-node 2.0's process binding whatever
        // revision the set's in-process kernels are written against.
        return Ok(Arc::new(process::ProcessBackend::open_component(
            &path,
            Some(&place.set_dir),
            process::WORKER_REVISION,
            1,
            &[],
            None,
            Default::default(),
            None,
        )?));
    }
    let ContractRef { contract, major, minor, .. } = &component.contract;
    let rev = weave_contracts::revisions(contract)
        .find(|r| r.major == *major && r.minor == *minor)
        .ok_or_else(|| format!("{}: this Weave has no {}", component.id, component.contract))?;
    let binder = binder_of(component.provider).ok_or("a Python component is the Python host's")?;
    if !rev.binders.contains(&binder) {
        let with: Vec<String> = weave_contracts::revisions(contract)
            .filter(|r| r.binders.contains(&binder))
            .map(|r| r.name())
            .collect();
        return Err(format!(
            "{} has no {} binding (a {} component is built against {})",
            rev.name(),
            binder.as_str(),
            component.provider.as_str(),
            if with.is_empty() { "a later revision".to_string() } else { with.join(" or ") }
        ));
    }
    let revision = component.contract.to_string();
    let backend: Arc<dyn Backend> = match component.provider {
        ProviderKind::Native => Arc::new(library::LibraryBackend::open(&path, &revision, threads)?),
        ProviderKind::Process => Arc::new(process::ProcessBackend::open_component(
            &path,
            Some(&place.set_dir),
            &revision,
            threads,
            &component.args,
            component.service.then_some(place.set_id.as_str()),
            pairing.map_or_else(Default::default, weave_plugin::provision::Release::hello_contracts),
            place.startup_rpc.clone(),
        )?),
        #[cfg(feature = "wasm")]
        ProviderKind::Wasm => {
            let data =
                if place.capabilities.fs.contains("$PLUGIN_DATA") { place.plugin_data() } else { None };
            let sandbox = wasm::Sandbox::from_capabilities(
                &place.capabilities,
                place.project.as_deref(),
                data.as_deref(),
            );
            Arc::new(wasm::WasmBackend::open(&path, &revision, sandbox)?)
        }
        #[cfg(not(feature = "wasm"))]
        ProviderKind::Wasm => return Err("this Weave is built without the WASM provider".into()),
        ProviderKind::Python => unreachable!("opened above"),
    };
    Ok(backend)
}

/// Where a reload's swap happens: something that holds an engine (a
/// document, a canvas's engine).
pub trait SwapTarget: Send + Sync {
    /// Run *f* on the engine, under whatever lock guards it.
    fn with_engine(&self, f: &mut dyn FnMut(&mut Engine));
}

impl SwapTarget for Mutex<Engine> {
    fn with_engine(&self, f: &mut dyn FnMut(&mut Engine)) {
        let mut e = self.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut e)
    }
}

/// Swap *target*'s nodes of the swaps' classes: hold the classes, wait
/// (up to *wait*) until none of their nodes has a job in flight, swap
/// them all ([`Engine::swap_kernels`]), release. The lock is let go while
/// waiting, so running jobs can finish. How many nodes were swapped.
pub fn swap_engine(target: &dyn SwapTarget, swaps: &[Swap<'_>], wait: Duration) -> Result<usize, String> {
    target.with_engine(&mut |e| {
        for s in swaps {
            e.hold(s.class);
        }
    });
    let deadline = Instant::now() + wait;
    let result = loop {
        let mut outcome = None;
        target.with_engine(&mut |e| {
            outcome = Some(e.swap_kernels(swaps));
        });
        match outcome.expect("with_engine runs the closure") {
            Ok(ids) => break Ok(ids.len()),
            Err(SwapError::Busy(ids)) if Instant::now() < deadline => {
                let _ = ids;
                std::thread::sleep(Duration::from_millis(2));
            }
            Err(SwapError::Busy(ids)) => {
                break Err(format!(
                    "{} node(s) were still computing after {:.1} s",
                    ids.len(),
                    wait.as_secs_f64()
                ));
            }
            Err(e) => break Err(e.to_string()),
        }
    };
    target.with_engine(&mut |e| {
        for s in swaps {
            e.release(s.class);
        }
    });
    result
}

/// A started component.
struct Running {
    artefact: PathBuf,
    digest: String,
    modified: Option<SystemTime>,
    entries: Vec<Arc<KindEntry>>,
    backend: Arc<dyn Backend>,
}

impl Running {
    fn start(
        set: &Planned,
        component: &Component,
        threads: usize,
        project: Option<&Path>,
        typed_answers: bool,
    ) -> Result<Running, String> {
        let artefact = artefact_of(&set.dir, component)?;
        let digest = source_digest(&artefact)?;
        let modified = source_modified(&artefact);
        // A service process that draws the agent decisions panel is told it
        // may show a typed answer whenever its child starts, so a reload or a
        // crash restart gets the statement again for the new process.
        let startup_rpc = if typed_answers && component.service {
            let ui = set.manifest.ui.as_ref();
            let declares_decisions = ui.is_some_and(|ui| {
                ui.contract == weave_contracts::agent_ui::CONTRACT
                    && ui.surfaces.iter().any(|surface| surface == "decisions")
            });
            match (declares_decisions, set.manifest.rpc.as_deref()) {
                (true, Some(namespace)) => {
                    Some((format!("{namespace}.decision.list"), serde_json::json!({"typed_answers": true})))
                }
                _ => None,
            }
        } else {
            None
        };
        let place = Place {
            set_dir: set.dir.clone(),
            set_id: if component.service { set.manifest.full_id() } else { set.manifest.id.clone() },
            capabilities: set.manifest.capabilities.clone(),
            project: project.map(Path::to_path_buf),
            startup_rpc,
        };
        let backend = open_paired(&place, component, threads, set.pairing.as_ref())?;
        let scratch = weave_plugin::is_scratch(&set.manifest.id);
        let entries = backend
            .declarations()
            .iter()
            .map(|d| {
                let mut d = d.clone();
                if scratch && !d.meta.tags.iter().any(|t| t == weave_plugin::UNREVIEWED) {
                    d.meta.tags.push(weave_plugin::UNREVIEWED.into());
                }
                Arc::new(KindEntry::new(d, backend.clone()))
            })
            .collect();
        Ok(Running { artefact, digest, modified, entries, backend })
    }

    fn started(&self) -> Started {
        Started {
            declarations: self.entries.iter().map(|e| e.declaration.clone()).collect(),
            types: Vec::new(),
        }
    }

    fn kinds(&self) -> Vec<String> {
        self.entries.iter().map(|e| e.declaration.kind.clone()).collect()
    }
}

/// The port types registered by one plugin set and the exact targets where
/// each type id was registered or adopted.
struct RegisteredPortTypes {
    names: Vec<String>,
    targets: Vec<(Weak<dyn SwapTarget>, Vec<weave_core::types::TypeId>)>,
}

/// The plugin host's provider for WASM, native-library and child-process
/// components, with hot reload.
pub struct Components {
    pub registry: Registry,
    /// The thread allowance of library and child-process kernels (the
    /// budget, unless set).
    pub threads: usize,
    /// How long a reload waits for running evaluations of its kinds.
    pub wait: Duration,
    /// The project (`$PROJECT` in a component's sandbox).
    pub project: Option<PathBuf>,
    /// Whether `python` components run here, in workers (a host with no
    /// Python provider of its own); else they are the Python host's.
    pub python_workers: bool,
    /// Whether this host draws the native decisions panel with typed answers.
    /// A process service with an agent UI decisions surface is told so when
    /// its child starts or restarts.
    pub typed_answers: bool,
    /// Full set id and component id -> running build.
    running: HashMap<(String, String), Running>,
    /// Started, not yet registered (load step 4 to 5).
    pending: HashMap<(String, String), Running>,
    /// New builds staged by a reload.
    staged: HashMap<(String, String), Running>,
    targets: Vec<Arc<dyn SwapTarget>>,
    /// The port types each set registered (`[[port_type]]`), by full set id,
    /// recording only the targets and ids actually registered/adopted.
    port_types: HashMap<String, RegisteredPortTypes>,
    /// Kinds of sets forgotten ([`Components::forget`]) whose open nodes
    /// still run the old build: a set that provides one again swaps them.
    forgotten: HashSet<String>,
}

impl Default for Components {
    fn default() -> Self {
        Components::new(Registry::default())
    }
}

impl Components {
    pub fn new(registry: Registry) -> Components {
        Components {
            registry,
            threads: weave_core::budget::total(),
            wait: Duration::from_secs(30),
            project: None,
            python_workers: false,
            typed_answers: false,
            running: HashMap::new(),
            pending: HashMap::new(),
            staged: HashMap::new(),
            targets: Vec::new(),
            port_types: HashMap::new(),
            forgotten: HashSet::new(),
        }
    }

    /// Forget set *set*'s components (an unload; *set* is the full id): their kinds leave the
    /// registry, so no new node of them is made. Open nodes keep running
    /// the build they have until a set provides their kind again, which
    /// swaps them to its build (see [`Provider::register`]). Returns the
    /// kinds released.
    pub fn forget(&mut self, set: &str) -> Vec<String> {
        self.unregister_types_for(set);
        let ids: Vec<_> = self.running.keys().filter(|(owner, _)| owner == set).cloned().collect();
        let mut kinds = Vec::new();
        for id in ids {
            if let Some(r) = self.running.remove(&id) {
                r.backend.stop_service();
                kinds.extend(r.kinds());
            }
            self.staged.remove(&id);
        }
        self.registry.remove(&kinds);
        self.forgotten.extend(kinds.iter().cloned());
        kinds.sort();
        kinds
    }

    /// How many open nodes of *kinds* the attached engines hold.
    pub fn open_nodes(&self, kinds: &[String]) -> usize {
        let mut n = 0;
        for t in &self.targets {
            t.with_engine(&mut |e| n += kinds.iter().map(|k| e.nodes_of(k).len()).sum::<usize>());
        }
        n
    }

    fn swap_to(&self, entries: &[Arc<KindEntry>]) -> Result<usize, String> {
        let makes: Vec<(Arc<KindEntry>, Make)> = entries
            .iter()
            .map(|e| {
                let entry = e.clone();
                let make: Box<dyn Fn() -> Box<dyn Kernel>> = Box::new(move || entry.kernel());
                (e.clone(), make)
            })
            .collect();
        let swaps: Vec<Swap<'_>> = makes
            .iter()
            .map(|(e, make)| Swap { class: &e.declaration.kind, spec: &e.spec, make: make.as_ref() })
            .collect();
        let mut n = 0;
        for t in &self.targets {
            n += swap_engine(t.as_ref(), &swaps, self.wait)?;
        }
        Ok(n)
    }

    /// Reloads swap the nodes of *target* too.
    pub fn attach(&mut self, target: Arc<dyn SwapTarget>) {
        self.targets.push(target);
    }

    /// The components whose artefact changed on disk since it was started
    /// (`(set's full id, component)`): what a watcher reloads. A file touched but
    /// unchanged is not.
    pub fn changed(&mut self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for ((set, cid), r) in self.running.iter_mut() {
            let modified = source_modified(&r.artefact);
            if modified == r.modified {
                continue;
            }
            match source_digest(&r.artefact) {
                Ok(d) if d != r.digest => out.push((set.clone(), cid.clone())),
                Ok(_) => r.modified = modified,
                Err(_) => {} // mid-write: look again next time
            }
        }
        out.sort();
        out
    }

    /// The kinds of every started component, as registered.
    pub fn entries(&self) -> Vec<Arc<KindEntry>> {
        self.running.values().flat_map(|r| r.entries.iter().cloned()).collect()
    }

    /// The artefact a started component runs from.
    pub fn artefact(&self, component: &str) -> Option<&Path> {
        self.unique_component(component).map(|r| r.artefact.as_path())
    }

    /// The backend a started component's kinds run on.
    pub fn backend(&self, component: &str) -> Option<Arc<dyn Backend>> {
        self.unique_component(component).map(|r| r.backend.clone())
    }

    pub fn backend_for(&self, set: &str, component: &str) -> Option<Arc<dyn Backend>> {
        self.running.get(&(set.to_string(), component.to_string())).map(|r| r.backend.clone())
    }

    fn unregister_types_for(&mut self, set: &str) {
        let Some(registered) = self.port_types.remove(set) else { return };
        for (weak, ids) in registered.targets {
            if let Some(target) = weak.upgrade() {
                target.with_engine(&mut |eng| {
                    for &id in ids.iter().rev() {
                        eng.types.unregister(id);
                    }
                });
            }
        }
    }

    fn unique_component(&self, component: &str) -> Option<&Running> {
        let mut matches = self.running.iter().filter(|((_, id), _)| id == component);
        let (_, found) = matches.next()?;
        matches.next().is_none().then_some(found)
    }
}

impl Provider for Components {
    fn instantiate(&mut self, set: &Planned, component: &Component) -> Result<Started, String> {
        if !(serves(component) || self.python_workers && component.provider == ProviderKind::Python) {
            return Err(format!("{} is not a WASM, library or process component", component.id));
        }
        let r = Running::start(set, component, self.threads, self.project.as_deref(), self.typed_answers)?;
        let started = r.started();
        self.pending.insert((set.manifest.full_id(), component.id.clone()), r);
        Ok(started)
    }

    fn register_port_types(
        &mut self,
        set: &Planned,
        types: &[weave_plugin::PortTypeDecl],
    ) -> Result<(), String> {
        if types.is_empty() {
            return Ok(());
        }
        let id = set.manifest.full_id();
        if self.port_types.contains_key(&id) {
            return Err(format!("{id} already registered its port types"));
        }
        let mut seen = HashSet::new();
        for t in types {
            if !seen.insert(t.name.to_lowercase()) {
                return Err(format!("port type {:?} is declared twice", t.name));
            }
        }
        for (owner, registered) in &self.port_types {
            for name in &registered.names {
                if seen.contains(&name.to_lowercase()) {
                    return Err(format!("port type {name:?} is already registered by {owner}"));
                }
            }
        }
        let mut added_by_target: Vec<(Weak<dyn SwapTarget>, Vec<weave_core::types::TypeId>)> = Vec::new();
        for target in &self.targets {
            let mut added = Vec::new();
            let mut failure = None;
            target.with_engine(&mut |eng| {
                for t in types {
                    let meta = weave_core::types::TypeMeta {
                        description: t.description.clone(),
                        encoding: t.encoding.clone(),
                        required_keys: t.required_keys.clone(),
                        schema: t.schema.clone(),
                    };
                    match eng.types.register_declared(&t.name, t.base.as_deref(), meta) {
                        Ok(type_id) => added.push(type_id),
                        Err(error) => {
                            failure = Some(error);
                            break;
                        }
                    }
                }
                if failure.is_some() {
                    for type_id in added.drain(..).rev() {
                        eng.types.unregister(type_id);
                    }
                }
            });
            if let Some(error) = failure {
                for (weak, prior) in added_by_target {
                    if let Some(target) = weak.upgrade() {
                        target.with_engine(&mut |eng| {
                            for &type_id in prior.iter().rev() {
                                eng.types.unregister(type_id);
                            }
                        });
                    }
                }
                return Err(error);
            }
            added_by_target.push((Arc::downgrade(target), added));
        }
        self.port_types.insert(
            id,
            RegisteredPortTypes {
                names: types.iter().map(|t| t.name.clone()).collect(),
                targets: added_by_target,
            },
        );
        Ok(())
    }

    fn unregister_port_types(&mut self, set: &Planned) {
        self.unregister_types_for(&set.manifest.full_id());
    }

    fn register(&mut self, set: &Planned, component: &Component, _kinds: &[String]) -> Result<(), String> {
        let key = (set.manifest.full_id(), component.id.clone());
        let r = self.pending.remove(&key).ok_or_else(|| format!("{} was not started", component.id))?;
        // Open nodes of a kind an unload left running move to this build.
        let back: Vec<Arc<KindEntry>> =
            r.entries.iter().filter(|e| self.forgotten.contains(&e.declaration.kind)).cloned().collect();
        if !back.is_empty() {
            self.swap_to(&back)?;
            for e in &back {
                self.forgotten.remove(&e.declaration.kind);
            }
        }
        self.registry.insert(&r.entries);
        self.running.insert(key, r);
        Ok(())
    }

    fn discard(&mut self, set: &Planned, component: &Component) {
        let key = (set.manifest.full_id(), component.id.clone());
        self.pending.remove(&key);
        if let Some(r) = self.running.remove(&key) {
            r.backend.stop_service();
            self.registry.remove(&r.kinds());
        }
    }

    fn stage(&mut self, set: &Planned, component: &Component) -> Result<Started, String> {
        let key = (set.manifest.full_id(), component.id.clone());
        let r = Running::start(set, component, self.threads, self.project.as_deref(), self.typed_answers)?;
        let started = r.started();
        self.staged.insert(key, r);
        Ok(started)
    }

    /// Swap open nodes to the staged build while pausing the running service.
    ///
    /// Trade-off: `weave-node 2.0` has no wire op to quiesce a child process in
    /// place without exiting, so `pause_service(true)` stops the old child
    /// (keeping pending exchanges queued) to guarantee mutual exclusion during
    /// `swap_to`. On rollback, `pause_service(false)` resumes the supervisor by
    /// spawning a fresh child of the old build, losing in-memory resident state.
    /// Preserving resident state across a failed reload would require a
    /// protocol-level pause/resume command.
    fn swap(&mut self, set: &Planned, component: &Component, _kinds: &[String]) -> Result<usize, String> {
        let key = (set.manifest.full_id(), component.id.clone());
        let old = self.running.get(&key).map(|component| component.backend.clone());
        if let Some(old) = &old {
            old.pause_service(true);
        }
        let swapped = match self.staged.get(&key) {
            Some(staged) => self.swap_to(&staged.entries),
            None => Err("nothing is staged".into()),
        };
        if swapped.is_err()
            && let Some(old) = &old
        {
            old.pause_service(false);
        }
        swapped
    }

    fn commit(&mut self, set: &Planned, component: &Component) {
        let key = (set.manifest.full_id(), component.id.clone());
        if let Some(r) = self.staged.remove(&key) {
            self.registry.insert(&r.entries);
            if let Some(running) = self.running.get_mut(&key) {
                running.backend.stop_service();
                *running = r;
            }
        }
    }

    fn abandon(&mut self, set: &Planned, component: &Component) {
        let key = (set.manifest.full_id(), component.id.clone());
        if let Some(staged) = self.staged.remove(&key) {
            staged.backend.stop_service();
        }
        if let Some(old) = self.running.get(&key) {
            old.backend.pause_service(false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    #[test]
    fn plugin_data_creates_data_dir_under_home_or_userprofile() {
        assert_eq!(
            home_dir_from(Some(OsString::from("/h")), Some(OsString::from("/u"))),
            Some(PathBuf::from("/h"))
        );
        assert_eq!(
            home_dir_from(None, Some(OsString::from(r"C:\Users\demo"))),
            Some(PathBuf::from(r"C:\Users\demo"))
        );
        assert_eq!(
            home_dir_from(Some(OsString::from("")), Some(OsString::from(r"C:\Users\demo"))),
            Some(PathBuf::from(r"C:\Users\demo"))
        );
        assert_eq!(home_dir_from(Some(OsString::from("")), Some(OsString::from(""))), None);
        assert_eq!(home_dir_from(None, None), None);

        let nanos = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_nanos();
        let temp_root =
            std::env::temp_dir().join(format!("weave-provider-plugin-data-{}-{}", std::process::id(), nanos));
        let place = Place { set_id: "unit-test-set".to_string(), ..Place::default() };
        assert_eq!(place.plugin_data_under(None), None);
        let dir = place
            .plugin_data_under(Some(&temp_root))
            .expect("plugin_data_under should create data directory");
        assert!(dir.is_dir(), "expected directory {}", dir.display());
        assert_eq!(dir, temp_root.join(".weave").join("plugins").join("unit-test-set").join("data"));
        let _ = std::fs::remove_dir_all(&temp_root);
    }

    #[test]
    fn unregister_port_types_only_touches_targets_where_the_set_registered() {
        struct EngineTarget(Mutex<Engine>);
        impl SwapTarget for EngineTarget {
            fn with_engine(&self, f: &mut dyn FnMut(&mut Engine)) {
                f(&mut self.0.lock().unwrap());
            }
        }

        let first = Arc::new(EngineTarget(Mutex::new(Engine::new())));
        let late = Arc::new(EngineTarget(Mutex::new(Engine::new())));
        late.0.lock().unwrap().types.register(250, "okf_graph", -1);

        let mut components = Components::default();
        components.attach(first.clone());

        let (manifest, findings) = weave_plugin::parse(
            r#"format = "weave-plugin 1.3"

[plugin]
publisher = "test"
id = "demo_types"
version = "0.1.0"
weave = ">=0.1, <0.4"

[[port_type]]
name = "okf_graph"
base = "dict"

[[component]]
id = "demo_types.worker"
provider = "process"
path = "worker.js"
contract = "weave-node 2.0"
nodes = ["demo.Node"]
"#,
            weave_contracts::Policy::default(),
        );
        let manifest = manifest.unwrap_or_else(|| panic!("parse manifest: {findings:?}"));
        let planned = Planned {
            manifest,
            dir: PathBuf::new(),
            components: Vec::new(),
            findings: Vec::new(),
            pairing: None,
        };

        components.register_port_types(&planned, &planned.manifest.port_types).expect("register types");
        assert!(first.0.lock().unwrap().types.lookup("okf_graph").is_some());

        // Attach a second target after registration that owns an unrelated host
        // type with the same name.
        components.attach(late.clone());

        components.unregister_port_types(&planned);
        assert!(first.0.lock().unwrap().types.lookup("okf_graph").is_none());
        assert_eq!(
            late.0.lock().unwrap().types.lookup("okf_graph"),
            Some(250),
            "late-attached target must not have its unrelated type unregistered"
        );
    }

    #[test]
    fn swap_failure_resumes_old_service() {
        struct RecordingBackend(Mutex<Vec<bool>>);
        impl Backend for RecordingBackend {
            fn pause_service(&self, pause: bool) {
                self.0.lock().unwrap().push(pause);
            }
            fn describe(&self) -> String {
                "recording".into()
            }
            fn revision(&self) -> &str {
                "weave-node 2.0"
            }
            fn declarations(&self) -> &[weave_core::declaration::Declaration] {
                &[]
            }
            fn compute(
                &self,
                _kind: &str,
                _inputs: Vec<(String, weave_protocol::Value)>,
                _params: serde_json::Map<String, serde_json::Value>,
                _state: Option<String>,
                _host: &mut dyn weave_protocol::Host,
            ) -> Result<Vec<(String, weave_protocol::Value)>, String> {
                Ok(Vec::new())
            }
            fn migrate(&self, _kind: &str, _from: u32, state: &str) -> Result<String, String> {
                Ok(state.to_string())
            }
            fn threads(&self) -> usize {
                1
            }
        }

        let (manifest, findings) = weave_plugin::parse(
            r#"format = "weave-plugin 1.3"

[plugin]
publisher = "test"
id = "swap_demo"
version = "0.1.0"
weave = ">=0.1, <0.4"

[[component]]
id = "swap_demo.worker"
provider = "process"
path = "worker.js"
contract = "weave-node 2.0"
nodes = ["demo.Node"]
"#,
            weave_contracts::Policy::default(),
        );
        let manifest = manifest.unwrap_or_else(|| panic!("parse manifest: {findings:?}"));
        let component = manifest.components[0].clone();
        let planned = Planned {
            manifest,
            dir: PathBuf::new(),
            components: vec![component.clone()],
            findings: Vec::new(),
            pairing: None,
        };
        let backend = Arc::new(RecordingBackend(Mutex::new(Vec::new())));
        let mut components = Components::default();
        components.running.insert(
            (planned.manifest.full_id(), component.id.clone()),
            Running {
                artefact: PathBuf::new(),
                digest: String::new(),
                modified: None,
                entries: Vec::new(),
                backend: backend.clone(),
            },
        );

        let err = components.swap(&planned, &component, &[]).unwrap_err();
        assert!(err.contains("nothing is staged"), "{err}");
        assert_eq!(*backend.0.lock().unwrap(), vec![true, false]);
    }
}
