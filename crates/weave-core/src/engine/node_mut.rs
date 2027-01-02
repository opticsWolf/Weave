// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! A mutable handle to one node of the engine.
//!
//! [`NodeMut`] borrows only the node itself, never the engine or the graph:
//! callers resolve a node once with [`Engine::node_mut`] and then make the
//! direct, effect-free field edits that used to be `Engine` methods. Edits
//! with effects (events, dirtying, reshaping) stay on [`Engine`].

use super::*;

/// A borrowed mutable node, for direct edits of its fields.
pub struct NodeMut<'a>(&'a mut Node);

impl<'a> NodeMut<'a> {
    pub(super) fn new(node: &'a mut Node) -> Self {
        NodeMut(node)
    }

    // ── identity and kernel ──────────────────────────────────────

    pub fn set_uid(&mut self, uid: &str) {
        self.0.uid = uid.to_string();
        let title = self.0.title.clone();
        if let Some(kernel) = self.0.kernel.as_mut() {
            kernel.placed(uid);
            kernel.titled(&title);
        }
    }

    /// Give the node a new kernel. Refused while a job holds the old one.
    pub fn set_kernel(&mut self, mut kernel: Box<dyn Kernel>) -> Result<(), EngineError> {
        if self.0.computing {
            return Err(EngineError::NoNode(self.0.id));
        }
        kernel.placed(&self.0.uid);
        kernel.titled(&self.0.title);
        self.0.hooks = kernel.hooks();
        self.0.kernel = Some(kernel);
        self.0.failed_unchanged = false;
        Ok(())
    }

    pub fn set_kernel_state(&mut self, state: &Value) {
        if let Some(k) = self.0.kernel.as_mut() {
            k.set_state(state);
            self.0.failed_unchanged = false;
        }
    }

    // ── the parameter store ──────────────────────────────────────

    /// Set a parameter without dirtying anything (restoring a saved node).
    pub fn set_param_quiet(&mut self, name: &str, value: Value) -> Result<(), EngineError> {
        self.0.store.set_quiet(self.0.id, name, value)
    }

    /// Put `path` first among the recent paths of the path control `name`.
    pub fn remember(&mut self, name: &str, path: &str) -> Result<(), EngineError> {
        self.0.store.remember(self.0.id, name, path)
    }

    /// Replace the recent paths of `name` (a saved node's).
    pub fn set_recent(&mut self, name: &str, paths: Vec<String>) -> Result<(), EngineError> {
        self.0.store.set_recent(self.0.id, name, paths)
    }

    pub fn set_disabled_behavior(&mut self, behavior: DisabledBehavior) {
        self.0.store.disabled_behavior = behavior;
    }

    pub fn set_port_default(&mut self, port: &str, value: Value) {
        self.0.store.port_defaults.insert(port.to_string(), value);
    }

    /// Replace a node's parameters: `(name, role, value)`.
    pub fn set_params(&mut self, params: Vec<(String, Role, Value)>) {
        self.0.store.replace(params);
    }

    // ── last-valid values and port defaults ──────────────────────

    pub fn set_value(&mut self, which: NodeValues, port: &str, value: Value) {
        self.0.store.values_mut(which).insert(port.to_string(), value);
    }

    pub fn remove_value(&mut self, which: NodeValues, port: &str) -> Option<Value> {
        self.0.store.values_mut(which).shift_remove(port)
    }

    pub fn clear_values(&mut self, which: NodeValues) {
        self.0.store.values_mut(which).clear();
    }

    // ── facts (R6) ───────────────────────────────────────────────

    /// Record the facts a host built the node's shape for itself.
    pub fn set_facts_quiet(&mut self, facts: Value) {
        self.0.facts = facts;
    }

    // ── flags and state ──────────────────────────────────────────

    pub fn set_manual(&mut self, manual: bool) {
        self.0.manual = manual;
    }

    /// Set the state alone (without snapshots or dirtying).
    pub fn set_state_quiet(&mut self, state: NodeState) {
        self.0.state = state;
    }

    /// Streamed previews since the last call.
    pub fn take_streams(&mut self) -> Vec<(String, Value)> {
        std::mem::take(&mut self.0.store.streams)
    }

    // ── cache and timing ─────────────────────────────────────────

    /// Replace the cache wholesale (a host that applies results itself).
    pub fn replace_cache(&mut self, entries: Vec<(String, CacheEntry)>) {
        self.0.cache = entries.into_iter().collect();
    }

    pub fn set_cache_entry(&mut self, port: &str, entry: CacheEntry) {
        self.0.cache.insert(port.to_string(), entry);
    }

    pub fn remove_cache_entry(&mut self, port: &str) -> Option<CacheEntry> {
        self.0.cache.shift_remove(port)
    }

    /// Mark one entry valid or not, keeping its value.
    pub fn set_cache_valid(&mut self, port: &str, valid: bool) {
        if let Some(e) = self.0.cache.get_mut(port) {
            e.valid = valid;
        }
    }

    pub fn invalidate_cache(&mut self, preserve_last_valid: bool) {
        scheduler::invalidate(self.0, preserve_last_valid);
    }

    /// Start the node's [`Timing`] over.
    pub fn reset_timing(&mut self) {
        self.0.timing = Timing::default();
    }

    // ── host-owned flags (R5c-3) ─────────────────────────────────

    pub fn set_busy(&mut self, busy: bool) {
        self.0.busy = busy;
    }

    pub fn set_opaque(&mut self, opaque: bool) {
        self.0.opaque = opaque;
    }

    // ── dirty propagation ────────────────────────────────────────

    /// Set the dirty flag alone.
    pub fn set_dirty_flag(&mut self, dirty: bool) {
        self.0.dirty = dirty;
        if dirty {
            self.0.failed_unchanged = false;
        }
    }
}
