// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Bind declared UI surfaces to their service's namespace.

use serde::Serialize;
use std::collections::BTreeSet;
use weave_lint::{Finding, Severity};

use crate::manifest::{finding, Manifest};

pub const CONTRACT: &str = "weave-agent-ui/1";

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

impl UiRegistry {
    pub(crate) fn bind(&self, manifest: &Manifest, findings: &mut Vec<Finding>) -> Option<UiBinding> {
        let declaration = manifest.ui.as_ref()?;
        let namespace = manifest.rpc.as_ref()?.clone();
        let mut bind_kind = |kind: &str, list: &str, fallback| {
            let fallback = if list == "surfaces" {
                !self.surfaces.contains(kind)
            } else {
                !self.controls.contains(kind)
            }
            .then_some(fallback);
            if fallback.is_some() {
                findings.push(finding(
                    "WL328",
                    Severity::Warning,
                    &manifest.full_id(),
                    &format!("ui.{list}"),
                    format!(
                        "{} has no native {list} renderer for {kind:?}; using the fallback in {namespace}.*",
                        manifest.full_id()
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
        Some(UiBinding { contract: declaration.contract.clone(), namespace, surfaces, controls })
    }
}
