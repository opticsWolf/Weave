// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Which surfaces a loaded set gets natively, and which fall back.
//!
//! A set's `[ui]` table (as `plugins.list` reports it, `sets[].ui`) becomes a
//! [`SurfacePlan`]: each declared surface bound to its native renderer in the
//! set's namespace, or to the existing fallback (`render_unknown_dock_fallback`,
//! `render_unknown_body_fallback`, `render_opaque_fallback`) with a
//! [`ReportLine`] that names it. Nothing is dropped silently.

use std::fmt;

use serde_json::Value as J;
use weave_contracts::agent_ui::{self, Surface};

/// The surfaces this crate draws natively. `controls` are the window's own
/// manifest form bindings, so it is native too; the control *kinds* a set
/// lists are not (they keep `render_opaque_fallback` until a renderer for
/// that kind is registered).
pub const NATIVE_SURFACES: &[Surface] = &[
    Surface::Transcript,
    Surface::Composer,
    Surface::Decisions,
    Surface::RunQueue,
    Surface::AgentBody,
    Surface::Controls,
];

/// [`NATIVE_SURFACES`] by wire name: what a shell that registers this crate
/// tells its plugin host (`Session::set_native_ui`), so the host's load
/// report agrees with [`crate::register_from_plugins_list`]'s.
pub fn native_surface_names() -> Vec<String> {
    NATIVE_SURFACES.iter().map(|s| s.as_str().to_string()).collect()
}

/// The surfaces drawn as dock panels.
pub const DOCK_SURFACES: &[Surface] =
    &[Surface::Transcript, Surface::Composer, Surface::Decisions, Surface::RunQueue];

/// The dock id of *surface* for the set in *namespace*.
pub fn dock_id(namespace: &str, surface: &str) -> String {
    format!("agent-ui/{namespace}/{surface}")
}

/// The namespaces of loaded sets that draw a native `decisions` surface, so
/// the window can tell them it shows typed answers before any panel opens.
pub fn typed_answer_namespaces(plugins_list: &J) -> Vec<String> {
    let (plans, _) = SurfacePlan::from_plugins_list(plugins_list);
    plans
        .into_iter()
        .filter(|plan| {
            plan.surfaces.iter().any(|planned| {
                planned.kind == Surface::Decisions.as_str()
                    && matches!(planned.placement, Placement::Dock { .. })
            })
        })
        .map(|plan| plan.namespace)
        .collect()
}

/// How a declared kind is drawn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Placement {
    /// A dock panel (`dock_id`).
    Dock { id: String, surface: Surface },
    /// The agent node body, on the set's kinds.
    Body,
    /// The window's manifest form bindings.
    Form,
    /// An unknown surface: a dock showing `render_unknown_dock_fallback`.
    UnknownDock { id: String },
    /// A control kind with no native renderer: `render_opaque_fallback`
    /// (generic native control renderers for `ui.controls` are deferred until
    /// specific control kinds are standardized beyond opaque fallback).
    OpaqueControl,
}

/// One declared surface or control and where it goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Planned {
    pub kind: String,
    pub placement: Placement,
}

/// A load-report line for a kind that falls back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReportLine {
    /// The set's full id.
    pub set: String,
    /// `ui.surfaces` or `ui.controls`.
    pub location: &'static str,
    pub kind: String,
    pub message: String,
}

impl fmt::Display for ReportLine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}: {}", self.set, self.location, self.message)
    }
}

/// One set's native surfaces.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SurfacePlan {
    pub set: String,
    pub namespace: String,
    pub contract: String,
    pub surfaces: Vec<Planned>,
    pub controls: Vec<Planned>,
    /// The set's kinds, by the bare names a node carries (`plugins.list`
    /// puts the set before each, `publisher/set:kind`): where its agent body
    /// goes.
    pub kinds: Vec<String>,
    pub report: Vec<ReportLine>,
}

/// Why a set's `[ui]` was not planned at all.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused {
    pub set: String,
    pub message: String,
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.set, self.message)
    }
}

impl SurfacePlan {
    /// The plan for a set already accepted by the plugin host (which enforces
    /// `WEAVE_CONTRACT_DRAFTS` when loading manifests). Use [`Self::new_with_policy`]
    /// to enforce a specific [`weave_contracts::Policy`] directly.
    pub fn new(
        set: &str,
        namespace: &str,
        contract: &str,
        surfaces: &[String],
        controls: &[String],
        kinds: &[String],
    ) -> Result<SurfacePlan, Refused> {
        Self::new_with_policy(
            set,
            namespace,
            contract,
            surfaces,
            controls,
            kinds,
            weave_contracts::Policy { drafts: true },
        )
    }

    /// The plan for a set declaring *contract* with *surfaces* and
    /// *controls*, bound to *namespace* (honoring `Policy::drafts` for draft
    /// UI contracts).
    pub fn new_with_policy(
        set: &str,
        namespace: &str,
        contract: &str,
        surfaces: &[String],
        controls: &[String],
        kinds: &[String],
        policy: weave_contracts::Policy,
    ) -> Result<SurfacePlan, Refused> {
        if let Err(err) = agent_ui::bind_contract(contract, policy) {
            return Err(Refused { set: set.to_string(), message: err.message });
        }
        let mut report = Vec::new();
        let surfaces = surfaces
            .iter()
            .map(|kind| {
                let placement = match kind.parse::<Surface>() {
                    Ok(Surface::AgentBody) => Placement::Body,
                    Ok(Surface::Controls) => Placement::Form,
                    Ok(surface) if NATIVE_SURFACES.contains(&surface) => {
                        Placement::Dock { id: dock_id(namespace, kind), surface }
                    }
                    _ => {
                        report.push(ReportLine {
                            set: set.to_string(),
                            location: "ui.surfaces",
                            kind: kind.clone(),
                            message: format!(
                                "no native surface {kind:?} ({} defines none such); its dock shows the \
                                 unknown-dock fallback in {namespace}.*",
                                agent_ui::CONTRACT
                            ),
                        });
                        Placement::UnknownDock { id: dock_id(namespace, kind) }
                    }
                };
                Planned { kind: kind.clone(), placement }
            })
            .collect();
        let controls = controls
            .iter()
            .map(|kind| {
                report.push(ReportLine {
                    set: set.to_string(),
                    location: "ui.controls",
                    kind: kind.clone(),
                    message: format!(
                        "no native control renderer for {kind:?}; its rows use the opaque fallback in {namespace}.*"
                    ),
                });
                Planned { kind: kind.clone(), placement: Placement::OpaqueControl }
            })
            .collect();
        Ok(SurfacePlan {
            set: set.to_string(),
            namespace: namespace.to_string(),
            contract: contract.to_string(),
            surfaces,
            controls,
            kinds: kinds
                .iter()
                .map(|k| k.split_once(':').map_or(k.as_str(), |(_, bare)| bare).to_string())
                .collect(),
            report,
        })
    }

    /// The docks the plan opens (native and unknown), in declaration order.
    pub fn docks(&self) -> impl Iterator<Item = &Planned> {
        self.surfaces
            .iter()
            .filter(|p| matches!(p.placement, Placement::Dock { .. } | Placement::UnknownDock { .. }))
    }

    /// Whether the plan puts the agent body on the set's kinds.
    pub fn has_body(&self) -> bool {
        self.surfaces.iter().any(|p| p.placement == Placement::Body)
    }

    /// The plans of every set `plugins.list` reports with a `ui` binding,
    /// and the sets whose binding was refused.
    pub fn from_plugins_list(list: &J) -> (Vec<SurfacePlan>, Vec<Refused>) {
        let mut plans = Vec::new();
        let mut refused = Vec::new();
        for set in list["sets"].as_array().into_iter().flatten() {
            let ui = &set["ui"];
            if ui.is_null() {
                continue;
            }
            let id = set["id"].as_str().unwrap_or_default();
            let names = |v: &J| -> Vec<String> {
                v.as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|k| k.as_str().or_else(|| k["kind"].as_str()).map(str::to_string))
                    .collect()
            };
            let Some(namespace) = ui["namespace"].as_str() else {
                refused.push(Refused {
                    set: id.to_string(),
                    message: "a UI binding without a namespace".into(),
                });
                continue;
            };
            match SurfacePlan::new(
                id,
                namespace,
                ui["contract"].as_str().unwrap_or_default(),
                &names(&ui["surfaces"]),
                &names(&ui["controls"]),
                &names(&set["kinds"]),
            ) {
                Ok(plan) => plans.push(plan),
                Err(e) => refused.push(e),
            }
        }
        (plans, refused)
    }
}
