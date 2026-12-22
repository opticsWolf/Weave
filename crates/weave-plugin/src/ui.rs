// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Bind declared UI surfaces to their service's namespace.
//!
//! The contract a `[ui]` table names, its surfaces and the methods bound
//! to them are `weave_contracts::agent_ui` (`weave-agent-ui/1`).

use serde::Serialize;
use std::collections::BTreeSet;
use weave_contracts::agent_ui::Surface;
use weave_lint::{Finding, Severity};

/// The UI contract this Weave binds, as a manifest names it.
pub const CONTRACT: &str = weave_contracts::agent_ui::CONTRACT;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct UiDeclaration {
    pub contract: String,
    pub surfaces: Vec<String>,
    pub controls: Vec<String>,
}

/// Kinds rendered natively by the current host.
#[derive(Default)]
pub struct UiRegistry {
    pub surfaces: BTreeSet<String>,
    pub controls: BTreeSet<String>,
}

impl UiRegistry {
    /// A registry that draws every surface the contract defines natively,
    /// and these *controls*.
    pub fn with_contract_surfaces<'a>(controls: impl IntoIterator<Item = &'a str>) -> Self {
        UiRegistry {
            surfaces: Surface::ALL.iter().map(|s| s.as_str().to_string()).collect(),
            controls: controls.into_iter().map(str::to_string).collect(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct UiBinding {
    pub contract: String,
    pub namespace: String,
    pub surfaces: Vec<UiKind>,
    pub controls: Vec<UiKind>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct UiKind {
    pub kind: String,
    pub fallback: Option<UiFallback>,
}

/// The existing renderer the host uses when a declaration has no native implementation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UiFallback {
    OpaqueControl,
    UnknownBody,
    UnknownDock,
}

fn ui_finding(set_id: &str, location: &str, message: String) -> Finding {
    Finding {
        rule: "WL328".into(),
        severity: Severity::Warning,
        plugin: set_id.into(),
        kind: String::new(),
        location: location.into(),
        message,
        fix: None,
    }
}

impl UiRegistry {
    pub(crate) fn bind(
        &self,
        set_id: &str,
        declaration: &UiDeclaration,
        namespace: &str,
        findings: &mut Vec<Finding>,
    ) -> UiBinding {
        let mut bind_kind = |kind: &str, list: &str, fallback| {
            let fallback = if list == "surfaces" {
                !self.surfaces.contains(kind)
            } else {
                !self.controls.contains(kind)
            }
            .then_some(fallback);
            if fallback.is_some() {
                // A surface the contract does not define can never get a
                // native renderer; say so, so the author can fix the name.
                let undefined = if list == "surfaces" && kind.parse::<Surface>().is_err() {
                    format!(" ({CONTRACT} defines no such surface)")
                } else {
                    String::new()
                };
                findings.push(ui_finding(
                    set_id,
                    &format!("ui.{list}"),
                    format!(
                        "{set_id} has no native {list} renderer for {kind:?}{undefined}; using the fallback in {namespace}.*"
                    ),
                ));
            }
            UiKind { kind: kind.into(), fallback }
        };
        let surfaces = declaration
            .surfaces
            .iter()
            .map(|kind| {
                bind_kind(
                    kind,
                    "surfaces",
                    if kind == "agent_body" { UiFallback::UnknownBody } else { UiFallback::UnknownDock },
                )
            })
            .collect();
        let controls = declaration
            .controls
            .iter()
            .map(|kind| bind_kind(kind, "controls", UiFallback::OpaqueControl))
            .collect();
        UiBinding { contract: declaration.contract.clone(), namespace: namespace.into(), surfaces, controls }
    }
}
