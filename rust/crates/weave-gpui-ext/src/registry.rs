// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Deterministic extension registry (`ExtensionRegistry`) and fallback
//! resolution helpers.

use std::collections::BTreeMap;
use std::sync::Arc;

use gpui_kit::{AnyElement, Hsla};
use serde_json::Value as J;
use weave_view::NodeView;

use crate::body::{render_unknown_body_fallback, BodyRenderer};
use crate::control::{ControlRenderer, OpaqueFallback};
use crate::dock::{render_unknown_dock_fallback, DockExtension};

/// Registry of GPUI control renderers, node body renderers, and dock extensions.
#[derive(Clone, Default)]
pub struct ExtensionRegistry {
    controls: BTreeMap<String, Arc<dyn ControlRenderer>>,
    bodies: BTreeMap<String, Arc<dyn BodyRenderer>>,
    docks: BTreeMap<String, Arc<dyn DockExtension>>,
}

impl ExtensionRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register_control(&mut self, renderer: impl ControlRenderer) -> &mut Self {
        self.register_control_arc(Arc::new(renderer))
    }

    pub fn register_control_arc(&mut self, renderer: Arc<dyn ControlRenderer>) -> &mut Self {
        self.controls.insert(renderer.kind().to_string(), renderer);
        self
    }

    pub fn register_body(&mut self, renderer: impl BodyRenderer) -> &mut Self {
        self.register_body_arc(Arc::new(renderer))
    }

    pub fn register_body_arc(&mut self, renderer: Arc<dyn BodyRenderer>) -> &mut Self {
        self.bodies.insert(renderer.node_kind().to_string(), renderer);
        self
    }

    pub fn register_dock(&mut self, extension: impl DockExtension) -> &mut Self {
        self.register_dock_arc(Arc::new(extension))
    }

    pub fn register_dock_arc(&mut self, extension: Arc<dyn DockExtension>) -> &mut Self {
        self.docks.insert(extension.id().to_string(), extension);
        self
    }

    pub fn has_control_renderer(&self, kind: &str) -> bool {
        self.controls.contains_key(kind)
    }

    pub fn has_body_renderer(&self, node_kind: &str) -> bool {
        self.bodies.contains_key(node_kind)
    }

    pub fn has_dock_extension(&self, id: &str) -> bool {
        self.docks.contains_key(id)
    }

    pub fn control_renderer(&self, kind: &str) -> Option<&dyn ControlRenderer> {
        self.controls.get(kind).map(Arc::as_ref)
    }

    pub fn control_arc(&self, kind: &str) -> Option<Arc<dyn ControlRenderer>> {
        self.controls.get(kind).cloned()
    }

    pub fn body_renderer(&self, node_kind: &str) -> Option<&dyn BodyRenderer> {
        self.bodies.get(node_kind).map(Arc::as_ref)
    }

    pub fn body_arc(&self, node_kind: &str) -> Option<Arc<dyn BodyRenderer>> {
        self.bodies.get(node_kind).cloned()
    }

    pub fn dock_extension(&self, id: &str) -> Option<&dyn DockExtension> {
        self.docks.get(id).map(Arc::as_ref)
    }

    pub fn dock_arc(&self, id: &str) -> Option<Arc<dyn DockExtension>> {
        self.docks.get(id).cloned()
    }

    pub fn dock_extensions(&self) -> impl Iterator<Item = &Arc<dyn DockExtension>> {
        self.docks.values()
    }

    /// Resolve a fallback descriptor for `kind` and its current `value`.
    /// When no renderer is registered for `kind`, `is_read_only()` is `true`.
    pub fn resolve_control_or_fallback(&self, kind: &str, value: &J) -> OpaqueFallback {
        OpaqueFallback::new(kind, value.clone(), !self.has_control_renderer(kind))
    }

    /// Resolve a registered [`BodyRenderer`] for `node.kind`, or produce a
    /// graceful fallback element without panicking.
    pub fn resolve_body_or_fallback(
        &self,
        node: &NodeView,
        muted_color: Hsla,
        tooltip_id: &str,
    ) -> Result<Arc<dyn BodyRenderer>, AnyElement> {
        match self.body_arc(&node.kind) {
            Some(renderer) => Ok(renderer),
            None => Err(render_unknown_body_fallback(&node.kind, node, muted_color, tooltip_id)),
        }
    }

    /// Resolve a registered [`DockExtension`] for `id`, or produce a graceful
    /// fallback element without panicking.
    pub fn resolve_dock_or_fallback(
        &self,
        id: &str,
        muted_color: Hsla,
        tooltip_id: &str,
    ) -> Result<Arc<dyn DockExtension>, AnyElement> {
        match self.dock_arc(id) {
            Some(ext) => Ok(ext),
            None => Err(render_unknown_dock_fallback(id, muted_color, tooltip_id)),
        }
    }
}
