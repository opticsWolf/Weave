// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! A plugin host for [`crate::native::NativeSession`]: the Rust-only
//! Weave's `plugins.*` methods (`weave-control 1.1-draft`), over the
//! plugin host (`weave_plugin::Host`) and the out-of-build providers
//! (`weave_provider::Components`). A `python` component runs in workers
//! (`python -m weave_node.worker`, on the interpreter
//! `weave_provider::process::set_python` names), which serve its
//! `NodeDef` and `@node` nodes; a set of Qt node classes needs a Python
//! Weave and is refused. A `native` component that names a compiled-in
//! crate is refused too (only the core's kernels are compiled in here).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde_json::{Value as J, json};
use weave_core::engine::Engine;
use weave_plugin::provision::Provisioning;
use weave_plugin::{Asker, Capabilities, Grants, Host, Manifest, ProviderKind};

use crate::{PluginControlSource, PluginRpc, RpcError};

/// Says yes to new capabilities only when the server was started so, or for
/// verified bundled plugin sets whose IDs matched their compile-time digests.
struct Answer {
    grant_new: bool,
    allowed: Option<std::collections::BTreeSet<String>>,
}

impl Asker for Answer {
    fn ask(&mut self, set: &Manifest, _new: &Capabilities, _lines: &[String]) -> bool {
        if let Some(allowed) = &self.allowed { allowed.contains(&set.full_id()) } else { self.grant_new }
    }
}

pub use weave_plugin::{hash_plugin_dir, verify_bundled_plugins};

pub(crate) struct Plugins {
    host: Host,
    components: weave_provider::Components,
    roots: Vec<PathBuf>,
    seen_roots: Vec<PathBuf>,
    provisioning: Option<Provisioning>,
    auto_provision: bool,
    grant_new: bool,
    allowed_grants: Option<std::collections::BTreeSet<String>>,
    refused: BTreeMap<String, J>,
    /// Declarations of kinds a loaded set released on unload, kept so
    /// `graph.kinds` and `kind.describe` can report them as unavailable.
    unloaded: BTreeMap<String, weave_core::declaration::Declaration>,
}

/// What [`Plugins::overview`] says of a set whatever its state: who it is,
/// what it may do, and what of that nobody has allowed yet.
fn set_line(manifest: &Manifest, dir: &Path, grants: &Grants) -> J {
    let id = manifest.full_id();
    let asks = &manifest.capabilities;
    json!({
        "id": id,
        "title": manifest.title(),
        "description": manifest.description,
        "version": manifest.version.to_string(),
        "dir": dir.display().to_string(),
        "requires": manifest.requires.iter().map(|r| r.id.clone()).collect::<Vec<_>>(),
        "asks": asks.describe(),
        "waits": asks.minus(&grants.granted(&id)).describe(),
        "changed": [],
    })
}

/// *findings* (JSON), each with its rule in words (`about`).
fn with_about(mut findings: J) -> J {
    let rules = weave_plugin::rules();
    for finding in findings.as_array_mut().into_iter().flatten() {
        let rule = finding["rule"].as_str().unwrap_or_default();
        if let Some((_, _, about)) = rules.iter().find(|(id, _, _)| *id == rule) {
            finding["about"] = json!(about);
        }
    }
    findings
}

fn providers() -> Vec<ProviderKind> {
    // `python` components run in workers (`weave_node.worker`).
    let mut p = vec![ProviderKind::Native, ProviderKind::Process, ProviderKind::Python];
    if cfg!(feature = "plugins-wasm") {
        p.push(ProviderKind::Wasm);
    }
    p
}

/// How long one plugin RPC may wait: 300 s by default, overridable with
/// `WEAVE_PLUGIN_RPC_TIMEOUT_MS` or `WEAVE_PLUGIN_RPC_TIMEOUT_SECS` (long
/// indexing or embedding calls legitimately run past the old 30 s cap).
fn plugin_rpc_timeout() -> std::time::Duration {
    if let Ok(text) = std::env::var("WEAVE_PLUGIN_RPC_TIMEOUT_MS")
        && let Ok(ms) = text.trim().parse::<u64>()
        && ms > 0
    {
        return std::time::Duration::from_millis(ms);
    }
    if let Ok(text) = std::env::var("WEAVE_PLUGIN_RPC_TIMEOUT_SECS")
        && let Ok(seconds) = text.trim().parse::<f64>()
        && seconds.is_finite()
        && seconds > 0.0
    {
        return std::time::Duration::from_secs_f64(seconds);
    }
    std::time::Duration::from_secs(300)
}

impl Plugins {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new_with_policy(
        registry: weave_provider::Registry,
        host_kinds: &[String],
        roots: Vec<PathBuf>,
        grants: Option<&Path>,
        grant_new: bool,
        project: Option<PathBuf>,
        engine: Arc<Mutex<Engine>>,
        policy: weave_contracts::Policy,
    ) -> Result<Plugins, String> {
        let mut info = weave_plugin::host_info(env!("CARGO_PKG_VERSION"), &providers(), &[], policy)?;
        info.libraries = true;
        // Sets that may name the publisher `weave`: $WEAVE_FIRST_PARTY_ROOTS
        // (a Rust-only Weave has no bundled sets of its own).
        info.first_party = std::env::var_os("WEAVE_FIRST_PARTY_ROOTS")
            .map(|v| std::env::split_paths(&v).filter(|p| !p.as_os_str().is_empty()).collect())
            .unwrap_or_default();
        let grants = match grants {
            Some(path) => Grants::open(path)?,
            None => Grants::in_memory(),
        };
        let mut host = Host::new(info, grants);
        host.reserved_rpc.extend(crate::methods::builtin_namespaces().map(str::to_string));
        host.reserved_rpc.extend(["events", "weave", "notifications"].map(str::to_string));
        host.claim_host_kinds(host_kinds).map_err(|t| format!("{t:?}"))?;
        let mut components = weave_provider::Components::new(registry);
        components.project = project;
        components.python_workers = true;
        components.attach(engine);
        let provisioning = Provisioning::user();
        Ok(Plugins {
            host,
            components,
            roots,
            seen_roots: Vec::new(),
            provisioning,
            auto_provision: true,
            grant_new,
            allowed_grants: None,
            refused: BTreeMap::new(),
            unloaded: BTreeMap::new(),
        })
    }

    /// Restrict auto-grants to the exact compile-time verified bundled plugin
    /// set IDs, and disable user-directory auto-provisioning.
    pub(crate) fn allow_verified_bundled(&mut self, ids: &[&str]) {
        self.auto_provision = false;
        self.grant_new = false;
        self.allowed_grants = Some(ids.iter().map(|s| s.to_string()).collect());
    }

    /// What the front end draws natively ([`crate::Session::set_native_ui`]):
    /// the sets loaded from now on bind those surfaces and control kinds
    /// without a fallback, and only the rest are WL328 lines.
    pub fn set_native_ui(&mut self, surfaces: &[String], controls: &[String]) {
        self.host.native_ui = weave_plugin::ui::UiRegistry {
            surfaces: surfaces.iter().cloned().collect(),
            controls: controls.iter().cloned().collect(),
        };
        // This window can show a typed answer in its Decisions panel, so a
        // service process it starts is told once the child is up (and again
        // after every reload or crash restart).
        self.components.typed_answers = surfaces.iter().any(|surface| surface == "decisions");
    }

    /// The declarations of the kinds plugin components serve now, and of
    /// the kinds a set left behind on unload (marked unavailable by
    /// [`Plugins::availability`]).
    pub(crate) fn declarations(&self) -> Vec<J> {
        let loaded = self.components.registry.declarations();
        let current: std::collections::HashSet<&str> = loaded.iter().map(|d| d.kind.as_str()).collect();
        let mut out: Vec<J> = loaded.iter().map(|d| serde_json::to_value(d).unwrap_or(J::Null)).collect();
        for (kind, d) in &self.unloaded {
            if !current.contains(kind.as_str()) {
                out.push(serde_json::to_value(d).unwrap_or(J::Null));
            }
        }
        out.sort_by(|a, b| a["kind"].as_str().cmp(&b["kind"].as_str()));
        out
    }

    /// Whether a kind can be placed now, or why it cannot.
    pub(crate) fn availability(&self, kind: &str) -> String {
        if self.components.registry.get(kind).is_some() {
            "available".into()
        } else if self.unloaded.contains_key(kind) {
            "unavailable: its plugin set is unloaded; load the set again".into()
        } else {
            "available".into()
        }
    }

    /// See [`crate::Session::kind_icons`].
    pub(crate) fn icons(&self) -> J {
        json!({"sets": self.host.icons()})
    }

    pub(crate) fn list(&mut self) -> Result<J, RpcError> {
        let mut state = self.host.to_json();
        let changed = self.components.changed();
        if let Some(sets) = state["sets"].as_array_mut() {
            for s in sets {
                let id = s["id"].as_str().unwrap_or("").to_string();
                if let Some(cs) = s["components"].as_array_mut() {
                    for c in cs {
                        let cid = c["id"].as_str().unwrap_or("").to_string();
                        c["changed"] = json!(changed.iter().any(|(a, b)| *a == id && *b == cid));
                    }
                }
            }
        }
        Ok(json!({"sets": state["sets"], "refused": self.refused.values().cloned().collect::<Vec<_>>(),
                  "providers": state["providers"], "drafts": state["drafts"]}))
    }

    pub(crate) fn load(&mut self, roots: Option<Vec<String>>, namespaces: &[String]) -> Result<J, RpcError> {
        self.host.reserved_rpc.extend(namespaces.iter().cloned());
        let mut roots: Vec<PathBuf> = match roots {
            Some(r) => r.into_iter().map(PathBuf::from).collect(),
            None => self.roots.clone(),
        };
        if let Some(provisioning) = &self.provisioning {
            roots.extend(provisioning.roots());
        }
        self.seen_roots.extend(roots.iter().cloned());
        self.seen_roots.sort();
        self.seen_roots.dedup();
        let mut provision_errors: Vec<J> = Vec::new();
        if self.auto_provision && !self.host.catalog.is_empty() {
            for candidate in weave_plugin::manifest::discover(&roots, self.host.info.policy)
                .into_iter()
                .filter_map(|set| set.manifest)
            {
                let id = candidate.full_id();
                if self.host.catalog.pairing(&id, &candidate.version).is_some()
                    && !candidate.requires.is_empty()
                    && !self.host.loaded.contains_key(&id)
                    && let Err(error) = self.ensure(&id)
                {
                    provision_errors.push(json!({
                        "id": id,
                        "code": error.code,
                        "message": error.message,
                    }));
                }
            }
            if let Some(provisioning) = &self.provisioning {
                roots.extend(provisioning.roots());
            }
        }
        let mut out = self.load_from(&roots);
        if !provision_errors.is_empty() {
            out["provision_errors"] = J::Array(provision_errors);
        }
        Ok(out)
    }

    /// Load the sets under *roots*, as they are, and remember the refusals.
    fn load_from(&mut self, roots: &[PathBuf]) -> J {
        let mut asker = Answer { grant_new: self.grant_new, allowed: self.allowed_grants.clone() };
        let report = self.host.load(roots, &mut self.components, &mut asker);
        self.prune_unloaded();
        for s in &report.sets {
            if s.outcome == weave_plugin::Outcome::Refused {
                self.refused.insert(s.id.clone(), s.to_json());
            } else {
                self.refused.remove(&s.id);
            }
        }
        report.to_json()
    }

    /// Every folder a set may be in: the host's roots, those a load named,
    /// and the user's plugin directory.
    fn all_roots(&self) -> Vec<PathBuf> {
        let mut roots: Vec<PathBuf> = self.roots.iter().chain(&self.seen_roots).cloned().collect();
        roots.extend(self.provisioning.iter().flat_map(Provisioning::roots));
        roots
    }

    /// See [`crate::Session::plugins_overview`].
    pub(crate) fn overview(&mut self) -> J {
        let changed = self.components.changed();
        let policy = self.host.info.policy;
        let mut sets: BTreeMap<String, J> = BTreeMap::new();
        for found in weave_plugin::manifest::discover(&self.all_roots(), policy) {
            let Some(manifest) = &found.manifest else {
                let id = found.dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                sets.entry(id.clone()).or_insert_with(|| {
                    json!({
                        "id": id, "title": id, "state": "refused", "kinds": [], "asks": [], "waits": [],
                        "requires": [], "changed": [], "dir": found.dir.display().to_string(),
                        "findings": with_about(json!(found.findings)),
                    })
                });
                continue;
            };
            let id = manifest.full_id();
            if self.host.loaded.contains_key(&id) || sets.contains_key(&id) {
                continue;
            }
            let refused = self.refused.get(&id).map(|line| line["findings"].clone());
            let mut line = set_line(manifest, &found.dir, &self.host.grants);
            line["state"] = json!(if refused.is_some() { "refused" } else { "off" });
            line["kinds"] =
                json!(manifest.components.iter().flat_map(|c| c.nodes.clone()).collect::<Vec<_>>());
            line["findings"] = with_about(refused.unwrap_or_else(|| json!([])));
            sets.insert(id, line);
        }
        for (id, set) in &self.host.loaded {
            let mut line = set_line(&set.manifest, &set.dir, &self.host.grants);
            line["state"] = json!("loaded");
            line["kinds"] = json!(set.kinds());
            line["findings"] = with_about(json!(set.findings));
            line["changed"] =
                json!(changed.iter().filter(|(s, _)| s == id).map(|(_, c)| c.clone()).collect::<Vec<_>>());
            sets.insert(id.clone(), line);
        }
        json!({"sets": sets.into_values().collect::<Vec<_>>(), "catalog": self.catalog_lines()})
    }

    /// The newest release of each plugin the catalog lists, and the version
    /// the user's plugin directory holds.
    fn catalog_lines(&self) -> Vec<J> {
        let Some(provisioning) = &self.provisioning else { return Vec::new() };
        let installed = self.provisioned_versions(provisioning);
        let weave = &self.host.info.weave;
        let mut newest: BTreeMap<&str, &weave_plugin::provision::Release> = BTreeMap::new();
        for release in provisioning.catalog.releases() {
            let better = newest.get(release.id.as_str()).is_none_or(|have| {
                (release.runs_here(weave), &release.version) > (have.runs_here(weave), &have.version)
            });
            if better {
                newest.insert(&release.id, release);
            }
        }
        newest
            .into_values()
            .map(|release| {
                let have = installed.get(&release.id);
                json!({
                    "id": release.id,
                    "version": release.version.to_string(),
                    "installed": have.map(ToString::to_string),
                    "newer": have.is_some_and(|have| release.version > *have),
                    "available": release.runs_here(weave),
                    "requires": release.requires.keys().collect::<Vec<_>>(),
                })
            })
            .collect()
    }

    /// See [`crate::Session::plugins_load_set`].
    pub(crate) fn load_set(&mut self, set: &str, allow: bool, namespaces: &[String]) -> Result<J, RpcError> {
        self.host.reserved_rpc.extend(namespaces.iter().cloned());
        let mut found: BTreeMap<String, (PathBuf, Manifest)> = BTreeMap::new();
        for candidate in weave_plugin::manifest::discover(&self.all_roots(), self.host.info.policy) {
            if let Some(manifest) = candidate.manifest {
                found.entry(manifest.full_id()).or_insert((candidate.dir, manifest));
            }
        }
        let target = |id: &str| weave_plugin::resolve::requirement_target(id, found.keys()).ok().flatten();
        let id = target(set).ok_or_else(|| RpcError::params(format!("no plugin set {set:?}")))?;
        if allow {
            let manifest = &found[&id].1;
            let version = manifest.version.to_string();
            self.host.grants.answer(&id, &version, &manifest.capabilities, true);
            self.save_grants()?;
        }
        // The set, what it requires, and the refused sets that were waiting
        // for it and that a person has already allowed.
        let mut wanted = vec![id.clone()];
        let mut at = 0;
        while let Some(next) = wanted.get(at).cloned() {
            at += 1;
            for require in &found[&next].1.requires {
                if let Some(id) = target(&require.id)
                    && !wanted.contains(&id)
                {
                    wanted.push(id);
                }
            }
            for (other, (_, manifest)) in &found {
                let waited = self.refused.contains_key(other)
                    && manifest.requires.iter().any(|r| target(&r.id).as_ref() == Some(&next))
                    && self.host.grants.granted(other).intersect(&manifest.capabilities)
                        == manifest.capabilities;
                if waited && !wanted.contains(other) {
                    wanted.push(other.clone());
                }
            }
        }
        let dirs: Vec<PathBuf> = wanted.iter().map(|id| found[id].0.clone()).collect();
        Ok(self.load_from(&dirs))
    }

    pub(crate) fn set_provisioning(&mut self, provisioning: Provisioning) {
        self.host.catalog = provisioning.catalog.clone();
        self.provisioning = Some(provisioning);
        self.auto_provision = false;
    }

    pub(crate) fn set_auto_provision(&mut self, enabled: bool) {
        self.auto_provision = enabled;
    }

    pub(crate) fn install(&self, id: &str) -> Result<J, RpcError> {
        self.installer(id)?()
    }

    /// See [`crate::Session::plugins_installer`].
    pub(crate) fn installer(&self, id: &str) -> Result<crate::PluginInstall, RpcError> {
        let provisioning =
            self.provisioning.clone().ok_or_else(|| RpcError::unsupported("no user plugin directory"))?;
        let existing = self.provisioned_versions(&provisioning);
        let loaded = self.host.loaded_versions();
        let (weave, policy) = (self.host.info.weave.clone(), self.host.info.policy);
        let id = id.to_string();
        Ok(Box::new(move || {
            let installed = provisioning
                .install(&id, &weave, &existing, &loaded, policy)
                .map_err(|error| RpcError::new(RpcError::REFUSED, error))?;
            Ok(json!({"installed": installed}))
        }))
    }

    pub(crate) fn ensure(&self, id: &str) -> Result<J, RpcError> {
        let provisioning =
            self.provisioning.as_ref().ok_or_else(|| RpcError::unsupported("no user plugin directory"))?;
        let roots = self
            .roots
            .iter()
            .chain(&self.seen_roots)
            .cloned()
            .chain(provisioning.roots())
            .collect::<Vec<_>>();
        let manifests = weave_plugin::manifest::discover(&roots, self.host.info.policy)
            .into_iter()
            .filter_map(|set| set.manifest.map(|manifest| (manifest.full_id(), manifest)))
            .collect::<BTreeMap<_, _>>();
        let known = self.host.loaded.keys().chain(manifests.keys());
        let full = weave_plugin::resolve::requirement_target(id, known)
            .map_err(|choices| RpcError::params(format!("{id:?} names {}", choices.join(", "))))?
            .ok_or_else(|| RpcError::params(format!("no plugin set {id:?}")))?;
        let manifest = self
            .host
            .loaded
            .get(&full)
            .map(|set| &set.manifest)
            .or_else(|| manifests.get(&full))
            .ok_or_else(|| RpcError::params(format!("no plugin set {id:?}")))?;
        let mut existing = manifests
            .values()
            .map(|manifest| (manifest.full_id(), manifest.version.clone()))
            .collect::<BTreeMap<_, _>>();
        existing.extend(self.provisioned_versions(provisioning));
        let installed = provisioning
            .ensure(
                manifest,
                &self.host.info.weave,
                &existing,
                &self.host.loaded_versions(),
                self.host.info.policy,
            )
            .map_err(|error| RpcError::new(RpcError::REFUSED, error))?;
        Ok(json!({"set":full,"installed":installed}))
    }

    fn provisioned_versions(&self, provisioning: &Provisioning) -> BTreeMap<String, semver::Version> {
        weave_plugin::manifest::discover(&provisioning.roots(), self.host.info.policy)
            .into_iter()
            .filter_map(|set| set.manifest.map(|manifest| (manifest.full_id(), manifest.version)))
            .collect()
    }

    pub(crate) fn rpc_namespaces(&self) -> impl Iterator<Item = &str> {
        self.host.loaded.values().filter_map(|set| set.manifest.rpc.as_deref())
    }

    pub(crate) fn control_sources(&self) -> Vec<PluginControlSource> {
        self.host
            .loaded
            .iter()
            .filter_map(|(id, loaded)| {
                if loaded.granted.control.is_empty() {
                    return None;
                }
                let component = loaded.components.iter().find(|c| c.component.service)?;
                let endpoint =
                    self.components.backend_for(id, &component.component.id)?.service_endpoint()?;
                Some(PluginControlSource {
                    set: id.clone(),
                    scopes: loaded.granted.control.clone(),
                    calls: loaded.manifest.calls.clone(),
                    endpoint,
                })
            })
            .collect()
    }

    pub(crate) fn rpc(&self, prefix: &str) -> Option<PluginRpc> {
        let owner = self.host.rpc_owner(prefix)?;
        let service = self.host.loaded[owner].components.iter().find(|c| c.component.service)?;
        let endpoint = self.components.backend_for(owner, &service.component.id)?.service_endpoint()?;
        let timeout = plugin_rpc_timeout();
        Some(Arc::new(move |method, params, cancelled| {
            endpoint.call(method, params, cancelled, timeout).map_err(|error| {
                let code = error["code"].as_i64().unwrap_or(RpcError::INTERNAL);
                let message = error["message"].as_str().unwrap_or("plugin RPC failed");
                RpcError { code, message: message.to_string(), data: error.get("data").cloned() }
            })
        }))
    }

    pub(crate) fn reload(&mut self, set: Option<&str>, component: Option<&str>) -> Result<J, RpcError> {
        let targets: Vec<(String, String)> = match (set, component) {
            (Some(s), Some(c)) => {
                vec![(self.host.resolve_set(s).unwrap_or_else(|_| s.to_string()), c.to_string())]
            }
            _ => self.components.changed(),
        };
        let reports: Vec<J> =
            targets.iter().map(|(s, c)| self.host.reload(s, c, &mut self.components).to_json()).collect();
        // Icons are no component's artefact, so no change of theirs is noticed:
        // every reload reads them again, of the set named or of all.
        self.host.reload_icons(set.filter(|_| component.is_some()));
        self.prune_unloaded();
        Ok(json!({"reports": reports}))
    }

    fn prune_unloaded(&mut self) {
        for decl in self.components.registry.declarations() {
            self.unloaded.remove(&decl.kind);
        }
    }

    pub(crate) fn pins(&mut self, set: Option<&str>) -> Result<J, RpcError> {
        Ok(json!({"pins": self.host.pins(set)}))
    }

    pub(crate) fn pin(&mut self, set: &str, component: &str, sha256: &str) -> Result<J, RpcError> {
        let pin = self
            .host
            .pin(set, component, sha256, &weave_plugin::utc_now())
            .map_err(|why| RpcError::new(RpcError::REFUSED, why))?;
        self.save_grants()?;
        Ok(pin)
    }

    pub(crate) fn unpin(
        &mut self,
        set: &str,
        component: Option<&str>,
        sha256: Option<&str>,
    ) -> Result<J, RpcError> {
        let removed = self.host.unpin(set, component, sha256);
        self.save_grants()?;
        Ok(json!({"set": set, "removed": removed}))
    }

    fn save_grants(&self) -> Result<(), RpcError> {
        self.host
            .grants
            .save()
            .map_err(|e| RpcError::new(RpcError::REFUSED, format!("grants not saved: {e}")))
    }

    pub(crate) fn unload(&mut self, set: &str) -> Result<J, RpcError> {
        let set = match self.host.resolve_set(set) {
            Ok(full) => full,
            Err(why) => {
                let loaded: Vec<&str> = self.host.loaded.keys().map(String::as_str).collect();
                return Err(RpcError::new(
                    RpcError::REFUSED,
                    format!(
                        "{why} (loaded: {})",
                        if loaded.is_empty() { "none".into() } else { loaded.join(", ") }
                    ),
                ));
            }
        };
        let set = set.as_str();
        let by_kind: BTreeMap<String, weave_core::declaration::Declaration> =
            self.components.registry.declarations().into_iter().map(|d| (d.kind.clone(), d)).collect();
        let mut kinds = self.host.unload(set);
        let released = self.components.forget(set);
        for k in released {
            if !kinds.contains(&k) {
                kinds.push(k);
            }
        }
        for k in &kinds {
            let bare = k.rsplit(':').next().unwrap_or(k);
            if let Some(d) = by_kind.get(bare) {
                self.unloaded.insert(bare.to_string(), d.clone());
            }
        }
        let mut bare: Vec<String> =
            kinds.iter().map(|k| k.rsplit(':').next().unwrap_or(k).to_string()).collect();
        bare.sort();
        bare.dedup();
        let open = self.components.open_nodes(&bare);
        Ok(json!({"set": set, "kinds": bare, "open": open}))
    }
}
