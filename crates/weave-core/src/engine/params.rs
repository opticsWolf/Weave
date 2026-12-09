// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The parameter store, and the control surface over it.
//!
//! A node's controls are its `Param`s: role, value, default, whether they
//! persist, whether they take edits and presses, and the recent paths of a path
//! control.  An edit (`set_param`) dirties the node and its downstream through
//! the scheduler, once the shape a structure key drives has settled.
//!
//! The hooks a node declares on a control (`ui.set`, `ui.set_enabled`,
//! `ui.pulse`, ...) are applied here too: what they ask is collected as
//! `UiEffect`s and applied in order by [`Engine::apply_ui`].

use super::*;

use crate::node::{Ui, UiEffect};

impl Engine {
    // ── the parameter store ──────────────────────────────────────

    pub fn param(&self, id: NodeId, name: &str) -> Result<Value, EngineError> {
        self.node(id)?
            .params
            .get(name)
            .map(|p| p.value.clone())
            .ok_or_else(|| EngineError::NoParam(id, name.into()))
    }

    pub fn params(&self, id: NodeId) -> Result<&IndexMap<String, Param>, EngineError> {
        Ok(&self.node(id)?.params)
    }

    /// Set a parameter as a user edit: the node and its downstream go dirty.
    /// An edit of a parameter: set it, say so (`Event::Param`), and dirty
    /// the node and its downstream -- unless the engine is host-driven,
    /// whose host dirties through its own walk once it has shown the value.
    ///
    /// An edit of a dynamic node's structure key reshapes the node first.
    /// If the new shape cannot be built, the edit is undone and the error
    /// returned: the node stays as it was.
    pub fn set_param(&mut self, id: NodeId, name: &str, value: Value) -> Result<(), EngineError> {
        let old = self.param(id, name)?;
        self.set_param_quiet(id, name, value)?;
        if self.n(id).structure_keys.iter().any(|k| k == name) {
            if let Err(e) = self.reshape(id) {
                self.set_param_quiet(id, name, old)?;
                return Err(e);
            }
        }
        self.emit(Event::Param(id, name.to_string()));
        if !self.host_driven {
            self.set_dirty(id);
        }
        Ok(())
    }

    /// Set a parameter without dirtying anything (restoring a saved node).
    pub fn set_param_quiet(&mut self, id: NodeId, name: &str, value: Value) -> Result<(), EngineError> {
        let param =
            self.node_mut(id)?.params.get_mut(name).ok_or_else(|| EngineError::NoParam(id, name.into()))?;
        param.value = value;
        Ok(())
    }

    /// Put `path` first among the recent paths of the path control `name`
    /// (moved there if it was already in them), keeping as many as the
    /// control keeps. A control without a history, or a blank path, keeps
    /// nothing. Nothing goes dirty: the list is the node's, not an input.
    pub fn remember(&mut self, id: NodeId, name: &str, path: &str) -> Result<(), EngineError> {
        let param =
            self.node_mut(id)?.params.get_mut(name).ok_or_else(|| EngineError::NoParam(id, name.into()))?;
        let path = path.trim();
        if param.history == 0 || path.is_empty() {
            return Ok(());
        }
        param.recent.retain(|p| p != path);
        param.recent.insert(0, path.to_string());
        param.recent.truncate(param.history);
        Ok(())
    }

    /// Replace the recent paths of `name` (a saved node's), cut to what
    /// the control keeps.
    pub fn set_recent(&mut self, id: NodeId, name: &str, paths: Vec<String>) -> Result<(), EngineError> {
        let param =
            self.node_mut(id)?.params.get_mut(name).ok_or_else(|| EngineError::NoParam(id, name.into()))?;
        param.recent = paths.into_iter().filter(|p| !p.trim().is_empty()).take(param.history).collect();
        Ok(())
    }

    pub fn set_disabled_behavior(&mut self, id: NodeId, b: DisabledBehavior) -> Result<(), EngineError> {
        self.node_mut(id)?.disabled_behavior = b;
        Ok(())
    }

    pub fn disabled_behavior(&self, id: NodeId) -> Result<DisabledBehavior, EngineError> {
        Ok(self.node(id)?.disabled_behavior)
    }

    pub fn set_port_default(&mut self, id: NodeId, port: &str, value: Value) -> Result<(), EngineError> {
        self.node_mut(id)?.port_defaults.insert(port.to_string(), value);
        Ok(())
    }

    /// Replace a node's parameters: `(name, role, value)` (a host whose
    /// controls come and go, and whose widgets hold the values).
    pub fn set_params(&mut self, id: NodeId, params: Vec<(String, Role, Value)>) -> Result<(), EngineError> {
        let node = self.node_mut(id)?;
        node.params = params
            .into_iter()
            .map(|(name, role, value)| {
                // A control keeps its enabled flag (and its recent paths)
                // across a re-sync.
                let old = node.params.get(&name);
                let enabled = old.is_none_or(|p| p.enabled);
                let (history, recent) = old.map_or((0, Vec::new()), |p| (p.history, p.recent.clone()));
                (
                    name,
                    Param { role, default: value.clone(), value, persist: false, enabled, history, recent },
                )
            })
            .collect();
        Ok(())
    }

    // ── states ───────────────────────────────────────────────────

    /// A user state change (`NORMAL` / `PASSTHROUGH` / `DISABLED`).
    ///
    /// Disabling snapshots the valid cache as "last valid".  The node
    /// and its downstream go dirty, since what they serve changes. A
    /// disabled node's detached run is stopped
    /// ([`Kernel::cancel_detached`]): a node that serves nothing computes
    /// nothing.
    pub fn set_state(&mut self, id: NodeId, state: NodeState) -> Result<(), EngineError> {
        if self.host_driven {
            // The host's own state change does the snapshot, the dirtying
            // and the repaint, and writes the state back (set_state_quiet).
            self.node(id)?;
            self.emit(Event::State(id, state));
            return Ok(());
        }
        if self.state(id)? == state {
            return Ok(());
        }
        if state == NodeState::Disabled {
            self.cancel_detached(id)?;
        }
        let node = self.node_mut(id)?;
        if state == NodeState::Disabled {
            let snapshot: Vec<(String, Value)> = node
                .cache
                .iter()
                .filter(|(_, e)| e.valid)
                .map(|(k, e)| (k.clone(), e.value.clone()))
                .collect();
            node.last_valid.extend(snapshot);
        }
        node.state = state;
        node.dirty = true;
        self.emit(Event::Dirty(id));
        self.mark_downstream_dirty(id);
        Ok(())
    }

    /// Set the state alone ([`Engine::set_state`] also snapshots and
    /// dirties).
    pub fn set_state_quiet(&mut self, id: NodeId, state: NodeState) -> Result<(), EngineError> {
        self.node_mut(id)?.state = state;
        Ok(())
    }

    // ── last-valid values and port defaults ──────────────────────

    fn values_mut(&mut self, id: NodeId, which: NodeValues) -> Result<&mut ValueMap, EngineError> {
        let node = self.node_mut(id)?;
        Ok(match which {
            NodeValues::LastValid => &mut node.last_valid,
            NodeValues::PortDefaults => &mut node.port_defaults,
        })
    }

    /// The last-valid values or port defaults, in insertion order.
    pub fn values(&self, id: NodeId, which: NodeValues) -> Result<&ValueMap, EngineError> {
        let node = self.node(id)?;
        Ok(match which {
            NodeValues::LastValid => &node.last_valid,
            NodeValues::PortDefaults => &node.port_defaults,
        })
    }

    pub fn set_value(
        &mut self,
        id: NodeId,
        which: NodeValues,
        port: &str,
        value: Value,
    ) -> Result<(), EngineError> {
        self.values_mut(id, which)?.insert(port.to_string(), value);
        Ok(())
    }

    pub fn remove_value(
        &mut self,
        id: NodeId,
        which: NodeValues,
        port: &str,
    ) -> Result<Option<Value>, EngineError> {
        Ok(self.values_mut(id, which)?.shift_remove(port))
    }

    pub fn clear_values(&mut self, id: NodeId, which: NodeValues) -> Result<(), EngineError> {
        self.values_mut(id, which)?.clear();
        Ok(())
    }

    // ── main-thread hooks: actions and on_finished (C2) ──────────

    /// Whether the control `name` takes edits and presses.
    pub fn is_enabled(&self, id: NodeId, name: &str) -> Result<bool, EngineError> {
        self.node(id)?
            .params
            .get(name)
            .map(|p| p.enabled)
            .ok_or_else(|| EngineError::NoParam(id, name.into()))
    }

    /// Enable or grey out the control `name` (`ui.set_enabled`).
    pub fn set_enabled(&mut self, id: NodeId, name: &str, enabled: bool) -> Result<(), EngineError> {
        let param =
            self.node_mut(id)?.params.get_mut(name).ok_or_else(|| EngineError::NoParam(id, name.into()))?;
        if param.enabled != enabled {
            param.enabled = enabled;
            self.emit(Event::Ui(id, name.to_string()));
        }
        Ok(())
    }

    /// The activity indicator a hook set (`ui.set_busy`).
    pub fn activity(&self, id: NodeId) -> Result<bool, EngineError> {
        Ok(self.node(id)?.activity)
    }

    /// The action names of the node, in declaration order.
    pub fn actions(&self, id: NodeId) -> Result<Vec<String>, EngineError> {
        Ok(self
            .node(id)?
            .params
            .iter()
            .filter(|(_, p)| p.role == Role::Action)
            .map(|(n, _)| n.clone())
            .collect())
    }

    /// What a hook of the node sees: its control values and its cache.
    pub(super) fn ui_for(&self, id: NodeId) -> Ui {
        let node = self.n(id);
        let params = node.params.iter().map(|(n, p)| (n.clone(), p.value.clone())).collect();
        let cached = node.cache.iter().map(|(n, e)| (n.clone(), e.value.clone())).collect();
        Ui::new(params, cached)
    }

    /// Run the handler of action `name` and return what it asked, not yet
    /// applied, with the error it raised, if any (what it asked before
    /// raising stands, as in Python). Refused for a disabled action. The
    /// hooks run while a job holds the kernel too.
    pub fn run_action(
        &mut self,
        id: NodeId,
        name: &str,
    ) -> Result<(Vec<UiEffect>, Option<KernelError>), EngineError> {
        let node = self.node(id)?;
        match node.params.get(name) {
            Some(p) if p.role == Role::Action => {
                if !p.enabled {
                    return Err(EngineError::Disabled(id, name.into()));
                }
            }
            _ => return Err(EngineError::NoParam(id, name.into())),
        }
        let Some(hooks) = node.hooks.clone() else {
            return Ok((Vec::new(), Some(KernelError::new(format!("node has no handler for {name:?}")))));
        };
        let mut ui = self.ui_for(id);
        let error = hooks.on_action(name, &mut ui).err();
        Ok((ui.into_effects(), error))
    }

    /// Press the action `name`: run its handler and apply what it asked.
    pub fn press(&mut self, id: NodeId, name: &str) -> Result<(), EngineError> {
        let (effects, error) = self.run_action(id, name)?;
        self.apply_ui(id, effects)?;
        match error {
            Some(error) => Err(EngineError::Hook { node: id, name: name.into(), error }),
            None => Ok(()),
        }
    }

    /// Apply what a hook asked, in order:
    /// * `display` shows a value (`Event::Display`);
    /// * `set` is an edit of the control (`set_param`: dirties);
    /// * `set_enabled` / `set_label` change the control (`Event::Ui`);
    /// * `set_busy` sets the activity indicator (`Event::Activity`);
    /// * `pulse` wakes the nodes wired to that output (see [`Engine::pulse`]);
    /// * `execute` runs the node now, or, on a host-driven engine, asks its
    ///   host to (`Event::Execute`). Asked while the node computes (from
    ///   `on_finished`) it only marks the node dirty, as in Python, where
    ///   the evaluation guard turns the nested run away.
    ///
    /// A control that does not exist is skipped, but for `set`, whose
    /// error is returned after the rest is applied.
    pub fn apply_ui(&mut self, id: NodeId, effects: Vec<UiEffect>) -> Result<(), EngineError> {
        self.node(id)?;
        let mut first_error = None;
        for effect in effects {
            if !self.contains(id) {
                break;
            }
            match effect {
                UiEffect::Display(name, value) => {
                    self.n_mut(id).displays.insert(name.clone(), value);
                    self.emit(Event::Display(id, name));
                }
                UiEffect::Set(name, value) => {
                    if let Err(e) = self.set_param(id, &name, value) {
                        first_error.get_or_insert(e);
                    }
                }
                UiEffect::Enabled(name, enabled) => {
                    let _ = self.set_enabled(id, &name, enabled);
                }
                UiEffect::Label(name, text) => {
                    if let Some(p) = self.n_mut(id).params.get_mut(&name) {
                        if p.role == Role::Action {
                            p.value = Value::str(&text);
                            self.emit(Event::Ui(id, name));
                        }
                    }
                }
                UiEffect::Busy(busy) => {
                    let node = self.n_mut(id);
                    if node.activity != busy {
                        node.activity = busy;
                        self.emit(Event::Activity(id));
                    }
                }
                UiEffect::Execute => self.wake(id)?,
                UiEffect::Pulse(port, payload) => self.pulse_with(id, &port, &payload)?,
                UiEffect::Stream(port, value) => {
                    self.n_mut(id).streams.push((port.clone(), value.clone()));
                    self.forward_stream(id, &port, &value);
                }
            }
        }
        first_error.map_or(Ok(()), Err)
    }
}
