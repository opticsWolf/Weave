//! Step 1, resolve, and the static half of step 2, verify: which sets can
//! load on this Weave, and in what order.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use semver::Version;
use sha2::{Digest, Sha256};
use weave_contracts::Policy;
use weave_lint::{Finding, Severity};

use crate::manifest::{finding, Component, FoundSet, Manifest, ProviderKind};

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
}

/// A set that can load, with the components that will start.
#[derive(Clone, Debug)]
pub struct Planned {
    pub manifest: Manifest,
    pub dir: std::path::PathBuf,
    /// Components to instantiate (others were skipped, with a warning).
    pub components: Vec<Component>,
    pub findings: Vec<Finding>,
}

/// The outcome of resolution.
#[derive(Clone, Debug, Default)]
pub struct Resolution {
    /// Sets to load, requirements first.
    pub order: Vec<Planned>,
    /// Sets that will not load, by id (or directory), with why.
    pub refused: BTreeMap<String, (std::path::PathBuf, Option<Manifest>, Vec<Finding>)>,
}

fn has_error(findings: &[Finding]) -> bool {
    findings.iter().any(|f| f.severity == Severity::Error)
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    Ok(Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect())
}

/// The static checks of one set: contracts, providers, artefacts, types.
fn verify(set: &Manifest, dir: &Path, host: &HostInfo, out: &mut Vec<Finding>) -> Vec<Component> {
    let id = set.id.as_str();
    if !set.weave.matches(&host.weave) {
        out.push(finding("WL305", Severity::Error, id, "plugin.weave",
                         format!("{id} {} runs on Weave {}, and this is Weave {}", set.version, set.weave, host.weave)));
    }
    let mut ready = Vec::new();
    for (i, c) in set.components.iter().enumerate() {
        let at = format!("component[{i}]");
        match weave_contracts::bind(&c.contract, host.policy) {
            Err(e) => {
                out.push(finding(e.rule, Severity::Error, id, &format!("{at}.contract"), format!("{}: {}", c.id, e.message)));
                continue;
            }
            Ok(bound) => {
                if let Some(w) = bound.warning {
                    out.push(finding(w.rule, Severity::Warning, id, &format!("{at}.contract"), w.message));
                }
            }
        }
        if !host.providers.contains(&c.provider) {
            out.push(finding("WL311", Severity::Warning, id, &format!("{at}.provider"),
                             format!("{}: this Weave has no {} provider yet; the component is skipped", c.id, c.provider.as_str())));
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
                    out.push(finding("WL311", Severity::Warning, id, &format!("{at}.path"),
                                     format!("{}: this Weave does not load native libraries; the component is skipped", c.id)));
                    continue;
                }
                _ => {}
            }
        }
        if let Some(rel) = &c.path {
            let file = dir.join(rel);
            match (sha256_file(&file), &c.sha256) {
                (Err(e), _) => {
                    out.push(finding("WL312", Severity::Error, id, &format!("{at}.path"), format!("{}: {e}", file.display())));
                    continue;
                }
                (Ok(have), Some(want)) if &have != want => {
                    out.push(finding("WL312", Severity::Error, id, &format!("{at}.sha256"),
                                     format!("{} has digest {have}, the manifest says {want}", file.display())));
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
                out.push(finding("WL318", Severity::Error, id, &format!("types.{}.schema", t.name),
                                 format!("{}: {e}", file.display())));
            }
        }
    }
    if ready.is_empty() && !has_error(out) {
        out.push(finding("WL311", Severity::Error, id, "component", "no component of the set can start on this Weave"));
    }
    ready
}

/// Resolve *found* against the host and the sets already *loaded*
/// (id → version).
pub fn resolve(found: Vec<FoundSet>, host: &HostInfo, loaded: &BTreeMap<String, Version>) -> Resolution {
    let mut res = Resolution::default();
    // Duplicate ids: none of the copies loads.
    let mut count: BTreeMap<String, usize> = BTreeMap::new();
    for f in &found {
        if let Some(m) = &f.manifest {
            *count.entry(m.id.clone()).or_default() += 1;
        }
    }
    let mut candidates: BTreeMap<String, Planned> = BTreeMap::new();
    for f in found {
        let key = f.id();
        let mut findings = f.findings;
        let Some(m) = f.manifest else {
            res.refused.insert(key, (f.dir, None, findings));
            continue;
        };
        if count[&m.id] > 1 {
            findings.push(finding("WL308", Severity::Error, &m.id, "plugin.id",
                                  format!("{} sets have the id {:?}; none of them loads ({})", count[&m.id], m.id,
                                          f.dir.display())));
            let key = format!("{}@{}", m.id, f.dir.display());
            res.refused.insert(key, (f.dir, Some(m), findings));
            continue;
        }
        let components = verify(&m, &f.dir, host, &mut findings);
        if has_error(&findings) {
            res.refused.insert(m.id.clone(), (f.dir, Some(m), findings));
            continue;
        }
        candidates.insert(m.id.clone(), Planned { manifest: m, dir: f.dir, components, findings });
    }

    // Order by requirements; refuse what cannot be satisfied, transitively.
    let mut done: BTreeSet<String> = BTreeSet::new();
    let mut visiting: Vec<String> = Vec::new();
    fn visit(
        id: &str,
        candidates: &mut BTreeMap<String, Planned>,
        loaded: &BTreeMap<String, Version>,
        done: &mut BTreeSet<String>,
        visiting: &mut Vec<String>,
        res: &mut Resolution,
    ) -> bool {
        if done.contains(id) {
            return true;
        }
        if res.refused.contains_key(id) {
            return false;
        }
        if let Some(at) = visiting.iter().position(|v| v == id) {
            let cycle = visiting[at..].join(" -> ");
            for member in &visiting[at..] {
                if let Some(p) = candidates.remove(member) {
                    let mut findings = p.findings;
                    findings.push(finding("WL307", Severity::Error, member, "plugin.requires",
                                          format!("the sets require each other: {cycle} -> {id}")));
                    res.refused.insert(member.clone(), (p.dir, Some(p.manifest), findings));
                }
            }
            return false;
        }
        let Some(p) = candidates.get(id) else { return false };
        let requires = p.manifest.requires.clone();
        visiting.push(id.to_string());
        let mut problems = Vec::new();
        for req in &requires {
            let planned = |res: &Resolution| {
                res.order.iter().find(|q| q.manifest.id == req.id).map(|q| q.manifest.version.clone())
            };
            let version = if let Some(v) = loaded.get(&req.id) {
                Some(v.clone())
            } else if done.contains(&req.id) {
                planned(res)
            } else if candidates.contains_key(&req.id) || visiting.contains(&req.id) {
                if visit(&req.id, candidates, loaded, done, visiting, res) {
                    planned(res)
                } else {
                    problems.push(format!("it requires {}, which does not load", req.id));
                    None
                }
            } else if res.refused.contains_key(&req.id) {
                problems.push(format!("it requires {}, which does not load", req.id));
                None
            } else {
                problems.push(format!("it requires {} {}, which is not installed", req.id, req.versions));
                None
            };
            if let Some(v) = version {
                if !req.versions.matches(&v) {
                    problems.push(format!("it requires {} {}, and {} {v} is installed", req.id, req.versions, req.id));
                }
            }
        }
        visiting.pop();
        let Some(mut p) = candidates.remove(id) else { return false };
        if !problems.is_empty() {
            for msg in problems {
                p.findings.push(finding("WL306", Severity::Error, id, "plugin.requires", msg));
            }
            res.refused.insert(id.to_string(), (p.dir, Some(p.manifest), p.findings));
            return false;
        }
        done.insert(id.to_string());
        res.order.push(p);
        true
    }
    let ids: Vec<String> = candidates.keys().cloned().collect();
    for id in ids {
        visit(&id, &mut candidates, loaded, &mut done, &mut visiting, &mut res);
    }
    res
}
