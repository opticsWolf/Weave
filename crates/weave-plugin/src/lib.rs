// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! # weave-plugin: the plugin host (manifest P2)
//!
//! A plugin set is a directory with a `weave-plugin.toml` at its root
//! ([`manifest`]). Loading sets runs six steps, and a set that fails at
//! any step is refused whole -- nothing of it stays registered, and no
//! document is touched:
//!
//! 1. **Resolve** ([`resolve`]): read the manifests, check each set's
//!    Weave range and requirements, order the sets.
//! 2. **Verify**: contract revisions bind ([`weave_contracts`]), the host
//!    has the providers and native crates, artefact digests match, type
//!    schemas read; after instantiation, the declaration lint (`weave-lint`
//!    tier 1, and the set's state manifest) -- an error refuses the set, a
//!    warning loads it with a badge.
//! 3. **Grant** ([`capability`]): capabilities new since the project's last
//!    answer are asked; a refusal is recorded and refuses the set.
//! 4. **Instantiate**: each component's provider starts and returns its
//!    declarations ([`Provider::instantiate`]).
//! 5. **Register**: the kinds are claimed in the set's namespace
//!    ([`namespace`]) and made available ([`Provider::register`]).
//! 6. **Reconcile**: document nodes of the new kinds are bound
//!    ([`Provider::reconcile`]); a node whose kind is still missing stays a
//!    ghost that keeps its state and wires.
//!
//! What a provider *is* stays outside this crate: the Python host imports
//! modules, the native host looks crates up in its kernel catalog. This
//! crate runs the steps and keeps the record ([`Report`]).

pub mod capability;
pub mod manifest;
pub mod namespace;
pub mod provision;
pub mod resolve;
pub mod ui;

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use semver::Version;
use serde_json::{json, Value as J};
use weave_core::declaration::Declaration;
use weave_lint::{Finding, Severity};

pub use capability::{is_sha256, utc_now, Capabilities, Grant, Grants, Pin};

/// The id of a project's scratch set: where kinds nobody has reviewed yet
/// load (Silk's node-dev puts agent-built kernels there). Its kinds carry
/// the tag [`UNREVIEWED`], and `plugins.list` marks the set, so front ends
/// can show them as unreviewed; a kind leaves it when promoted.
pub const SCRATCH_SET: &str = "scratch";

/// The scratch set whose components are all WASM (D3): agent-built kernels
/// that run sandboxed by the set's grants. Its kinds are unreviewed too.
pub const SCRATCH_WASM_SET: &str = "scratch_wasm";

/// Whether the set with short id *id* is a scratch set (its kinds are
/// unreviewed).
pub fn is_scratch(id: &str) -> bool {
    id == SCRATCH_SET || id == SCRATCH_WASM_SET
}

/// The tag a scratch set's kinds carry in their declarations' `meta.tags`.
pub const UNREVIEWED: &str = "unreviewed";
pub use manifest::{
    discover, full_id, parse, split_id, Component, FoundSet, Manifest, ProviderKind, StaticBuild, FILE_NAME,
    FIRST_PARTY, LOCAL_PUBLISHER,
};
pub use namespace::Namespaces;
pub use resolve::{resolve, HostInfo, Planned, Resolution};

use manifest::finding;

/// Every rule the host reports: the manifest's (`WL3xx`) and the
/// contracts' (`WL4xx`).
pub fn rules() -> Vec<(&'static str, Severity, &'static str)> {
    let mut out: Vec<_> = manifest::RULES.to_vec();
    for (rule, severity, text) in weave_contracts::RULES {
        let severity = if *severity == "warning" { Severity::Warning } else { Severity::Error };
        out.push((rule, severity, text));
    }
    out
}

/// What a started component offers.
#[derive(Clone, Debug, Default)]
pub struct Started {
    pub declarations: Vec<Declaration>,
    /// Port types it registered as it started (Python sets register theirs
    /// on import), known to the declaration lint from here on.
    pub types: Vec<String>,
}

impl From<Vec<Declaration>> for Started {
    fn from(declarations: Vec<Declaration>) -> Self {
        Started { declarations, types: Vec::new() }
    }
}

/// What starts components and makes their kinds available.
pub trait Provider {
    /// Step 4: start *component* of *set* and read its declarations.
    fn instantiate(&mut self, set: &Planned, component: &Component) -> Result<Started, String>;
    /// Step 5: make *kinds* available (they are claimed already).
    fn register(&mut self, set: &Planned, component: &Component, kinds: &[String]) -> Result<(), String>;
    /// Take back what [`Provider::instantiate`] and [`Provider::register`]
    /// did for *component*: its set was refused after it started.
    fn discard(&mut self, set: &Planned, component: &Component);
    /// Step 6: bind the document nodes of *kinds*; how many were bound.
    fn reconcile(&mut self, _set: &Planned, _kinds: &[String]) -> Result<usize, String> {
        Ok(0)
    }

    // Hot reload (P4): [`Host::reload`] stages the component's new build,
    // lints it, swaps every open node of its kinds to it, then commits or
    // abandons. A provider that cannot reload keeps the defaults.

    /// Start *component*'s artefact as it is now, beside the running one,
    /// and read its declarations. Nothing changes yet.
    fn stage(&mut self, _set: &Planned, component: &Component) -> Result<Started, String> {
        Err(format!(
            "{} ({}) does not reload in place; restart Weave to load a new build",
            component.id,
            component.provider.as_str()
        ))
    }
    /// Give every open node of *kinds* the staged build's kernel (all or
    /// nothing per document); how many nodes were swapped.
    fn swap(&mut self, _set: &Planned, _component: &Component, _kinds: &[String]) -> Result<usize, String> {
        Err("this provider does not reload".into())
    }
    /// The staged build becomes the component's: new nodes get it too.
    fn commit(&mut self, _set: &Planned, _component: &Component) {}
    /// Drop the staged build; the running one stays.
    fn abandon(&mut self, _set: &Planned, _component: &Component) {}
}

/// Who answers a grant request: a dialog, a policy, a test.
pub trait Asker {
    /// Whether *set* may have *new* (what it asks for that nobody has
    /// answered yet). `lines` describes it for a person.
    fn ask(&mut self, set: &Manifest, new: &Capabilities, lines: &[String]) -> bool;
}

/// Answers every request the same way.
pub struct Always(pub bool);

impl Asker for Always {
    fn ask(&mut self, _: &Manifest, _: &Capabilities, _: &[String]) -> bool {
        self.0
    }
}

/// How a set's load ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Loaded,
    /// It was loaded before this call; nothing was done.
    AlreadyLoaded,
    Refused,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Outcome::Loaded => "loaded",
            Outcome::AlreadyLoaded => "already loaded",
            Outcome::Refused => "refused",
        }
    }
}

/// One component of a loaded set.
#[derive(Clone, Debug)]
pub struct LoadedComponent {
    pub component: Component,
    pub kinds: Vec<String>,
}

/// A set the host holds.
#[derive(Clone, Debug)]
pub struct LoadedSet {
    pub manifest: Manifest,
    pub ui: Option<ui::UiBinding>,
    pub dir: PathBuf,
    pub components: Vec<LoadedComponent>,
    /// Components the host skipped (no provider or crate yet), with why.
    pub skipped: Vec<(Component, String)>,
    /// What was granted at load.
    pub granted: Capabilities,
    /// Warnings and infos it loaded with: its badge.
    pub findings: Vec<Finding>,
}

impl LoadedSet {
    pub fn kinds(&self) -> Vec<String> {
        self.components.iter().flat_map(|c| c.kinds.iter().cloned()).collect()
    }
}

/// One set's line in a load report.
#[derive(Clone, Debug)]
pub struct SetReport {
    /// The set id, or its directory's name if the manifest did not read.
    pub id: String,
    pub dir: PathBuf,
    pub version: Option<String>,
    pub outcome: Outcome,
    /// Bare kinds registered.
    pub kinds: Vec<String>,
    /// `(component id, provider, "started" | "skipped" | "failed")`.
    pub components: Vec<(String, &'static str, &'static str)>,
    /// Document nodes bound at reconcile.
    pub reconciled: usize,
    pub findings: Vec<Finding>,
}

impl SetReport {
    pub fn to_json(&self) -> J {
        json!({
            "id": self.id,
            "dir": self.dir.display().to_string(),
            "version": self.version,
            "outcome": self.outcome.as_str(),
            "kinds": self.kinds,
            "components": self.components.iter().map(|(id, p, s)| json!({"id": id, "provider": p, "status": s}))
                .collect::<Vec<_>>(),
            "reconciled": self.reconciled,
            "findings": self.findings,
        })
    }
}

/// What one [`Host::load`] did, set by set, in load order (refused sets
/// last).
#[derive(Clone, Debug, Default)]
pub struct Report {
    pub sets: Vec<SetReport>,
    /// A problem writing the grants record (the loads stand).
    pub grants_error: Option<String>,
}

impl Report {
    /// The line of set *id*: its full id, or a short id one line has.
    pub fn get(&self, id: &str) -> Option<&SetReport> {
        self.sets.iter().find(|s| s.id == id).or_else(|| {
            let mut short = self.sets.iter().filter(|s| manifest::split_id(&s.id).1 == id);
            match (short.next(), short.next()) {
                (Some(one), None) => Some(one),
                _ => None,
            }
        })
    }

    pub fn loaded(&self) -> Vec<&str> {
        self.sets.iter().filter(|s| s.outcome == Outcome::Loaded).map(|s| s.id.as_str()).collect()
    }

    pub fn refused(&self) -> Vec<&str> {
        self.sets.iter().filter(|s| s.outcome == Outcome::Refused).map(|s| s.id.as_str()).collect()
    }

    pub fn findings(&self) -> Vec<&Finding> {
        self.sets.iter().flat_map(|s| s.findings.iter()).collect()
    }

    pub fn to_json(&self) -> J {
        json!({
            "sets": self.sets.iter().map(SetReport::to_json).collect::<Vec<_>>(),
            "loaded": self.loaded(),
            "refused": self.refused(),
            "grants_error": self.grants_error,
        })
    }

    /// One line per set and per finding, for a log or a terminal.
    pub fn summary(&self) -> Vec<String> {
        let mut out = Vec::new();
        for s in &self.sets {
            let version = s.version.as_deref().map(|v| format!(" {v}")).unwrap_or_default();
            out.push(format!("{}{version}: {} ({} kinds)", s.id, s.outcome.as_str(), s.kinds.len()));
            for f in &s.findings {
                out.push(format!("  {} {} {}: {}", f.severity.name(), f.rule, f.location, f.message));
            }
        }
        out
    }
}

/// What one [`Host::reload`] did.
#[derive(Clone, Debug)]
pub struct ReloadReport {
    pub set: String,
    pub component: String,
    /// `Loaded`: the new build runs. `Refused`: the old one still does.
    pub outcome: Outcome,
    /// The component's kinds now.
    pub kinds: Vec<String>,
    /// Kinds the new build added.
    pub added: Vec<String>,
    /// Open nodes given the new kernel.
    pub swapped: usize,
    pub findings: Vec<Finding>,
    /// From the call to the swap, in milliseconds (the build is not in it).
    pub millis: f64,
}

impl ReloadReport {
    pub fn to_json(&self) -> J {
        json!({
            "set": self.set, "component": self.component, "outcome": self.outcome.as_str(),
            "kinds": self.kinds, "added": self.added, "swapped": self.swapped,
            "findings": self.findings, "millis": self.millis,
        })
    }
}

fn has_error(findings: &[Finding]) -> bool {
    findings.iter().any(|f| f.severity == Severity::Error)
}

/// The components of *planned*'s manifest the host skipped (no provider or
/// crate yet), each with the finding that says why (empty when none does).
fn skipped_components(planned: &Planned, findings: &[Finding]) -> Vec<(Component, String)> {
    planned
        .manifest
        .components
        .iter()
        .filter(|c| !planned.components.iter().any(|p| p.id == c.id))
        .map(|c| {
            let why = findings
                .iter()
                .find(|f| f.message.starts_with(&format!("{}:", c.id)))
                .map(|f| f.message.clone())
                .unwrap_or_default();
            (c.clone(), why)
        })
        .collect()
}

/// Set *id*'s report line before its steps 3 to 6 run: refused until they
/// all pass, with its *skipped* components listed.
fn pending_line(planned: &Planned, id: &str, skipped: &[(Component, String)]) -> SetReport {
    SetReport {
        id: id.to_string(),
        dir: planned.dir.clone(),
        version: Some(planned.manifest.version.to_string()),
        outcome: Outcome::Refused,
        kinds: Vec::new(),
        components: skipped.iter().map(|(c, _)| (c.id.clone(), c.provider.as_str(), "skipped")).collect(),
        reconciled: 0,
        findings: Vec::new(),
    }
}

/// Take back every component of *started*, last started first: its set was
/// refused.
fn discard_all(provider: &mut dyn Provider, planned: &Planned, started: &[(Component, Vec<Declaration>)]) {
    for (c, _) in started.iter().rev() {
        provider.discard(planned, c);
    }
}

/// The plugin host: what is loaded, who owns which kind, what was granted.
pub struct Host {
    pub info: HostInfo,
    pub grants: Grants,
    pub namespaces: Namespaces,
    pub loaded: BTreeMap<String, LoadedSet>,
    pub reserved_rpc: HashSet<String>,
    pub catalog: provision::Catalog,
    pub native_ui: ui::UiRegistry,
    /// Port types the host's registry knows, for the declaration lint
    /// (`None` skips the type check).
    pub known_types: Option<HashSet<String>>,
}

impl Host {
    pub fn new(info: HostInfo, grants: Grants) -> Host {
        Host {
            info,
            grants,
            namespaces: Namespaces::new(),
            loaded: BTreeMap::new(),
            reserved_rpc: HashSet::new(),
            catalog: provision::Catalog::bundled(),
            native_ui: ui::UiRegistry::default(),
            known_types: None,
        }
    }

    /// Claim the host's own kinds (namespace `weave`), so no set can take
    /// them.
    pub fn claim_host_kinds(&mut self, kinds: &[String]) -> Result<(), Vec<namespace::Taken>> {
        self.namespaces.claim(namespace::HOST, kinds)
    }

    /// Steps 1 and 2 (static) only: what would load from *roots*, without
    /// starting anything.
    pub fn plan(&self, roots: &[PathBuf]) -> Resolution {
        let found: Vec<FoundSet> = discover(roots, self.info.policy)
            .into_iter()
            .filter(|f| f.manifest.as_ref().is_none_or(|m| !self.loaded.contains_key(&m.full_id())))
            .collect();
        resolve(found, &self.info, &self.loaded_versions())
    }

    pub fn loaded_versions(&self) -> BTreeMap<String, Version> {
        self.loaded.iter().map(|(id, s)| (id.clone(), s.manifest.version.clone())).collect()
    }

    /// Load every set under *roots* that is not loaded yet.
    pub fn load(&mut self, roots: &[PathBuf], provider: &mut dyn Provider, asker: &mut dyn Asker) -> Report {
        let mut report = Report::default();
        let found = discover(roots, self.info.policy);
        let mut fresh = Vec::new();
        for f in found {
            match &f.manifest {
                Some(m) if self.loaded.contains_key(&m.full_id()) => {
                    let held = &self.loaded[&m.full_id()];
                    let mut findings = Vec::new();
                    if held.manifest.version != m.version {
                        findings.push(finding("WL308", Severity::Warning, &m.id, "plugin.version", format!(
                            "{} {} is loaded; {} {} in {} waits for a restart (a reload swaps kernels from P4 on)",
                            m.id, held.manifest.version, m.id, m.version, f.dir.display())));
                    }
                    report.sets.push(SetReport {
                        id: m.full_id(),
                        dir: f.dir.clone(),
                        version: Some(held.manifest.version.to_string()),
                        outcome: Outcome::AlreadyLoaded,
                        kinds: held.kinds(),
                        components: Vec::new(),
                        reconciled: 0,
                        findings,
                    });
                }
                _ => fresh.push(f),
            }
        }
        let resolution = resolve(fresh, &self.info, &self.loaded_versions());
        let mut refused = resolution.refused;
        let mut grants_dirty = false;
        for planned in resolution.order {
            // A requirement refused at a later step refuses this set too.
            let lost: Vec<String> = planned
                .manifest
                .requires
                .iter()
                .filter(|r| {
                    !matches!(resolve::requirement_target(&r.id, self.loaded.keys()),
                                      Ok(Some(t)) if self.loaded.contains_key(&t))
                })
                .map(|r| r.id.clone())
                .collect();
            if !lost.is_empty() {
                let mut findings = planned.findings.clone();
                for id in lost {
                    findings.push(finding(
                        "WL306",
                        Severity::Error,
                        &planned.manifest.id,
                        "plugin.requires",
                        format!(
                            "it requires {id}, which does not load. Run weave-control plugins.ensure {}",
                            planned.manifest.full_id()
                        ),
                    ));
                }
                refused.insert(
                    planned.manifest.full_id(),
                    (planned.dir.clone(), Some(planned.manifest.clone()), findings),
                );
                continue;
            }
            let line = self.load_one(planned, provider, asker, &mut grants_dirty);
            report.sets.push(line);
        }
        for (key, (dir, manifest, findings)) in refused {
            report.sets.push(SetReport {
                id: manifest.as_ref().map(|m| m.full_id()).unwrap_or(key),
                dir,
                version: manifest.as_ref().map(|m| m.version.to_string()),
                outcome: Outcome::Refused,
                kinds: Vec::new(),
                components: Vec::new(),
                reconciled: 0,
                findings,
            });
        }
        if grants_dirty {
            if let Err(e) = self.grants.save() {
                report.grants_error = Some(e);
            }
        }
        report
    }

    /// Steps 3 to 6 for one resolved set.
    fn load_one(
        &mut self,
        mut planned: Planned,
        provider: &mut dyn Provider,
        asker: &mut dyn Asker,
        grants_dirty: &mut bool,
    ) -> SetReport {
        let id = planned.manifest.full_id();
        let mut findings = planned.findings.clone();
        self.adopt_short_grant(&planned, &id, grants_dirty);
        let skipped = skipped_components(&planned, &findings);
        let mut line = pending_line(&planned, &id, &skipped);
        if let Err(message) =
            self.catalog.check_load(&planned.manifest, &self.info.weave, &self.loaded_versions())
        {
            findings.push(finding("WL327", Severity::Error, &id, "plugin.version", message));
            line.findings = findings;
            return line;
        }
        planned.pairing = self.catalog.pairing(&id, &planned.manifest.version).cloned();
        if let Some(namespace) = &planned.manifest.rpc {
            let conflict = if self.reserved_rpc.contains(namespace) {
                Some(format!("RPC namespace {namespace:?} is reserved by the host"))
            } else {
                self.rpc_owner(namespace)
                    .map(|owner| format!("RPC namespace {namespace:?} of {id} is already owned by {owner}"))
            };
            if let Some(message) = conflict {
                findings.push(finding("WL326", Severity::Error, &id, "plugin.rpc", message));
                line.findings = findings;
                return line;
            }
        }
        let staged = match self.grant(&planned, &id, asker, grants_dirty) {
            Some(refusal) => {
                findings.push(refusal);
                None
            }
            None => self
                .start_set(&planned, &id, provider, &mut line, &mut findings)
                .and_then(|started| self.register_set(&planned, &id, provider, started, &mut findings)),
        };
        let Some((all, registered)) = staged else {
            line.findings = findings;
            return line;
        };
        for c in &registered {
            line.components.push((c.component.id.clone(), c.component.provider.as_str(), "started"));
        }

        // 6. Reconcile.
        match provider.reconcile(&planned, &all) {
            Ok(n) => line.reconciled = n,
            Err(e) => findings.push(finding(
                "WL315",
                Severity::Warning,
                &id,
                "reconcile",
                format!("its nodes in the open document stay ghosts: {e}"),
            )),
        }

        let ui = self.native_ui.bind(&planned.manifest, &mut findings);
        line.outcome = Outcome::Loaded;
        line.kinds = all;
        line.findings = findings.clone();
        let granted = self.grants.granted(&id).intersect(&planned.manifest.capabilities);
        self.loaded.insert(
            id,
            LoadedSet {
                manifest: planned.manifest,
                ui,
                dir: planned.dir,
                components: registered,
                skipped,
                granted,
                findings,
            },
        );
        line
    }

    pub fn rpc_owner(&self, namespace: &str) -> Option<&str> {
        self.loaded.iter().find_map(|(id, loaded)| {
            (loaded.manifest.rpc.as_deref() == Some(namespace)).then_some(id.as_str())
        })
    }

    /// A grant recorded before sets had publishers was keyed by the short
    /// id: a local or first-party set keeps it under its full id *id*.
    fn adopt_short_grant(&mut self, planned: &Planned, id: &str, grants_dirty: &mut bool) {
        if matches!(planned.manifest.publisher.as_str(), manifest::LOCAL_PUBLISHER | manifest::FIRST_PARTY)
            && self.grants.adopt(&planned.manifest.id, id)
        {
            *grants_dirty = true;
        }
    }

    /// Step 3, grant: the capabilities set *id* asks for that this project
    /// has not answered yet are asked of *asker*. A refusal, recorded now or
    /// before, is the finding that refuses the set; `None` when granted.
    fn grant(
        &mut self,
        planned: &Planned,
        id: &str,
        asker: &mut dyn Asker,
        grants_dirty: &mut bool,
    ) -> Option<Finding> {
        let wanted = &planned.manifest.capabilities;
        let before = self.grants.refused(id, wanted);
        if !before.is_empty() {
            return Some(finding(
                "WL314",
                Severity::Error,
                id,
                "capabilities",
                format!(
                    "this project refused {id}: {} (change .weave/grants.json to ask again)",
                    before.describe().join("; ")
                ),
            ));
        }
        let new = self.grants.unanswered(id, wanted);
        if new.is_empty() {
            return None;
        }
        let yes = asker.ask(&planned.manifest, &new, &new.describe());
        self.grants.answer(id, &planned.manifest.version.to_string(), &new, yes);
        *grants_dirty = true;
        if yes {
            None
        } else {
            Some(finding(
                "WL314",
                Severity::Error,
                id,
                "capabilities",
                format!("not granted: {}", new.describe().join("; ")),
            ))
        }
    }

    /// Step 4, instantiate, and step 2 (dynamic), the declaration lint: each
    /// component started, with its declarations. `None` when one did not
    /// start or the lint found an error; what started is discarded then.
    fn start_set(
        &mut self,
        planned: &Planned,
        id: &str,
        provider: &mut dyn Provider,
        line: &mut SetReport,
        findings: &mut Vec<Finding>,
    ) -> Option<Vec<(Component, Vec<Declaration>)>> {
        let mut started: Vec<(Component, Vec<Declaration>)> = Vec::new();
        let mut new_types: Vec<String> = Vec::new();
        for c in &planned.components {
            match provider.instantiate(planned, c) {
                Ok(s) => {
                    new_types.extend(s.types);
                    started.push((c.clone(), s.declarations));
                }
                Err(e) => {
                    findings.push(finding(
                        "WL315",
                        Severity::Error,
                        id,
                        &c.id,
                        format!("{} did not start: {e}", c.id),
                    ));
                    line.components.push((c.id.clone(), c.provider.as_str(), "failed"));
                    discard_all(provider, planned, &started);
                    return None;
                }
            }
        }
        findings.extend(self.check_declarations(planned, &started, &new_types));
        if has_error(findings) {
            discard_all(provider, planned, &started);
            return None;
        }
        Some(started)
    }

    /// Step 5, register: the started kinds claimed in *id*'s namespace and
    /// made available, as (every kind, each component's). `None` when a kind
    /// is taken or a component did not register; nothing stays then.
    fn register_set(
        &mut self,
        planned: &Planned,
        id: &str,
        provider: &mut dyn Provider,
        started: Vec<(Component, Vec<Declaration>)>,
        findings: &mut Vec<Finding>,
    ) -> Option<(Vec<String>, Vec<LoadedComponent>)> {
        let all: Vec<String> = started.iter().flat_map(|(_, d)| d.iter().map(|d| d.kind.clone())).collect();
        if let Err(taken) = self.namespaces.claim(id, &all) {
            for t in taken {
                findings.push(finding(
                    "WL316",
                    Severity::Error,
                    id,
                    &t.name,
                    format!("{} is registered by {} already", t.name, t.owner),
                ));
            }
            discard_all(provider, planned, &started);
            return None;
        }
        let mut registered: Vec<LoadedComponent> = Vec::new();
        for (c, decls) in &started {
            let kinds: Vec<String> = decls.iter().map(|d| d.kind.clone()).collect();
            if let Err(e) = provider.register(planned, c, &kinds) {
                findings.push(finding(
                    "WL315",
                    Severity::Error,
                    id,
                    &c.id,
                    format!("{} did not register: {e}", c.id),
                ));
                self.namespaces.release(id);
                discard_all(provider, planned, &started);
                return None;
            }
            registered.push(LoadedComponent { component: c.clone(), kinds });
        }
        Some((all, registered))
    }

    /// The declaration lint over a set's started components: tier 1, the
    /// state manifest, kinds against the component lists (`WL317`) and
    /// node capabilities against the set's (`WL319`).
    fn check_declarations(
        &mut self,
        planned: &Planned,
        started: &[(Component, Vec<Declaration>)],
        new_types: &[String],
    ) -> Vec<Finding> {
        let id = planned.manifest.id.as_str();
        let mut out = Vec::new();
        if let Some(k) = self.known_types.as_mut() {
            k.extend(new_types.iter().cloned());
        }
        let known_types = self.known_types.as_ref().map(|k| {
            let mut k = k.clone();
            k.extend(planned.manifest.types.iter().map(|t| t.name.clone()));
            for req in &planned.manifest.requires {
                let target = resolve::requirement_target(&req.id, self.loaded.keys()).ok().flatten();
                if let Some(s) = target.and_then(|t| self.loaded.get(&t)) {
                    k.extend(s.manifest.types.iter().map(|t| t.name.clone()));
                }
            }
            k
        });
        let opts = weave_lint::Options { plugin: id.to_string(), known_types };
        let decls: Vec<Declaration> = started.iter().flat_map(|(_, d)| d.iter().cloned()).collect();
        out.extend(weave_lint::lint_all(&decls, &opts));
        if let Some(rel) = &planned.manifest.state_manifest {
            let file = planned.dir.join(rel);
            let read = std::fs::read_to_string(&file)
                .map_err(|e| e.to_string())
                .and_then(|t| serde_json::from_str::<J>(&t).map_err(|e| e.to_string()))
                .and_then(|m| weave_lint::check_manifest(&m, &decls, &opts));
            match read {
                Ok(found) => out.extend(found),
                Err(e) => out.push(finding(
                    "WL300",
                    Severity::Error,
                    id,
                    "lint.state_manifest",
                    format!("{}: {e}", file.display()),
                )),
            }
        }
        for (c, decls) in started {
            if c.nodes.is_empty() {
                continue;
            }
            let have: Vec<&str> = decls.iter().map(|d| d.kind.as_str()).collect();
            for listed in &c.nodes {
                if !have.contains(&listed.as_str()) {
                    out.push(finding(
                        "WL317",
                        Severity::Warning,
                        id,
                        &format!("{}.nodes", c.id),
                        format!("{} lists {listed}, and does not provide it", c.id),
                    ));
                }
            }
            for kind in &have {
                if !c.nodes.iter().any(|n| n == kind) {
                    out.push(finding(
                        "WL317",
                        Severity::Warning,
                        id,
                        &format!("{}.nodes", c.id),
                        format!("{} provides {kind}, and does not list it", c.id),
                    ));
                }
            }
        }
        for d in &decls {
            let asks = Capabilities::from_names(&d.capabilities);
            if !asks.kinds_within(&planned.manifest.capabilities) {
                let missing: Vec<&str> = asks
                    .names()
                    .into_iter()
                    .filter(|n| !planned.manifest.capabilities.names().contains(n))
                    .collect();
                let mut f = finding(
                    "WL319",
                    Severity::Error,
                    id,
                    "capabilities",
                    format!("{} asks for {}, which {id} does not request", d.kind, missing.join(", ")),
                );
                f.kind = d.kind.clone();
                f.fix = Some(format!("add {} to [capabilities] in {FILE_NAME}", missing.join(", ")));
                out.push(f);
            }
        }
        out
    }

    /// Reload component *component* of set *set* from its artefact as it is
    /// now (P4, hot reload): stage the new build beside the running one,
    /// run the declaration lint on it, check its kinds (a reload may add
    /// kinds, claimed in the set's namespace, and may not remove any), and
    /// swap every open node of its kinds to it. A failure at any step
    /// leaves the running build in place and every node as it was; a
    /// warning reloads with a badge. Not an undo step.
    pub fn reload(&mut self, set: &str, component: &str, provider: &mut dyn Provider) -> ReloadReport {
        let resolved = self.resolve_set(set).unwrap_or_else(|_| set.to_string());
        let set = resolved.as_str();
        let started = std::time::Instant::now();
        let mut report = ReloadReport {
            set: set.to_string(),
            component: component.to_string(),
            outcome: Outcome::Refused,
            kinds: Vec::new(),
            added: Vec::new(),
            swapped: 0,
            findings: Vec::new(),
            millis: 0.0,
        };
        let finish = |mut r: ReloadReport| {
            r.millis = started.elapsed().as_secs_f64() * 1000.0;
            r
        };
        let Some(held) = self.loaded.get(set) else {
            report.findings.push(finding(
                "WL320",
                Severity::Error,
                set,
                "reload",
                format!("{set} is not loaded"),
            ));
            return finish(report);
        };
        let Some(lc) = held.components.iter().find(|c| c.component.id == component).cloned() else {
            report.findings.push(finding(
                "WL320",
                Severity::Error,
                set,
                "reload",
                format!("{set} has no started component {component}"),
            ));
            return finish(report);
        };
        if lc.component.sha256.is_some() {
            report.findings.push(finding("WL320", Severity::Error, set, &lc.component.id, format!(
                "{component} pins its artefact's sha256, so it does not reload: a pinned build is the one verified")));
            return finish(report);
        }
        let planned = Planned {
            manifest: held.manifest.clone(),
            dir: held.dir.clone(),
            components: vec![lc.component.clone()],
            findings: Vec::new(),
            pairing: self.catalog.pairing(set, &held.manifest.version).cloned(),
        };
        let staged = match provider.stage(&planned, &lc.component) {
            Ok(s) => s,
            Err(e) => {
                report.findings.push(finding(
                    "WL315",
                    Severity::Error,
                    set,
                    component,
                    format!("the new build of {component} did not start: {e}"),
                ));
                return finish(report);
            }
        };
        let decls = staged.declarations.clone();
        let mut findings =
            self.check_declarations(&planned, &[(lc.component.clone(), decls.clone())], &staged.types);
        let now: Vec<String> = decls.iter().map(|d| d.kind.clone()).collect();
        for gone in lc.kinds.iter().filter(|k| !now.contains(k)) {
            findings.push(finding(
                "WL320",
                Severity::Error,
                set,
                component,
                format!("the new build drops {gone}; a reload cannot remove a kind (restart Weave to)"),
            ));
        }
        let added: Vec<String> = now.iter().filter(|k| !lc.kinds.contains(k)).cloned().collect();
        if !has_error(&findings) && !added.is_empty() {
            if let Err(taken) = self.namespaces.claim(set, &added) {
                for t in taken {
                    findings.push(finding(
                        "WL316",
                        Severity::Error,
                        set,
                        &t.name,
                        format!("{} is registered by {} already", t.name, t.owner),
                    ));
                }
            }
        }
        if has_error(&findings) {
            provider.abandon(&planned, &lc.component);
            report.findings = findings;
            return finish(report);
        }
        match provider.swap(&planned, &lc.component, &now) {
            Ok(n) => report.swapped = n,
            Err(e) => {
                findings.push(finding(
                    "WL321",
                    Severity::Error,
                    set,
                    component,
                    format!("the open nodes keep the running build: {e}"),
                ));
                provider.abandon(&planned, &lc.component);
                for k in &added {
                    self.namespaces.release_kind(set, k);
                }
                report.findings = findings;
                return finish(report);
            }
        }
        provider.commit(&planned, &lc.component);
        if let Some(held) = self.loaded.get_mut(set) {
            if let Some(c) = held.components.iter_mut().find(|c| c.component.id == component) {
                c.kinds = now.clone();
            }
            held.findings.retain(|f| f.location != component);
            held.findings.extend(findings.iter().filter(|f| f.severity != Severity::Error).cloned());
        }
        report.outcome = Outcome::Loaded;
        report.kinds = now;
        report.added = added;
        report.findings = findings;
        finish(report)
    }

    /// Forget set *id* (full, or a short id naming one loaded set):
    /// release its kinds. Returns them. (Its classes stay where the
    /// provider put them; dropping those is the provider's.)
    pub fn unload(&mut self, id: &str) -> Vec<String> {
        let id = self.resolve_set(id).unwrap_or_else(|_| id.to_string());
        self.loaded.remove(&id);
        self.namespaces.release(&id)
    }

    /// Pin the build of *component* of the loaded set *set* (full or short
    /// id) that is on disk now as approved for good (D3, "always approve
    /// this build"): kept with the project's grants by its SHA-256, which
    /// must be *sha256*. Only a WASM component's build can be pinned: native
    /// and Python code runs with the host's authority and is asked about
    /// every time. Returns the pin as JSON. The caller saves the grants.
    pub fn pin(&mut self, set: &str, component: &str, sha256: &str, at: &str) -> Result<J, String> {
        let id = self.resolve_set(set)?;
        let held = &self.loaded[&id];
        let Some(lc) = held.components.iter().find(|c| c.component.id == component) else {
            return Err(format!("{id} has no started component {component}"));
        };
        if lc.component.provider != ProviderKind::Wasm {
            return Err(format!(
                "{component} is a {} component: only a WASM build, sandboxed by its set's \
                                grants, can be pinned",
                lc.component.provider.as_str()
            ));
        }
        if !capability::is_sha256(sha256) {
            return Err(format!("{sha256:?} is not a SHA-256 (64 lower-case hex digits)"));
        }
        let artefact = held.dir.join(lc.component.path.as_deref().unwrap_or(""));
        let on_disk = resolve::sha256_file(&artefact).map_err(|e| format!("{}: {e}", artefact.display()))?;
        if on_disk != sha256 {
            return Err(format!(
                "{component}'s build is {on_disk}, not {sha256}: only the build approved can be pinned"
            ));
        }
        let new = self.grants.pin(&id, component, sha256, at);
        Ok(json!({"set": id, "component": component, "sha256": sha256, "at": at, "new": new}))
    }

    /// Take back pins of *set* (full id, or a short id naming one loaded set
    /// or one set on record): of *component* and of the build *sha256* when
    /// given, else all. How many went. The caller saves the grants.
    pub fn unpin(&mut self, set: &str, component: Option<&str>, sha256: Option<&str>) -> usize {
        let id = self.record_id(set);
        self.grants.unpin(&id, component, sha256)
    }

    /// The pinned builds, of one set (full or short id) or of all:
    /// `[{set, component, sha256, at}]`.
    pub fn pins(&self, set: Option<&str>) -> Vec<J> {
        let only = set.map(|s| self.record_id(s));
        self.grants
            .sets
            .iter()
            .filter(|(id, _)| only.as_ref().is_none_or(|o| o == *id))
            .flat_map(|(id, g)| {
                g.pins.iter().map(move |p| {
                    let mut j = p.to_json();
                    j["set"] = json!(id);
                    j
                })
            })
            .collect()
    }

    /// A set's id as the grants keep it: a loaded set's full id, else the
    /// one set on record with that short id, else *id* as given.
    fn record_id(&self, id: &str) -> String {
        self.resolve_set(id).ok().unwrap_or_else(|| {
            let recorded: Vec<String> = self.grants.sets.keys().cloned().collect();
            resolve::requirement_target(id, recorded.iter()).ok().flatten().unwrap_or_else(|| id.to_string())
        })
    }

    /// The full id of a loaded set named by its full id or its short id
    /// (`weave/<id>` first, else the only one; several is `WL325`).
    pub fn resolve_set(&self, id: &str) -> Result<String, String> {
        match resolve::requirement_target(id, self.loaded.keys()) {
            Ok(Some(full)) if self.loaded.contains_key(&full) => Ok(full),
            Ok(_) => Err(format!("no loaded plugin set {id:?}")),
            Err(several) => Err(format!(
                "WL325: {id:?} names {} loaded sets ({}); give the full id",
                several.len(),
                several.join(", ")
            )),
        }
    }

    /// The set that owns a kind (bare or full name).
    pub fn owner(&self, kind: &str) -> Option<&str> {
        let name = self.namespaces.resolve(kind)?;
        self.namespaces.owner(name)
    }

    /// The host's state as JSON: loaded sets, kinds by set, grants.
    pub fn to_json(&self) -> J {
        json!({
            "weave": self.info.weave.to_string(),
            "providers": self.info.providers.iter().map(|p| p.as_str()).collect::<Vec<_>>(),
            "crates": self.info.crates,
            "libraries": self.info.libraries,
            "drafts": self.info.policy.drafts,
            "sets": self.loaded.values().map(|s| json!({
                "id": s.manifest.full_id(),
                "short_id": s.manifest.id,
                "publisher": s.manifest.publisher,
                "version": s.manifest.version.to_string(),
                "dir": s.dir.display().to_string(),
                "kinds": s.kinds().iter().map(|k| namespace::qualify(&s.manifest.full_id(), k)).collect::<Vec<_>>(),
                "components": s.components.iter().map(|c| json!({
                    "id": c.component.id, "provider": c.component.provider.as_str(), "kinds": c.kinds,
                    "contract": c.component.contract.to_string(),
                })).collect::<Vec<_>>(),
                "skipped": s.skipped.iter().map(|(c, why)| json!({"id": c.id, "why": why})).collect::<Vec<_>>(),
                "granted": s.granted.to_json(),
                "ui": s.ui,
                "badge": s.findings.iter().filter(|f| f.severity != Severity::Info).count(),
                "unreviewed": is_scratch(&s.manifest.id),
            })).collect::<Vec<_>>(),
            "grants": self.grants.to_json(),
        })
    }
}

/// [`HostInfo`] for a Weave of *version* with these providers and crates.
pub fn host_info(
    version: &str,
    providers: &[ProviderKind],
    crates: &[&str],
    policy: weave_contracts::Policy,
) -> Result<HostInfo, String> {
    Ok(HostInfo {
        weave: Version::parse(version).map_err(|e| format!("{version:?}: {e}"))?,
        policy,
        providers: providers.iter().copied().collect(),
        crates: crates.iter().map(|c| c.to_string()).collect(),
        libraries: false,
        first_party: Vec::new(),
    })
}

/// Where a Python component's package lives: the set root when the module
/// is the set directory's own name (Silk and Veil are their packages),
/// else `<set>/<module>`.
pub fn python_package_dir(set_dir: &Path, module: &str) -> PathBuf {
    let top = module.split('.').next().unwrap_or(module);
    if set_dir.file_name().is_some_and(|n| n == top) {
        set_dir.to_path_buf()
    } else {
        set_dir.join(top)
    }
}
