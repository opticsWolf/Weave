// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Load one resolved set, handling admission, grants and provider registration.

use super::{
    Asker, BTreeMap, Capabilities, Component, Declaration, FILE_NAME, Finding, Grants, HashSet, Host, J,
    LoadedComponent, LoadedSet, Namespaces, Outcome, Planned, Provider, SetReport, Severity, Version,
    finding, manifest, resolve,
};

pub(super) fn loaded_versions(loaded: &BTreeMap<String, LoadedSet>) -> BTreeMap<String, Version> {
    loaded.iter().map(|(id, set)| (id.clone(), set.manifest.version.clone())).collect()
}

pub(super) fn rpc_owner<'a>(loaded: &'a BTreeMap<String, LoadedSet>, namespace: &str) -> Option<&'a str> {
    loaded
        .iter()
        .find_map(|(id, set)| (set.manifest.rpc.as_deref() == Some(namespace)).then_some(id.as_str()))
}

/// Steps 3 to 6 for one resolved set.
pub(super) fn load_set(
    host: &mut Host,
    mut planned: Planned,
    provider: &mut dyn Provider,
    asker: &mut dyn Asker,
    grants_dirty: &mut bool,
) -> SetReport {
    let id = planned.manifest.full_id();
    let mut findings = planned.findings.clone();
    adopt_short_grant(&mut host.grants, &planned, &id, grants_dirty);
    let skipped = skipped_components(&planned, &findings);
    let mut line = pending_line(&planned, &id, &skipped);
    if let Err(message) = host.catalog.check_load(
        &planned.manifest,
        &host.info.weave,
        &loaded_versions(&host.loaded),
        host.info.policy,
    ) {
        findings.push(finding("WL327", Severity::Error, &id, "plugin.version", message));
        line.findings = findings;
        return line;
    }
    planned.pairing = host.catalog.pairing(&id, &planned.manifest.version).cloned();
    if let Some(namespace) = &planned.manifest.rpc {
        let conflict = if host.reserved_rpc.contains(namespace) {
            Some(format!("RPC namespace {namespace:?} is reserved by the host"))
        } else {
            rpc_owner(&host.loaded, namespace)
                .map(|owner| format!("RPC namespace {namespace:?} of {id} is already owned by {owner}"))
        };
        if let Some(message) = conflict {
            findings.push(finding("WL326", Severity::Error, &id, "plugin.rpc", message));
            line.findings = findings;
            return line;
        }
    }
    if let Some(refusal) = grant(&mut host.grants, &planned, &id, asker, grants_dirty) {
        findings.push(refusal);
        line.findings = findings;
        return line;
    }
    if let Err(error) = provider.register_port_types(&planned, &planned.manifest.port_types) {
        findings.push(finding("WL330", Severity::Error, &id, "port_type", error));
        line.findings = findings;
        return line;
    }
    let staged =
        start_set(&mut host.known_types, &host.loaded, &planned, &id, provider, &mut line, &mut findings)
            .and_then(|started| {
                register_set(&mut host.namespaces, &planned, &id, provider, started, &mut findings)
            });
    let Some((all, registered)) = staged else {
        provider.unregister_port_types(&planned);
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

    let (icons, warnings) = crate::icons::read(&planned.dir, &id);
    findings.extend(warnings);

    let ui = planned
        .manifest
        .ui
        .as_ref()
        .zip(planned.manifest.rpc.as_deref())
        .map(|(decl, ns)| host.native_ui.bind(&planned.manifest.full_id(), decl, ns, &mut findings));
    line.outcome = Outcome::Loaded;
    line.kinds = all;
    line.findings = findings.clone();
    let granted = host.grants.granted(&id).intersect(&planned.manifest.capabilities);
    host.loaded.insert(
        id,
        LoadedSet {
            manifest: planned.manifest,
            ui,
            dir: planned.dir,
            components: registered,
            skipped,
            granted,
            findings,
            icons,
        },
    );
    line
}

/// A grant recorded before sets had publishers was keyed by the short
/// id: a local or first-party set keeps it under its full id *id*.
fn adopt_short_grant(grants: &mut Grants, planned: &Planned, id: &str, grants_dirty: &mut bool) {
    if matches!(planned.manifest.publisher.as_str(), manifest::LOCAL_PUBLISHER | manifest::FIRST_PARTY)
        && grants.adopt(&planned.manifest.id, id)
    {
        *grants_dirty = true;
    }
}

/// Step 3, grant: the capabilities set *id* asks for that this project
/// has not answered yet are asked of *asker*. A refusal, recorded now or
/// before, is the finding that refuses the set; `None` when granted.
fn grant(
    grants: &mut Grants,
    planned: &Planned,
    id: &str,
    asker: &mut dyn Asker,
    grants_dirty: &mut bool,
) -> Option<Finding> {
    let wanted = &planned.manifest.capabilities;
    let before = grants.refused(id, wanted);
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
    let new = grants.unanswered(id, wanted);
    if new.is_empty() {
        return None;
    }
    let yes = asker.ask(&planned.manifest, &new, &new.describe());
    grants.answer(id, &planned.manifest.version.to_string(), &new, yes);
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
    known_types: &mut Option<HashSet<String>>,
    loaded: &BTreeMap<String, LoadedSet>,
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
    findings.extend(check_declarations(known_types, loaded, planned, &started, &new_types));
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
    namespaces: &mut Namespaces,
    planned: &Planned,
    id: &str,
    provider: &mut dyn Provider,
    started: Vec<(Component, Vec<Declaration>)>,
    findings: &mut Vec<Finding>,
) -> Option<(Vec<String>, Vec<LoadedComponent>)> {
    let all: Vec<String> = started.iter().flat_map(|(_, d)| d.iter().map(|d| d.kind.clone())).collect();
    if let Err(taken) = namespaces.claim(id, &all) {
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
            namespaces.release(id);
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
pub(super) fn check_declarations(
    known_types: &mut Option<HashSet<String>>,
    loaded: &BTreeMap<String, LoadedSet>,
    planned: &Planned,
    started: &[(Component, Vec<Declaration>)],
    new_types: &[String],
) -> Vec<Finding> {
    let id = planned.manifest.id.as_str();
    let mut out = Vec::new();
    if let Some(k) = known_types.as_mut() {
        k.extend(new_types.iter().cloned());
    }
    let known_types = known_types.as_ref().map(|k| {
        let mut k = k.clone();
        k.extend(planned.manifest.types.iter().map(|t| t.name.clone()));
        k.extend(planned.manifest.port_types.iter().map(|t| t.name.clone()));
        for req in &planned.manifest.requires {
            let target = resolve::requirement_target(&req.id, loaded.keys()).ok().flatten();
            if let Some(s) = target.and_then(|t| loaded.get(&t)) {
                k.extend(s.manifest.types.iter().map(|t| t.name.clone()));
                k.extend(s.manifest.port_types.iter().map(|t| t.name.clone()));
            }
        }
        k
    });
    let opts = weave_lint::Options { plugin: id.to_string(), known_types, ..Default::default() };
    let decls: Vec<Declaration> = started.iter().flat_map(|(_, d)| d.iter().cloned()).collect();
    out.extend(weave_lint::lint_all(&decls, &opts).into_iter().map(|mut f| {
        // A component that cannot be drawn is no reason to refuse the set:
        // its node works, and shows its ordinary rows.
        if matches!(f.rule.as_str(), "WL131" | "WL132" | "WL133" | "WL134" | "WL135" | "WL136" | "WL137") {
            f.severity = f.severity.max(Severity::Warning);
        }
        f
    }));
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

pub(super) fn has_error(findings: &[Finding]) -> bool {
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
