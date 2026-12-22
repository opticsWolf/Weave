// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Step 1, resolve, and the static half of step 2, verify: which sets can
//! load on this Weave, and in what order.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use semver::Version;
use sha2::{Digest, Sha256};
use weave_contracts::Policy;
use weave_lint::{Finding, Severity};

use crate::manifest::{
    Component, FIRST_PARTY, FoundSet, Manifest, ProviderKind, Requirement, finding, split_id,
};

/// What the host is: its version, its contract policy, and the providers
/// and native crates it has.
#[derive(Clone, Debug)]
pub struct HostInfo {
    pub weave: Version,
    pub policy: Policy,
    /// Providers this host runs.
    pub providers: BTreeSet<ProviderKind>,
    /// Native kernel crates compiled into it.
    pub crates: BTreeSet<String>,
    /// Whether it loads native libraries (`provider = "native"` with a
    /// `path`; P4).
    pub libraries: bool,
    /// Folders whose sets may name the publisher `weave` (Weave's bundled
    /// sets, and first-party checkouts the host is given): until sets are
    /// signed, where a set lives is what makes it first-party (D1).
    pub first_party: Vec<std::path::PathBuf>,
}

impl HostInfo {
    /// Whether *dir* is under one of the first-party roots.
    pub fn is_first_party(&self, dir: &Path) -> bool {
        let dir = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
        self.first_party.iter().any(|root| {
            let root = root.canonicalize().unwrap_or_else(|_| root.clone());
            dir.starts_with(&root)
        })
    }
}

/// A set that can load, with the components that will start.
#[derive(Clone, Debug)]
pub struct Planned {
    pub manifest: Manifest,
    pub dir: std::path::PathBuf,
    /// Components to instantiate (others were skipped, with a warning).
    pub components: Vec<Component>,
    pub findings: Vec<Finding>,
    pub pairing: Option<crate::provision::Release>,
}

/// The outcome of resolution.
#[derive(Clone, Debug, Default)]
pub struct Resolution {
    /// Sets to load, requirements first.
    pub order: Vec<Planned>,
    /// Sets that will not load, by full id (or directory), with why.
    pub refused: BTreeMap<String, (std::path::PathBuf, Option<Manifest>, Vec<Finding>)>,
}

fn has_error(findings: &[Finding]) -> bool {
    findings.iter().any(|f| f.severity == Severity::Error)
}

pub(crate) fn sha256_file(path: &Path) -> Result<String, String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    Ok(Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect())
}

/// Hash a plugin set directory deterministically: returns
/// `(manifest_sha256, tree_sha256)` over lower-case hex SHA-256 digests.
/// When `skip_hidden_and_target` is true, hidden entries and a top-level
/// `target/` folder are skipped (matching `weave-dev`'s bundler).
pub fn hash_plugin_dir(root: &Path, skip_hidden_and_target: bool) -> Result<(String, String), String> {
    fn walk(
        base: &Path,
        dir: &Path,
        top: bool,
        skip_hidden_and_target: bool,
        out: &mut Vec<(String, String)>,
    ) -> Result<(), String> {
        let mut entries: Vec<std::fs::DirEntry> = std::fs::read_dir(dir)
            .map_err(|e| format!("{}: {e}", dir.display()))?
            .collect::<Result<_, _>>()
            .map_err(|e| format!("{}: {e}", dir.display()))?;
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let name = entry.file_name();
            let text = name.to_string_lossy();
            if skip_hidden_and_target && (text.starts_with('.') || (top && text == "target")) {
                continue;
            }
            let path = entry.path();
            let ft = entry.file_type().map_err(|e| format!("{}: {e}", path.display()))?;
            if ft.is_symlink() {
                return Err(format!("{}: symlinks are not allowed in a bundled plugin set", path.display()));
            }
            if ft.is_dir() {
                walk(base, &path, false, skip_hidden_and_target, out)?;
            } else {
                let rel = path
                    .strip_prefix(base)
                    .map_err(|e| format!("{}: {e}", path.display()))?
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                let digest = sha256_file(&path).map_err(|e| format!("{}: {e}", path.display()))?;
                out.push((rel, digest));
            }
        }
        Ok(())
    }

    let manifest_path = root.join(crate::FILE_NAME);
    let manifest_sha =
        sha256_file(&manifest_path).map_err(|e| format!("{}: {e}", manifest_path.display()))?;
    let mut files = Vec::new();
    walk(root, root, true, skip_hidden_and_target, &mut files)?;
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let mut tree = Sha256::new();
    for (rel, digest) in files {
        tree.update(rel.as_bytes());
        tree.update([0]);
        tree.update(digest.as_bytes());
        tree.update([b'\n']);
    }
    let tree_sha = tree.finalize().iter().map(|b| format!("{b:02x}")).collect();
    Ok((manifest_sha, tree_sha))
}

/// Verify that `plugins_dir` contains exactly the compile-time pinned plugin
/// sets `(id, folder, manifest_sha256, tree_sha256)`, with no extra folders,
/// no missing folders, and matching manifest and tree SHA-256 digests.
pub fn verify_bundled_plugins(plugins_dir: &Path, pinned: &[(&str, &str, &str, &str)]) -> Result<(), String> {
    let entries: Vec<std::fs::DirEntry> = std::fs::read_dir(plugins_dir)
        .map_err(|e| format!("{}: {e}", plugins_dir.display()))?
        .collect::<Result<_, _>>()
        .map_err(|e| format!("{}: {e}", plugins_dir.display()))?;
    let expected_folders: std::collections::BTreeSet<&str> =
        pinned.iter().map(|(_, folder, _, _)| *folder).collect();
    for entry in entries {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !expected_folders.contains(name.as_str()) {
            return Err(format!(
                "unexpected entry `{name}` in bundled plugin directory {}",
                plugins_dir.display()
            ));
        }
    }
    for (id, folder, manifest_sha, tree_sha) in pinned {
        let dir = plugins_dir.join(folder);
        if !dir.is_dir() {
            return Err(format!("missing bundled plugin set `{id}` (expected directory {})", dir.display()));
        }
        let (actual_manifest, actual_tree) = hash_plugin_dir(&dir, false)?;
        if actual_manifest != *manifest_sha {
            return Err(format!(
                "bundled plugin set `{id}` manifest digest mismatch: expected {manifest_sha}, got {actual_manifest}"
            ));
        }
        if actual_tree != *tree_sha {
            return Err(format!(
                "bundled plugin set `{id}` contents digest mismatch: expected {tree_sha}, got {actual_tree}"
            ));
        }
    }
    Ok(())
}

/// The static checks of one set: contracts, providers, artefacts, types.
fn verify(set: &Manifest, dir: &Path, host: &HostInfo, out: &mut Vec<Finding>) -> Vec<Component> {
    let id = set.id.as_str();
    if set.publisher == FIRST_PARTY && !host.is_first_party(dir) {
        out.push(finding("WL323", Severity::Error, id, "plugin.publisher", format!(
            "the publisher {FIRST_PARTY:?} is reserved for sets shipped with Weave, and {} is outside its first-party \
             roots; name your own publisher", dir.display())));
    }
    if !set.weave.matches(&host.weave) {
        out.push(finding(
            "WL305",
            Severity::Error,
            id,
            "plugin.weave",
            format!("{id} {} runs on Weave {}, and this is Weave {}", set.version, set.weave, host.weave),
        ));
    }
    let mut ready = Vec::new();
    for (i, c) in set.components.iter().enumerate() {
        let at = format!("component[{i}]");
        match weave_contracts::bind(&c.contract, host.policy) {
            Err(e) => {
                out.push(finding(
                    e.rule,
                    Severity::Error,
                    id,
                    &format!("{at}.contract"),
                    format!("{}: {}", c.id, e.message),
                ));
                continue;
            }
            Ok(bound) => {
                if let Some(w) = bound.warning {
                    out.push(finding(w.rule, Severity::Warning, id, &format!("{at}.contract"), w.message));
                }
            }
        }
        if !host.providers.contains(&c.provider) {
            out.push(finding(
                "WL311",
                Severity::Warning,
                id,
                &format!("{at}.provider"),
                format!(
                    "{}: this Weave has no {} provider yet; the component is skipped",
                    c.id,
                    c.provider.as_str()
                ),
            ));
            continue;
        }
        if c.provider == ProviderKind::Native {
            match (&c.crate_name, &c.path) {
                (Some(krate), _) if !host.crates.contains(krate) => {
                    out.push(finding("WL311", Severity::Warning, id, &format!("{at}.crate"), format!(
                        "{}: the native crate {krate:?} is not compiled into this Weave (it has {}); its nodes run \
                         their Python compute where they have one", c.id,
                        host.crates.iter().cloned().collect::<Vec<_>>().join(", "))));
                    continue;
                }
                (None, Some(_)) if !host.libraries => {
                    out.push(finding(
                        "WL311",
                        Severity::Warning,
                        id,
                        &format!("{at}.path"),
                        format!(
                            "{}: this Weave does not load native libraries; the component is skipped",
                            c.id
                        ),
                    ));
                    continue;
                }
                _ => {}
            }
        }
        if let Some(rel) = &c.path {
            let file = dir.join(rel);
            match (sha256_file(&file), &c.sha256) {
                (Err(e), _) => {
                    out.push(finding(
                        "WL312",
                        Severity::Error,
                        id,
                        &format!("{at}.path"),
                        format!("{}: {e}", file.display()),
                    ));
                    continue;
                }
                (Ok(have), Some(want)) if &have != want => {
                    out.push(finding(
                        "WL312",
                        Severity::Error,
                        id,
                        &format!("{at}.sha256"),
                        format!("{} has digest {have}, the manifest says {want}", file.display()),
                    ));
                    continue;
                }
                _ => {}
            }
        }
        ready.push(c.clone());
    }
    for t in &set.types {
        if let Some(rel) = &t.schema {
            let file = dir.join(rel);
            let read = std::fs::read_to_string(&file).map_err(|e| e.to_string()).and_then(|text| {
                serde_json::from_str::<serde_json::Value>(&text).map(|_| ()).map_err(|e| e.to_string())
            });
            if let Err(e) = read {
                out.push(finding(
                    "WL318",
                    Severity::Error,
                    id,
                    &format!("types.{}.schema", t.name),
                    format!("{}: {e}", file.display()),
                ));
            }
        }
    }
    if ready.is_empty() && !has_error(out) {
        out.push(finding(
            "WL311",
            Severity::Error,
            id,
            "component",
            "no component of the set can start on this Weave",
        ));
    }
    ready
}

/// The full id a requirement names: itself when it names a publisher;
/// for a short id, `weave/<id>` when that is known, else the only known
/// set with that short id (`Err` when several are), else `None`.
pub fn requirement_target<'a>(
    req: &str,
    known: impl Iterator<Item = &'a String>,
) -> Result<Option<String>, Vec<String>> {
    if split_id(req).0.is_some() {
        return Ok(Some(req.to_string()));
    }
    let mut matches: Vec<String> = known.filter(|k| split_id(k).1 == req).cloned().collect();
    matches.sort();
    matches.dedup();
    let first = format!("{FIRST_PARTY}/{req}");
    if matches.contains(&first) {
        return Ok(Some(first));
    }
    match matches.len() {
        0 => Ok(None),
        1 => Ok(matches.pop()),
        _ => Err(matches),
    }
}

/// Resolve *found* against the host and the sets already *loaded*
/// (full id → version).
pub fn resolve(found: Vec<FoundSet>, host: &HostInfo, loaded: &BTreeMap<String, Version>) -> Resolution {
    let mut res = Resolution::default();
    let count = full_id_counts(&found);
    let mut candidates: BTreeMap<String, Planned> = BTreeMap::new();
    for f in found {
        if let Some((full, planned)) = admit(f, host, &count, &mut res) {
            candidates.insert(full, planned);
        }
    }
    // Every full id a requirement may name: loaded, about to load, refused.
    let mut known: Vec<String> = loaded.keys().cloned().collect();
    known.extend(candidates.keys().cloned());
    known.extend(res.refused.values().filter_map(|(_, m, _)| m.as_ref().map(Manifest::full_id)));

    // Order by requirements; refuse what cannot be satisfied, transitively.
    let ids: Vec<String> = candidates.keys().cloned().collect();
    let mut resolver =
        Resolver { known, candidates, loaded, done: BTreeSet::new(), visiting: Vec::new(), res };
    for id in ids {
        resolver.visit(&id);
    }
    resolver.res
}

/// How many found sets carry each full id. Duplicate full ids: none of the
/// copies loads. Short ids may repeat across publishers.
fn full_id_counts(found: &[FoundSet]) -> BTreeMap<String, usize> {
    let mut count: BTreeMap<String, usize> = BTreeMap::new();
    for m in found.iter().filter_map(|f| f.manifest.as_ref()) {
        *count.entry(m.full_id()).or_default() += 1;
    }
    count
}

/// One found set, as a candidate to load (by full id) -- or refused into
/// *res*: unreadable, a duplicate id, or failing its static checks.
fn admit(
    f: FoundSet,
    host: &HostInfo,
    count: &BTreeMap<String, usize>,
    res: &mut Resolution,
) -> Option<(String, Planned)> {
    let key = f.id();
    let mut findings = f.findings;
    let Some(m) = f.manifest else {
        res.refused.insert(key, (f.dir, None, findings));
        return None;
    };
    let full = m.full_id();
    if count[&full] > 1 {
        findings.push(finding(
            "WL308",
            Severity::Error,
            &m.id,
            "plugin.id",
            format!("{} sets have the id {full:?}; none of them loads ({})", count[&full], f.dir.display()),
        ));
        let key = format!("{full}@{}", f.dir.display());
        res.refused.insert(key, (f.dir, Some(m), findings));
        return None;
    }
    let components = verify(&m, &f.dir, host, &mut findings);
    if has_error(&findings) {
        res.refused.insert(full, (f.dir, Some(m), findings));
        return None;
    }
    Some((full, Planned { manifest: m, dir: f.dir, components, findings, pairing: None }))
}

/// The requirement walk: a depth-first visit that orders each set after
/// what it requires and refuses what cannot be satisfied, transitively.
struct Resolver<'a> {
    /// Every full id a requirement may name.
    known: Vec<String>,
    candidates: BTreeMap<String, Planned>,
    loaded: &'a BTreeMap<String, Version>,
    done: BTreeSet<String>,
    /// The sets being visited, outermost first (a cycle shows up here).
    visiting: Vec<String>,
    res: Resolution,
}

impl Resolver<'_> {
    /// Order set *id* after its requirements: whether it loads.
    fn visit(&mut self, id: &str) -> bool {
        if self.done.contains(id) {
            return true;
        }
        if self.res.refused.contains_key(id) {
            return false;
        }
        if let Some(at) = self.visiting.iter().position(|v| v == id) {
            self.refuse_cycle(at, id);
            return false;
        }
        let Some(p) = self.candidates.get(id) else { return false };
        let requires = p.manifest.requires.clone();
        self.visiting.push(id.to_string());
        let mut problems = Vec::new();
        for req in &requires {
            self.check_requirement(req, &mut problems);
        }
        self.visiting.pop();
        let Some(mut p) = self.candidates.remove(id) else { return false };
        if !problems.is_empty() {
            for msg in problems {
                p.findings.push(finding(
                    "WL306",
                    Severity::Error,
                    id,
                    "plugin.requires",
                    format!("{msg}. Run weave-control plugins.ensure {id}"),
                ));
            }
            self.res.refused.insert(id.to_string(), (p.dir, Some(p.manifest), p.findings));
            return false;
        }
        self.done.insert(id.to_string());
        self.res.order.push(p);
        true
    }

    /// The sets from `visiting[at]` on require each other, back to *id*:
    /// none of them loads.
    fn refuse_cycle(&mut self, at: usize, id: &str) {
        let cycle = self.visiting[at..].join(" -> ");
        for member in &self.visiting[at..] {
            let Some(p) = self.candidates.remove(member) else { continue };
            let mut findings = p.findings;
            findings.push(finding(
                "WL307",
                Severity::Error,
                member,
                "plugin.requires",
                format!("the sets require each other: {cycle} -> {id}"),
            ));
            self.res.refused.insert(member.clone(), (p.dir, Some(p.manifest), findings));
        }
    }

    /// Whether *req* is met, pushing what is wrong with it onto *problems*.
    fn check_requirement(&mut self, req: &Requirement, problems: &mut Vec<String>) {
        let target = match requirement_target(&req.id, self.known.iter()) {
            Ok(Some(t)) => t,
            Ok(None) => req.id.clone(),
            Err(several) => {
                problems.push(format!(
                    "it requires {}, which names {} sets ({}); name the publisher",
                    req.id,
                    several.len(),
                    several.join(", ")
                ));
                return;
            }
        };
        let Some(v) = self.requirement_version(req, &target, problems) else { return };
        if !req.versions.matches(&v) {
            problems
                .push(format!("it requires {} {}, and {} {v} is installed", req.id, req.versions, req.id));
        }
    }

    /// The version of *target* that *req* would get: loaded, or ordered to
    /// load (visiting it first if need be). `None`, with the problem pushed,
    /// when it does not load or is not installed -- or `None` alone when an
    /// ordered set is somehow missing from the order.
    fn requirement_version(
        &mut self,
        req: &Requirement,
        target: &str,
        problems: &mut Vec<String>,
    ) -> Option<Version> {
        if let Some(v) = self.loaded.get(target) {
            return Some(v.clone());
        }
        if self.done.contains(target) {
            return self.planned_version(target);
        }
        if self.candidates.contains_key(target) || self.visiting.iter().any(|v| v == target) {
            if self.visit(target) {
                return self.planned_version(target);
            }
            problems.push(format!("it requires {}, which does not load", req.id));
            return None;
        }
        if self.res.refused.contains_key(target) {
            problems.push(format!("it requires {}, which does not load", req.id));
            return None;
        }
        problems.push(format!("it requires {} {}, which is not installed", req.id, req.versions));
        None
    }

    /// The version of *target* in the load order, if it is there.
    fn planned_version(&self, target: &str) -> Option<Version> {
        self.res.order.iter().find(|q| q.manifest.full_id() == target).map(|q| q.manifest.version.clone())
    }
}
