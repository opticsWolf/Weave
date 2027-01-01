// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Deterministic extension registry (`ExtensionRegistry`) and fallback
//! resolution helpers.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use gpui_kit::{AnyElement, Hsla, WindowId};
use serde_json::Value as J;
use weave_view::{GraphModel, NodeView};

use crate::body::{BodyRenderer, render_unknown_body_fallback};
use crate::control::{ControlRenderer, OpaqueFallback};
use crate::dock::{DockExtension, render_unknown_dock_fallback};

/// What a [`ExtensionRegistry::register_window_closed`] hook is: told that a
/// window closed, on the thread that owns the `App`, once the window is gone.
type WindowClosedHook = Arc<dyn Fn(WindowId) + Send + Sync>;
type GraphShownHook = Arc<dyn Fn(WindowId, &GraphModel, &BTreeSet<String>) + Send + Sync>;

/// Registry of GPUI control renderers, node body renderers, and dock extensions.
///
/// It carries the window hooks too ([`ExtensionRegistry::register_window_closed`]):
/// an extension that caches a view per window has to hear when that window
/// closes, and the registry is what the window already holds.
#[derive(Clone, Default)]
pub struct ExtensionRegistry {
    controls: BTreeMap<String, Arc<dyn ControlRenderer>>,
    bodies: BTreeMap<String, Arc<dyn BodyRenderer>>,
    docks: BTreeMap<String, Arc<dyn DockExtension>>,
    /// Told when a window closes, in registration order.
    window_closed: Arc<Vec<WindowClosedHook>>,
    /// Shown the graph before a window draws it, in registration order.
    graph_shown: Arc<Vec<GraphShownHook>>,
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

    /// Register *on_close* to be told when a window closes, after the window
    /// is gone. Hooks run in registration order, on the thread that owns the
    /// `App`, which is where a window's own `Drop` runs.
    ///
    /// This is how an extension that caches a view — an `Entity` or a host
    /// session that belongs to one window — lets it go: the cache is keyed by
    /// the window, and the window's `WindowId` is the only thing a host can
    /// name once the window itself has been dropped.
    pub fn register_window_closed(
        &mut self,
        on_close: impl Fn(WindowId) + Send + Sync + 'static,
    ) -> &mut Self {
        // `Arc::make_mut` keeps the hooks of every clone of this registry: a
        // window clones the registry it draws from, and the hooks are the
        // registry's, not the copy's.
        Arc::make_mut(&mut self.window_closed).push(Arc::new(on_close));
        self
    }

    /// Register *on_graph* to see a window's graph and the uids of its
    /// selected nodes before each frame: an extension whose panes follow
    /// nodes reads them here, on screen or not. It runs every frame, so it
    /// keeps to what moved.
    pub fn register_graph_shown(
        &mut self,
        on_graph: impl Fn(WindowId, &GraphModel, &BTreeSet<String>) + Send + Sync + 'static,
    ) -> &mut Self {
        Arc::make_mut(&mut self.graph_shown).push(Arc::new(on_graph));
        self
    }

    /// Show *graph* and its *selected* nodes to every such hook.
    pub fn notify_graph_shown(&self, window_id: WindowId, graph: &GraphModel, selected: &BTreeSet<String>) {
        for on_graph in self.graph_shown.iter() {
            on_graph(window_id, graph, selected);
        }
    }

    /// Tell every window-close hook that *window_id* closed, in registration
    /// order.
    ///
    /// A host calls this from the window's own close (`WeaveWindow` does, on
    /// the UI thread); the hooks it runs are ones a host registered, so it
    /// takes no `App` and holds no borrow an extension could re-enter.
    pub fn notify_window_closed(&self, window_id: WindowId) {
        for on_close in self.window_closed.iter() {
            on_close(window_id);
        }
    }

    /// How many window-close hooks are registered (a test asks).
    pub fn window_closed_hooks(&self) -> usize {
        self.window_closed.len()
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

    /// The body to draw on *node*: its kind's, unless that one says it has
    /// nothing for this node ([`BodyRenderer::draws`]).
    pub fn body_for(&self, node: &NodeView) -> Option<Arc<dyn BodyRenderer>> {
        self.body_arc(&node.kind).filter(|body| body.draws(node))
    }

    pub fn dock_extension(&self, id: &str) -> Option<&dyn DockExtension> {
        self.docks.get(id).map(Arc::as_ref)
    }

    pub fn dock_arc(&self, id: &str) -> Option<Arc<dyn DockExtension>> {
        self.docks.get(id).cloned()
    }

    /// The dock panels, in the order they stand in ([`DockExtension::rank`]).
    pub fn dock_extensions(&self) -> impl Iterator<Item = &Arc<dyn DockExtension>> {
        let mut docks: Vec<&Arc<dyn DockExtension>> = self.docks.values().collect();
        docks.sort_by_key(|dock| dock.rank());
        docks.into_iter()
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
        match self.body_for(node) {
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

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    /// The hooks are told the window that closed, in the order they were
    /// registered, and a clone of the registry — what a window draws from —
    /// carries the same hooks.
    #[test]
    fn window_close_hooks_run_in_order_with_the_window_id() {
        let seen: Arc<Mutex<Vec<(u32, WindowId)>>> = Arc::default();
        let mut registry = ExtensionRegistry::new();
        for which in 0..3u32 {
            let seen = Arc::clone(&seen);
            let record = move |window: WindowId| seen.lock().expect("the lock").push((which, window));
            registry.register_window_closed(record);
        }
        assert_eq!(registry.window_closed_hooks(), 3);

        // A window whose id a prefix test would confuse with `1.`: the hook
        // sees the whole `WindowId`, never a string of it.
        let tenth = WindowId::from(10u64);
        registry.notify_window_closed(tenth);
        assert_eq!(*seen.lock().expect("the lock"), [(0, tenth), (1, tenth), (2, tenth)]);

        // The registry a window clones keeps the hooks: the closure holds the
        // list, not the copy.
        let drawn_from = registry.clone();
        let first = WindowId::from(1u64);
        drawn_from.notify_window_closed(first);
        let seen = seen.lock().expect("the lock");
        assert_eq!(seen.len(), 6, "the clone runs the same three hooks");
        assert_eq!(seen[3..], [(0, first), (1, first), (2, first)]);

        // A host that registers nothing is told nothing, and says so.
        assert_eq!(ExtensionRegistry::new().window_closed_hooks(), 0);
    }
}
