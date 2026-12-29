// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! A read-only handle to one node of the engine.
//!
//! [`NodeRef`] borrows only the node itself, never the engine or the graph:
//! callers resolve a node once with [`Engine::node`] and then ask it the
//! read-only questions that used to be `Engine` methods.

use super::*;

/// A borrowed node, for read-only access to its identity, ports, parameters
/// and run-time state.
pub struct NodeRef<'a>(&'a Node);

impl<'a> NodeRef<'a> {
    pub(super) fn new(node: &'a Node) -> Self {
        NodeRef(node)
    }

    // ── identity and kernel ──────────────────────────────────────

    pub fn uid(&self) -> &'a str {
        &self.0.uid
    }

    pub fn class_name(&self) -> &'a str {
        &self.0.class_name
    }

    pub fn title(&self) -> &'a str {
        &self.0.title
    }

    pub fn kernel_state(&self) -> Value {
        self.0.kernel.as_ref().map(|k| k.get_state()).unwrap_or_default()
    }

    // ── ports ────────────────────────────────────────────────────

    /// `(name, datatype)` of the inputs.
    pub fn inputs(&self) -> Vec<(String, String)> {
        self.0.inputs.iter().map(|p| (p.name.clone(), p.datatype.clone())).collect()
    }

    pub fn outputs(&self) -> Vec<(String, String)> {
        self.0.outputs.iter().map(|p| (p.name.clone(), p.datatype.clone())).collect()
    }

    /// The resolved type id of port `name` (an output when `output` is true).
    pub fn port_type(&self, name: &str, output: bool) -> Option<crate::types::TypeId> {
        if output {
            self.0.outputs.iter().find(|p| p.name == name).map(|p| p.ty)
        } else {
            self.0.inputs.iter().find(|p| p.name == name).map(|p| p.ty)
        }
    }

    /// The inputs `output` feeds, in wire order.
    pub fn targets_of(&self, output: &str) -> Vec<(NodeId, String)> {
        self.0.outputs.iter().find(|p| p.name == output).map(|p| p.targets.clone()).unwrap_or_default()
    }

    /// Where `input` is fed from.
    pub fn source_of(&self, input: &str) -> Option<(NodeId, String)> {
        self.0.inputs.iter().find(|p| p.name == input)?.source.clone()
    }

    // ── the parameter store ──────────────────────────────────────

    pub fn param(&self, name: &str) -> Result<Value, EngineError> {
        self.0.store.value(self.0.id, name)
    }

    pub fn params(&self) -> &'a IndexMap<String, Param> {
        &self.0.store.params
    }

    pub fn disabled_behavior(&self) -> DisabledBehavior {
        self.0.store.disabled_behavior
    }

    /// The last-valid values or port defaults, in insertion order.
    pub fn values(&self, which: NodeValues) -> &'a ValueMap {
        self.0.store.values(which)
    }

    // ── main-thread hooks: actions and on_finished ───────────────

    /// Whether the control `name` takes edits and presses.
    pub fn is_enabled(&self, name: &str) -> Result<bool, EngineError> {
        self.0.store.is_enabled(self.0.id, name)
    }

    /// The activity indicator a hook set (`ui.set_busy`).
    pub fn activity(&self) -> bool {
        self.0.store.activity
    }

    /// The action names of the node, in declaration order.
    pub fn actions(&self) -> Vec<String> {
        self.0.store.actions()
    }

    /// Run the handler of action `name` and return what it asked, not yet
    /// applied, with the error it raised, if any.
    pub fn run_action(&self, name: &str) -> Result<(Vec<UiEffect>, Option<KernelError>), EngineError> {
        self.0.store.run_action(self.0.id, name, self.0.hooks.as_ref(), &self.0.cache)
    }

    // ── facts and parked wires (R6) ──────────────────────────────

    /// The inputs and parameters that decide the node's shape.
    pub fn structure_keys(&self) -> &'a [String] {
        &self.0.structure_keys
    }

    /// Whether the node changes shape with its structure keys.
    pub fn is_dynamic(&self) -> bool {
        !self.0.structure_keys.is_empty() && self.0.hooks.is_some()
    }

    /// The facts the node's current shape was built for.
    pub fn facts(&self) -> &'a Value {
        &self.0.facts
    }

    /// Wires a shape change took away and keeps for a later shape.
    pub fn parked_wires(&self) -> &'a [ParkedWire] {
        &self.0.parked_wires
    }

    // ── flags and state ──────────────────────────────────────────

    pub fn is_dirty(&self) -> bool {
        self.0.dirty
    }

    pub fn is_manual(&self) -> bool {
        self.0.manual
    }

    pub fn is_computing(&self) -> bool {
        self.0.computing
    }

    pub fn wants_rerun(&self) -> bool {
        self.0.rerun
    }

    pub fn is_detached(&self) -> bool {
        self.0.detached.is_some()
    }

    pub fn detached(&self) -> Option<&'a DetachedRun> {
        self.0.detached.as_ref()
    }

    pub fn inputs_changed(&self) -> bool {
        self.0.inputs_changed
    }

    pub fn run_gen(&self) -> u64 {
        self.0.run_gen
    }

    pub fn state(&self) -> NodeState {
        self.0.state
    }

    pub fn last_error(&self) -> Option<&'a KernelError> {
        self.0.last_error.as_ref()
    }

    pub fn displays(&self) -> &'a ValueMap {
        &self.0.store.displays
    }

    pub fn progress(&self) -> i32 {
        self.0.store.progress
    }

    // ── cache and timing ─────────────────────────────────────────

    /// The cached value of an output, without evaluating.
    pub fn cached(&self, port: &str) -> Value {
        self.0.cache.get(port).map(|e| e.value.clone()).unwrap_or_default()
    }

    pub fn cache_entry(&self, port: &str) -> Option<&'a CacheEntry> {
        self.0.cache.get(port)
    }

    /// Every cache entry, in output order.
    pub fn cache_entries(&self) -> Vec<(String, CacheEntry)> {
        self.0.cache.iter().map(|(k, e)| (k.clone(), e.clone())).collect()
    }

    pub fn timing(&self) -> Timing {
        self.0.timing
    }

    // ── host-owned flags (R5c-3) ─────────────────────────────────

    pub fn is_busy(&self) -> bool {
        self.0.busy
    }

    pub fn is_opaque(&self) -> bool {
        self.0.opaque
    }

    // ── stopping runs ────────────────────────────────────────────

    /// Request cancellation of the node's running compute.
    pub fn cancel(&self) {
        self.0.cancel.store(true, Ordering::Relaxed);
    }

    /// The flag a host can set from another thread to cancel.
    pub fn cancel_flag(&self) -> Arc<AtomicBool> {
        self.0.cancel.clone()
    }
}
