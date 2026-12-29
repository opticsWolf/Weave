// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! A session that owns its engine and document: a Rust-only Weave (the
//! `weave-control` binary, a GPUI host) serves the control API with no
//! Python in the process. With the `plugins` feature it can host plugin
//! sets too ([`NativeSession::with_plugins`]): WASM components (with
//! `plugins-wasm`), native libraries and child processes, served through
//! `weave-control 1.1-draft`'s `plugins.*` methods.

use std::sync::{Arc, Mutex};
use std::time::Instant;

use serde_json::Value as J;
use weave_core::declaration::Declaration;
use weave_core::document::{Document, NodeFactory};
use weave_core::engine::Engine;
use weave_core::kernels::Catalog;

use crate::{GraphFn, NamespaceHandler, NamespaceRegistry, PluginRpc, RpcError, Session};

/// An engine and a document of its own, built by `factory`.
pub struct NativeSession {
    /// Shared so a plugin reload can swap its nodes (`weave_provider::SwapTarget`).
    pub engine: Arc<Mutex<Engine>>,
    pub document: Document,
    /// The kinds a client can place, as declarations.
    pub declarations: Vec<Declaration>,
    started: Instant,
    namespaces: NamespaceRegistry,
    #[cfg(feature = "plugins")]
    plugins: Option<crate::native_plugins::Plugins>,
}

/// The kernels compiled into this host: the core's, the standard
/// library's with the `stdlib` feature, the array, table, and search suites
/// with `array-nodes`, `table-nodes`, and `search-nodes`, and the WASM
/// Function node with `wasm-fn`.
///
/// None of those is a default: a build that names no catalog feature serves
/// the core's kernels only, which is what a client of the contract alone
/// (`weave-view`'s `local`) wants. `full-catalog` is all four at once, and
/// `weave-host` is the crate that turns it on for the workspace.
pub fn host_catalog() -> Catalog {
    #[cfg(feature = "stdlib")]
    #[allow(unused_mut)]
    let mut catalog = weave_stdlib::catalog();
    #[cfg(not(feature = "stdlib"))]
    #[allow(unused_mut)]
    let mut catalog = Catalog::builtin();
    #[cfg(feature = "array-nodes")]
    weave_nodes_array::register(&mut catalog);
    #[cfg(feature = "table-nodes")]
    weave_nodes_table::register(&mut catalog);
    #[cfg(feature = "search-nodes")]
    weave_nodes_search::register(&mut catalog);
    #[cfg(feature = "wasm-fn")]
    for e in weave_provider::function::entries() {
        catalog.add(e);
    }
    catalog
}

/// The rows of dynamic kind *kind* for *facts*, from the compiled-in suite
/// that owns it; `None` for a kind none owns or that is not dynamic.
#[allow(unused_variables)]
pub fn native_controls(kind: &str, facts: &J) -> Option<Vec<J>> {
    #[cfg(feature = "stdlib")]
    {
        let dynamic = |d: &Declaration| d.controls.iter().any(|c| c.kind == "dynamic");
        let spliced = |decl: &Declaration, structure: J| {
            weave_stdlib::splice(decl, &structure)
                .ok()
                .map(|d| d.controls.iter().filter_map(|c| serde_json::to_value(c).ok()).collect())
        };
        #[cfg(feature = "array-nodes")]
        if weave_nodes_array::kinds().contains(&kind) {
            let decl = weave_nodes_array::declaration(kind);
            return if dynamic(&decl) {
                spliced(&decl, weave_nodes_array::structure(kind, facts))
            } else {
                None
            };
        }
        #[cfg(feature = "table-nodes")]
        if weave_nodes_table::kinds().contains(&kind) {
            let decl = weave_nodes_table::declaration(kind);
            return if dynamic(&decl) {
                spliced(&decl, weave_nodes_table::structure(kind, facts))
            } else {
                None
            };
        }
        if weave_stdlib::kinds().contains(&kind) {
            let decl = weave_stdlib::declaration(kind);
            return if dynamic(&decl) { spliced(&decl, weave_stdlib::structure(kind, facts)) } else { None };
        }
    }
    None
}

/// The spliced declaration of dynamic kind *kind* for *facts*: its ports
/// and controls for those facts, as `kind.preview` returns them.
#[allow(unused_variables)]
pub fn native_preview(kind: &str, facts: &J) -> Option<J> {
    #[cfg(feature = "stdlib")]
    {
        let spliced = |decl: &Declaration, structure: J| {
            weave_stdlib::splice(decl, &structure).ok().and_then(|d| serde_json::to_value(d).ok())
        };
        #[cfg(feature = "array-nodes")]
        if weave_nodes_array::kinds().contains(&kind) {
            let decl = weave_nodes_array::declaration(kind);
            return if decl.structure.dynamic {
                spliced(&decl, weave_nodes_array::structure(kind, facts))
            } else {
                None
            };
        }
        #[cfg(feature = "table-nodes")]
        if weave_nodes_table::kinds().contains(&kind) {
            let decl = weave_nodes_table::declaration(kind);
            return if decl.structure.dynamic {
                spliced(&decl, weave_nodes_table::structure(kind, facts))
            } else {
                None
            };
        }
        if weave_stdlib::kinds().contains(&kind) {
            let decl = weave_stdlib::declaration(kind);
            return if decl.structure.dynamic {
                spliced(&decl, weave_stdlib::structure(kind, facts))
            } else {
                None
            };
        }
    }
    None
}

#[cfg(feature = "plugins")]
pub use crate::native_plugins::{hash_plugin_dir, verify_bundled_plugins};

/// Where the user's own plugins are installed (`~/.weave/plugins`).
#[cfg(feature = "plugins")]
pub fn user_plugin_dir() -> Option<std::path::PathBuf> {
    weave_plugin::provision::Provisioning::user().map(|p| p.root)
}

/// The contract policy of a host that binds drafts, for
/// [`NativeSession::with_plugins_policy`].
#[cfg(feature = "plugins")]
pub fn drafts_policy() -> weave_contracts::Policy {
    weave_contracts::Policy { drafts: true }
}

impl NativeSession {
    /// Over the native catalog ([`host_catalog`]).
    pub fn with_catalog() -> Self {
        let catalog = host_catalog();
        let declarations = catalog
            .kinds()
            .into_iter()
            .map(|kind| catalog.get(kind).expect("listed").declaration.clone())
            .collect();
        Self::new(Arc::new(catalog), declarations)
    }

    pub fn new(factory: Arc<dyn NodeFactory>, declarations: Vec<Declaration>) -> Self {
        let mut engine = Engine::new();
        engine.events().record_events(true);
        #[cfg(feature = "stdlib")]
        weave_stdlib::register_types(&mut engine.types);
        #[cfg(feature = "table-nodes")]
        weave_nodes_table::register_types(&mut engine.types);
        NativeSession {
            engine: Arc::new(Mutex::new(engine)),
            document: Document::new(factory),
            declarations,
            started: Instant::now(),
            namespaces: NamespaceRegistry::default(),
            #[cfg(feature = "plugins")]
            plugins: None,
        }
    }

    /// Register a custom `<prefix>.*` JSON-RPC namespace handler on this
    /// session. *handler* is any `Fn(sub_method, params)`; through
    /// `dyn Session`, [`Session::register_namespace`] takes a shared
    /// [`NamespaceHandler`] instead.
    pub fn register_namespace<F>(&mut self, prefix: &str, handler: F) -> Result<(), RpcError>
    where
        F: Fn(&str, &J) -> Result<J, RpcError> + Send + Sync + 'static,
    {
        Session::register_namespace(self, prefix, Arc::new(handler) as NamespaceHandler)
    }

    /// Over the native catalog, with a plugin host: *roots* are the folders
    /// a `plugins.load` without roots reads; *grants* the project's grants
    /// file (`None`: answers kept in memory); *grant_new* says yes to a
    /// capability nobody has granted yet (the API itself never grants).
    #[cfg(feature = "plugins")]
    pub fn with_plugins(
        roots: Vec<std::path::PathBuf>,
        grants: Option<&std::path::Path>,
        grant_new: bool,
        project: Option<std::path::PathBuf>,
    ) -> Result<Self, String> {
        Self::with_plugins_and(roots, grants, grant_new, project, |_| {})
    }

    /// [`NativeSession::with_plugins`], with *extend* run over the native
    /// catalog before it is wrapped: another crate's kinds join the host's in
    /// the same document, so a plugin set's nodes and host nodes can be wired
    /// to each other.
    #[cfg(feature = "plugins")]
    pub fn with_plugins_and(
        roots: Vec<std::path::PathBuf>,
        grants: Option<&std::path::Path>,
        grant_new: bool,
        project: Option<std::path::PathBuf>,
        extend: impl FnOnce(&mut Catalog),
    ) -> Result<Self, String> {
        Self::with_plugins_policy(
            roots,
            grants,
            grant_new,
            project,
            weave_contracts::Policy::from_env(),
            extend,
        )
    }

    #[cfg(feature = "plugins")]
    pub fn with_plugins_policy(
        roots: Vec<std::path::PathBuf>,
        grants: Option<&std::path::Path>,
        grant_new: bool,
        project: Option<std::path::PathBuf>,
        policy: weave_contracts::Policy,
        extend: impl FnOnce(&mut Catalog),
    ) -> Result<Self, String> {
        let mut catalog = host_catalog();
        extend(&mut catalog);
        let mut declarations: Vec<Declaration> = catalog
            .kinds()
            .into_iter()
            .map(|kind| catalog.get(kind).expect("listed").declaration.clone())
            .collect();
        declarations.sort_by(|a, b| a.kind.cmp(&b.kind));
        let host_kinds: Vec<String> = declarations.iter().map(|d| d.kind.clone()).collect();
        let registry = weave_provider::Registry::default();
        let factory = weave_core::document::Factories(vec![Arc::new(catalog), Arc::new(registry.clone())]);
        let mut session = Self::new(Arc::new(factory), declarations);
        session.plugins = Some(crate::native_plugins::Plugins::new_with_policy(
            registry,
            &host_kinds,
            roots,
            grants,
            grant_new,
            project,
            session.engine.clone(),
            policy,
        )?);
        Ok(session)
    }

    /// Verify that `plugins_dir` holds exactly the compile-time pinned sets
    /// `(id, folder, manifest_sha256, tree_sha256)`, disable auto-provisioning,
    /// and restrict capability grants to those verified set IDs only.
    #[cfg(feature = "plugins")]
    pub fn allow_verified_plugins(
        &mut self,
        plugins_dir: &std::path::Path,
        pinned: &[(&str, &str, &str, &str)],
    ) -> Result<(), String> {
        crate::native_plugins::verify_bundled_plugins(plugins_dir, pinned)?;
        let ids: Vec<&str> = pinned.iter().map(|(id, _, _, _)| *id).collect();
        self.plugins_mut().map_err(|e| e.message)?.allow_verified_bundled(&ids);
        Ok(())
    }
}

impl Session for NativeSession {
    fn now(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }

    fn graph(&mut self, f: &mut GraphFn<'_>) -> Result<(), RpcError> {
        let mut engine = self.engine.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut engine, &mut self.document)
    }

    fn kinds(&mut self) -> Result<Vec<J>, RpcError> {
        #[allow(unused_mut)]
        let mut out: Vec<J> =
            self.declarations.iter().map(|d| serde_json::to_value(d).unwrap_or(J::Null)).collect();
        #[cfg(feature = "plugins")]
        if let Some(p) = &self.plugins {
            out.extend(p.declarations());
        }
        Ok(out)
    }

    /// A dynamic node's rows for its *facts*: its kind's declaration with
    /// the structure its facts give spliced in at the `dynamic` marker (the
    /// standard library's and the NumPy suite's dynamic kinds).
    fn controls(&mut self, kind: &str, facts: &J) -> Result<Option<Vec<J>>, RpcError> {
        Ok(native_controls(kind, facts))
    }

    fn kind_availability(&mut self, kind: &str) -> Result<String, RpcError> {
        #[cfg(feature = "plugins")]
        if let Some(p) = &self.plugins {
            return Ok(p.availability(kind));
        }
        let _ = kind;
        Ok("available".into())
    }

    fn kind_preview(&mut self, kind: &str, facts: &J) -> Result<Option<J>, RpcError> {
        Ok(native_preview(kind, facts))
    }

    #[cfg(feature = "plugins")]
    fn kind_icons(&mut self) -> Result<J, RpcError> {
        if let Some(p) = &self.plugins {
            return Ok(p.icons());
        }
        Ok(serde_json::json!({"sets": []}))
    }

    #[cfg(feature = "plugins")]
    fn plugins_list(&mut self) -> Result<J, RpcError> {
        self.plugins_mut()?.list()
    }

    #[cfg(feature = "plugins")]
    fn plugins_load(&mut self, roots: Option<Vec<String>>) -> Result<J, RpcError> {
        let namespaces = self.namespaces.prefixes();
        let report = self.plugins_mut()?.load(roots, &namespaces)?;
        // Ghosts of the kinds that arrived bind in place.
        let mut engine = self.engine.lock().unwrap_or_else(|e| e.into_inner());
        let _ = self.document.reconcile(&mut engine);
        Ok(report)
    }

    #[cfg(feature = "plugins")]
    fn plugins_overview(&mut self) -> Result<J, RpcError> {
        Ok(self.plugins_mut()?.overview())
    }

    #[cfg(feature = "plugins")]
    fn plugins_load_set(&mut self, set: &str, allow: bool) -> Result<J, RpcError> {
        let namespaces = self.namespaces.prefixes();
        let report = self.plugins_mut()?.load_set(set, allow, &namespaces)?;
        let mut engine = self.engine.lock().unwrap_or_else(|e| e.into_inner());
        let _ = self.document.reconcile(&mut engine);
        Ok(report)
    }

    #[cfg(feature = "plugins")]
    fn plugins_installer(&mut self, id: &str) -> Result<crate::PluginInstall, RpcError> {
        self.plugins_mut()?.installer(id)
    }

    #[cfg(feature = "plugins")]
    fn set_native_ui(&mut self, surfaces: &[String], controls: &[String]) {
        if let Some(plugins) = self.plugins.as_mut() {
            plugins.set_native_ui(surfaces, controls);
        }
    }

    #[cfg(feature = "plugins")]
    fn plugins_reload(&mut self, set: Option<&str>, component: Option<&str>) -> Result<J, RpcError> {
        self.plugins_mut()?.reload(set, component)
    }

    #[cfg(feature = "plugins")]
    fn plugins_unload(&mut self, set: &str) -> Result<J, RpcError> {
        self.plugins_mut()?.unload(set)
    }

    #[cfg(feature = "plugins")]
    fn plugins_install(&mut self, id: &str) -> Result<J, RpcError> {
        self.plugins_mut()?.install(id)
    }

    #[cfg(feature = "plugins")]
    fn plugins_ensure(&mut self, set: &str) -> Result<J, RpcError> {
        self.plugins_mut()?.ensure(set)
    }

    #[cfg(feature = "plugins")]
    fn plugins_pins(&mut self, set: Option<&str>) -> Result<J, RpcError> {
        self.plugins_mut()?.pins(set)
    }

    #[cfg(feature = "plugins")]
    fn plugins_pin(&mut self, set: &str, component: &str, sha256: &str) -> Result<J, RpcError> {
        self.plugins_mut()?.pin(set, component, sha256)
    }

    #[cfg(feature = "plugins")]
    fn plugins_unpin(
        &mut self,
        set: &str,
        component: Option<&str>,
        sha256: Option<&str>,
    ) -> Result<J, RpcError> {
        self.plugins_mut()?.unpin(set, component, sha256)
    }

    fn register_namespace(&mut self, prefix: &str, handler: NamespaceHandler) -> Result<(), RpcError> {
        if self.plugin_rpc(prefix).is_some() {
            return Err(RpcError::new(
                RpcError::REFUSED,
                format!("namespace {prefix:?} is already registered"),
            ));
        }
        self.namespaces.register(prefix, handler)
    }

    fn namespace_handler(&self, prefix: &str) -> Option<NamespaceHandler> {
        self.namespaces.get(prefix)
    }

    fn plugin_rpc(&self, prefix: &str) -> Option<PluginRpc> {
        #[cfg(feature = "plugins")]
        return self.plugins.as_ref()?.rpc(prefix);
        #[cfg(not(feature = "plugins"))]
        {
            let _ = prefix;
            None
        }
    }

    #[cfg(feature = "plugins")]
    fn plugin_control_sources(&self) -> Vec<crate::PluginControlSource> {
        self.plugins.as_ref().map_or_else(Vec::new, crate::native_plugins::Plugins::control_sources)
    }

    fn namespaces(&self) -> Vec<String> {
        let names = self.namespaces.prefixes();
        #[cfg(feature = "plugins")]
        if let Some(plugins) = &self.plugins {
            let mut names = names;
            names.extend(plugins.rpc_namespaces().map(str::to_string));
            names.sort();
            return names;
        }
        names
    }
}

#[cfg(feature = "plugins")]
impl NativeSession {
    pub fn set_plugin_provisioning(
        &mut self,
        provisioning: weave_plugin::provision::Provisioning,
    ) -> Result<(), RpcError> {
        self.plugins_mut()?.set_provisioning(provisioning);
        Ok(())
    }

    /// Whether `plugins.load` automatically installs a discovered set's
    /// missing requirements from the provisioned catalog.
    pub fn set_plugin_auto_provision(&mut self, enabled: bool) -> Result<(), RpcError> {
        self.plugins_mut()?.set_auto_provision(enabled);
        Ok(())
    }

    fn plugins_mut(&mut self) -> Result<&mut crate::native_plugins::Plugins, RpcError> {
        self.plugins.as_mut().ok_or_else(|| RpcError::unsupported("this host has no plugin host"))
    }
}
