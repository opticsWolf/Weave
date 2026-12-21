// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The WASM component binding: the `weave:node@2.0` world.
//!
//! [`crate::export!`] implements the world's exports on `wasm32` by
//! calling [`describe`] and [`compute`] here. An input array is read from
//! its blob once (`dtype`, `shape`, `read-values`: one copy into the
//! instance's memory); an output array becomes a blob through its
//! constructor.

#[allow(clippy::all, missing_docs, unused)]
pub mod bindings {
    wit_bindgen::generate!({
        world: "node",
        path: "wit",
        pub_export_macro: true,
        default_bindings_module: "weave_node::wasm::bindings",
        export_macro_name: "export",
    });
}

use std::sync::Arc;

use bindings::weave::node::host;
use bindings::weave::node::types::{
    Blob, Declaration, HookOutcome, Port, UiEffect as WitUiEffect, Value as WitValue,
};
use serde_json::Value as Json;
use weave_array::{Array, Buffer, DType};

use crate::{Ctx, HookKind, Host, Inputs, NodeUi, Plugin, UiEffect, Value};

struct WitHost;

impl Host for WitHost {
    fn status(&mut self, text: &str) {
        host::status(text);
    }
    fn progress(&mut self, done: f32) {
        host::progress(done);
    }
    fn cancelled(&self) -> bool {
        host::cancelled()
    }
    fn set_state(&mut self, state: &str) {
        host::set_state(state);
    }
    fn display(&mut self, name: &str, value: &Value) {
        host::display(name, to_wit(value));
    }
    fn progress_labeled(&mut self, done: f32, message: Option<&str>) {
        host::progress_labeled(done, message);
    }
    fn stream(&mut self, port: &str, value: &Value) {
        host::stream(port, to_wit(value));
    }
    fn pulse(&mut self, port: &str) {
        host::pulse(port);
    }
}

fn ports(list: &Json, with_required: bool) -> Vec<Port> {
    list.as_array()
        .map(|items| {
            items
                .iter()
                .map(|p| Port {
                    name: p["name"].as_str().unwrap_or("").to_string(),
                    datatype: p["type"].as_str().unwrap_or("any").to_string(),
                    required: with_required && p["required"].as_bool().unwrap_or(true),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// `describe`: the 1.0 records, from the full declarations.
pub fn describe(plugin: &Plugin) -> Vec<Declaration> {
    plugin
        .declarations()
        .into_iter()
        .map(|d| Declaration {
            kind: d["kind"].as_str().unwrap_or("").to_string(),
            version: d["meta"]["version"].as_str().unwrap_or(plugin.version).to_string(),
            inputs: ports(&d["ports"]["inputs"], true),
            outputs: ports(&d["ports"]["outputs"], false),
            params_schema: d["controls"].to_string(),
            state_api: d["state"]["api"].as_u64().unwrap_or(2) as u32,
            capabilities: d["capabilities"]
                .as_array()
                .map(|c| c.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
                .unwrap_or_default(),
        })
        .collect()
}

fn from_wit(v: WitValue) -> Result<Value, String> {
    Ok(match v {
        WitValue::None => Value::None,
        WitValue::Boolean(b) => Value::Bool(b),
        WitValue::Int(i) => Value::Int(i),
        WitValue::Float(f) => Value::Float(f),
        WitValue::Text(s) => Value::Text(s),
        WitValue::Json(s) => Value::Json(serde_json::from_str(&s).map_err(|e| format!("json: {e}"))?),
        WitValue::Array(blob) => {
            let dtype =
                DType::from_name(&blob.dtype()).ok_or("an array of a dtype this SDK does not know")?;
            let shape: Vec<usize> = blob.shape().into_iter().map(|n| n as usize).collect();
            let len = (Array::count(&shape) * dtype.size()) as u64;
            let bytes = blob.read_values(0, len);
            Value::Array(Array::new(dtype, shape, Arc::new(Buffer::copy_of(&bytes)), 0).map_err(|e| e.0)?)
        }
    })
}

fn to_wit(v: &Value) -> WitValue {
    match v {
        Value::None => WitValue::None,
        Value::Bool(b) => WitValue::Boolean(*b),
        Value::Int(i) => WitValue::Int(*i),
        Value::Float(f) => WitValue::Float(*f),
        Value::Text(s) => WitValue::Text(s.clone()),
        Value::Json(j) => WitValue::Json(j.to_string()),
        Value::Array(a) => {
            let shape: Vec<u64> = a.shape().iter().map(|n| *n as u64).collect();
            WitValue::Array(Blob::new(a.dtype().name(), &shape, a.bytes()))
        }
    }
}

fn parse_params(params: &str) -> Result<serde_json::Map<String, Json>, String> {
    match serde_json::from_str::<Json>(if params.trim().is_empty() { "{}" } else { params }) {
        Ok(Json::Object(m)) => Ok(m),
        Ok(_) => Err("parameters are a JSON object".into()),
        Err(e) => Err(format!("parameters: {e}")),
    }
}

fn to_wit_outcome(ui: NodeUi) -> HookOutcome {
    let effects = ui
        .effects
        .iter()
        .map(|eff| match eff {
            UiEffect::Execute => WitUiEffect::Execute,
            UiEffect::Display(name, val) => WitUiEffect::Display((name.clone(), to_wit(val))),
            UiEffect::Set(name, val) => WitUiEffect::Set((name.clone(), to_wit(val))),
            UiEffect::Enabled(name, en) => WitUiEffect::Enabled((name.clone(), *en)),
            UiEffect::Label(name, text) => WitUiEffect::Label((name.clone(), text.clone())),
            UiEffect::Busy(b) => WitUiEffect::Busy(*b),
            UiEffect::Pulse(port, val) => WitUiEffect::Pulse((port.clone(), to_wit(val))),
        })
        .collect();
    HookOutcome { effects, state: ui.changed_state().map(str::to_string) }
}

/// `compute`.
pub fn compute(
    plugin: &Plugin,
    kind: String,
    inputs: Vec<(String, WitValue)>,
    params: String,
    state: Option<String>,
) -> Result<Vec<(String, WitValue)>, String> {
    let ports = inputs.into_iter().map(|(n, v)| Ok((n, from_wit(v)?))).collect::<Result<Vec<_>, String>>()?;
    let params = parse_params(&params)?;
    let mut host = WitHost;
    let mut ctx = Ctx::new(&mut host, state);
    let outputs = plugin.compute(&kind, &Inputs::new(ports, params), &mut ctx)?;
    Ok(outputs.0.iter().map(|(n, v)| (n.clone(), to_wit(v))).collect())
}

/// `compute-instance` (1.3).
pub fn compute_instance(
    plugin: &Plugin,
    instance: u64,
    kind: String,
    inputs: Vec<(String, WitValue)>,
    params: String,
    state: Option<String>,
) -> Result<Vec<(String, WitValue)>, String> {
    let ports = inputs.into_iter().map(|(n, v)| Ok((n, from_wit(v)?))).collect::<Result<Vec<_>, String>>()?;
    let params = parse_params(&params)?;
    let mut host = WitHost;
    let outputs = plugin.compute_instance(instance, &kind, &Inputs::new(ports, params), &mut host, state)?;
    Ok(outputs.0.iter().map(|(n, v)| (n.clone(), to_wit(v))).collect())
}

/// `facts` (1.3).
pub fn facts(
    plugin: &Plugin,
    kind: String,
    values: Vec<(String, WitValue)>,
    state: Option<String>,
) -> Result<String, String> {
    let ports = values.into_iter().map(|(n, v)| Ok((n, from_wit(v)?))).collect::<Result<Vec<_>, String>>()?;
    let res = plugin.facts(&kind, &Inputs::structure_values(ports), state.as_deref())?;
    Ok(res.to_string())
}

/// `structure` (1.3).
pub fn structure(
    plugin: &Plugin,
    kind: String,
    facts_json: String,
    state: Option<String>,
) -> Result<String, String> {
    let facts: Json = if facts_json.trim().is_empty() {
        Json::Object(Default::default())
    } else {
        serde_json::from_str(&facts_json).map_err(|e| format!("facts: {e}"))?
    };
    let s = plugin.structure(&kind, &facts, state.as_deref())?;
    Ok(s.to_json().to_string())
}

/// `on-action` and `on-finished` (1.3): the hook is the only difference.
fn hook(
    plugin: &Plugin,
    hook: HookKind<'_>,
    kind: String,
    instance: Option<u64>,
    params: String,
    cached: Vec<(String, WitValue)>,
    state: Option<String>,
) -> Result<HookOutcome, String> {
    let params = parse_params(&params)?;
    let ports = cached.into_iter().map(|(n, v)| Ok((n, from_wit(v)?))).collect::<Result<Vec<_>, String>>()?;
    let ui = plugin.hook(hook, &kind, instance, &Inputs::new(ports, params), state.as_deref())?;
    Ok(to_wit_outcome(ui))
}

/// `on-action` (1.3).
pub fn on_action(
    plugin: &Plugin,
    kind: String,
    instance: Option<u64>,
    action: String,
    params: String,
    cached: Vec<(String, WitValue)>,
    state: Option<String>,
) -> Result<HookOutcome, String> {
    hook(plugin, HookKind::Action(&action), kind, instance, params, cached, state)
}

/// `on-finished` (1.3).
pub fn on_finished(
    plugin: &Plugin,
    kind: String,
    instance: Option<u64>,
    params: String,
    cached: Vec<(String, WitValue)>,
    state: Option<String>,
) -> Result<HookOutcome, String> {
    hook(plugin, HookKind::Finished, kind, instance, params, cached, state)
}
