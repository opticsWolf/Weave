// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Function components (`weave-fn 1.0`, RUST_MASTER_PLAN 5.3): the host of
//! the `weave:fn` world, shared by the [`WasmFunctionNode`] on the canvas
//! and Silk's `ToolLoader`.
//!
//! A component lists its functions ([`Function`]) and is called by name
//! with JSON arguments. Every call gets a fresh store and instance, so no
//! call sees what an earlier one left in memory, under the guarantees the
//! contract names: WASI 0.2 with no environment variables, no network
//! unless the [`Sandbox`] grants hosts, only the directories it grants, a
//! linear-memory cap (64 MiB unless set), a wall-clock timeout and an
//! optional fuel budget. The timeout and the cancel flag are enforced by
//! epoch interruption; whatever stops a call is classified once
//! ([`crate::wasm::classify_error`]), so the strings this host answers
//! with are `weave-fn 1.0`'s `conformance.json`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use serde_json::Value as Json;
use wasmtime::component::Component;
use wasmtime::{Store, UpdateDeadline};
use weave_core::declaration::Declaration;
use weave_core::kernels::Entry;
use weave_core::node::{Context, Kernel, KernelError, KernelOutput};
use weave_core::value::{Value, ValueMap};

use crate::wasm::{classify_error, engine, wasi_linker, GuestState, HostAbort, Sandbox};

mod bindings {
    wasmtime::component::bindgen!({
        path: "../weave-contracts/contracts/weave-fn/1.0",
        world: "tool-component",
    });
}

/// The contract a function component is built against.
pub const CONTRACT: &str = "weave-fn 1.0";

/// One function a component offers (`fn-decl`).
#[derive(Clone, Debug, PartialEq)]
pub struct Function {
    pub name: String,
    pub description: String,
    /// A JSON Schema of its arguments.
    pub params_schema: String,
    /// A JSON Schema of its answer.
    pub returns_schema: String,
    /// Whether it changes anything outside its answer.
    pub side_effects: bool,
}

/// What one call may use.
#[derive(Clone, Copy, Debug)]
pub struct FnLimits {
    /// Wall time per call (instantiation included).
    pub time: Duration,
    /// Linear memory per call, in bytes.
    pub memory: usize,
    /// Fuel per call (instructions, roughly); `None` meters none.
    pub fuel: Option<u64>,
}

impl Default for FnLimits {
    fn default() -> Self {
        FnLimits { time: Duration::from_secs(30), memory: 64 << 20, fuel: None }
    }
}

/// A loaded function component.
pub struct FunctionComponent {
    source: PathBuf,
    pre: bindings::ToolComponentPre<GuestState>,
    sandbox: Sandbox,
    limits: FnLimits,
    functions: Vec<Function>,
    /// Network uses the sandbox refused.
    pub refused_net: Arc<AtomicUsize>,
    /// Instances made (one per call, and one to list the functions).
    pub made: AtomicUsize,
}

impl FunctionComponent {
    /// Load the component at *path* in *sandbox* under *limits*, and list
    /// its functions.
    pub fn open(path: &Path, sandbox: Sandbox, limits: FnLimits) -> Result<FunctionComponent, String> {
        let engine = engine(limits.fuel.is_some());
        let component =
            Component::from_file(engine, path).map_err(|e| format!("{}: {e:#}", path.display()))?;
        // The world has no imports of its own: WASI is all a function gets.
        let linker = wasi_linker(engine)?;
        let ip = linker.instantiate_pre(&component).map_err(|e| format!("{}: {e:#}", path.display()))?;
        let pre = bindings::ToolComponentPre::new(ip)
            .map_err(|e| format!("{}: not a {CONTRACT} component: {e:#}", path.display()))?;
        let mut c = FunctionComponent {
            source: path.to_path_buf(),
            pre,
            sandbox,
            limits,
            functions: Vec::new(),
            refused_net: Default::default(),
            made: AtomicUsize::new(0),
        };
        c.functions = c.with_instance(None, |inst, store| {
            let decls = inst.call_list_functions(store)?;
            Ok(decls
                .into_iter()
                .map(|d| Function {
                    name: d.name,
                    description: d.description,
                    params_schema: d.params_schema_json,
                    returns_schema: d.returns_schema_json,
                    side_effects: d.side_effects,
                })
                .collect())
        })?;
        Ok(c)
    }

    pub fn source(&self) -> &Path {
        &self.source
    }

    /// The functions it offers, in its order.
    pub fn functions(&self) -> &[Function] {
        &self.functions
    }

    /// Call function *name* with *args_json* (a JSON object) in a fresh
    /// instance: its answer as JSON text, or why it failed. Raising
    /// *cancel* stops the call within a tick.
    pub fn call(
        &self,
        name: &str,
        args_json: &str,
        cancel: Option<Arc<AtomicBool>>,
    ) -> Result<String, String> {
        if !self.functions.iter().any(|f| f.name == name) {
            let names: Vec<&str> = self.functions.iter().map(|f| f.name.as_str()).collect();
            return Err(format!("the component has no function {name:?}; it has {}", list_or_none(&names)));
        }
        self.with_instance(cancel, |inst, store| inst.call_call(store, name, args_json))?
    }

    /// Run *f* on a fresh instance under the limits.
    fn with_instance<T>(
        &self,
        cancel: Option<Arc<AtomicBool>>,
        f: impl FnOnce(&bindings::ToolComponent, &mut Store<GuestState>) -> wasmtime::Result<T>,
    ) -> Result<T, String> {
        let state = GuestState::sandboxed(&self.sandbox, self.limits.memory, self.refused_net.clone())?;
        let mut store = Store::new(engine(self.limits.fuel.is_some()), state);
        store.limiter(|s| s.store_limits());
        if let Some(fuel) = self.limits.fuel {
            store.set_fuel(fuel).map_err(|e| format!("{e:#}"))?;
        }
        let deadline = Instant::now() + self.limits.time;
        store.epoch_deadline_callback(move |_| {
            if cancel.as_ref().is_some_and(|c| c.load(Ordering::Relaxed)) {
                return Err(wasmtime::Error::new(HostAbort::Cancelled));
            }
            if Instant::now() >= deadline {
                return Err(wasmtime::Error::new(HostAbort::TimeBudgetExceeded));
            }
            Ok(UpdateDeadline::Continue(1))
        });
        store.set_epoch_deadline(1);
        self.made.fetch_add(1, Ordering::Relaxed);
        let inst = match self.pre.instantiate(&mut store) {
            Ok(inst) => inst,
            Err(e) => return Err(classify_error(&e, store.data().memory_exceeded())),
        };
        match f(&inst, &mut store) {
            Ok(answer) => Ok(answer),
            Err(e) => Err(classify_error(&e, store.data().memory_exceeded())),
        }
    }
}

fn list_or_none(names: &[&str]) -> String {
    if names.is_empty() {
        "none".into()
    } else {
        names.join(", ")
    }
}

// --- the canvas node ----------------------------------------------------------

/// A component's load key: its file's modification time and size.
type Key = (Option<SystemTime>, u64);

/// The loaded components, by path, each with the key it was loaded under.
type Cache = HashMap<PathBuf, (Key, Arc<FunctionComponent>)>;

/// Components the node has loaded, by path, kept while the file is
/// unchanged (its modification time and size).
fn loaded(path: &Path) -> Result<Arc<FunctionComponent>, String> {
    static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
    let meta = std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let key = (meta.modified().ok(), meta.len());
    let cache = CACHE.get_or_init(Default::default);
    if let Some((k, c)) = cache.lock().unwrap().get(path) {
        if *k == key {
            return Ok(c.clone());
        }
    }
    let c = Arc::new(FunctionComponent::open(path, Sandbox::default(), FnLimits::default())?);
    cache.lock().unwrap().insert(path.to_path_buf(), (key, c.clone()));
    Ok(c)
}

/// The declaration of the `WasmFunctionNode`.
pub fn declaration() -> Declaration {
    static DECL: OnceLock<Declaration> = OnceLock::new();
    DECL.get_or_init(|| {
        let mut d: Declaration = serde_json::from_str(include_str!("function_node.json"))
            .expect("the WasmFunctionNode declaration parses");
        d.state.signature = d.signature();
        d
    })
    .clone()
}

/// `WasmFunctionNode`: calls one function of a function component with
/// the `args` dict and puts its JSON answer on `result`.
#[derive(Default)]
pub struct WasmFunction;

fn text(inputs: &ValueMap, key: &str) -> String {
    match inputs.get(key) {
        None | Some(Value::None) => String::new(),
        Some(Value::Str(s)) => s.trim().to_string(),
        Some(other) => other.to_json().map(|j| j.to_string()).unwrap_or_default(),
    }
}

impl WasmFunction {
    fn run(inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, String> {
        let source = text(inputs, "component");
        if source.is_empty() {
            ctx.display("functions", Value::str(""));
            ctx.display("status", Value::str("Pick a component."));
            return Ok(KernelOutput::Map([("result".to_string(), Value::None)].into_iter().collect()));
        }
        let path = PathBuf::from(&source);
        if !path.is_file() {
            return Err(format!("No file at {source}."));
        }
        let component = loaded(&path)?;
        let listing: Vec<String> = component
            .functions()
            .iter()
            .map(|f| {
                let mark = if f.side_effects { " (side effects)" } else { "" };
                if f.description.is_empty() {
                    format!("{}{mark}", f.name)
                } else {
                    format!("{}{mark}: {}", f.name, f.description)
                }
            })
            .collect();
        ctx.display("functions", Value::str(listing.join("\n")));
        let wanted = text(inputs, "function");
        let name = if wanted.is_empty() {
            component
                .functions()
                .first()
                .map(|f| f.name.clone())
                .ok_or("the component offers no functions")?
        } else {
            wanted
        };
        let args = match inputs.get("args") {
            None | Some(Value::None) => "{}".to_string(),
            Some(Value::Str(s)) => {
                let parsed: Json = serde_json::from_str(s).map_err(|e| format!("args is not JSON: {e}"))?;
                parsed.to_string()
            }
            Some(v) => v.to_json().ok_or("args has no JSON form")?.to_string(),
        };
        let t = Instant::now();
        let answer = component.call(&name, &args, Some(ctx.cancel_flag()))?;
        let result: Json = serde_json::from_str(&answer)
            .map_err(|e| format!("{name} answered text that is not JSON: {e}"))?;
        ctx.display("status", Value::str(format!("{name}: answered in {} ms.", t.elapsed().as_millis())));
        Ok(KernelOutput::Map([("result".to_string(), Value::from_json(&result))].into_iter().collect()))
    }
}

impl Kernel for WasmFunction {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        if ctx.is_cancelled() {
            return Ok(KernelOutput::Map(ValueMap::new()));
        }
        Self::run(inputs, ctx).map_err(|why| {
            ctx.display("status", Value::str(format!("Failed: {why}")));
            KernelError::new(why)
        })
    }
}

fn make() -> Box<dyn Kernel> {
    Box::new(WasmFunction)
}

/// The catalog entry of the `WasmFunctionNode`.
pub fn entries() -> Vec<Entry> {
    let mut e = Entry::new("WasmFunctionNode", declaration(), make);
    for p in e.spec.inputs.iter_mut().chain(e.spec.outputs.iter_mut()) {
        let t = weave_core::types::TypeRegistry::builtin();
        p.datatype = t.name(t.resolve(&p.datatype)).to_string();
    }
    vec![e]
}
