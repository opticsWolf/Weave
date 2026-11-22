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

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use indexmap::IndexMap;
use serde_json::Value as Json;
use weave_core::node::{Context, Kernel, KernelError, KernelOutput};
use weave_core::{Value, ValueMap};
use weave_node::Value as Sdk;

use crate::backend::Backend;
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
            Value::Opaque(o) => return Err(format!("a host object ({}) cannot go to a plugin kernel", o.type_name())),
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
        Sdk::Json(serde_json::Value::Array(_)) => match <weave_array::Array as weave_node::FromValue>::from_value(&v) {
            Ok(a) => Sdk::Array(a),
            Err(_) => v,
        },
        _ => v,
    }
}

/// A list of numbers, or a rectangular list of such lists, as a float
/// array; anything else is `None` (and goes the general way).
fn numeric_list(value: &Value) -> Option<weave_array::Array> {
    // Every number sits at one depth, under lists of one length per depth.
    fn walk(v: &Value, depth: usize, shape: &mut Vec<usize>, leaf: &mut Option<usize>, flat: &mut Vec<f64>) -> Option<()> {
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
}

impl weave_node::Host for EngineHost<'_> {
    fn status(&mut self, text: &str) {
        self.ctx.display("status", Value::str(text));
    }
    fn progress(&mut self, done: f32) {
        self.ctx.progress((done.clamp(0.0, 1.0) * 100.0).round() as i32);
    }
    fn cancelled(&self) -> bool {
        self.ctx.is_cancelled()
    }
    fn set_state(&mut self, state: &str) {
        *self.state = Some(state.to_string());
    }
}

/// The kernel of one node of a plugin kind.
pub struct PluginKernel {
    backend: Arc<dyn Backend>,
    kind: String,
    /// The kind's input ports and their types: the rest of the gathered
    /// values are parameters.
    ports: Vec<(String, String)>,
    state_api: u32,
    state: Option<String>,
    /// State of another api that could not be migrated (kept, so saving
    /// the node writes it back unchanged), and why.
    stale: Option<(u32, String, String)>,
    /// This node's number for the backend ([`Backend::compute_for`]): a
    /// resident kind keeps one live instance per number until the kernel
    /// is dropped.
    instance: u64,
}

/// The next [`PluginKernel::instance`].
static NEXT_INSTANCE: AtomicU64 = AtomicU64::new(1);

impl PluginKernel {
    pub fn new(backend: Arc<dyn Backend>, kind: &str, ports: Vec<(String, String)>, state_api: u32) -> Self {
        PluginKernel {
            backend,
            kind: kind.to_string(),
            ports,
            state_api,
            state: None,
            stale: None,
            instance: NEXT_INSTANCE.fetch_add(1, Ordering::Relaxed),
        }
    }

    /// This node's number for the backend.
    pub fn instance(&self) -> u64 {
        self.instance
    }

    /// The text state the kernel holds.
    pub fn state_text(&self) -> Option<&str> {
        self.state.as_deref()
    }

    fn take_saved(&mut self, saved: &Value) -> Result<(), KernelError> {
        let (api, text) = match saved {
            Value::None => {
                self.state = None;
                self.stale = None;
                return Ok(());
            }
            // The Qt canvas's record of the node (its `state_api`, and its
            // `get_state()` as an object), as a session the Qt app saved
            // holds: no plugin state, as the parameters and layout are in
            // the document part.
            Value::Map(m) if !m.contains_key("api") && m.contains_key("state_api") => {
                self.state = None;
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
                        self.state = None;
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
            self.state = Some(text);
            self.stale = None;
            return Ok(());
        }
        match self.backend.migrate(&self.kind, api, &text) {
            Ok(migrated) => {
                self.state = Some(migrated);
                self.stale = None;
                Ok(())
            }
            Err(e) => Err(KernelError::new(format!(
                "{}: state api {api} does not migrate to {}: {e}", self.kind, self.state_api))),
        }
    }
}

impl Kernel for PluginKernel {
    fn reloads(&self) -> bool {
        true
    }

    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if let Some((api, _, why)) = &self.stale {
            return Err(KernelError::new(format!("the saved state (api {api}) is not readable: {why}")));
        }
        let mut ports = Vec::with_capacity(self.ports.len());
        let mut params = serde_json::Map::new();
        for (name, value) in inputs.iter() {
            match self.ports.iter().find(|(p, _)| p == name) {
                Some((_, datatype)) => {
                    // A list of numbers for an array port goes as an array,
                    // straight (not by way of JSON: a long signal costs a
                    // JSON tree per compute otherwise).
                    let direct = if datatype.eq_ignore_ascii_case("ndarray") { numeric_list(value) } else { None };
                    let v = match direct {
                        Some(a) => Sdk::Array(a),
                        None => {
                            let v = to_sdk(value).map_err(|e| KernelError::new(format!("input {name:?}: {e}")))?;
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
        for (p, _) in &self.ports {
            if !ports.iter().any(|(n, _)| n == p) {
                ports.push((p.clone(), Sdk::None));
            }
        }
        let _reserved = budget::reserve(self.backend.threads());
        let mut state = self.state.clone();
        let result = {
            let mut host = EngineHost { ctx, state: &mut state };
            self.backend.compute_for(self.instance, &self.kind, ports, params, self.state.clone(), &mut host)
        };
        // State set before a failure is kept: the kernel said so.
        self.state = state;
        let outputs = result.map_err(KernelError::new)?;
        let mut map: ValueMap = IndexMap::new();
        for (name, value) in outputs {
            map.insert(name, from_sdk(value));
        }
        Ok(KernelOutput::Map(map))
    }

    fn get_state(&self) -> Value {
        if let Some((api, text, _)) = &self.stale {
            return state_value(*api, Some(text));
        }
        match &self.state {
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
                    m.get("state").map(|s| match s {
                        Value::Str(s) => s.to_string(),
                        other => other.to_json().map(|j| j.to_string()).unwrap_or_default(),
                    }).unwrap_or_default(),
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
            "weave-node 1.1"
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
            _: &mut dyn weave_node::Host,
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

    #[test]
    fn a_qt_canvas_record_is_no_plugin_state_and_its_own_record_is() {
        let record = Value::from_json(&serde_json::json!({
            "class": "Gain", "version": 1, "state_api": 1,
            "state": {"title": "Gain", "widget_data": {"k": 3.0}},
        }));
        let mut k = kernel();
        k.set_state(&record);
        assert!(k.stale.is_none() && k.state.is_none(), "a session the Qt app saved opens");
        k.set_state(&state_value(1, Some(&"s".to_string())));
        assert_eq!(k.state_text(), Some("s"));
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
