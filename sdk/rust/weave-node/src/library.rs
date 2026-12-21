// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The native library binding: what [`crate::export!`] exports with the
//! crate's `library` feature, as `weave_node.h` declares it.
//!
//! Every function catches panics, so nothing unwinds into the host, and
//! hands back a [`WeaveResult`] the host frees with `weave_node_release`.

use std::ffi::c_char;
use std::panic::{AssertUnwindSafe, catch_unwind};

use serde_json::{Value as Json, json};

use crate::abi::{self, Packed, WeaveBytes, WeaveHost, WeaveHost13, WeaveNamed, WeaveResult};
use crate::{Ctx, HookKind, Host, Inputs, NodeUi, Plugin, UiEffect, Value};

/// `weave_node_revision`: NUL-terminated, static.
pub fn revision() -> *const c_char {
    static REV: &[u8] = b"weave-node 1.3\0";
    debug_assert_eq!(&REV[..REV.len() - 1], crate::REVISION.as_bytes());
    REV.as_ptr() as *const c_char
}

unsafe fn fail(out: *mut WeaveResult, message: &str) {
    unsafe {
        abi::fill(out, false, Packed::default(), message);
    }
}

fn guard(out: *mut WeaveResult, f: impl FnOnce() -> Result<(Packed, String), String>) {
    let result = catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|e| {
        let what = e
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| e.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "a panic".into());
        Err(format!("panic: {what}"))
    });
    unsafe {
        match result {
            Ok((packed, text)) => abi::fill(out, true, packed, &text),
            Err(message) => fail(out, &message),
        }
    }
}

/// `weave_node_declarations`.
///
/// # Safety
/// `out` must be valid for writes.
pub unsafe fn declarations(plugin: &Plugin, out: *mut WeaveResult) {
    guard(out, || Ok((Packed::default(), plugin.declarations_json())));
}

/// The 1.1 host's callbacks as a [`Host`].
struct CHost<'a>(&'a WeaveHost);

impl Host for CHost<'_> {
    fn status(&mut self, text: &str) {
        if let Some(f) = self.0.status {
            unsafe { f(self.0.ctx, WeaveBytes::of(text.as_bytes())) }
        }
    }
    fn progress(&mut self, done: f32) {
        if let Some(f) = self.0.progress {
            unsafe { f(self.0.ctx, done) }
        }
    }
    fn cancelled(&self) -> bool {
        self.0.cancelled.map(|f| unsafe { f(self.0.ctx) }).unwrap_or(false)
    }
    fn set_state(&mut self, state: &str) {
        if let Some(f) = self.0.set_state {
            unsafe { f(self.0.ctx, WeaveBytes::of(state.as_bytes())) }
        }
    }
}

/// The 1.3 host's callbacks as a [`Host`].
struct CHost13<'a>(&'a WeaveHost13);

impl Host for CHost13<'_> {
    fn status(&mut self, text: &str) {
        if let Some(f) = self.0.base.status {
            unsafe { f(self.0.base.ctx, WeaveBytes::of(text.as_bytes())) }
        }
    }
    fn progress(&mut self, done: f32) {
        if let Some(f) = self.0.base.progress {
            unsafe { f(self.0.base.ctx, done) }
        }
    }
    fn cancelled(&self) -> bool {
        self.0.base.cancelled.map(|f| unsafe { f(self.0.base.ctx) }).unwrap_or(false)
    }
    fn set_state(&mut self, state: &str) {
        if let Some(f) = self.0.base.set_state {
            unsafe { f(self.0.base.ctx, WeaveBytes::of(state.as_bytes())) }
        }
    }
    fn display(&mut self, name: &str, value: &Value) {
        if let Some(f) = self.0.display {
            abi::with_weave_value(value, |wv| unsafe {
                f(self.0.base.ctx, WeaveBytes::of(name.as_bytes()), wv as *mut _)
            });
        }
    }
    fn progress_labeled(&mut self, done: f32, message: Option<&str>) {
        if let Some(f) = self.0.progress_labeled {
            let msg = message.unwrap_or("");
            unsafe { f(self.0.base.ctx, done, WeaveBytes::of(msg.as_bytes())) }
        } else {
            self.progress(done);
        }
    }
    fn stream(&mut self, port: &str, value: &Value) {
        if let Some(f) = self.0.stream {
            abi::with_weave_value(value, |wv| unsafe {
                f(self.0.base.ctx, WeaveBytes::of(port.as_bytes()), wv as *mut _)
            });
        }
    }
    fn pulse(&mut self, port: &str) {
        if let Some(f) = self.0.pulse {
            unsafe { f(self.0.base.ctx, WeaveBytes::of(port.as_bytes())) }
        }
    }
}

fn parse_params(params: WeaveBytes) -> Result<serde_json::Map<String, Json>, String> {
    unsafe {
        match params.text()?.trim() {
            "" => Ok(serde_json::Map::new()),
            text => match serde_json::from_str(text).map_err(|e| format!("parameters: {e}"))? {
                Json::Object(m) => Ok(m),
                _ => Err("parameters are a JSON object".into()),
            },
        }
    }
}

fn encode_hook_outcome(ui: NodeUi) -> Result<(Packed, String), String> {
    let mut packed = Packed::default();
    let mut effects = Vec::with_capacity(ui.effects.len());
    let mut encode_val = |v: &Value| -> Result<Json, String> {
        match v {
            Value::Array(_) => {
                let idx = packed.items.len();
                packed.push(&format!("__effect_{idx}"), v)?;
                Ok(json!({"array_output": idx}))
            }
            other => Ok(json!({"value": other.to_json()})),
        }
    };
    for eff in &ui.effects {
        let j = match eff {
            UiEffect::Execute => json!({"kind": "execute"}),
            UiEffect::Display(name, val) => {
                let mut obj = serde_json::Map::new();
                obj.insert("kind".into(), json!("display"));
                obj.insert("name".into(), json!(name));
                if let Json::Object(extra) = encode_val(val)? {
                    obj.extend(extra);
                }
                Json::Object(obj)
            }
            UiEffect::Set(name, val) => {
                let mut obj = serde_json::Map::new();
                obj.insert("kind".into(), json!("set"));
                obj.insert("name".into(), json!(name));
                if let Json::Object(extra) = encode_val(val)? {
                    obj.extend(extra);
                }
                Json::Object(obj)
            }
            UiEffect::Enabled(name, en) => json!({"kind": "enabled", "name": name, "enabled": en}),
            UiEffect::Label(name, text) => json!({"kind": "label", "name": name, "text": text}),
            UiEffect::Busy(b) => json!({"kind": "busy", "busy": b}),
            UiEffect::Pulse(port, val) => {
                let mut obj = serde_json::Map::new();
                obj.insert("kind".into(), json!("pulse"));
                obj.insert("port".into(), json!(port));
                if let Json::Object(extra) = encode_val(val)? {
                    obj.extend(extra);
                }
                Json::Object(obj)
            }
        };
        effects.push(j);
    }
    let payload = json!({
        "effects": effects,
        "state": ui.changed_state(),
    });
    Ok((packed, payload.to_string()))
}

/// `weave_node_compute`.
///
/// # Safety
/// As `weave_node.h` says: valid spans, `count` inputs, a valid host and
/// `out`; `state` NULL or valid.
#[allow(clippy::too_many_arguments)]
pub unsafe fn compute(
    plugin: &Plugin,
    kind: WeaveBytes,
    inputs: *mut WeaveNamed,
    count: usize,
    params: WeaveBytes,
    state: *const WeaveBytes,
    host: *const WeaveHost,
    out: *mut WeaveResult,
) {
    unsafe {
        guard(out, || {
            let kind = kind.text()?;
            let ports = abi::take_all(inputs, count)?;
            let params = parse_params(params)?;
            let state = if state.is_null() { None } else { Some((*state).text()?) };
            let mut no_host = crate::NoHost;
            let mut chost;
            let h: &mut dyn Host = if host.is_null() {
                &mut no_host
            } else {
                chost = CHost(&*host);
                &mut chost
            };
            let mut ctx = Ctx::new(h, state);
            let outputs = plugin.compute(&kind, &Inputs::new(ports, params), &mut ctx)?;
            let mut packed = Packed::default();
            for (name, value) in &outputs.0 {
                packed.push(name, value)?;
            }
            Ok((packed, String::new()))
        });
    }
}

/// `weave_node_compute_13` (1.3 resident + extended host callbacks).
///
/// # Safety
/// Valid spans, `count` inputs, valid `host` (or NULL) and `out`.
#[allow(clippy::too_many_arguments)]
pub unsafe fn compute_13(
    plugin: &Plugin,
    instance: u64,
    kind: WeaveBytes,
    inputs: *mut WeaveNamed,
    count: usize,
    params: WeaveBytes,
    state: *const WeaveBytes,
    host: *const WeaveHost13,
    out: *mut WeaveResult,
) {
    unsafe {
        guard(out, || {
            let kind = kind.text()?;
            let ports = abi::take_all(inputs, count)?;
            let params = parse_params(params)?;
            let state = if state.is_null() { None } else { Some((*state).text()?) };
            let mut no_host = crate::NoHost;
            let mut chost;
            let h: &mut dyn Host = if host.is_null() {
                &mut no_host
            } else {
                chost = CHost13(&*host);
                &mut chost
            };
            let outputs = plugin.compute_instance(instance, &kind, &Inputs::new(ports, params), h, state)?;
            let mut packed = Packed::default();
            for (name, value) in &outputs.0 {
                packed.push(name, value)?;
            }
            Ok((packed, String::new()))
        });
    }
}

/// `weave_node_migrate`.
///
/// # Safety
/// Valid spans and `out`.
pub unsafe fn migrate(
    plugin: &Plugin,
    kind: WeaveBytes,
    from: u32,
    state: WeaveBytes,
    out: *mut WeaveResult,
) {
    unsafe {
        guard(out, || {
            let kind = kind.text()?;
            let state = state.text()?;
            Ok((Packed::default(), plugin.migrate(&kind, from, &state)?))
        });
    }
}

/// `weave_node_facts` (1.3).
///
/// # Safety
/// Valid spans and `out`.
pub unsafe fn facts(
    plugin: &Plugin,
    kind: WeaveBytes,
    values: *mut WeaveNamed,
    count: usize,
    state: *const WeaveBytes,
    out: *mut WeaveResult,
) {
    unsafe {
        guard(out, || {
            let kind = kind.text()?;
            let ports = abi::take_all(values, count)?;
            let state = if state.is_null() { None } else { Some((*state).text()?) };
            let res = plugin.facts(&kind, &Inputs::structure_values(ports), state.as_deref())?;
            Ok((Packed::default(), res.to_string()))
        });
    }
}

/// `weave_node_structure` (1.3).
///
/// # Safety
/// Valid spans and `out`.
pub unsafe fn structure(
    plugin: &Plugin,
    kind: WeaveBytes,
    facts_json: WeaveBytes,
    state: *const WeaveBytes,
    out: *mut WeaveResult,
) {
    unsafe {
        guard(out, || {
            let kind = kind.text()?;
            let facts_text = facts_json.text()?;
            let facts: Json = if facts_text.trim().is_empty() {
                json!({})
            } else {
                serde_json::from_str(&facts_text).map_err(|e| format!("facts: {e}"))?
            };
            let state = if state.is_null() { None } else { Some((*state).text()?) };
            let s = plugin.structure(&kind, &facts, state.as_deref())?;
            Ok((Packed::default(), s.to_json().to_string()))
        });
    }
}

/// The body of `weave_node_on_action` and `weave_node_on_finished` (1.3):
/// the hook is the only difference, so *action* is `None` for the latter.
///
/// # Safety
/// Valid spans and `out`.
#[allow(clippy::too_many_arguments)]
pub unsafe fn hook(
    plugin: &Plugin,
    action: Option<WeaveBytes>,
    kind: WeaveBytes,
    instance: u64,
    params: WeaveBytes,
    cached: *mut WeaveNamed,
    cached_count: usize,
    state: *const WeaveBytes,
    out: *mut WeaveResult,
) {
    unsafe {
        guard(out, || {
            let kind = kind.text()?;
            let params = parse_params(params)?;
            let ports = abi::take_all(cached, cached_count)?;
            let state = if state.is_null() { None } else { Some((*state).text()?) };
            let inst = (instance != 0).then_some(instance);
            let action = action.map(|a| a.text()).transpose()?;
            let hook = action.as_deref().map_or(HookKind::Finished, HookKind::Action);
            let ui = plugin.hook(hook, &kind, inst, &Inputs::new(ports, params), state.as_deref())?;
            encode_hook_outcome(ui)
        });
    }
}

/// `weave_node_on_action` (1.3).
///
/// # Safety
/// Valid spans and `out`.
#[allow(clippy::too_many_arguments)]
pub unsafe fn on_action(
    plugin: &Plugin,
    kind: WeaveBytes,
    instance: u64,
    action: WeaveBytes,
    params: WeaveBytes,
    cached: *mut WeaveNamed,
    cached_count: usize,
    state: *const WeaveBytes,
    out: *mut WeaveResult,
) {
    unsafe {
        hook(plugin, Some(action), kind, instance, params, cached, cached_count, state, out);
    }
}

/// `weave_node_on_finished` (1.3).
///
/// # Safety
/// Valid spans and `out`.
#[allow(clippy::too_many_arguments)]
pub unsafe fn on_finished(
    plugin: &Plugin,
    kind: WeaveBytes,
    instance: u64,
    params: WeaveBytes,
    cached: *mut WeaveNamed,
    cached_count: usize,
    state: *const WeaveBytes,
    out: *mut WeaveResult,
) {
    unsafe {
        hook(plugin, None, kind, instance, params, cached, cached_count, state, out);
    }
}
