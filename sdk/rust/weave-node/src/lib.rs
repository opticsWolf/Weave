// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! # weave-node: write a Weave node kind once, run it four ways
//!
//! The Rust guest SDK of the manifest's step P4. A node kind is a struct
//! with `#[derive(Node)]` and an implementation of [`Compute`]; a crate
//! lists its kinds with [`export!`]. The same crate then builds to:
//!
//! | target | how | built with |
//! |---|---|---|
//! | a WASM component | the `weave:node@1.1` world ([`wasm`]) | `--target wasm32-wasip2` |
//! | a native library | the C ABI of `weave_node.h` ([`library`]) | `--features library`, `crate-type = ["cdylib"]` |
//! | a child process | the framed protocol of `process.md` ([`process`]) | `--features process`, a bin calling [`process::serve`] |
//! | compiled in | the host reads [`Plugin`] (the `WEAVE_NODES` static) | an ordinary dependency |
//!
//! so promoting a kernel from the sandbox to native code is a rebuild, not a
//! rewrite. The bindings are generated: a kernel author writes no unsafe
//! code, no ABI and no protocol.
//!
//! ```ignore
//! use weave_node::prelude::*;
//!
//! /// Multiplies a signal by a gain.
//! #[derive(Default, Node)]
//! #[node(kind = "demo.Gain", class = "Demo")]
//! pub struct Gain {
//!     #[input] signal: Array,
//!     #[param(default = 2.0, min = 0.0, max = 10.0)] k: f64,
//!     #[output] out: Array,
//! }
//!
//! impl Compute for Gain {
//!     fn compute(&mut self, _ctx: &mut Ctx) -> Result<(), String> {
//!         let x = self.signal.to_f64();
//!         self.out = Array::vector(x.iter().map(|v| v * self.k).collect());
//!         Ok(())
//!     }
//! }
//!
//! weave_node::export!(Gain);
//! ```
//!
//! The pieces both sides of a boundary share live here too, so the host
//! links the same code it talks to: [`abi`] (the C structs), [`wire`] (the
//! child-process frames and shared memory).

use std::any::Any;
use std::collections::HashMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

pub use serde_json::{self, json, Value as Json};
pub use weave_array::{self, Array, DType};
pub use weave_node_macros::Node;

#[cfg(not(target_arch = "wasm32"))]
pub mod abi;
#[cfg(not(target_arch = "wasm32"))]
pub mod library;
#[cfg(not(target_arch = "wasm32"))]
pub mod process;
mod value;
#[cfg(any(target_arch = "wasm32", feature = "check-wasm"))]
pub mod wasm;
#[cfg(not(target_arch = "wasm32"))]
pub mod wire;

pub use value::{to_json, FromValue, IntoValue, Value};

/// The contract revision this SDK builds against. The build tool writes it
/// into the component's `contract` entry; each binding carries it (the
/// component's interface, `weave_node_revision`, the process's hello).
pub const REVISION: &str = "weave-node 1.3";

/// What `use weave_node::prelude::*` brings in.
pub mod prelude {
    pub use crate::{
        Array, Compute, Control, Ctx, DType, DynamicNode, Json, Node, NodeUi, Port, Structure, UiEffect,
        Value,
    };
}

/// The host, as a kernel sees it while it computes.
pub trait Host {
    /// The node's status line.
    fn status(&mut self, _text: &str) {}
    /// Progress, 0.0 to 1.0.
    fn progress(&mut self, _done: f32) {}
    /// Whether this evaluation was cancelled.
    fn cancelled(&self) -> bool {
        false
    }
    /// Replace the state the node saves.
    fn set_state(&mut self, _state: &str) {}
    /// Named, typed display readout (1.3).
    fn display(&mut self, _name: &str, _value: &Value) {}
    /// Progress with an optional status message (1.3).
    fn progress_labeled(&mut self, done: f32, _message: Option<&str>) {
        self.progress(done);
    }
    /// Emit a live stream chunk on *port* mid-compute (1.3).
    fn stream(&mut self, _port: &str, _value: &Value) {}
    /// Fire an executive pulse on *port* (1.3).
    fn pulse(&mut self, _port: &str) {}
}

/// A host that ignores everything: tests, and examples run directly.
pub struct NoHost;

impl Host for NoHost {}

/// One evaluation's context.
pub struct Ctx<'a> {
    host: &'a mut dyn Host,
    state: Option<String>,
    state_written: bool,
}

impl<'a> Ctx<'a> {
    pub fn new(host: &'a mut dyn Host, state: Option<String>) -> Self {
        Ctx { host, state, state_written: false }
    }
    pub fn status(&mut self, text: &str) {
        self.host.status(text);
    }
    pub fn progress(&mut self, done: f32) {
        self.host.progress(done.clamp(0.0, 1.0));
    }
    /// Report progress with an optional status message (1.3).
    pub fn progress_labeled(&mut self, done: f32, message: impl Into<String>) {
        let msg = message.into();
        let opt = (!msg.is_empty()).then_some(msg.as_str());
        self.host.progress_labeled(done.clamp(0.0, 1.0), opt);
    }
    /// Update a named display readout mid-compute (1.3).
    pub fn display(&mut self, name: &str, value: impl IntoValue) {
        let v = value.into_value();
        self.host.display(name, &v);
    }
    /// Emit a live stream chunk on *port* mid-compute (1.3).
    pub fn stream(&mut self, port: &str, value: impl IntoValue) {
        let v = value.into_value();
        self.host.stream(port, &v);
    }
    /// Fire an executive pulse on *port* (1.3).
    pub fn pulse(&mut self, port: &str) {
        self.host.pulse(port);
    }
    /// Whether the host cancelled this evaluation: a long kernel checks
    /// between iterations and returns early.
    pub fn cancelled(&self) -> bool {
        self.host.cancelled()
    }
    /// The state the node saved last (`set_state`), if any.
    pub fn state(&self) -> Option<&str> {
        self.state.as_deref()
    }
    /// Save *state* with the node: it comes back to the next evaluation and
    /// across a reload (through `migrate`, if the state api changed).
    pub fn set_state(&mut self, state: impl Into<String>) {
        let state = state.into();
        self.host.set_state(&state);
        self.state = Some(state);
        self.state_written = true;
    }
    /// Whether `set_state` was called during this evaluation.
    pub fn state_written(&self) -> bool {
        self.state_written
    }
    /// The threads this kernel may use (its allowance from the host's
    /// budget; all of them where the kernel runs alone).
    pub fn threads(&self) -> usize {
        threads()
    }
    /// A pool of [`Ctx::threads`] threads (`rayon` feature).
    #[cfg(feature = "rayon")]
    pub fn pool(&self) -> &'static rayon::ThreadPool {
        pool()
    }
}

static THREADS: AtomicUsize = AtomicUsize::new(0);

/// The thread allowance: what the host set, else every core.
pub fn threads() -> usize {
    match THREADS.load(Ordering::Relaxed) {
        0 => std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1),
        n => n,
    }
}

/// Set the thread allowance (the bindings call this when the host does).
/// A pool already built keeps its size: the host sets the allowance once,
/// before the first evaluation.
pub fn set_threads(n: usize) {
    THREADS.store(n.max(1), Ordering::Relaxed);
}

#[cfg(feature = "rayon")]
fn pool() -> &'static rayon::ThreadPool {
    static POOL: std::sync::OnceLock<rayon::ThreadPool> = std::sync::OnceLock::new();
    POOL.get_or_init(|| {
        rayon::ThreadPoolBuilder::new()
            .num_threads(threads())
            .thread_name(|i| format!("weave-node-{i}"))
            .build()
            .expect("a thread pool")
    })
}

/// What a kernel is given: its input ports' values and its parameters.
#[derive(Clone, Debug, Default)]
pub struct Inputs {
    pub ports: Vec<(String, Value)>,
    pub params: serde_json::Map<String, Json>,
}

impl Inputs {
    pub fn new(ports: Vec<(String, Value)>, params: serde_json::Map<String, Json>) -> Self {
        Inputs { ports, params }
    }

    /// What `DynamicNode::facts` is given: the host sends each structure
    /// key's effective value once, so it reads as a port (`get`) and as a
    /// parameter (`param`) alike, whether the key is an input or a control.
    pub fn structure_values(values: Vec<(String, Value)>) -> Self {
        let params = values.iter().map(|(n, v)| (n.clone(), v.to_json())).collect();
        Inputs { ports: values, params }
    }

    /// An input port's value (`Value::None` if it is not connected).
    pub fn get(&self, name: &str) -> &Value {
        static NONE: Value = Value::None;
        self.ports.iter().find(|(n, _)| n == name).map(|(_, v)| v).unwrap_or(&NONE)
    }

    /// An input port's value as `T`. An unconnected input reads as `None`,
    /// which only an `Option` accepts.
    pub fn port<T: FromValue>(&self, name: &str) -> Result<T, String> {
        let v = self.get(name);
        T::from_value(v).map_err(|e| match v {
            Value::None => format!("input {name:?} is not connected"),
            _ => format!("input {name:?}: {e}"),
        })
    }

    /// A parameter as `T`, or *default* where the host sent none.
    pub fn param<T: FromValue>(&self, name: &str, default: Json) -> Result<T, String> {
        let json = self.params.get(name).cloned().filter(|j| !j.is_null()).unwrap_or(default);
        T::from_value(&Value::from_json(json)).map_err(|e| format!("parameter {name:?}: {e}"))
    }

    /// A `BIDIRECTIONAL` input/control: reads from the connected input port if
    /// present and not `Value::None`, else falls back to the parameter or *default*.
    pub fn bidirectional<T: FromValue>(&self, name: &str, default: Json) -> Result<T, String> {
        let v = self.get(name);
        if !matches!(v, Value::None) {
            return T::from_value(v).map_err(|e| format!("input {name:?}: {e}"));
        }
        self.param(name, default)
    }

    /// An input port's value for hook calls (`on_action` / `on_finished`), falling
    /// back to `T::default()` if unconnected.
    pub fn port_or_default<T: FromValue + Default>(&self, name: &str) -> Result<T, String> {
        let v = self.get(name);
        if matches!(v, Value::None) {
            Ok(T::default())
        } else {
            T::from_value(v).map_err(|e| format!("input {name:?}: {e}"))
        }
    }
}

/// What a kernel returns: its output ports' values, in order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Outputs(pub Vec<(String, Value)>);

impl Outputs {
    pub fn new() -> Self {
        Outputs(Vec::new())
    }
    pub fn set(&mut self, name: &str, value: impl IntoValue) {
        let value = value.into_value();
        match self.0.iter_mut().find(|(n, _)| n == name) {
            Some((_, v)) => *v = value,
            None => self.0.push((name.to_string(), value)),
        }
    }
    pub fn get(&self, name: &str) -> Option<&Value> {
        self.0.iter().find(|(n, _)| n == name).map(|(_, v)| v)
    }
}

/// A UI effect returned from `on_action` or `on_finished` hooks (1.3).
#[derive(Clone, Debug, PartialEq)]
pub enum UiEffect {
    Execute,
    Display(String, Value),
    Set(String, Value),
    Enabled(String, bool),
    Label(String, String),
    Busy(bool),
    Pulse(String, Value),
}

/// Host UI mutation surface passed to `on_action` / `on_finished` hooks (1.3).
#[derive(Clone, Debug, Default)]
pub struct NodeUi {
    pub effects: Vec<UiEffect>,
    state: Option<String>,
    state_changed: bool,
}

impl NodeUi {
    pub fn new(state: Option<String>) -> Self {
        NodeUi { effects: Vec::new(), state, state_changed: false }
    }
    pub fn state(&self) -> Option<&str> {
        self.state.as_deref()
    }
    pub fn set_state(&mut self, state: impl Into<String>) {
        self.state = Some(state.into());
        self.state_changed = true;
    }
    pub fn changed_state(&self) -> Option<&str> {
        self.state_changed.then_some(self.state.as_deref()).flatten()
    }
    pub fn execute(&mut self) {
        self.effects.push(UiEffect::Execute);
    }
    pub fn display(&mut self, name: impl Into<String>, value: impl IntoValue) {
        self.effects.push(UiEffect::Display(name.into(), value.into_value()));
    }
    pub fn set(&mut self, name: impl Into<String>, value: impl IntoValue) {
        self.effects.push(UiEffect::Set(name.into(), value.into_value()));
    }
    pub fn enabled(&mut self, name: impl Into<String>, enabled: bool) {
        self.effects.push(UiEffect::Enabled(name.into(), enabled));
    }
    pub fn label(&mut self, name: impl Into<String>, text: impl Into<String>) {
        self.effects.push(UiEffect::Label(name.into(), text.into()));
    }
    pub fn busy(&mut self, busy: bool) {
        self.effects.push(UiEffect::Busy(busy));
    }
    pub fn pulse(&mut self, port: impl Into<String>, value: impl IntoValue) {
        self.effects.push(UiEffect::Pulse(port.into(), value.into_value()));
    }
}

/// A dynamic port declaration returned by [`DynamicNode::structure`].
#[derive(Clone, Debug, PartialEq)]
pub struct Port {
    pub name: String,
    pub datatype: String,
    pub description: String,
}

impl Port {
    pub fn new(name: impl Into<String>, datatype: impl Into<String>) -> Self {
        Port { name: name.into(), datatype: datatype.into(), description: String::new() }
    }
    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = description.into();
        self
    }
    pub fn to_json(&self) -> Json {
        json!({"name": self.name, "datatype": self.datatype, "description": self.description})
    }
}

/// A dynamic control or layout row returned by [`DynamicNode::structure`].
#[derive(Clone, Debug, PartialEq)]
pub struct Control(pub Json);

impl Control {
    fn base(kind: &str, name: &str, datatype: &str, role: &str, persisted: bool, default: Json) -> Self {
        let mut label = name.replace('_', " ");
        if let Some(c) = label.get_mut(0..1) {
            c.make_ascii_uppercase();
        }
        Control(json!({
            "kind": kind,
            "name": name,
            "label": label,
            "description": "",
            "role": role,
            "datatype": datatype,
            "persisted": persisted,
            "default": default,
        }))
    }
    pub fn float(name: impl Into<String>, default: f64) -> Self {
        let name = name.into();
        let mut c = Self::base("float", &name, "float", "INTERNAL", true, json!(default));
        c.0["minimum"] = json!(-1e9);
        c.0["maximum"] = json!(1e9);
        c.0["step"] = json!(1.0);
        c.0["decimals"] = json!(3);
        c.0["suffix"] = json!("");
        c.0["debounce_ms"] = json!(0);
        c
    }
    pub fn int(name: impl Into<String>, default: i64) -> Self {
        let name = name.into();
        let mut c = Self::base("int", &name, "int", "INTERNAL", true, json!(default));
        c.0["minimum"] = json!(-2_147_483_647);
        c.0["maximum"] = json!(2_147_483_647);
        c.0["step"] = json!(1);
        c.0["suffix"] = json!("");
        c.0["debounce_ms"] = json!(0);
        c
    }
    pub fn bool(name: impl Into<String>, default: bool) -> Self {
        let name = name.into();
        let mut c = Self::base("bool", &name, "bool", "INTERNAL", true, json!(default));
        c.0["text"] = json!("");
        c.0["debounce_ms"] = json!(0);
        c
    }
    pub fn choice(name: impl Into<String>, options: Json) -> Self {
        let name = name.into();
        let row = json!({
            "kind": "choice",
            "name": name,
            "label": name,
            "description": "",
            "role": "INTERNAL",
            "datatype": "string",
            "persisted": true,
            "debounce_ms": 0,
        });
        Control(control(row, options))
    }
    pub fn text(name: impl Into<String>, default: impl Into<String>) -> Self {
        let name = name.into();
        let mut c = Self::base("text", &name, "string", "INTERNAL", true, json!(default.into()));
        c.0["placeholder"] = json!("");
        c.0["debounce_ms"] = json!(300);
        c
    }
    pub fn path(name: impl Into<String>, mode: &str) -> Self {
        let name = name.into();
        let mut c = Self::base("path", &name, "string", "INTERNAL", true, json!(""));
        c.0["mode"] = json!(mode);
        c.0["filters"] = json!([]);
        c.0["placeholder"] = json!("");
        c.0["debounce_ms"] = json!(300);
        c
    }
    pub fn markdown(name: impl Into<String>, default: impl Into<String>) -> Self {
        let name = name.into();
        let mut c = Self::base("markdown", &name, "string", "INTERNAL", true, json!(default.into()));
        c.0["debounce_ms"] = json!(300);
        c
    }
    pub fn code(name: impl Into<String>, language: &str, default: impl Into<String>) -> Self {
        let name = name.into();
        let mut c = Self::base("code", &name, "string", "INTERNAL", true, json!(default.into()));
        c.0["language"] = json!(language);
        c.0["debounce_ms"] = json!(300);
        c
    }
    pub fn tree(name: impl Into<String>, options: Json, checkable: bool) -> Self {
        let name = name.into();
        let row = json!({
            "kind": "tree",
            "name": name,
            "label": name,
            "description": "",
            "role": "INTERNAL",
            "datatype": "any",
            "persisted": true,
            "checkable": checkable,
            "default": if checkable { json!([]) } else { Json::Null },
            "debounce_ms": 0,
        });
        Control(control(row, options))
    }
    pub fn table(name: impl Into<String>, columns: &[&str], editable: bool) -> Self {
        let name = name.into();
        let mut c = Self::base("table", &name, "any", "INTERNAL", true, json!([]));
        c.0["columns"] = json!(columns);
        c.0["editable"] = json!(editable);
        c.0["debounce_ms"] = json!(0);
        c
    }
    pub fn list(name: impl Into<String>) -> Self {
        let name = name.into();
        let mut c = Self::base("list", &name, "any", "INTERNAL", true, json!([]));
        c.0["placeholder"] = json!("");
        c.0["editable"] = json!(true);
        c.0["debounce_ms"] = json!(0);
        c
    }
    pub fn permission_tree(name: impl Into<String>) -> Self {
        let name = name.into();
        let mut c = Self::base("permission_tree", &name, "any", "INTERNAL", true, json!([]));
        c.0["debounce_ms"] = json!(0);
        c
    }
    pub fn display(name: impl Into<String>, default: impl Into<String>) -> Self {
        let name = name.into();
        let mut c = Self::base("display", &name, "string", "DISPLAY", false, json!(default.into()));
        c.0["muted"] = json!(true);
        c
    }
    pub fn progress(name: impl Into<String>) -> Self {
        let name = name.into();
        Self::base("progress", &name, "float", "DISPLAY", false, json!(0.0))
    }
    pub fn action(name: impl Into<String>, label: impl Into<String>, on_click: impl Into<String>) -> Self {
        let name = name.into();
        let mut c = Self::base("action", &name, "any", "ACTION", false, Json::Null);
        if let Some(m) = c.0.as_object_mut() {
            m.remove("default");
            m.insert("label".into(), json!(label.into()));
            m.insert("on_click".into(), json!(on_click.into()));
            m.insert("enabled".into(), json!(true));
        }
        c
    }
    pub fn separator() -> Self {
        Control(json!({"kind": "separator"}))
    }
    pub fn heading(text: impl Into<String>) -> Self {
        Control(json!({"kind": "heading", "text": text.into()}))
    }
    pub fn custom(kind: impl Into<String>, name: impl Into<String>) -> Self {
        let name = name.into();
        Self::base(&kind.into(), &name, "any", "INTERNAL", true, Json::Null)
    }
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.0["label"] = json!(label.into());
        self
    }
    pub fn no_label(mut self) -> Self {
        if let Some(m) = self.0.as_object_mut() {
            m.remove("label");
        }
        self
    }
    pub fn description(mut self, desc: impl Into<String>) -> Self {
        self.0["description"] = json!(desc.into());
        self
    }
    pub fn role(mut self, role: &str) -> Self {
        self.0["role"] = json!(role);
        self
    }
    pub fn datatype(mut self, datatype: &str) -> Self {
        self.0["datatype"] = json!(datatype);
        self
    }
    pub fn default_value(mut self, default: Json) -> Self {
        self.0["default"] = default;
        self
    }
    pub fn range(mut self, min: f64, max: f64) -> Self {
        self.0["minimum"] = json!(min);
        self.0["maximum"] = json!(max);
        self
    }
    pub fn step(mut self, step: f64) -> Self {
        self.0["step"] = json!(step);
        self
    }
    pub fn decimals(mut self, decimals: i64) -> Self {
        self.0["decimals"] = json!(decimals);
        self
    }
    pub fn suffix(mut self, suffix: impl Into<String>) -> Self {
        self.0["suffix"] = json!(suffix.into());
        self
    }
    pub fn checkbox_text(mut self, text: impl Into<String>) -> Self {
        self.0["text"] = json!(text.into());
        self
    }
    pub fn placeholder(mut self, placeholder: impl Into<String>) -> Self {
        self.0["placeholder"] = json!(placeholder.into());
        self
    }
    pub fn multiline(mut self, multiline: bool) -> Self {
        if multiline {
            self.0["multiline"] = json!(true);
        } else if let Some(m) = self.0.as_object_mut() {
            m.remove("multiline");
        }
        self
    }
    pub fn language(mut self, language: impl Into<String>) -> Self {
        self.0["language"] = json!(language.into());
        self
    }
    pub fn columns(mut self, columns: &[&str]) -> Self {
        self.0["columns"] = json!(columns);
        self
    }
    pub fn editable(mut self, editable: bool) -> Self {
        self.0["editable"] = json!(editable);
        self
    }
    pub fn checkable(mut self, checkable: bool) -> Self {
        self.0["checkable"] = json!(checkable);
        self
    }
    pub fn mode(mut self, mode: impl Into<String>) -> Self {
        let m = mode.into();
        if m.is_empty() && self.0.get("kind").and_then(Json::as_str) == Some("list") {
            if let Some(obj) = self.0.as_object_mut() {
                obj.remove("mode");
            }
        } else {
            self.0["mode"] = json!(m);
        }
        self
    }
    pub fn filters(mut self, filters: &[&str]) -> Self {
        self.0["filters"] = json!(filters);
        self
    }
    pub fn history(mut self, history: i64) -> Self {
        if history == 0 {
            if let Some(obj) = self.0.as_object_mut() {
                obj.remove("history");
            }
        } else {
            self.0["history"] = json!(history);
        }
        self
    }
    pub fn debounce_ms(mut self, ms: i64) -> Self {
        self.0["debounce_ms"] = json!(ms);
        self
    }
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.0["enabled"] = json!(enabled);
        self
    }
    pub fn format(mut self, fmt: &str) -> Self {
        if fmt == "plain" {
            if let Some(m) = self.0.as_object_mut() {
                m.remove("format");
            }
        } else {
            self.0["format"] = json!(fmt);
            if matches!(fmt, "table" | "plot") {
                let is_empty_or_null = match self.0.get("default") {
                    None | Some(Json::Null) => true,
                    Some(Json::String(s)) => s.is_empty(),
                    _ => false,
                };
                if is_empty_or_null {
                    self.0["default"] = if fmt == "table" { json!([]) } else { json!({}) };
                }
            }
        }
        self
    }
    pub fn muted(mut self, muted: bool) -> Self {
        self.0["muted"] = json!(muted);
        self
    }
    pub fn show_when(mut self, control: impl Into<String>, values: Json) -> Self {
        let vals = match values {
            Json::Array(a) => Json::Array(a),
            other => Json::Array(vec![other]),
        };
        self.0["show_when"] = json!({"control": control.into(), "values": vals});
        self
    }
    pub fn to_json(&self) -> Json {
        self.0.clone()
    }
}

/// Variable ports and controls returned by [`DynamicNode::structure`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Structure {
    pub inputs: Vec<Port>,
    pub outputs: Vec<Port>,
    pub controls: Vec<Control>,
}

impl Structure {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn input(mut self, port: Port) -> Self {
        self.inputs.push(port);
        self
    }
    pub fn output(mut self, port: Port) -> Self {
        self.outputs.push(port);
        self
    }
    pub fn control(mut self, control: Control) -> Self {
        self.controls.push(control);
        self
    }
    pub fn to_json(&self) -> Json {
        let input_names: Vec<&str> = self.inputs.iter().map(|p| p.name.as_str()).collect();
        let controls: Vec<Json> = self
            .controls
            .iter()
            .map(|c| {
                let mut row = c.0.clone();
                if let Some(name) = row.get("name").and_then(Json::as_str).map(str::to_string) {
                    if row.get("role").and_then(Json::as_str) == Some("INTERNAL")
                        && input_names.contains(&name.as_str())
                        && row.get("persisted").and_then(Json::as_bool) != Some(false)
                    {
                        row["role"] = json!("BIDIRECTIONAL");
                    }
                }
                row
            })
            .collect();
        json!({
            "inputs": self.inputs.iter().map(Port::to_json).collect::<Vec<_>>(),
            "outputs": self.outputs.iter().map(Port::to_json).collect::<Vec<_>>(),
            "controls": controls,
        })
    }
}

/// Dynamic structure & lifecycle hooks for `#[node(dynamic = true, ...)]` nodes (1.3).
pub trait DynamicNode: Node {
    fn facts(&self, values: &Inputs) -> Result<Json, String> {
        let mut map = serde_json::Map::new();
        for key in Self::structure_keys() {
            let v = values.get(key);
            if !matches!(v, Value::None) {
                map.insert((*key).to_string(), v.to_json());
            } else if let Some(p) = values.params.get(*key) {
                map.insert((*key).to_string(), p.clone());
            } else {
                map.insert((*key).to_string(), Json::Null);
            }
        }
        Ok(Json::Object(map))
    }
    fn structure(&self, facts: &Json) -> Result<Structure, String>;
}

/// A node kind's logic: read the struct's input and parameter fields, set
/// its output fields.
pub trait Compute {
    fn compute(&mut self, ctx: &mut Ctx) -> Result<(), String>;
}

/// A node kind. `#[derive(Node)]` writes all of it.
pub trait Node: Compute + Default + 'static {
    /// The kind: the class name graph files save.
    const KIND: &'static str;
    /// The version of what the node saves (`state.api`).
    const STATE_API: u32;
    /// Whether instances persist between computes.
    const RESIDENT: bool = false;
    /// Whether this node computes dynamic ports/controls via [`DynamicNode`].
    const DYNAMIC: bool = false;
    /// Whether this node handles `on_finished`.
    const WANTS_FINISHED: bool = false;
    /// The kind's `weave-declaration-1`.
    fn declaration() -> Json;
    /// A node with its input and parameter fields set from *inputs*.
    fn read(inputs: &Inputs) -> Result<Self, String>;
    /// Its output fields, into *outputs*.
    fn write(self, outputs: &mut Outputs);
    /// Bring *state*, saved under state api *from_api*, to [`Node::STATE_API`].
    fn migrate(from_api: u32, state: &str) -> Result<String, String>;

    /// Apply *inputs* onto an existing instance (preserving resident internal state).
    fn apply_inputs(&mut self, inputs: &Inputs) -> Result<(), String> {
        *self = Self::read(inputs)?;
        Ok(())
    }
    /// Apply *inputs* for a hook call (`on_action`/`on_finished`), ignoring missing unconnected inputs.
    fn apply_hook_inputs(&mut self, inputs: &Inputs) -> Result<(), String> {
        self.apply_inputs(inputs)
    }
    /// Write outputs from a resident instance without dropping its internal state.
    fn write_outputs(&mut self, outputs: &mut Outputs) {
        std::mem::take(self).write(outputs);
    }
    fn structure_keys() -> &'static [&'static str] {
        &[]
    }
    fn is_dynamic() -> bool {
        false
    }
    fn is_resident() -> bool {
        false
    }
    fn wants_finished() -> bool {
        false
    }
    fn facts(_inputs: &Inputs, _state: Option<&str>) -> Result<Json, String> {
        Ok(Json::Object(Default::default()))
    }
    fn structure(_facts: &Json, _state: Option<&str>) -> Result<Structure, String> {
        Ok(Structure::default())
    }
    fn on_action(&mut self, _action: &str, _ui: &mut NodeUi) -> Result<(), String> {
        Ok(())
    }
    fn on_finished(&mut self, _ui: &mut NodeUi) -> Result<(), String> {
        Ok(())
    }
    fn cleanup(&mut self) {}
}

/// The default `migrate`: state of the current api passes; older state
/// cannot be read without a `#[node(migrate = ...)]` function.
pub fn no_migration(kind: &str, current: u32, from_api: u32, state: &str) -> Result<String, String> {
    if from_api == current {
        Ok(state.to_string())
    } else {
        Err(format!("{kind} has no migration from state api {from_api} to {current}"))
    }
}

/// One kind in a crate's table.
#[derive(Clone, Copy)]
pub struct Kind {
    pub kind: &'static str,
    pub state_api: u32,
    pub resident: bool,
    pub dynamic: bool,
    pub wants_finished: bool,
    pub declaration: fn() -> Json,
    pub compute: fn(&Inputs, &mut Ctx) -> Result<Outputs, String>,
    pub migrate: fn(u32, &str) -> Result<String, String>,
    pub facts: fn(&Inputs, Option<&str>) -> Result<Json, String>,
    pub structure: fn(&Json, Option<&str>) -> Result<Structure, String>,
    pub on_action: fn(&str, &Inputs, Option<&str>) -> Result<NodeUi, String>,
    pub on_finished: fn(&Inputs, Option<&str>) -> Result<NodeUi, String>,
    pub make_instance: fn() -> Box<dyn Any>,
    pub compute_instance: fn(&mut dyn Any, &Inputs, &mut Ctx) -> Result<Outputs, String>,
    pub action_instance: fn(&mut dyn Any, &str, &Inputs, &mut NodeUi) -> Result<(), String>,
    pub finished_instance: fn(&mut dyn Any, &Inputs, &mut NodeUi) -> Result<(), String>,
    pub cleanup_instance: fn(&mut dyn Any),
}

fn run<N: Node>(inputs: &Inputs, ctx: &mut Ctx) -> Result<Outputs, String> {
    let mut node = N::read(inputs)?;
    node.compute(ctx)?;
    let mut out = Outputs::new();
    node.write(&mut out);
    Ok(out)
}

fn run_action<N: Node>(action: &str, inputs: &Inputs, state: Option<&str>) -> Result<NodeUi, String> {
    let mut node = N::default();
    node.apply_hook_inputs(inputs)?;
    let mut ui = NodeUi::new(state.map(str::to_string));
    node.on_action(action, &mut ui)?;
    Ok(ui)
}

fn run_finished<N: Node>(inputs: &Inputs, state: Option<&str>) -> Result<NodeUi, String> {
    let mut node = N::default();
    node.apply_hook_inputs(inputs)?;
    let mut ui = NodeUi::new(state.map(str::to_string));
    node.on_finished(&mut ui)?;
    Ok(ui)
}

fn make_instance<N: Node>() -> Box<dyn Any> {
    Box::new(N::default())
}

fn compute_instance<N: Node>(inst: &mut dyn Any, inputs: &Inputs, ctx: &mut Ctx) -> Result<Outputs, String> {
    let node = inst.downcast_mut::<N>().ok_or("resident instance type mismatch")?;
    node.apply_inputs(inputs)?;
    node.compute(ctx)?;
    let mut out = Outputs::new();
    node.write_outputs(&mut out);
    Ok(out)
}

fn action_instance<N: Node>(
    inst: &mut dyn Any,
    action: &str,
    inputs: &Inputs,
    ui: &mut NodeUi,
) -> Result<(), String> {
    let node = inst.downcast_mut::<N>().ok_or("resident instance type mismatch")?;
    node.apply_hook_inputs(inputs)?;
    node.on_action(action, ui)
}

fn finished_instance<N: Node>(inst: &mut dyn Any, inputs: &Inputs, ui: &mut NodeUi) -> Result<(), String> {
    let node = inst.downcast_mut::<N>().ok_or("resident instance type mismatch")?;
    node.apply_hook_inputs(inputs)?;
    node.on_finished(ui)
}

fn cleanup_instance<N: Node>(inst: &mut dyn Any) {
    if let Some(node) = inst.downcast_mut::<N>() {
        node.cleanup();
    }
}

/// The table entry for `N` (what [`export!`] lists).
pub const fn kind<N: Node>() -> Kind {
    Kind {
        kind: N::KIND,
        state_api: N::STATE_API,
        resident: N::RESIDENT,
        dynamic: N::DYNAMIC,
        wants_finished: N::WANTS_FINISHED,
        declaration: N::declaration,
        compute: run::<N>,
        migrate: N::migrate,
        facts: N::facts,
        structure: N::structure,
        on_action: run_action::<N>,
        on_finished: run_finished::<N>,
        make_instance: make_instance::<N>,
        compute_instance: compute_instance::<N>,
        action_instance: action_instance::<N>,
        finished_instance: finished_instance::<N>,
        cleanup_instance: cleanup_instance::<N>,
    }
}

/// A crate's node kinds: what every binding serves.
pub struct Plugin {
    /// The crate's name and version (`CARGO_PKG_*`).
    pub name: &'static str,
    pub version: &'static str,
    pub kinds: &'static [Kind],
}

fn panic_text(e: Box<dyn std::any::Any + Send>) -> String {
    let what = e
        .downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| e.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "a panic".into());
    format!("panic: {what}")
}

struct ResidentSlot {
    kind_name: &'static str,
    node: Box<dyn Any>,
    last_state: Option<String>,
    cleanup: fn(&mut dyn Any),
}

// Host serializes per-instance calls via the per-slot Mutex.
unsafe impl Send for ResidentSlot {}

impl Drop for ResidentSlot {
    fn drop(&mut self) {
        let _ = catch_unwind(AssertUnwindSafe(|| (self.cleanup)(&mut *self.node)));
    }
}

/// The resident instances, keyed by `(plugin id, instance id)`. A slot is
/// behind its own `Mutex` so one instance's call does not block another's.
type ResidentSlots = Mutex<HashMap<(usize, u64), Arc<Mutex<ResidentSlot>>>>;

fn instances() -> &'static ResidentSlots {
    static MAP: OnceLock<ResidentSlots> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

impl Plugin {
    fn id(&self) -> usize {
        self as *const Plugin as usize
    }

    fn is_kind_resident(k: &Kind) -> bool {
        k.resident || (k.declaration)()["resident"].as_bool().unwrap_or(false)
    }

    fn get_or_insert_resident(
        &self,
        instance: u64,
        k: &Kind,
        initial_state: Option<String>,
    ) -> Arc<Mutex<ResidentSlot>> {
        let mut map = instances().lock().unwrap_or_else(|e| e.into_inner());
        let key = (self.id(), instance);
        if let Some(s) = map.get(&key) {
            if s.lock().unwrap_or_else(|e| e.into_inner()).kind_name == k.kind {
                return s.clone();
            }
        }
        let fresh = Arc::new(Mutex::new(ResidentSlot {
            kind_name: k.kind,
            node: (k.make_instance)(),
            last_state: initial_state,
            cleanup: k.cleanup_instance,
        }));
        map.insert(key, fresh.clone());
        fresh
    }

    pub fn find(&self, kind: &str) -> Option<&Kind> {
        self.kinds.iter().find(|k| k.kind == kind)
    }

    /// Every kind's declaration, `module` the crate's name.
    pub fn declarations(&self) -> Vec<Json> {
        self.kinds
            .iter()
            .map(|k| {
                let mut d = (k.declaration)();
                d["module"] = Json::String(self.name.to_string());
                d
            })
            .collect()
    }

    pub fn declarations_json(&self) -> String {
        Json::Array(self.declarations()).to_string()
    }

    /// One evaluation of *kind*. A panic is an error, never an unwind
    /// into the host.
    pub fn compute(&self, kind: &str, inputs: &Inputs, ctx: &mut Ctx) -> Result<Outputs, String> {
        let k = self.find(kind).ok_or_else(|| format!("{} has no kind {kind:?}", self.name))?;
        catch_unwind(AssertUnwindSafe(|| (k.compute)(inputs, ctx))).unwrap_or_else(|e| Err(panic_text(e)))
    }

    /// Resident-aware evaluation (1.3): if `instance != 0` and the kind is
    /// resident (or kept), keeps the struct alive across computes.
    pub fn compute_instance(
        &self,
        instance: u64,
        kind: &str,
        inputs: &Inputs,
        host: &mut dyn Host,
        state: Option<String>,
    ) -> Result<Outputs, String> {
        let k = self.find(kind).ok_or_else(|| format!("{} has no kind {kind:?}", self.name))?;
        if instance == 0 || !Self::is_kind_resident(k) {
            let mut ctx = Ctx::new(host, state);
            return self.compute(kind, inputs, &mut ctx);
        }
        let slot = self.get_or_insert_resident(instance, k, state.clone());
        let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
        let effective_state = match state {
            Some(s) => {
                guard.last_state = Some(s.clone());
                Some(s)
            }
            None => guard.last_state.clone(),
        };
        let mut ctx = Ctx::new(host, effective_state);
        let res = catch_unwind(AssertUnwindSafe(|| (k.compute_instance)(&mut *guard.node, inputs, &mut ctx)))
            .unwrap_or_else(|e| Err(panic_text(e)));
        if ctx.state_written() {
            guard.last_state = ctx.state().map(str::to_string);
        }
        res
    }

    /// Release a resident instance kept under *instance*.
    pub fn release_instance(&self, instance: u64) {
        if instance == 0 {
            return;
        }
        let removed = instances().lock().unwrap_or_else(|e| e.into_inner()).remove(&(self.id(), instance));
        drop(removed);
    }

    /// Release all resident instances belonging to this plugin.
    pub fn release_all(&self) {
        let pid = self.id();
        let removed: Vec<_> = {
            let mut map = instances().lock().unwrap_or_else(|e| e.into_inner());
            let keys: Vec<_> = map.keys().copied().filter(|(id, _)| *id == pid).collect();
            keys.into_iter().filter_map(|k| map.remove(&k)).collect()
        };
        drop(removed);
    }

    /// Migrate *state* of *kind* from state api *from_api*.
    pub fn migrate(&self, kind: &str, from_api: u32, state: &str) -> Result<String, String> {
        let k = self.find(kind).ok_or_else(|| format!("{} has no kind {kind:?}", self.name))?;
        catch_unwind(AssertUnwindSafe(|| (k.migrate)(from_api, state))).unwrap_or_else(|e| Err(panic_text(e)))
    }

    /// Compute dynamic structure facts (1.3).
    pub fn facts(&self, kind: &str, inputs: &Inputs, state: Option<&str>) -> Result<Json, String> {
        let k = self.find(kind).ok_or_else(|| format!("{} has no kind {kind:?}", self.name))?;
        catch_unwind(AssertUnwindSafe(|| (k.facts)(inputs, state))).unwrap_or_else(|e| Err(panic_text(e)))
    }

    /// Compute dynamic `Structure` JSON from `facts` (1.3).
    pub fn structure(&self, kind: &str, facts: &Json, state: Option<&str>) -> Result<Structure, String> {
        let k = self.find(kind).ok_or_else(|| format!("{} has no kind {kind:?}", self.name))?;
        catch_unwind(AssertUnwindSafe(|| (k.structure)(facts, state))).unwrap_or_else(|e| Err(panic_text(e)))
    }

    /// Handle an `Action` button click (1.3).
    pub fn on_action(
        &self,
        kind: &str,
        instance: Option<u64>,
        action: &str,
        inputs: &Inputs,
        state: Option<&str>,
    ) -> Result<NodeUi, String> {
        let k = self.find(kind).ok_or_else(|| format!("{} has no kind {kind:?}", self.name))?;
        if let Some(id) = instance.filter(|&id| id != 0) {
            if Self::is_kind_resident(k) {
                let slot = self.get_or_insert_resident(id, k, state.map(str::to_string));
                let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
                let st = state.map(str::to_string).or_else(|| guard.last_state.clone());
                let mut ui = NodeUi::new(st);
                catch_unwind(AssertUnwindSafe(|| {
                    (k.action_instance)(&mut *guard.node, action, inputs, &mut ui)
                }))
                .unwrap_or_else(|e| Err(panic_text(e)))?;
                if let Some(new_st) = ui.changed_state() {
                    guard.last_state = Some(new_st.to_string());
                }
                return Ok(ui);
            }
        }
        catch_unwind(AssertUnwindSafe(|| (k.on_action)(action, inputs, state)))
            .unwrap_or_else(|e| Err(panic_text(e)))
    }

    /// Handle `on_finished` lifecycle hook (1.3).
    pub fn on_finished(
        &self,
        kind: &str,
        instance: Option<u64>,
        inputs: &Inputs,
        state: Option<&str>,
    ) -> Result<NodeUi, String> {
        let k = self.find(kind).ok_or_else(|| format!("{} has no kind {kind:?}", self.name))?;
        if let Some(id) = instance.filter(|&id| id != 0) {
            if Self::is_kind_resident(k) {
                let slot = self.get_or_insert_resident(id, k, state.map(str::to_string));
                let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
                let st = state.map(str::to_string).or_else(|| guard.last_state.clone());
                let mut ui = NodeUi::new(st);
                catch_unwind(AssertUnwindSafe(|| (k.finished_instance)(&mut *guard.node, inputs, &mut ui)))
                    .unwrap_or_else(|e| Err(panic_text(e)))?;
                if let Some(new_st) = ui.changed_state() {
                    guard.last_state = Some(new_st.to_string());
                }
                return Ok(ui);
            }
        }
        catch_unwind(AssertUnwindSafe(|| (k.on_finished)(inputs, state)))
            .unwrap_or_else(|e| Err(panic_text(e)))
    }
}

fn is_extension_control_kind(kind: &str) -> bool {
    let Some(rest) = kind.strip_prefix("x-") else {
        return false;
    };
    let Some((vendor, name)) = rest.split_once('.') else {
        return false;
    };
    let valid = |s: &str| {
        !s.is_empty()
            && s.chars().next().is_some_and(|c| c.is_ascii_lowercase())
            && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
    };
    valid(vendor) && valid(name)
}

fn canonical_json(value: &Json) -> String {
    match value {
        Json::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let items: Vec<String> = keys
                .into_iter()
                .map(|k| format!("{}:{}", Json::String(k.clone()), canonical_json(&map[k])))
                .collect();
            format!("{{{}}}", items.join(","))
        }
        Json::Array(items) => format!("[{}]", items.iter().map(canonical_json).collect::<Vec<_>>().join(",")),
        other => other.to_string(),
    }
}

/// Compute `state.signature` on a `weave-declaration-1` object, matching
/// `weave_core::declaration::Declaration::signature()`.
#[doc(hidden)]
pub fn finalize_declaration(mut decl: Json) -> Json {
    use sha2::{Digest, Sha256};
    const VALUE_KINDS: [&str; 12] = [
        "float",
        "int",
        "bool",
        "choice",
        "text",
        "path",
        "markdown",
        "code",
        "tree",
        "table",
        "list",
        "permission_tree",
    ];
    let ports = |key: &str| -> Json {
        Json::Array(
            decl.get(key)
                .and_then(Json::as_array)
                .map(|list| list.iter().map(|p| json!([p["name"], p["datatype"]])).collect())
                .unwrap_or_default(),
        )
    };
    let state: Vec<Json> = decl
        .get("controls")
        .and_then(Json::as_array)
        .map(|list| {
            list.iter()
                .filter(|c| {
                    let kind = c.get("kind").and_then(Json::as_str).unwrap_or("");
                    let is_val = VALUE_KINDS.contains(&kind)
                        || (kind == "widget" && c.get("persisted").and_then(Json::as_bool) == Some(true))
                        || (is_extension_control_kind(kind)
                            && !matches!(c.get("role").and_then(Json::as_str), Some("DISPLAY" | "ACTION"))
                            && c.get("persisted").and_then(Json::as_bool) != Some(false));
                    is_val
                        && c.get("persisted").and_then(Json::as_bool) != Some(false)
                        && c.get("name").is_some()
                })
                .map(|c| {
                    json!([c["name"], c["kind"], c.get("datatype").and_then(Json::as_str).unwrap_or("")])
                })
                .collect()
        })
        .unwrap_or_default();
    let structure = decl.get("structure").cloned().unwrap_or_else(|| json!({}));
    let shape = json!({
        "inputs": ports("inputs"),
        "outputs": ports("outputs"),
        "state": state,
        "structure": {
            "dynamic": structure.get("dynamic").and_then(Json::as_bool).unwrap_or(false),
            "keys": structure.get("keys").cloned().unwrap_or_else(|| json!([])),
        },
    });
    let hex: String =
        Sha256::digest(canonical_json(&shape).as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
    if let Some(st) = decl.get_mut("state").and_then(Json::as_object_mut) {
        st.insert("signature".into(), Json::String(format!("sha256:{hex}")));
    }
    decl
}

fn normalize_tree_item(item: &Json) -> Json {
    match item {
        Json::String(s) => json!({"label": s, "value": s}),
        Json::Array(arr) => {
            let label = arr
                .first()
                .and_then(Json::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| arr.first().map(|v| v.to_string()).unwrap_or_default());
            let value = arr.get(1).cloned().unwrap_or_else(|| Json::String(label.clone()));
            let mut obj = serde_json::Map::new();
            obj.insert("label".into(), Json::String(label));
            obj.insert("value".into(), value);
            if let Some(Json::Array(children)) = arr.get(2) {
                if !children.is_empty() {
                    obj.insert(
                        "children".into(),
                        Json::Array(children.iter().map(normalize_tree_item).collect()),
                    );
                }
            }
            Json::Object(obj)
        }
        Json::Object(o) => {
            let mut obj = serde_json::Map::new();
            let label = o.get("label").cloned().unwrap_or_else(|| json!(""));
            let value = o.get("value").cloned().unwrap_or_else(|| label.clone());
            obj.insert("label".into(), label);
            obj.insert("value".into(), value);
            if let Some(Json::Array(children)) = o.get("children") {
                if !children.is_empty() {
                    obj.insert(
                        "children".into(),
                        Json::Array(children.iter().map(normalize_tree_item).collect()),
                    );
                }
            }
            Json::Object(obj)
        }
        other => json!({"label": other.to_string(), "value": other}),
    }
}

/// Helper so `#[action]` / `#[node(on_finished)]` handlers can return either `()` or `Result<(), String>`.
#[doc(hidden)]
pub trait IntoHookResult {
    fn into_hook_result(self) -> Result<(), String>;
}

impl IntoHookResult for () {
    fn into_hook_result(self) -> Result<(), String> {
        Ok(())
    }
}

impl IntoHookResult for Result<(), String> {
    fn into_hook_result(self) -> Result<(), String> {
        self
    }
}

/// Extract the first option's `value` from a `choices` JSON array (used when
/// a `Choice` parameter omits `default`).
#[doc(hidden)]
pub fn first_choice_value(choices: &Json) -> Option<Json> {
    let first = choices.as_array()?.first()?;
    Some(match first {
        Json::Object(m) => m.get("value").cloned().unwrap_or(Json::Null),
        Json::Array(arr) if arr.len() >= 2 => arr[1].clone(),
        other => other.clone(),
    })
}

/// A control row for the derive: drops unset keys, turns `choices`
/// into normalized options, and strips conditional default keys.
#[doc(hidden)]
pub fn control(mut row: Json, choices: Json) -> Json {
    if let Json::Object(m) = &mut row {
        m.retain(|_, v| !v.is_null());
        let kind = m.get("kind").and_then(Json::as_str).unwrap_or("").to_string();
        if let Json::Array(items) = choices {
            if kind == "tree" {
                let options: Vec<Json> = items.iter().map(normalize_tree_item).collect();
                m.insert("options".into(), Json::Array(options));
            } else {
                let mut pairs = Vec::with_capacity(items.len());
                let mut options = Vec::with_capacity(items.len());
                for c in &items {
                    match c {
                        Json::Object(_) => {
                            pairs.push(Json::Bool(true));
                            options.push(c.clone());
                        }
                        Json::Array(arr) if arr.len() >= 2 => {
                            let label =
                                arr[0].as_str().map(str::to_string).unwrap_or_else(|| arr[0].to_string());
                            pairs.push(Json::Bool(true));
                            options.push(json!({"label": label, "value": arr[1]}));
                        }
                        other => {
                            let label =
                                other.as_str().map(str::to_string).unwrap_or_else(|| other.to_string());
                            pairs.push(Json::Bool(false));
                            options.push(json!({"label": label, "value": other}));
                        }
                    }
                }
                m.insert("option_pairs".into(), Json::Array(pairs));
                m.insert("options".into(), Json::Array(options));
            }
        }
        match kind.as_str() {
            "choice" => {
                let needs_default = match m.get("default") {
                    None | Some(Json::Null) => true,
                    Some(Json::String(s)) if s.is_empty() => {
                        !m.get("options").and_then(Json::as_array).is_some_and(|opts| {
                            opts.iter().any(|o| o.get("value").and_then(Json::as_str) == Some(""))
                        })
                    }
                    _ => false,
                };
                if needs_default {
                    if let Some(first_val) = m
                        .get("options")
                        .and_then(Json::as_array)
                        .and_then(|opts| opts.first())
                        .and_then(|o| o.get("value"))
                        .cloned()
                    {
                        m.insert("default".into(), first_val);
                    }
                }
            }
            "action" => {
                m.remove("default");
            }
            "display" => {
                let fmt = m.get("format").and_then(Json::as_str).unwrap_or("plain").to_string();
                if fmt == "plain" {
                    m.remove("format");
                }
                if !matches!(fmt.as_str(), "code" | "diff") {
                    m.remove("language");
                }
                if fmt != "table" {
                    m.remove("columns");
                }
            }
            "path" => {
                if m.get("history").and_then(Json::as_i64) == Some(0) {
                    m.remove("history");
                }
            }
            "text" => {
                if m.get("multiline").and_then(Json::as_bool) == Some(false) {
                    m.remove("multiline");
                }
            }
            "list" if m.get("mode").and_then(Json::as_str) == Some("") => {
                m.remove("mode");
            }
            _ => {}
        }
    }
    row
}

/// List a crate's node kinds, and generate the bindings its build asks for.
///
/// It defines `pub static WEAVE_NODES: weave_node::Plugin`, which a host
/// compiles in, and:
/// * with the crate's `library` feature, the C exports of `weave_node.h`;
/// * on `wasm32`, the exports of the `weave:node` world (with the
///   crate's `check-wasm` feature they are type-checked on any target).
///
/// The crate declares `library = []` and `process = []` among its
/// features (the build tool passes them); the child-process target is a
/// bin that calls `weave_node::process::serve(&my_crate::WEAVE_NODES)`.
#[cfg(any(target_arch = "wasm32", feature = "check-wasm"))]
#[doc(hidden)]
#[macro_export]
macro_rules! __maybe_wasm_exports {
    ($plugin:ident) => {
        $crate::__wasm_exports!($plugin);
    };
}

#[cfg(not(any(target_arch = "wasm32", feature = "check-wasm")))]
#[doc(hidden)]
#[macro_export]
macro_rules! __maybe_wasm_exports {
    ($plugin:ident) => {};
}

#[macro_export]
macro_rules! export {
    ($($node:ty),+ $(,)?) => {
        /// The node kinds this crate provides.
        pub static WEAVE_NODES: $crate::Plugin = $crate::Plugin {
            name: env!("CARGO_PKG_NAME"),
            version: env!("CARGO_PKG_VERSION"),
            kinds: &[$($crate::kind::<$node>()),+],
        };
        #[cfg(feature = "library")]
        $crate::__library_exports!(WEAVE_NODES);
        $crate::__maybe_wasm_exports!(WEAVE_NODES);
    };
}

/// The C exports (`weave_node.h`), for [`export!`].
#[doc(hidden)]
#[macro_export]
macro_rules! __library_exports {
    ($plugin:ident) => {
        #[no_mangle]
        pub extern "C" fn weave_node_revision() -> *const ::std::ffi::c_char {
            $crate::library::revision()
        }
        #[no_mangle]
        pub unsafe extern "C" fn weave_node_declarations(out: *mut $crate::abi::WeaveResult) {
            $crate::library::declarations(&$plugin, out)
        }
        #[no_mangle]
        pub unsafe extern "C" fn weave_node_compute(
            kind: $crate::abi::WeaveBytes,
            inputs: *mut $crate::abi::WeaveNamed,
            count: usize,
            params: $crate::abi::WeaveBytes,
            state: *const $crate::abi::WeaveBytes,
            host: *const $crate::abi::WeaveHost,
            out: *mut $crate::abi::WeaveResult,
        ) {
            $crate::library::compute(&$plugin, kind, inputs, count, params, state, host, out)
        }
        #[no_mangle]
        pub unsafe extern "C" fn weave_node_migrate(
            kind: $crate::abi::WeaveBytes,
            from: u32,
            state: $crate::abi::WeaveBytes,
            out: *mut $crate::abi::WeaveResult,
        ) {
            $crate::library::migrate(&$plugin, kind, from, state, out)
        }
        #[no_mangle]
        pub extern "C" fn weave_node_set_threads(threads: u32) {
            $crate::set_threads(threads as usize)
        }
        #[no_mangle]
        pub unsafe extern "C" fn weave_node_release(result: *mut $crate::abi::WeaveResult) {
            $crate::abi::release(result)
        }
        #[no_mangle]
        pub unsafe extern "C" fn weave_node_compute_13(
            instance: u64,
            kind: $crate::abi::WeaveBytes,
            inputs: *mut $crate::abi::WeaveNamed,
            count: usize,
            params: $crate::abi::WeaveBytes,
            state: *const $crate::abi::WeaveBytes,
            host: *const $crate::abi::WeaveHost13,
            out: *mut $crate::abi::WeaveResult,
        ) {
            $crate::library::compute_13(&$plugin, instance, kind, inputs, count, params, state, host, out)
        }
        #[no_mangle]
        pub unsafe extern "C" fn weave_node_facts(
            kind: $crate::abi::WeaveBytes,
            values: *mut $crate::abi::WeaveNamed,
            count: usize,
            state: *const $crate::abi::WeaveBytes,
            out: *mut $crate::abi::WeaveResult,
        ) {
            $crate::library::facts(&$plugin, kind, values, count, state, out)
        }
        #[no_mangle]
        pub unsafe extern "C" fn weave_node_structure(
            kind: $crate::abi::WeaveBytes,
            facts_json: $crate::abi::WeaveBytes,
            state: *const $crate::abi::WeaveBytes,
            out: *mut $crate::abi::WeaveResult,
        ) {
            $crate::library::structure(&$plugin, kind, facts_json, state, out)
        }
        #[no_mangle]
        pub unsafe extern "C" fn weave_node_on_action(
            kind: $crate::abi::WeaveBytes,
            instance: u64,
            action: $crate::abi::WeaveBytes,
            params: $crate::abi::WeaveBytes,
            cached: *mut $crate::abi::WeaveNamed,
            cached_count: usize,
            state: *const $crate::abi::WeaveBytes,
            out: *mut $crate::abi::WeaveResult,
        ) {
            $crate::library::on_action(
                &$plugin,
                kind,
                instance,
                action,
                params,
                cached,
                cached_count,
                state,
                out,
            )
        }
        #[no_mangle]
        pub unsafe extern "C" fn weave_node_on_finished(
            kind: $crate::abi::WeaveBytes,
            instance: u64,
            params: $crate::abi::WeaveBytes,
            cached: *mut $crate::abi::WeaveNamed,
            cached_count: usize,
            state: *const $crate::abi::WeaveBytes,
            out: *mut $crate::abi::WeaveResult,
        ) {
            $crate::library::on_finished(&$plugin, kind, instance, params, cached, cached_count, state, out)
        }
        #[no_mangle]
        pub extern "C" fn weave_node_release_instance(instance: u64) {
            $plugin.release_instance(instance)
        }
    };
}

/// The component exports (`weave:node@1.3`), for [`export!`].
#[doc(hidden)]
#[macro_export]
macro_rules! __wasm_exports {
    ($plugin:ident) => {
        struct __WeaveGuest;
        impl $crate::wasm::bindings::Guest for __WeaveGuest {
            fn describe() -> ::std::vec::Vec<$crate::wasm::bindings::weave::node::types::Declaration> {
                $crate::wasm::describe(&$plugin)
            }
            fn compute(
                kind: ::std::string::String,
                inputs: ::std::vec::Vec<(::std::string::String, $crate::wasm::bindings::weave::node::types::Value)>,
                params: ::std::string::String,
                state: ::core::option::Option<::std::string::String>,
            ) -> ::core::result::Result<
                ::std::vec::Vec<(::std::string::String, $crate::wasm::bindings::weave::node::types::Value)>,
                ::std::string::String,
            > {
                $crate::wasm::compute(&$plugin, kind, inputs, params, state)
            }
            fn declarations() -> ::std::string::String {
                $plugin.declarations_json()
            }
            fn migrate(kind: ::std::string::String, from_api: u32, state: ::std::string::String)
                -> ::core::result::Result<::std::string::String, ::std::string::String> {
                $plugin.migrate(&kind, from_api, &state)
            }
            fn facts(
                kind: ::std::string::String,
                values: ::std::vec::Vec<(::std::string::String, $crate::wasm::bindings::weave::node::types::Value)>,
                state: ::core::option::Option<::std::string::String>,
            ) -> ::core::result::Result<::std::string::String, ::std::string::String> {
                $crate::wasm::facts(&$plugin, kind, values, state)
            }
            fn structure(
                kind: ::std::string::String,
                facts_json: ::std::string::String,
                state: ::core::option::Option<::std::string::String>,
            ) -> ::core::result::Result<::std::string::String, ::std::string::String> {
                $crate::wasm::structure(&$plugin, kind, facts_json, state)
            }
            fn on_action(
                kind: ::std::string::String,
                instance: ::core::option::Option<u64>,
                action: ::std::string::String,
                params: ::std::string::String,
                cached: ::std::vec::Vec<(::std::string::String, $crate::wasm::bindings::weave::node::types::Value)>,
                state: ::core::option::Option<::std::string::String>,
            ) -> ::core::result::Result<$crate::wasm::bindings::weave::node::types::HookOutcome, ::std::string::String> {
                $crate::wasm::on_action(&$plugin, kind, instance, action, params, cached, state)
            }
            fn on_finished(
                kind: ::std::string::String,
                instance: ::core::option::Option<u64>,
                params: ::std::string::String,
                cached: ::std::vec::Vec<(::std::string::String, $crate::wasm::bindings::weave::node::types::Value)>,
                state: ::core::option::Option<::std::string::String>,
            ) -> ::core::result::Result<$crate::wasm::bindings::weave::node::types::HookOutcome, ::std::string::String> {
                $crate::wasm::on_finished(&$plugin, kind, instance, params, cached, state)
            }
            fn compute_instance(
                instance: u64,
                kind: ::std::string::String,
                inputs: ::std::vec::Vec<(::std::string::String, $crate::wasm::bindings::weave::node::types::Value)>,
                params: ::std::string::String,
                state: ::core::option::Option<::std::string::String>,
            ) -> ::core::result::Result<
                ::std::vec::Vec<(::std::string::String, $crate::wasm::bindings::weave::node::types::Value)>,
                ::std::string::String,
            > {
                $crate::wasm::compute_instance(&$plugin, instance, kind, inputs, params, state)
            }
            fn release_instance(instance: u64) {
                $plugin.release_instance(instance);
            }
        }
        $crate::wasm::bindings::export!(__WeaveGuest with_types_in $crate::wasm::bindings);
    };
}
