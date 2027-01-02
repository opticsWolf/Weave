// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! A plugin kind's kernel: the engine's [`Kernel`] over a [`Backend`].
//!
//! Every provider of this crate (WASM, native library, child process)
//! runs kernels the same way: the engine's gathered inputs are split into
//! the kind's input ports and its parameters (a JSON object), handed to the
//! backend with the node's saved state, and the outputs come back as the
//! engine's values. Arrays cross as [`weave_array::Array`] on both sides,
//! so a native library reads them in place.
//!
//! **State.** A plugin kernel's saved state is text the kernel sets
//! (`set-state`), tagged with the state api it was saved under:
//! `{"api": 2, "state": "<text>"}` in the session. When a node gets a
//! kernel whose api is newer (a reload, a load of an old session), the
//! state is migrated through the kernel's own `migrate` first
//! ([`Kernel::adopt`]); a migration that fails keeps the old kernel.

use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use indexmap::IndexMap;
use serde_json::Value as Json;
use weave_core::declaration::{ControlDecl, Declaration, PortDecl};
use weave_core::node::{Context, Hooks, Kernel, KernelError, KernelOutput, Shape, Ui};
use weave_core::{Value, ValueMap};
use weave_protocol::{HookKind, UiEffect as SdkUiEffect, Value as Sdk};

use crate::backend::{Backend, ComputeReply, LiveCompute};
use weave_core::budget;

/// An engine value as the contract's value.
pub fn to_sdk(v: &Value) -> Result<Sdk, String> {
    Ok(match v {
        Value::None => Sdk::None,
        Value::Bool(b) => Sdk::Bool(*b),
        Value::Int(i) => Sdk::Int(*i),
        Value::Float(f) => Sdk::Float(*f),
        Value::Str(s) => Sdk::Text(s.to_string()),
        Value::Array(a) => Sdk::Array((**a).clone()),
        Value::Opaque(_) => match v.native() {
            Value::Opaque(o) => {
                return Err(format!("a host object ({}) cannot go to a plugin kernel", o.type_name()));
            }
            native => return to_sdk(&native),
        },
        other => Sdk::Json(other.to_json().ok_or("a value with no JSON form")?),
    })
}

/// A value for a port of *datatype*: an `ndarray` port gets a list of
/// numbers (what a constant or a Python list holds) as an array, so every
/// guest reads arrays the same way whatever made them.
fn as_port_type(v: Sdk, datatype: &str) -> Sdk {
    if !datatype.eq_ignore_ascii_case("ndarray") {
        return v;
    }
    match &v {
        Sdk::Json(serde_json::Value::Array(_)) => {
            match <weave_array::Array as weave_protocol::FromValue>::from_value(&v) {
                Ok(a) => Sdk::Array(a),
                Err(_) => v,
            }
        }
        _ => v,
    }
}

/// A list of numbers, or a rectangular list of such lists, as a float
/// array; anything else is `None` (and goes the general way).
fn numeric_list(value: &Value) -> Option<weave_array::Array> {
    // Every number sits at one depth, under lists of one length per depth.
    fn walk(
        v: &Value,
        depth: usize,
        shape: &mut Vec<usize>,
        leaf: &mut Option<usize>,
        flat: &mut Vec<f64>,
    ) -> Option<()> {
        let x = match v {
            Value::List(items) => {
                if leaf.is_some_and(|d| depth >= d) {
                    return None;
                }
                if shape.len() == depth {
                    shape.push(items.len());
                } else if shape[depth] != items.len() {
                    return None;
                }
                return items.iter().try_for_each(|x| walk(x, depth + 1, shape, leaf, flat));
            }
            Value::Float(f) => *f,
            Value::Int(i) => *i as f64,
            _ => return None,
        };
        match *leaf {
            None if depth == shape.len() => *leaf = Some(depth),
            Some(d) if d == depth => {}
            _ => return None,
        }
        flat.push(x);
        Some(())
    }
    let Value::List(items) = value else { return None };
    let (mut shape, mut leaf) = (Vec::new(), None);
    let mut flat = Vec::with_capacity(items.len());
    walk(value, 0, &mut shape, &mut leaf, &mut flat)?;
    if flat.len() != shape.iter().product::<usize>() {
        return None;
    }
    weave_array::Array::from_vec(flat, shape).ok()
}

/// The contract's value as an engine value.
pub fn from_sdk(v: Sdk) -> Value {
    match v {
        Sdk::None => Value::None,
        Sdk::Bool(b) => Value::Bool(b),
        Sdk::Int(i) => Value::Int(i),
        Sdk::Float(f) => Value::Float(f),
        Sdk::Text(s) => Value::str(s),
        Sdk::Json(j) => Value::from_json(&j),
        Sdk::Array(a) => Value::Array(Arc::new(a)),
    }
}

struct EngineHost<'a> {
    ctx: &'a mut Context,
    state: &'a mut Option<String>,
    pulses: &'a Mutex<Vec<String>>,
}

impl weave_protocol::Host for EngineHost<'_> {
    fn status(&mut self, text: &str) {
        self.ctx.display("status", Value::str(text));
    }
    fn progress(&mut self, done: f32) {
        self.ctx.progress((done.clamp(0.0, 1.0) * 100.0).round() as i32);
    }
    fn progress_labeled(&mut self, done: f32, message: Option<&str>) {
        if let Some(msg) = message.filter(|s| !s.is_empty()) {
            self.ctx.display("status", Value::str(msg));
        }
        self.ctx.progress((done.clamp(0.0, 1.0) * 100.0).round() as i32);
    }
    fn cancelled(&self) -> bool {
        self.ctx.is_cancelled()
    }
    fn set_state(&mut self, state: &str) {
        *self.state = Some(state.to_string());
    }
    fn display(&mut self, name: &str, value: &Sdk) {
        self.ctx.display(name, from_sdk(value.clone()));
    }
    fn stream(&mut self, port: &str, value: &Sdk) {
        self.ctx.stream(port, from_sdk(value.clone()));
    }
    fn pulse(&mut self, port: &str) {
        self.pulses.lock().unwrap_or_else(|e| e.into_inner()).push(port.to_string());
    }
}

/// Splice a guest's `Structure` JSON (`{"inputs", "outputs", "controls"}`)
/// into a static `Declaration`, recompute control binding roles, and validate
/// invariants before returning the merged `Declaration`.
pub(crate) fn splice_structure(decl: &Declaration, structure: &Json) -> Result<Declaration, String> {
    let parse_ports = |key: &str| -> Result<Vec<PortDecl>, String> {
        match structure.get(key) {
            None | Some(Json::Null) => Ok(Vec::new()),
            Some(v) => serde_json::from_value(v.clone()).map_err(|e| format!("structure.{key}: {e}")),
        }
    };
    let dyn_inputs = parse_ports("inputs")?;
    let dyn_outputs = parse_ports("outputs")?;
    let dyn_controls: Vec<ControlDecl> = match structure.get("controls") {
        None | Some(Json::Null) => Vec::new(),
        Some(v) => serde_json::from_value(v.clone()).map_err(|e| format!("structure.controls: {e}"))?,
    };

    let mut merged = decl.clone();
    merged.inputs.extend(dyn_inputs);
    merged.outputs.extend(dyn_outputs);

    let mut controls = Vec::with_capacity(decl.controls.len() + dyn_controls.len());
    let mut placed = false;
    for c in &decl.controls {
        if c.kind == "dynamic" {
            controls.extend(dyn_controls.clone());
            placed = true;
        } else {
            controls.push(c.clone());
        }
    }
    if !placed {
        controls.extend(dyn_controls);
    }

    let in_names: HashSet<&str> = merged.inputs.iter().map(|p| p.name.as_str()).collect();
    for c in &mut controls {
        if c.is_layout() {
            continue;
        }
        if c.kind == "action" || c.role.as_deref() == Some("ACTION") {
            c.role = Some("ACTION".into());
        } else if !c.is_value() {
            c.role = Some("DISPLAY".into());
        } else if let Some(name) = c.name.as_deref() {
            c.role = Some(if in_names.contains(name) { "BIDIRECTIONAL" } else { "INTERNAL" }.into());
        }
    }
    merged.controls = controls;

    if let Err(errs) = merged.validate() {
        return Err(errs.join("; "));
    }

    let mut seen_in = HashSet::new();
    for p in &merged.inputs {
        if !seen_in.insert(p.name.as_str()) {
            return Err(format!("duplicate input name {:?}", p.name));
        }
    }
    let mut seen_out = HashSet::new();
    for p in &merged.outputs {
        if !seen_out.insert(p.name.as_str()) {
            return Err(format!("duplicate output name {:?}", p.name));
        }
    }
    let mut seen_ctrl = HashSet::new();
    for c in &merged.controls {
        if let Some(name) = c.name.as_deref() {
            if !seen_ctrl.insert(name) {
                return Err(format!("duplicate control name {name:?}"));
            }
            if seen_out.contains(name) {
                return Err(format!("control {name:?} shares its name with an output"));
            }
            if !c.is_value() && seen_in.contains(name) {
                return Err(format!("non-value control {name:?} shares its name with an input"));
            }
        }
    }

    Ok(merged)
}

fn apply_sdk_effect(ui: &mut Ui, eff: SdkUiEffect) {
    match eff {
        SdkUiEffect::Execute => ui.execute(),
        SdkUiEffect::Display(n, v) => ui.display(&n, from_sdk(v)),
        SdkUiEffect::Set(n, v) => ui.set(&n, from_sdk(v)),
        SdkUiEffect::Enabled(n, b) => ui.set_enabled(&n, b),
        SdkUiEffect::Label(n, t) => ui.set_label(&n, &t),
        SdkUiEffect::Busy(b) => ui.set_busy(b),
        SdkUiEffect::Pulse(p, v) => ui.pulse(&p, from_sdk(v)),
    }
}

/// The controls' current values, and the outputs' cached ones, as the
/// contract's `on-action` and `on-finished` take them.
type UiValues = (serde_json::Map<String, Json>, Vec<(String, Sdk)>);

/// The parameter a service plugin gets the node's document uid in
/// ([`Backend::wants_uid`]). No control can have this name.
pub const UID_PARAM: &str = "$uid";

/// The optional display title a service plugin gets beside `$uid`, when the
/// node has one. Display text only: never a key, saved state or dirty flag.
pub const TITLE_PARAM: &str = "$title";

/// Add the node's document uid and its display title to *params* for a
/// backend that wants the uid.
fn tell_uid(
    backend: &dyn Backend,
    uid: &Mutex<String>,
    title: &Mutex<String>,
    params: &mut serde_json::Map<String, Json>,
) {
    let uid = uid.lock().unwrap_or_else(|e| e.into_inner());
    if backend.wants_uid() && !uid.is_empty() {
        params.insert(UID_PARAM.to_string(), Json::String(uid.clone()));
        let title = title.lock().unwrap_or_else(|e| e.into_inner());
        if !title.is_empty() {
            params.insert(TITLE_PARAM.to_string(), Json::String(title.clone()));
        }
    }
}

struct PluginHooks {
    backend: Arc<dyn Backend>,
    decl: Arc<Declaration>,
    kind: String,
    resident: bool,
    instance: u64,
    uid: Arc<Mutex<String>>,
    title: Arc<Mutex<String>>,
    state: Arc<Mutex<Option<String>>>,
    live_ports: Arc<RwLock<Vec<(String, String)>>>,
    live_outputs: Arc<RwLock<Vec<String>>>,
    live_controls: Arc<RwLock<Vec<String>>>,
    compute_pulses: Arc<Mutex<Vec<String>>>,
}

impl PluginHooks {
    fn gather_ui(&self, ui: &Ui) -> Result<UiValues, KernelError> {
        let mut params = serde_json::Map::new();
        for name in self.live_controls.read().unwrap_or_else(|e| e.into_inner()).iter() {
            if let Some(j) = ui.get(name).native().to_json() {
                params.insert(name.clone(), j);
            }
        }
        let mut cached = Vec::new();
        for name in self.live_outputs.read().unwrap_or_else(|e| e.into_inner()).iter() {
            let v =
                to_sdk(&ui.cached(name)).map_err(|e| KernelError::new(format!("cached {name:?}: {e}")))?;
            cached.push((name.clone(), v));
        }
        Ok((params, cached))
    }

    /// Run *hook* on the plugin with the UI's controls as its parameters and
    /// its live outputs as the cached values, then apply what it returns.
    fn run_hook(&self, hook: HookKind<'_>, ui: &mut Ui) -> Result<(), KernelError> {
        let (mut params, cached) = self.gather_ui(ui)?;
        tell_uid(&*self.backend, &self.uid, &self.title, &mut params);
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let inst = self.resident.then_some(self.instance);
        let outcome =
            self.backend.on_hook(&self.kind, inst, hook, params, cached, state).map_err(KernelError::new)?;
        if let Some(new_state) = outcome.state {
            *self.state.lock().unwrap_or_else(|e| e.into_inner()) = Some(new_state);
        }
        for eff in outcome.effects {
            apply_sdk_effect(ui, eff);
        }
        Ok(())
    }
}

impl Hooks for PluginHooks {
    fn on_action(&self, name: &str, ui: &mut Ui) -> Result<(), KernelError> {
        self.run_hook(HookKind::Action(name), ui)
    }

    fn on_finished(&self, ui: &mut Ui) -> Result<(), KernelError> {
        let pulses = std::mem::take(&mut *self.compute_pulses.lock().unwrap_or_else(|e| e.into_inner()));
        for port in pulses {
            ui.pulse(&port, Value::Bool(true));
        }
        if !self.backend.supports_hooks() {
            return Ok(());
        }
        self.run_hook(HookKind::Finished, ui)
    }

    fn wants_finished(&self) -> bool {
        self.backend.supports_hooks()
            || !self.compute_pulses.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
    }

    fn facts(&self, values: &ValueMap) -> Result<Value, KernelError> {
        let mut pairs = Vec::with_capacity(values.len());
        for (name, val) in values.iter() {
            let sdk = to_sdk(val).map_err(|e| KernelError::new(format!("facts {name:?}: {e}")))?;
            pairs.push((name.clone(), sdk));
        }
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let json = self.backend.facts(&self.kind, pairs, state).map_err(KernelError::new)?;
        Ok(Value::from_json(&json))
    }

    fn shape(&self, facts: &Value) -> Result<Shape, KernelError> {
        let facts_json = facts.to_json().unwrap_or(Json::Null);
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let structure_json =
            self.backend.structure(&self.kind, &facts_json, state).map_err(KernelError::new)?;
        let merged = splice_structure(&self.decl, &structure_json).map_err(KernelError::new)?;
        let new_ports: Vec<(String, String)> =
            merged.inputs.iter().map(|p| (p.name.clone(), p.datatype.clone())).collect();
        let new_outputs: Vec<String> = merged.outputs.iter().map(|p| p.name.clone()).collect();
        let new_controls: Vec<String> = merged.controls.iter().filter_map(|c| c.name.clone()).collect();
        let spec = merged.to_spec();
        *self.live_ports.write().unwrap_or_else(|e| e.into_inner()) = new_ports;
        *self.live_outputs.write().unwrap_or_else(|e| e.into_inner()) = new_outputs;
        *self.live_controls.write().unwrap_or_else(|e| e.into_inner()) = new_controls;
        Ok(Shape { inputs: spec.inputs, outputs: spec.outputs, params: spec.params })
    }
}

/// The kernel of one node of a plugin kind.
pub struct PluginKernel {
    backend: Arc<dyn Backend>,
    decl: Option<Arc<Declaration>>,
    kind: String,
    resident: bool,
    /// The kind's input ports and their types: the rest of the gathered
    /// values are parameters.
    live_ports: Arc<RwLock<Vec<(String, String)>>>,
    live_outputs: Arc<RwLock<Vec<String>>>,
    live_controls: Arc<RwLock<Vec<String>>>,
    state_api: u32,
    state: Arc<Mutex<Option<String>>>,
    /// State of another api that could not be migrated (kept, so saving
    /// the node writes it back unchanged), and why.
    stale: Option<(u32, String, String)>,
    /// This node's number for the backend ([`Backend::compute_for`]): a
    /// resident kind keeps one live instance per number until the kernel
    /// is dropped.
    instance: u64,
    /// The node's document uid ([`Kernel::placed`]), shared with its hooks.
    uid: Arc<Mutex<String>>,
    /// The node's display title ([`Kernel::titled`]), shared with its hooks.
    title: Arc<Mutex<String>>,
    /// Pulses emitted via `ctx.pulse(...)` during `compute()`, drained by
    /// `PluginHooks::on_finished`.
    compute_pulses: Arc<Mutex<Vec<String>>>,
}

/// The next [`PluginKernel::instance`].
static NEXT_INSTANCE: AtomicU64 = AtomicU64::new(1);

impl PluginKernel {
    pub fn from_declaration(backend: Arc<dyn Backend>, decl: Arc<Declaration>) -> Self {
        Self::from_declarations(backend, decl, None)
    }

    pub fn from_declarations(
        backend: Arc<dyn Backend>,
        decl: Arc<Declaration>,
        initial: Option<&Declaration>,
    ) -> Self {
        let active = initial.unwrap_or(decl.as_ref());
        let ports = active.inputs.iter().map(|p| (p.name.clone(), p.datatype.clone())).collect();
        let outputs = active.outputs.iter().map(|p| p.name.clone()).collect();
        let controls = active.controls.iter().filter_map(|c| c.name.clone()).collect();
        let state_api = decl.state.api.max(0) as u32;
        PluginKernel {
            backend,
            kind: decl.kind.clone(),
            resident: decl.resident,
            decl: Some(decl),
            live_ports: Arc::new(RwLock::new(ports)),
            live_outputs: Arc::new(RwLock::new(outputs)),
            live_controls: Arc::new(RwLock::new(controls)),
            state_api,
            state: Arc::new(Mutex::new(None)),
            stale: None,
            instance: NEXT_INSTANCE.fetch_add(1, Ordering::Relaxed),
            uid: Arc::new(Mutex::new(String::new())),
            title: Arc::new(Mutex::new(String::new())),
            compute_pulses: Arc::new(Mutex::new(Vec::new())),
        }
    }

    pub fn new(backend: Arc<dyn Backend>, kind: &str, ports: Vec<(String, String)>, state_api: u32) -> Self {
        PluginKernel {
            backend,
            decl: None,
            kind: kind.to_string(),
            resident: false,
            live_ports: Arc::new(RwLock::new(ports)),
            live_outputs: Arc::new(RwLock::new(Vec::new())),
            live_controls: Arc::new(RwLock::new(Vec::new())),
            state_api,
            state: Arc::new(Mutex::new(None)),
            stale: None,
            instance: NEXT_INSTANCE.fetch_add(1, Ordering::Relaxed),
            uid: Arc::new(Mutex::new(String::new())),
            title: Arc::new(Mutex::new(String::new())),
            compute_pulses: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// This node's number for the backend.
    pub fn instance(&self) -> u64 {
        self.instance
    }

    /// The text state the kernel holds.
    pub fn state_text(&self) -> Option<String> {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn take_saved(&mut self, saved: &Value) -> Result<(), KernelError> {
        let (api, text) = match saved {
            Value::None => {
                *self.state.lock().unwrap_or_else(|e| e.into_inner()) = None;
                self.stale = None;
                return Ok(());
            }
            // The Qt canvas's record of the node (its `state_api`, and its
            // `get_state()` as an object), as a session the Qt app saved
            // holds: no plugin state, as the parameters and layout are in
            // the document part.
            Value::Map(m) if !m.contains_key("api") && m.contains_key("state_api") => {
                *self.state.lock().unwrap_or_else(|e| e.into_inner()) = None;
                self.stale = None;
                return Ok(());
            }
            Value::Map(m) => {
                let api = m.get("api").and_then(Value::as_f64).map(|a| a as u32);
                let text = match m.get("state") {
                    Some(Value::Str(s)) => Some(s.to_string()),
                    Some(Value::None) | None => None,
                    Some(other) => other.to_json().map(|j| j.to_string()),
                };
                match (api, text) {
                    (Some(api), Some(text)) => (api, text),
                    (Some(_), None) => {
                        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = None;
                        return Ok(());
                    }
                    _ => return Err(KernelError::new("saved plugin state is {\"api\": n, \"state\": text}")),
                }
            }
            // A bare text is state of the kernel's own api.
            Value::Str(s) => (self.state_api, s.to_string()),
            other => return Err(KernelError::new(format!("saved plugin state is not text: {other:?}"))),
        };
        if api == self.state_api {
            *self.state.lock().unwrap_or_else(|e| e.into_inner()) = Some(text);
            self.stale = None;
            return Ok(());
        }
        match self.backend.migrate(&self.kind, api, &text) {
            Ok(migrated) => {
                *self.state.lock().unwrap_or_else(|e| e.into_inner()) = Some(migrated);
                self.stale = None;
                Ok(())
            }
            Err(e) => Err(KernelError::new(format!(
                "{}: state api {api} does not migrate to {}: {e}",
                self.kind, self.state_api
            ))),
        }
    }
}

impl Kernel for PluginKernel {
    fn reloads(&self) -> bool {
        true
    }

    fn placed(&mut self, uid: &str) {
        *self.uid.lock().unwrap_or_else(|e| e.into_inner()) = uid.to_string();
    }

    fn titled(&mut self, title: &str) {
        *self.title.lock().unwrap_or_else(|e| e.into_inner()) = title.to_string();
    }

    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        if !self.backend.supports_hooks() {
            return None;
        }
        let decl = self.decl.clone()?;
        Some(Arc::new(PluginHooks {
            backend: self.backend.clone(),
            decl,
            kind: self.kind.clone(),
            resident: self.resident,
            instance: self.instance,
            uid: self.uid.clone(),
            title: self.title.clone(),
            state: self.state.clone(),
            live_ports: self.live_ports.clone(),
            live_outputs: self.live_outputs.clone(),
            live_controls: self.live_controls.clone(),
            compute_pulses: self.compute_pulses.clone(),
        }))
    }

    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if let Some((api, _, why)) = &self.stale {
            return Err(KernelError::new(format!("the saved state (api {api}) is not readable: {why}")));
        }
        self.compute_pulses.lock().unwrap_or_else(|e| e.into_inner()).clear();
        let port_defs = self.live_ports.read().unwrap_or_else(|e| e.into_inner()).clone();
        let mut ports = Vec::with_capacity(port_defs.len());
        let mut params = serde_json::Map::new();
        for (name, value) in inputs.iter() {
            match port_defs.iter().find(|(p, _)| p == name) {
                Some((_, datatype)) => {
                    // A list of numbers for an array port goes as an array,
                    // straight (not by way of JSON: a long signal costs a
                    // JSON tree per compute otherwise).
                    let direct =
                        if datatype.eq_ignore_ascii_case("ndarray") { numeric_list(value) } else { None };
                    let v = match direct {
                        Some(a) => Sdk::Array(a),
                        None => {
                            let v = to_sdk(value)
                                .map_err(|e| KernelError::new(format!("input {name:?}: {e}")))?;
                            as_port_type(v, datatype)
                        }
                    };
                    ports.push((name.clone(), v));
                }
                None => {
                    if let Some(j) = value.native().to_json() {
                        params.insert(name.clone(), j);
                    }
                }
            }
        }
        for (p, _) in &port_defs {
            if !ports.iter().any(|(n, _)| n == p) {
                ports.push((p.clone(), Sdk::None));
            }
        }
        tell_uid(&*self.backend, &self.uid, &self.title, &mut params);
        let _reserved = budget::reserve(self.backend.threads());
        let initial_state = self.state.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let mut state = initial_state.clone();
        let result = {
            let live = ctx.live_handle();
            let mut host = EngineHost { ctx, state: &mut state, pulses: &self.compute_pulses };
            let call = LiveCompute {
                instance: self.instance,
                kind: &self.kind,
                inputs: ports,
                params,
                state: initial_state,
                live,
            };
            self.backend.compute_live(call, &mut host)
        };
        // State set before a failure is kept: the kernel said so.
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = state;
        let ComputeReply::Outputs(outputs) = result.map_err(KernelError::new)? else {
            return Ok(KernelOutput::Detached { token: self.instance.to_string() });
        };
        let mut map: ValueMap = IndexMap::new();
        for (name, value) in outputs {
            map.insert(name, from_sdk(value));
        }
        Ok(KernelOutput::Map(map))
    }

    fn cancel_detached(&mut self, _token: &str) {
        self.backend.cancel_detached(self.instance);
    }

    fn get_state(&self) -> Value {
        if let Some((api, text, _)) = &self.stale {
            return state_value(*api, Some(text));
        }
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        match &*guard {
            None => Value::None,
            Some(text) => state_value(self.state_api, Some(text)),
        }
    }

    fn set_state(&mut self, saved: &Value) {
        if let Err(e) = self.take_saved(saved) {
            // Keep what was saved, to write it back; computing reports it.
            let (api, text) = match saved {
                Value::Map(m) => (
                    m.get("api").and_then(Value::as_f64).unwrap_or(0.0) as u32,
                    m.get("state")
                        .map(|s| match s {
                            Value::Str(s) => s.to_string(),
                            other => other.to_json().map(|j| j.to_string()).unwrap_or_default(),
                        })
                        .unwrap_or_default(),
                ),
                other => (0, other.to_json().map(|j: Json| j.to_string()).unwrap_or_default()),
            };
            self.stale = Some((api, text, e.message));
        }
    }

    fn adopt(&mut self, previous: &Value) -> Result<(), KernelError> {
        self.take_saved(previous)
    }
}

impl Drop for PluginKernel {
    fn drop(&mut self) {
        self.backend.release(self.instance);
    }
}

fn state_value(api: u32, text: Option<&String>) -> Value {
    let mut m = IndexMap::new();
    m.insert("api".to_string(), Value::Int(api as i64));
    m.insert("state".to_string(), text.map(Value::str).unwrap_or_default());
    Value::map(m)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(x: f64) -> Value {
        Value::Float(x)
    }

    struct NoBackend;
    impl Backend for NoBackend {
        fn describe(&self) -> String {
            "none".into()
        }
        fn revision(&self) -> &str {
            "weave-node 2.0"
        }
        fn declarations(&self) -> &[weave_core::declaration::Declaration] {
            &[]
        }
        fn compute(
            &self,
            _: &str,
            _: Vec<(String, Sdk)>,
            _: serde_json::Map<String, Json>,
            _: Option<String>,
            _: &mut dyn weave_protocol::Host,
        ) -> Result<Vec<(String, Sdk)>, String> {
            Err("no backend".into())
        }
        fn migrate(&self, _: &str, _: u32, _: &str) -> Result<String, String> {
            Err("no migration".into())
        }
        fn threads(&self) -> usize {
            1
        }
    }

    fn kernel() -> PluginKernel {
        PluginKernel::new(Arc::new(NoBackend), "Gain", vec![("x".into(), "float".into())], 1)
    }

    struct UidBackend;
    impl Backend for UidBackend {
        fn describe(&self) -> String {
            "uid".into()
        }
        fn revision(&self) -> &str {
            "weave-node 2.0"
        }
        fn declarations(&self) -> &[weave_core::declaration::Declaration] {
            &[]
        }
        fn compute(
            &self,
            _: &str,
            _: Vec<(String, Sdk)>,
            _: serde_json::Map<String, Json>,
            _: Option<String>,
            _: &mut dyn weave_protocol::Host,
        ) -> Result<Vec<(String, Sdk)>, String> {
            Ok(Vec::new())
        }
        fn wants_uid(&self) -> bool {
            true
        }
        fn migrate(&self, _: &str, _: u32, _: &str) -> Result<String, String> {
            Err("no migration".into())
        }
        fn threads(&self) -> usize {
            1
        }
    }

    #[test]
    fn title_travels_beside_uid_only_and_never_in_state() {
        let (uid, title) = (Mutex::new(String::new()), Mutex::new(String::new()));
        let backend = UidBackend;
        let mut params = serde_json::Map::new();
        // No uid yet: neither is sent.
        *title.lock().unwrap() = "Research team".into();
        tell_uid(&backend, &uid, &title, &mut params);
        assert!(params.is_empty());
        // With a uid: both `$uid` and `$title`.
        *uid.lock().unwrap() = "node-1".into();
        tell_uid(&backend, &uid, &title, &mut params);
        assert_eq!(params.get(super::UID_PARAM), Some(&Json::String("node-1".into())));
        assert_eq!(params.get(super::TITLE_PARAM), Some(&Json::String("Research team".into())));
        // A backend that does not want a uid gets neither.
        let mut other = serde_json::Map::new();
        tell_uid(&NoBackend, &uid, &title, &mut other);
        assert!(other.is_empty());
        // A kernel keeps the title in memory only: not in state, not saved.
        let mut k = PluginKernel::new(Arc::new(UidBackend), "Gain", Vec::new(), 1);
        k.placed("node-1");
        k.titled("Research team");
        assert_eq!(k.get_state(), Value::None, "the title is not saved in kernel state");
        assert_eq!(*k.title.lock().unwrap(), "Research team");
        k.titled("Renamed");
        assert_eq!(*k.title.lock().unwrap(), "Renamed");
    }

    #[test]
    fn a_qt_canvas_record_is_no_plugin_state_and_its_own_record_is() {
        let record = Value::from_json(&serde_json::json!({
            "class": "Gain", "version": 1, "state_api": 1,
            "state": {"title": "Gain", "widget_data": {"k": 3.0}},
        }));
        let mut k = kernel();
        k.set_state(&record);
        assert!(k.stale.is_none() && k.state_text().is_none(), "a session the Qt app saved opens");
        k.set_state(&state_value(1, Some(&"s".to_string())));
        assert_eq!(k.state_text().as_deref(), Some("s"));
        k.set_state(&Value::from_json(&serde_json::json!({"state": "s"})));
        assert!(k.stale.is_some(), "a record without its api is still refused");
    }

    #[test]
    fn a_list_of_numbers_is_an_array_and_anything_else_is_not() {
        let flat = numeric_list(&Value::list(vec![f(1.0), Value::Int(2), f(3.5)])).unwrap();
        assert_eq!((flat.shape().to_vec(), flat.to_f64()), (vec![3], vec![1.0, 2.0, 3.5]));
        let rows = Value::list(vec![Value::list(vec![f(1.0), f(2.0)]), Value::list(vec![f(3.0), f(4.0)])]);
        let grid = numeric_list(&rows).unwrap();
        assert_eq!((grid.shape().to_vec(), grid.to_f64()), (vec![2, 2], vec![1.0, 2.0, 3.0, 4.0]));
        let ragged = Value::list(vec![Value::list(vec![f(1.0), f(2.0)]), Value::list(vec![f(3.0)])]);
        assert!(numeric_list(&ragged).is_none());
        assert!(numeric_list(&Value::list(vec![f(1.0), Value::str("x")])).is_none());
        assert!(numeric_list(&Value::list(vec![f(1.0), Value::list(vec![f(2.0)])])).is_none());
        assert!(numeric_list(&f(1.0)).is_none(), "a number is not a list");
    }
}
