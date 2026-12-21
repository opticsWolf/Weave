// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The parameter store: a node's controls and the values it shows.
//!
//! A node's controls are its `Param`s: role, value, default, whether they
//! persist, whether they take edits and presses, and the recent paths of a path
//! control. Beside them [`ParamStore`] keeps what the node shows and serves
//! besides its cache: displays, streamed chunks, progress, the activity
//! indicator, last-valid values, port defaults and how it serves while
//! disabled, and the control values a reshape parked.
//!
//! Everything here is the node's own storage: no events, no dirtying. An
//! edit's effects (an `Event::Param`, the downstream walk, a reshape) are the
//! [`ShapeSession`]'s and the [`Scheduler`]'s; what a hook asks
//! (`UiEffect`s) is applied by [`Scheduler::apply_ui`].

use super::*;

use crate::node::{ParamSpec, Ui, UiEffect};

/// One node's parameters and the values it shows and serves.
pub(super) struct ParamStore {
    pub(super) params: IndexMap<String, Param>,
    pub(super) displays: ValueMap,
    pub(super) streams: Vec<(String, Value)>,
    pub(super) progress: i32,
    /// The activity indicator a hook set (`ui.set_busy`).
    pub(super) activity: bool,
    pub(super) disabled_behavior: DisabledBehavior,
    pub(super) port_defaults: ValueMap,
    pub(super) last_valid: ValueMap,
    /// Control values a shape change took away, for a later shape that
    /// brings the control back (session memory, never saved).
    pub(super) parked_values: HashMap<String, Value>,
}

impl ParamStore {
    /// The controls `specs` declare, at their defaults; a display starts
    /// out showing its default.
    pub(super) fn from_specs(specs: &[ParamSpec]) -> Self {
        let mut params = IndexMap::new();
        let mut displays = ValueMap::new();
        for p in specs {
            if p.role == Role::Display {
                displays.insert(p.name.clone(), p.default.clone());
            }
            params.insert(
                p.name.clone(),
                Param {
                    role: p.role,
                    value: p.default.clone(),
                    default: p.default.clone(),
                    persist: p.persist,
                    enabled: p.enabled,
                    history: p.history,
                    recent: Vec::new(),
                },
            );
        }
        ParamStore {
            params,
            displays,
            streams: Vec::new(),
            progress: 0,
            activity: false,
            disabled_behavior: DisabledBehavior::UseNone,
            port_defaults: ValueMap::new(),
            last_valid: ValueMap::new(),
            parked_values: HashMap::new(),
        }
    }

    // ── the parameters ───────────────────────────────────────────

    /// The value of `name` (of node `id`, for the error).
    pub(super) fn value(&self, id: NodeId, name: &str) -> Result<Value, EngineError> {
        self.params.get(name).map(|p| p.value.clone()).ok_or_else(|| EngineError::NoParam(id, name.into()))
    }

    fn param_mut(&mut self, id: NodeId, name: &str) -> Result<&mut Param, EngineError> {
        self.params.get_mut(name).ok_or_else(|| EngineError::NoParam(id, name.into()))
    }

    /// Set `name` alone: nothing else hears of it.
    pub(super) fn set_quiet(&mut self, id: NodeId, name: &str, value: Value) -> Result<(), EngineError> {
        self.param_mut(id, name)?.value = value;
        Ok(())
    }

    /// Put `path` first among the recent paths of `name`, keeping as many as
    /// the control keeps (none without a history, or for a blank path).
    pub(super) fn remember(&mut self, id: NodeId, name: &str, path: &str) -> Result<(), EngineError> {
        let param = self.param_mut(id, name)?;
        let path = path.trim();
        if param.history == 0 || path.is_empty() {
            return Ok(());
        }
        param.recent.retain(|p| p != path);
        param.recent.insert(0, path.to_string());
        param.recent.truncate(param.history);
        Ok(())
    }

    /// Replace the recent paths of `name`, cut to what the control keeps.
    pub(super) fn set_recent(
        &mut self,
        id: NodeId,
        name: &str,
        paths: Vec<String>,
    ) -> Result<(), EngineError> {
        let param = self.param_mut(id, name)?;
        param.recent = paths.into_iter().filter(|p| !p.trim().is_empty()).take(param.history).collect();
        Ok(())
    }

    /// Replace the parameters with `(name, role, value)`; a control kept
    /// across the re-sync keeps its enabled flag and recent paths.
    pub(super) fn replace(&mut self, params: Vec<(String, Role, Value)>) {
        let old = &self.params;
        let params = params
            .into_iter()
            .map(|(name, role, value)| {
                let kept = old.get(&name);
                let enabled = kept.is_none_or(|p| p.enabled);
                let (history, recent) = kept.map_or((0, Vec::new()), |p| (p.history, p.recent.clone()));
                (
                    name,
                    Param { role, default: value.clone(), value, persist: false, enabled, history, recent },
                )
            })
            .collect();
        self.params = params;
    }

    /// Whether the control `name` takes edits and presses.
    pub(super) fn is_enabled(&self, id: NodeId, name: &str) -> Result<bool, EngineError> {
        self.params.get(name).map(|p| p.enabled).ok_or_else(|| EngineError::NoParam(id, name.into()))
    }

    /// Enable or grey out `name`; whether that changed anything.
    pub(super) fn set_enabled(&mut self, id: NodeId, name: &str, enabled: bool) -> Result<bool, EngineError> {
        let param = self.param_mut(id, name)?;
        let changed = param.enabled != enabled;
        param.enabled = enabled;
        Ok(changed)
    }

    /// Relabel the action `name` (a control of any other role, or none,
    /// is left alone); whether it did.
    pub(super) fn set_label(&mut self, name: &str, text: &str) -> bool {
        match self.params.get_mut(name) {
            Some(p) if p.role == Role::Action => {
                p.value = Value::str(text);
                true
            }
            _ => false,
        }
    }

    /// Set the activity indicator; whether that changed it.
    pub(super) fn set_activity(&mut self, busy: bool) -> bool {
        let changed = self.activity != busy;
        self.activity = busy;
        changed
    }

    /// The action names, in declaration order.
    pub(super) fn actions(&self) -> Vec<String> {
        self.params.iter().filter(|(_, p)| p.role == Role::Action).map(|(n, _)| n.clone()).collect()
    }

    // ── hooks ────────────────────────────────────────────────────

    /// What a hook of the node sees: its control values and its cache.
    pub(super) fn ui(&self, cache: &IndexMap<String, CacheEntry>) -> Ui {
        let params = self.params.iter().map(|(n, p)| (n.clone(), p.value.clone())).collect();
        let cached = cache.iter().map(|(n, e)| (n.clone(), e.value.clone())).collect();
        Ui::new(params, cached)
    }

    /// Run the handler of action `name` through `hooks` and return what it
    /// asked, not yet applied, with the error it raised, if any. Refused for
    /// a disabled action or one the node does not have.
    pub(super) fn run_action(
        &self,
        id: NodeId,
        name: &str,
        hooks: Option<&Arc<dyn Hooks>>,
        cache: &IndexMap<String, CacheEntry>,
    ) -> Result<(Vec<UiEffect>, Option<KernelError>), EngineError> {
        match self.params.get(name) {
            Some(p) if p.role == Role::Action => {
                if !p.enabled {
                    return Err(EngineError::Disabled(id, name.into()));
                }
            }
            _ => return Err(EngineError::NoParam(id, name.into())),
        }
        let Some(hooks) = hooks else {
            return Ok((Vec::new(), Some(KernelError::new(format!("node has no handler for {name:?}")))));
        };
        let mut ui = self.ui(cache);
        let error = hooks.on_action(name, &mut ui).err();
        Ok((ui.into_effects(), error))
    }

    // ── last-valid values and port defaults ──────────────────────

    pub(super) fn values(&self, which: NodeValues) -> &ValueMap {
        match which {
            NodeValues::LastValid => &self.last_valid,
            NodeValues::PortDefaults => &self.port_defaults,
        }
    }

    pub(super) fn values_mut(&mut self, which: NodeValues) -> &mut ValueMap {
        match which {
            NodeValues::LastValid => &mut self.last_valid,
            NodeValues::PortDefaults => &mut self.port_defaults,
        }
    }

    /// Keep the valid entries of `cache` as the last-valid values.
    pub(super) fn snapshot_valid(&mut self, cache: &IndexMap<String, CacheEntry>) {
        let snapshot = cache.iter().filter(|(_, e)| e.valid).map(|(k, e)| (k.clone(), e.value.clone()));
        self.last_valid.extend(snapshot);
    }

    /// What output `port` of disabled node `id` serves, per its
    /// `DisabledBehavior`.
    pub(super) fn disabled_value(&self, id: NodeId, port: &str) -> Pulled {
        Pulled::Value(match self.disabled_behavior {
            DisabledBehavior::UseLastValid => self.last_valid.get(port).cloned().unwrap_or_default(),
            DisabledBehavior::UseNone => Value::None,
            DisabledBehavior::UseDefault => self.port_defaults.get(port).cloned().unwrap_or_default(),
            DisabledBehavior::PropagateDisabled => {
                return Pulled::Disabled { node: id, port: port.to_string() };
            }
        })
    }

    // ── gathering ────────────────────────────────────────────────

    /// The value of the parameter that backs the unconnected input `name`
    /// (a `BIDIRECTIONAL` / `INPUT` one), if any.
    pub(super) fn backing(&self, name: &str) -> Option<&Value> {
        self.params.get(name).filter(|p| p.role.backs_input()).map(|p| &p.value)
    }

    /// Add the `INTERNAL` parameters to `gathered` under their names, where
    /// the inputs left the name free.
    pub(super) fn add_internals(&self, gathered: &mut ValueMap) {
        for (name, param) in &self.params {
            if param.role == Role::Internal && !gathered.contains_key(name) {
                gathered.insert(name.clone(), param.value.clone());
            }
        }
    }
}
