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

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicUsize, Ordering};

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
pub const REVISION: &str = "weave-node 1.1";

/// What `use weave_node::prelude::*` brings in.
pub mod prelude {
    pub use crate::{Array, Compute, Ctx, DType, Json, Node, Value};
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
}

/// A host that ignores everything: tests, and examples run directly.
pub struct NoHost;

impl Host for NoHost {}

/// One evaluation's context.
pub struct Ctx<'a> {
    host: &'a mut dyn Host,
    state: Option<String>,
}

impl<'a> Ctx<'a> {
    pub fn new(host: &'a mut dyn Host, state: Option<String>) -> Self {
        Ctx { host, state }
    }
    pub fn status(&mut self, text: &str) {
        self.host.status(text);
    }
    pub fn progress(&mut self, done: f32) {
        self.host.progress(done.clamp(0.0, 1.0));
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
    /// The kind's `weave-declaration-1`.
    fn declaration() -> Json;
    /// A node with its input and parameter fields set from *inputs*.
    fn read(inputs: &Inputs) -> Result<Self, String>;
    /// Its output fields, into *outputs*.
    fn write(self, outputs: &mut Outputs);
    /// Bring *state*, saved under state api *from_api*, to [`Node::STATE_API`].
    fn migrate(from_api: u32, state: &str) -> Result<String, String>;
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
    pub declaration: fn() -> Json,
    pub compute: fn(&Inputs, &mut Ctx) -> Result<Outputs, String>,
    pub migrate: fn(u32, &str) -> Result<String, String>,
}

fn run<N: Node>(inputs: &Inputs, ctx: &mut Ctx) -> Result<Outputs, String> {
    let mut node = N::read(inputs)?;
    node.compute(ctx)?;
    let mut out = Outputs::new();
    node.write(&mut out);
    Ok(out)
}

/// The table entry for `N` (what [`export!`] lists).
pub const fn kind<N: Node>() -> Kind {
    Kind { kind: N::KIND, state_api: N::STATE_API, declaration: N::declaration, compute: run::<N>, migrate: N::migrate }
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

impl Plugin {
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

    /// Migrate *state* of *kind* from state api *from_api*.
    pub fn migrate(&self, kind: &str, from_api: u32, state: &str) -> Result<String, String> {
        let k = self.find(kind).ok_or_else(|| format!("{} has no kind {kind:?}", self.name))?;
        catch_unwind(AssertUnwindSafe(|| (k.migrate)(from_api, state))).unwrap_or_else(|e| Err(panic_text(e)))
    }
}

/// A control row for the derive: drops unset keys, and turns `choices`
/// into options.
#[doc(hidden)]
pub fn control(mut row: Json, choices: Json) -> Json {
    if let Json::Object(m) = &mut row {
        m.retain(|_, v| !v.is_null());
        if let Json::Array(items) = choices {
            let options: Vec<Json> = items
                .iter()
                .map(|c| match c {
                    Json::Object(_) => c.clone(),
                    other => json!({"label": other.as_str().map(str::to_string).unwrap_or_else(|| other.to_string()),
                                    "value": other}),
                })
                .collect();
            m.insert("option_pairs".into(), Json::Array(items.iter().map(|c| Json::Bool(c.is_object())).collect()));
            m.insert("options".into(), Json::Array(options));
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
        #[cfg(any(target_arch = "wasm32", feature = "check-wasm"))]
        $crate::__wasm_exports!(WEAVE_NODES);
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
    };
}

/// The component exports (`weave:node@1.1`), for [`export!`].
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
        }
        $crate::wasm::bindings::export!(__WeaveGuest with_types_in $crate::wasm::bindings);
    };
}
