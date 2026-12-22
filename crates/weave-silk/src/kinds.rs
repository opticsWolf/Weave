// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Every `silk-nodes` kind as a Weave kind (SILK_RUST_PLAN §17.1 item 1).
//!
//! `silk-nodes` describes its 50 kinds as data — a `weave-declaration-2` JSON
//! string, a constructor, `facts`/`shape` hooks — and knows nothing about
//! Weave. This module is the whole adapter:
//!
//! ```text
//! silk_nodes::catalog() ─► KindEntry { id, declaration, make }
//!      declaration ──► weave_core::declaration::Declaration  (parsed, not rebuilt)
//!      make        ──► SilkKernelAdapter  (weave_core::Kernel)
//!                        └─ SilkKernelHooks (weave_core::Hooks: on_action, facts, shape)
//! ```
//!
//! ## Why the makers are indexed
//!
//! `weave_core::kernels::Make` is a bare `fn`, so a catalog entry's constructor
//! cannot capture anything — not the runtime, and not which kind it builds.
//! `MAKERS` therefore holds one instantiation of `fn make_indexed<const I>` per
//! row of `silk_nodes::catalog()`, in order: a constructor reads the row it was
//! compiled for, so no kind name is written twice and reordering Silk's table
//! cannot desynchronise it. A test holds the table to `silk_nodes::KINDS.len()`.
//!
//! The runtime comes from [`crate::runtime::attached`], for the reason
//! [`crate::runtime`] gives: one `Arc<SilkRuntime>` per process (§4.1).
//!
//! ## What a kind becomes
//!
//! * `compute` → `compute_or_detach`: a kind that answers in line is
//!   `KernelOutput::Map`, one that hands its work to a run is
//!   `KernelOutput::Detached { token }` (§15.3, §17.3).
//! * `on_action` → [`Hooks::on_action`], with `ActionOutcome::Reevaluate` as
//!   `ui.execute()`, and every display and pulse the action asked for forwarded
//!   onto the `Ui`.
//! * `on_pulse` → [`Hooks::on_pulse`], which is
//!   [`SilkKernelHooks::dispatch_pulse`]: a Prompt's `chat` wire carrying a
//!   message runs the agent and a stop does not (§17.3).
//! * live chunks → [`Hooks::on_stream`] for the four event sinks, whose
//!   `events` input is fed one chunk at a time so a Chat Display's log grows
//!   while the agent it is wired to is still streaming (§17.2).
//! * `facts`/`shape` → the hooks' own, so a dynamic kind reshapes natively: a
//!   `silk.model_fallback` grows its `×N` members through [`Hooks`] like any
//!   other dynamic node (R6).

use std::sync::{Arc, Mutex, MutexGuard, RwLock};

use serde_json::Value as J;
use silk_nodes::kernel::SilkShape;
use silk_nodes::{LiveSink, SilkKernel};
use silk_runtime::SilkRuntime;
use weave_core::declaration::{ControlDecl, Declaration, LAYOUT_KINDS};
use weave_core::kernels::{Catalog, Entry};
use weave_core::node::{
    Context, Hooks, Kernel, KernelError, KernelOutput, ParamSpec, PortSpec, Role, Shape, Ui,
};
use weave_core::types::{TypeId, TypeRegistry};
use weave_core::value::{Value, ValueMap};

use crate::live::{
    CoalescingDetachedLive, ContextLiveSink, json_to_value, port_values, value_map, value_to_json,
};
use crate::runtime_cell::attached;

/// The first type id Silk's port types get: Python's `PortRegistry` reserves ids
/// from 200 for custom types (§5.1), and the core's own stop at 145.
pub const SILK_TYPE_BASE: TypeId = 200;

/// One kind's declaration, parsed (`weave-declaration-2`).
pub fn declaration(kind: &str) -> Option<Declaration> {
    silk_nodes::kind(kind).and_then(|entry| parse_declaration(entry).ok())
}

/// Every kind's declaration, in `silk_nodes::catalog()` order.
pub fn declarations() -> Vec<Declaration> {
    silk_nodes::catalog().iter().map(parse_entry).collect()
}

/// Whether *class* is a V6 Silk class name, which v7 does not migrate
/// (`silk_nodes::LEGACY_V6_CLASSES`): a saved `SilkTaskNode` is not a
/// `silk.task`, it is a file to rebuild (§18, M-S9d).
pub fn is_legacy_v6_class(class: &str) -> bool {
    silk_nodes::is_legacy_v6_class(class)
}

/// The v7 kind that replaces the V6 Silk *class* (`Some("silk.task")` for
/// `"SilkTaskNode"`), when *class* is one of Silk's 40 V6 classes.
pub fn legacy_v6_replacement(class: &str) -> Option<&'static str> {
    silk_nodes::legacy_v6_replacement(class)
}

/// Why a session holding *class* is refused, when it is a V6 Silk class: what
/// a person reads in the load's error, with the v7 kind that replaces it and
/// where the Qt canvas that ran the V6 classes now lives (the `legacy-qt-v0.1`
/// archive tag).
///
/// `None` for everything that is not one of Silk's 40 V6 classes, so every
/// non-Silk class — and every v7 `silk.*` kind — loads exactly as it always did.
pub fn legacy_v6_reason(class: &str) -> Option<String> {
    let replacement = legacy_v6_replacement(class)?;
    Some(format!(
        "Rust Silk v7 does not migrate V6 Silk nodes; rebuild with {replacement:?} \
         (the Qt canvas that opens them is archived on tag `legacy-qt-v0.1`)"
    ))
}

fn parse_declaration(entry: &silk_nodes::KindEntry) -> Result<Declaration, serde_json::Error> {
    serde_json::from_str(entry.declaration)
}

/// A kind's declaration, with a failure that names the kind: Silk's own test
/// suite holds every declaration to the schema, so this cannot fail in a build
/// that passes, and a build that does not must say which kind it was.
fn parse_entry(entry: &silk_nodes::KindEntry) -> Declaration {
    parse_declaration(entry)
        .unwrap_or_else(|error| panic!("{}: its declaration does not parse: {error}", entry.id))
}

/// Register Silk's port types (`silk_wire::PORT_TYPES`), with the names
/// Python's `silk_ports.py` registers, so a saved wire's datatype resolves to
/// the port type it was written as. `dirpath_list` is built into Weave core
/// (id 123), so that row is idempotent and keeps the core id; the other 22
/// take custom ids from `SILK_TYPE_BASE`.
///
/// `TypeRegistry` carries types and casts, not canvas colours: a colour index is
/// a front end's business and `silk-wire` keeps it for that.
pub fn register_types(types: &mut TypeRegistry) {
    for (index, port) in silk_wire::PORT_TYPES.iter().enumerate() {
        // No parent: `model_handle` is not a `dict` to the canvas, and Python
        // registers them with `base_type_id = -1` for the same reason.
        types.register(SILK_TYPE_BASE + index as TypeId, port.name, -1);
    }
}

/// Register all 50 kinds on *catalog*, with the runtime their kernels reach.
///
/// A kind's declaration is parsed, not rebuilt: `Declaration::to_spec` gives the
/// engine's `NodeSpec` (ports, controls, manual execution, structure keys), so
/// what a canvas shows and what the engine runs are the same data.
///
/// Every V6 Silk class is then **refused** on the same catalog
/// ([`Catalog::reject_class`]): v7 does not migrate them (§18, M-S9d), so a
/// session holding one fails to load as a whole, naming the class and the kind
/// that replaces it, instead of loading as a ghost placeholder or as an alias
/// of a v7 kind. Nothing else is refused — a V6 stdlib, NumPy, Polars or Veil
/// graph loads in this same session exactly as it always did.
///
/// *runtime* also becomes the process's runtime ([`crate::runtime::attach`]),
/// which is what the constructors read.
pub fn register_catalog(catalog: &mut Catalog, runtime: Arc<SilkRuntime>) {
    crate::runtime_cell::attach(&runtime);
    for (index, entry) in silk_nodes::catalog().iter().enumerate() {
        let declaration = parse_entry(entry);
        let spec = spec_of(&declaration, entry);
        catalog.add(Entry { kind: entry.id, spec, declaration, make: MAKERS[index] });
    }
    // Silk's own 40 V6 class names, refused one by one with what to rebuild
    // them as. `Catalog::reject_class` is named in full: `NodeFactory` is in
    // scope here (the document's), whose one-argument `reject_class` would win
    // the method call.
    for legacy in silk_nodes::LEGACY_V6_CLASSES {
        let reason = legacy_v6_reason(legacy.class).expect("in LEGACY_V6_CLASSES");
        Catalog::reject_class(catalog, legacy.class, reason);
    }
}

/// The engine's `NodeSpec` for a declaration, with the shape its kind starts
/// from.
///
/// `Declaration::to_spec` is the core's own reading of a declaration, and it is
/// what most kinds get. A **dynamic** kind needs two more steps, because what
/// decides its shape is not a control:
///
/// * `weave_core`'s R6 consults a node's hooks only when it has structure keys
///   (`Engine::reshape` builds facts from `effective_values`, which reads the
///   keys), and `silk.model_fallback` is dynamic with no keys at all. So a
///   dynamic kind with no keys is registered with its declared input ports as
///   keys — the whole set the engine can watch — and its `facts`/`shape` hooks
///   then run for it as for any other dynamic node.
/// * A fresh node should also *start* with the shape its kind grows from, so the
///   open slot a person wires exists before the first evaluation. The kind is
///   asked for it here, through the same `shape` hook the engine will call.
fn spec_of(declaration: &Declaration, entry: &silk_nodes::KindEntry) -> weave_core::node::NodeSpec {
    let mut spec = declaration.to_spec();
    if !declaration.structure.dynamic {
        return spec;
    }
    if spec.structure_keys.is_empty() {
        spec.structure_keys = declaration.inputs.iter().map(|port| port.name.clone()).collect();
    }
    let kernel = (entry.make)();
    if let Some(shape) = kernel.shape(&serde_json::Value::Null) {
        let shape = shape_from_silk(shape);
        spec.inputs = shape.inputs;
        spec.outputs = shape.outputs;
        spec.params = shape.params;
    }
    spec
}

macro_rules! silk_makers {
    ($($index:literal),* $(,)?) => {
        /// One constructor per row of `silk_nodes::catalog()`, in order: each
        /// instantiation binds its row at compile time, so no kind is named
        /// twice (this module's note on the makers).
        static MAKERS: [fn() -> Box<dyn Kernel>; silk_nodes::KINDS.len()] = [
            $(make_indexed::<$index>),*
        ];
    };
}

silk_makers!(
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28,
    29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43, 44, 45, 46, 47, 48, 49,
);

/// The kernel for row `I` of `silk_nodes::catalog()`.
fn make_indexed<const I: usize>() -> Box<dyn Kernel> {
    let entry = &silk_nodes::catalog()[I];
    Box::new(SilkKernelAdapter::new(entry.id, (entry.make)(), attached()))
}

/// A Silk kernel as a Weave one: `weave_core::Kernel` plus its hooks.
///
/// The kernel itself is behind one `Arc<Mutex<..>>` because the engine keeps two
/// halves of a node: a `Kernel` a job may hold on a worker thread, and a `Hooks`
/// that runs on the engine's thread — a button pressed *while* the node computes
/// (a countdown's Pause) is one lock, not two kernels.
pub struct SilkKernelAdapter {
    /// The kind this adapter was built for (`"silk.task"`), shared with the
    /// hooks.
    kind: Arc<str>,
    /// The Silk kernel, shared with [`SilkKernelAdapter::hooks`].
    kernel: Arc<Mutex<Box<dyn SilkKernel>>>,
    /// The process's runtime, when it had one: `None` computes without one, as
    /// `SilkCx::detached` allows, so a kind with no resource needs no pool.
    runtime: Option<Arc<SilkRuntime>>,
    /// The node's uid (§5: runtime resources are keyed by it). Shared with the
    /// hooks, so `dispatch_pulse` names the node the same way `compute` does.
    node_uid: Arc<RwLock<String>>,
    hooks: Arc<SilkKernelHooks>,
}

/// Run *call* with a `SilkCx` over *sink* on *kernel*, with the runtime when
/// there is one: what both halves of a node do before a kind's own call.
///
/// §5: a port value *names* the resource it wants, so a kind with no runtime
/// needs none at all.
fn with_kernel_cx<T>(
    kernel: &Mutex<Box<dyn SilkKernel>>,
    runtime: Option<&Arc<SilkRuntime>>,
    uid: &str,
    sink: &mut dyn LiveSink,
    call: impl FnOnce(&mut dyn SilkKernel, &mut silk_nodes::SilkCx<'_>) -> T,
) -> T {
    let mut kernel = kernel.lock().unwrap_or_else(|e| e.into_inner());
    let kernel: &mut dyn SilkKernel = kernel.as_mut();
    match runtime {
        Some(runtime) => {
            let mut cx = silk_nodes::SilkCx::new(runtime, uid, sink);
            call(kernel, &mut cx)
        }
        None => {
            let mut cx = silk_nodes::SilkCx::detached(uid, sink);
            call(kernel, &mut cx)
        }
    }
}

impl SilkKernelAdapter {
    /// A new node's kernel for *kind*, over *kernel*.
    pub fn new(kind: &str, kernel: Box<dyn SilkKernel>, runtime: Option<Arc<SilkRuntime>>) -> Self {
        let kind: Arc<str> = Arc::from(kind);
        let node_uid = Arc::new(RwLock::new(format!("{kind}:new")));
        let kernel = Arc::new(Mutex::new(kernel));
        let (arrives_by_pulse, arrives_by_stream) = port_kinds(&kind);
        let hooks = Arc::new(SilkKernelHooks {
            kind: kind.clone(),
            kernel: kernel.clone(),
            runtime: runtime.clone(),
            node_uid: node_uid.clone(),
            pulses: Mutex::new(Vec::new()),
            arrives_by_pulse,
            arrives_by_stream,
        });
        SilkKernelAdapter { kind, kernel, runtime, node_uid, hooks }
    }

    /// The kind this kernel computes.
    pub fn kind(&self) -> &str {
        &self.kind
    }

    /// Tell the kernel which node it is: what a document factory does when it
    /// makes a node, so a run, a decision and a control call name the same node
    /// the canvas does. A kernel never told says `"<kind>:new"`.
    pub fn set_node_uid(&self, uid: &str) {
        *self.node_uid.write().unwrap_or_else(|e| e.into_inner()) = uid.to_string();
    }

    /// The node's uid, as this kernel sees it.
    pub fn node_uid(&self) -> String {
        self.node_uid.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// This kernel's hooks: the same kernel, for the engine's main thread.
    pub fn hooks(&self) -> Arc<SilkKernelHooks> {
        self.hooks.clone()
    }

    fn lock_kernel(&self) -> MutexGuard<'_, Box<dyn SilkKernel>> {
        self.kernel.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Run *call* with a `SilkCx` over *sink*, with the runtime when there is
    /// one.
    fn with_cx<T>(
        &self,
        sink: &mut dyn LiveSink,
        call: impl FnOnce(&mut dyn SilkKernel, &mut silk_nodes::SilkCx<'_>) -> T,
    ) -> T {
        let uid = self.node_uid();
        with_kernel_cx(&self.kernel, self.runtime.as_ref(), &uid, sink, call)
    }
}

impl Kernel for SilkKernelAdapter {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        // Read the live handle *before* the context is borrowed mutably: a
        // detached run forwards through it for as long as it lasts.
        let live = ctx.live_handle();
        let inputs = port_values(inputs);
        let uid = self.node_uid();
        let runtime = self.runtime.clone();
        let mut sink = ContextLiveSink::new(ctx);
        let outcome = {
            let mut kernel = self.lock_kernel();
            let kernel: &mut dyn SilkKernel = kernel.as_mut();
            let cx = match &runtime {
                Some(runtime) => silk_nodes::SilkCx::new(runtime, &uid, &mut sink),
                // §5: a port value *names* the resource it wants, so a kind
                // with none needs no runtime at all.
                None => silk_nodes::SilkCx::detached(&uid, &mut sink),
            };
            let mut cx = match live {
                Some(handle) => cx.with_detached_live(Arc::new(CoalescingDetachedLive::new(handle))),
                None => cx,
            };
            kernel.compute_or_detach(&inputs, &mut cx)
        };
        // A pulse fired mid-compute has no `Context` to land on; it becomes the
        // node's hooks' business, where a host fires it (see `live`'s note).
        self.hooks.record_pulses(sink.take_pulses());
        match outcome {
            Ok(silk_nodes::ComputeOutcome::Done(outputs)) => Ok(KernelOutput::Map(value_map(&outputs))),
            Ok(silk_nodes::ComputeOutcome::Detached { token }) => Ok(KernelOutput::Detached { token }),
            Err(error) => Err(KernelError::new(error.message)),
        }
    }

    fn get_state(&self) -> Value {
        json_to_value(&self.lock_kernel().get_state())
    }

    fn set_state(&mut self, state: &Value) {
        self.lock_kernel().set_state(&value_to_json(state));
    }

    /// Stop the run the kernel started (§15.3's cancel hook). The Silk call takes
    /// a context, and a stop may still show something: its effects are dropped,
    /// because the run is ending and the node no longer shows it.
    fn cancel_detached(&mut self, token: &str) {
        let mut sink = silk_nodes::sinks::RecordingSink::new();
        self.with_cx(&mut sink, |kernel, cx| kernel.cancel_detached(token, cx));
    }

    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(self.hooks.clone())
    }
}

/// A Silk kind's main-thread half: buttons, a dynamic node's shape, and the
/// pulse and stream seams.
pub struct SilkKernelHooks {
    kind: Arc<str>,
    kernel: Arc<Mutex<Box<dyn SilkKernel>>>,
    runtime: Option<Arc<SilkRuntime>>,
    node_uid: Arc<RwLock<String>>,
    /// Pulses an in-line compute fired, waiting for a host to fire them
    /// ([`SilkKernelHooks::take_pulses`]).
    pulses: Mutex<Vec<(String, Value)>>,
    /// The kind reads exec pulses: its declaration has an `exec` input
    /// (§17.3). Read once, when the node is made, because the engine asks on
    /// every pulse.
    arrives_by_pulse: bool,
    /// The kind reads live stream chunks: its declaration has an `events`
    /// input (§17.2, the four event sinks).
    arrives_by_stream: bool,
}

/// Whether *kind* reads pulses and streams, from the input ports its
/// declaration gives it: `exec` is a pulse a button or a wire sends (§17.3),
/// `events` a live stream an agent produces while it runs (§17.2).
fn port_kinds(kind: &str) -> (bool, bool) {
    let Some(declaration) = declaration(kind) else { return (false, false) };
    let has = |datatype: &str| declaration.inputs.iter().any(|port| port.datatype == datatype);
    (has("exec"), has("events"))
}

impl SilkKernelHooks {
    /// The kind these hooks belong to.
    pub fn kind(&self) -> &str {
        &self.kind
    }

    /// The node's uid, as the kernel sees it.
    pub fn node_uid(&self) -> String {
        self.node_uid.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// The pulses an evaluation fired: `(port, payload)`, in the order they
    /// fired. The engine applies a *nested* run's pulses with its ending; an
    /// in-line compute's have no context to land on, so a host takes them here
    /// after the evaluation.
    pub fn take_pulses(&self) -> Vec<(String, Value)> {
        std::mem::take(&mut *self.pulses.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// The pulses waiting, without taking them.
    pub fn pulses(&self) -> Vec<(String, Value)> {
        self.pulses.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn record_pulses(&self, pulses: Vec<(String, J)>) {
        if pulses.is_empty() {
            return;
        }
        let mut held = self.pulses.lock().unwrap_or_else(|e| e.into_inner());
        held.extend(pulses.into_iter().map(|(port, value)| (port, json_to_value(&value))));
    }

    fn lock_kernel(&self) -> MutexGuard<'_, Box<dyn SilkKernel>> {
        self.kernel.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Run *call* with a `SilkCx` over *sink*, with the runtime when there is
    /// one.
    fn with_cx<T>(
        &self,
        sink: &mut dyn LiveSink,
        call: impl FnOnce(&mut dyn SilkKernel, &mut silk_nodes::SilkCx<'_>) -> T,
    ) -> T {
        let uid = self.node_uid();
        with_kernel_cx(&self.kernel, self.runtime.as_ref(), &uid, sink, call)
    }

    /// An exec pulse arrived on *port*: the seam [`Hooks::on_pulse`] needs
    /// (SILK_RUST_PLAN §17.3).
    ///
    /// The kind decides: a Prompt's `chat` wire carries a message the agent
    /// takes (`Reevaluate`, which is `ui.execute()`) or a stop it obeys
    /// (`Continue`, and the node is not run).
    pub fn dispatch_pulse(&self, port: &str, payload: &Value, ui: &mut Ui) -> Result<(), KernelError> {
        let payload = value_to_json(payload);
        self.run_hook(port, ui, |kernel, cx| kernel.on_pulse(port, &payload, cx))
    }

    /// Run one of a kind's hook calls over a `UiSink`, then apply what it asked
    /// for: its pulses onto *ui*, and `Reevaluate` as `ui.execute()`.
    fn run_hook(
        &self,
        what: &str,
        ui: &mut Ui,
        call: impl FnOnce(
            &mut dyn SilkKernel,
            &mut silk_nodes::SilkCx<'_>,
        ) -> Result<silk_nodes::ActionOutcome, silk_nodes::NodeError>,
    ) -> Result<(), KernelError> {
        let (outcome, pulses) = {
            let mut sink = UiSink::new(&mut *ui);
            let outcome = self.with_cx(&mut sink, call);
            (outcome, sink.into_pulses())
        };
        for (port, value) in pulses {
            ui.pulse(&port, value);
        }
        match outcome {
            Ok(silk_nodes::ActionOutcome::Continue) => Ok(()),
            Ok(silk_nodes::ActionOutcome::Reevaluate) => {
                ui.execute();
                Ok(())
            }
            Err(error) => Err(self.failed(what, error)),
        }
    }

    fn failed(&self, what: &str, error: silk_nodes::NodeError) -> KernelError {
        KernelError::new(format!("{what} on {}: {}", self.kind, error.message))
    }
}

impl Hooks for SilkKernelHooks {
    /// A button: the kind's `on_action`, then `Reevaluate` as `ui.execute()`,
    /// and every display and pulse the kind asked for onto the `Ui`.
    fn on_action(&self, name: &str, ui: &mut Ui) -> Result<(), KernelError> {
        self.run_hook(name, ui, |kernel, cx| kernel.on_action(name, cx))
    }

    /// A kind with an `exec` input reads the pulses that land there: a Prompt's
    /// `chat` wire is a message the agent takes, or a stop it obeys (§17.3).
    fn wants_pulse(&self) -> bool {
        self.arrives_by_pulse
    }

    /// [`SilkKernelHooks::dispatch_pulse`]: the kind decides. `Reevaluate`
    /// becomes `ui.execute()`, so a queued message runs the agent, and a
    /// stop is a `Continue`, so it does not.
    fn on_pulse(&self, port: &str, payload: &Value, ui: &mut Ui) -> Result<(), KernelError> {
        self.dispatch_pulse(port, payload, ui)
    }

    /// A kind with an `events` input reads what an upstream agent streams while
    /// it runs: the four sinks — Chat Display, Hook Monitor, Plan Viewer, Task
    /// Hub (§17.2).
    fn wants_stream(&self) -> bool {
        self.arrives_by_stream
    }

    /// A live chunk arrived on *port*: the sink evaluates with it as that
    /// input's value, and the displays it sets are what the node shows —
    /// applied as the run goes, while the upstream agent is still streaming, so
    /// a Chat Display's log grows mid-run rather than at the end.
    ///
    /// The engine ignores an error here on purpose (a hook must not fail the run
    /// it was reading), so a sink that cannot read a chunk simply shows what it
    /// had.
    fn on_stream(&self, port: &str, value: &Value, ui: &mut Ui) -> Result<(), KernelError> {
        let inputs = silk_nodes::PortValues::new().with(port, value_to_json(value));
        let mut sink = UiSink::new(&mut *ui);
        match self.with_cx(&mut sink, |kernel, cx| kernel.compute(&inputs, cx)) {
            Ok(_outputs) => Ok(()),
            Err(error) => Err(self.failed(port, error)),
        }
    }

    /// A dynamic node's facts, from the effective values of its structure keys:
    /// the engine compares them, and only a change reshapes (R6).
    fn facts(&self, values: &ValueMap) -> Result<Value, KernelError> {
        let inputs = port_values(values);
        match self.lock_kernel().facts(&inputs) {
            Some(facts) => Ok(json_to_value(&facts)),
            None => Err(KernelError::new(format!("{} has no dynamic shape", self.kind))),
        }
    }

    /// The node's whole shape for *facts*: Silk's ports and control rows, as the
    /// engine's `Shape`.
    fn shape(&self, facts: &Value) -> Result<Shape, KernelError> {
        match self.lock_kernel().shape(&value_to_json(facts)) {
            Some(shape) => Ok(shape_from_silk(shape)),
            None => Err(KernelError::new(format!("{} has no dynamic shape", self.kind))),
        }
    }
}

/// A Silk `SilkShape` as the engine's [`Shape`]: the ports one for one, and the
/// control rows through the declaration's own reading, so a reshaped node has
/// the controls its declaration gives it.
pub fn shape_from_silk(shape: SilkShape) -> Shape {
    let port = |port: silk_nodes::kernel::PortShape| PortSpec { name: port.name, datatype: port.datatype };
    Shape {
        inputs: shape.inputs.into_iter().map(port).collect(),
        outputs: shape.outputs.into_iter().map(port).collect(),
        params: shape
            .controls
            .iter()
            .filter_map(|row| serde_json::from_value::<ControlDecl>(row.clone()).ok())
            .filter_map(|row| param_from_control(&row))
            .collect(),
    }
}

/// One control row as a parameter: `Declaration::to_spec`'s rules, for the rows
/// a dynamic shape splices in.
fn param_from_control(control: &ControlDecl) -> Option<ParamSpec> {
    if LAYOUT_KINDS.contains(&control.kind.as_str()) {
        return None;
    }
    let name = control.name.clone()?;
    let default = match control.kind.as_str() {
        "choice" => match control.default.as_ref().filter(|default| !default.is_null()) {
            Some(default) => Value::from_json(default),
            None => control
                .options
                .as_deref()
                .and_then(|options| options.first())
                .map(|option| Value::from_json(&option.value))
                .unwrap_or_default(),
        },
        _ => control.default.as_ref().map(Value::from_json).unwrap_or_default(),
    };
    let role = match control.kind.as_str() {
        "action" => Role::Action,
        "display" | "progress" => Role::Display,
        _ => control.role.as_deref().and_then(Role::parse).unwrap_or(Role::Internal),
    };
    Some(ParamSpec {
        name,
        role,
        persist: !matches!(role, Role::Display | Role::Action) && control.persisted != Some(false),
        default,
        enabled: control.enabled != Some(false),
        history: control.history.and_then(|history| usize::try_from(history).ok()).unwrap_or(0),
    })
}

/// `silk_nodes::LiveSink` over a [`Ui`]: what a button's handler — or a sink
/// answering a live chunk — shows.
///
/// `display` and `stream` are the `Ui`'s own calls, so the engine applies them
/// exactly as it applies a native hook's (a stream goes on to the nodes wired
/// here that read streams). Progress is the bar a display row sets, so it is
/// dropped rather than invented; a pulse is held in order and fired onto the
/// `Ui` when the hook returns.
struct UiSink<'a> {
    ui: &'a mut Ui,
    pulses: Vec<(String, Value)>,
}

impl<'a> UiSink<'a> {
    fn new(ui: &'a mut Ui) -> Self {
        UiSink { ui, pulses: Vec::new() }
    }

    fn into_pulses(self) -> Vec<(String, Value)> {
        self.pulses
    }
}

impl LiveSink for UiSink<'_> {
    fn display(&mut self, name: &str, value: J) {
        self.ui.display(name, json_to_value(&value));
    }

    fn stream(&mut self, port: &str, value: J) {
        self.ui.stream(port, json_to_value(&value));
    }

    fn progress(&mut self, _percent: f64, _message: Option<&str>) {}

    fn pulse(&mut self, port: &str, value: J) {
        self.pulses.push((port.to_string(), json_to_value(&value)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_silk_kind_parses_and_has_a_constructor() {
        assert_eq!(MAKERS.len(), silk_nodes::catalog().len());
        let parsed = declarations();
        let expected = silk_nodes::KINDS.len();
        assert!(expected >= 39, "§15.1 + M8 vram_manager: >= 39 kinds, got {expected}");
        assert_eq!(parsed.len(), expected);
        for (declaration, entry) in parsed.iter().zip(silk_nodes::catalog()) {
            assert_eq!(declaration.kind, entry.id);
            assert_eq!(declaration.format, weave_core::declaration::FORMAT);
            if let Err(errors) = declaration.validate() {
                panic!("{}: {errors:?}", entry.id);
            }
        }
    }

    #[test]
    fn every_maker_builds_a_kernel_for_its_row() {
        // Which row a maker binds is a compile-time property of
        // `make_indexed::<I>`; what a test can hold is that every row builds a
        // kernel, and that it arrives with the hooks the engine's main thread
        // needs (a button works while a job holds the kernel).
        assert_eq!(MAKERS.len(), silk_nodes::catalog().len(), "one maker per kind");
        for (index, entry) in silk_nodes::catalog().iter().enumerate() {
            let kernel = (MAKERS[index])();
            assert!(kernel.hooks().is_some(), "{}: a Silk kind has hooks", entry.id);
            // The state a kind keeps is its own (a fresh `silk.agent` starts a
            // conversation id); what crossing the boundary must not do is lose
            // it, which `declarations.rs` checks against the kind's own answer.
        }
    }

    #[test]
    fn a_shape_reads_its_control_rows_as_parameters() {
        let shape = silk_nodes::kinds::model_fallback::shape_for(1);
        let shape = shape_from_silk(shape);
        assert_eq!(shape.inputs.len(), 4, "primary, fallback and two grown members");
        assert_eq!(shape.outputs.len(), 1, "the model the chain resolved");
        assert!(!shape.params.is_empty(), "a shape keeps the declaration's controls");
    }
}
