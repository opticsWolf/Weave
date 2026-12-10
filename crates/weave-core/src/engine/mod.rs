// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The dataflow engine: `weave/engine/dataflow.py` + `headless.py`.
//!
//! Semantics are those of `DataFlowCore`, rule for rule:
//!
//! * **Dirty propagation.**  `set_dirty` stops at an already-dirty node;
//!   the downstream walk is an explicit worklist (no recursion depth
//!   limit) that expands a node only when it went from clean to dirty.
//! * **Lazy pull.**  `request` evaluates a dirty node on demand, with a
//!   `visited` set guarding against cycles (a node met again serves its
//!   cache).  Manual nodes are not evaluated by a pull.
//! * **Gathering.**  A connected input pulls upstream and casts the
//!   value across the wire; an unconnected one falls back to the
//!   `BIDIRECTIONAL`/`INPUT` parameter of the same name; `INTERNAL`
//!   parameters are added under their names; upstream data wins.
//! * **States.**  `DISABLED` serves per its `DisabledBehavior`;
//!   `PASSTHROUGH` maps inputs to outputs (name, then index with a type
//!   check, then first non-`None`); a failed `compute` records the error,
//!   keeps the old values (marked invalid), stays dirty and enters
//!   `ERROR`, which the next success clears.
//! * **Atomic cache swap** on success, then downstream is marked dirty.
//!
//! What is new is the split of an evaluation into three steps --
//! [`Engine::prepare`] (gather, on the engine's thread), [`Job::run`]
//! (compute, on any thread, without the engine) and [`Engine::finish`]
//! (apply, on the engine's thread).  `evaluate` is the three in a row; a
//! GUI host runs `Job::run` on a worker (`ThreadedNode`); and
//! [`Engine::run_parallel`] runs every independent job of a graph level
//! at the same time.
//!
//! The facade is [`Engine`]: every public method lives here and hands the
//! work to the part that owns it.
//!
//! * `topology` -- [`Topology`]: the node table, ports and wires, and the
//!   graph walks (`successors`, `cascade_of`);
//! * `params` -- [`ParamStore`]: one node's parameters, control flags,
//!   displays, streams and served values;
//! * `shape` -- [`ShapeSession`]: an edit over borrowed engine parts that
//!   may reshape a dynamic node -- wires, parameters, ports, parked wires,
//!   rebinding (R6, P2);
//! * `scheduler` -- [`Scheduler`]: the coordinator over the three parts
//!   below, which pairs them for a call that needs two at once;
//! * `eval` -- [`Evaluator`]: pulling, `prepare` / `finish`, live and
//!   detached runs, and the run-time gates (the evaluation fence, a held
//!   class, how values cross a wire);
//! * `effects` -- [`effects::Effects`]: the event log, dirty propagation,
//!   and the effects a hook asks for;
//! * `events` -- [`events::EventLog`]: what a host asked to be told;
//! * `graph` -- [`graph::GraphRunner`]: running whole graphs, level by
//!   level, in a pool.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use indexmap::IndexMap;

use crate::fence::{Fence, FenceToken};
use crate::node::{
    Context, DetachedOutcome, DisabledBehavior, Hooks, Kernel, KernelError, KernelOutput, LiveFrame,
    NodeSpec, NodeState, Role, UiEffect,
};
use crate::types::{TypeId, TypeRegistry};
use crate::value::{Value, ValueMap};

mod effects;
mod eval;
mod events;
mod graph;
mod params;
mod scheduler;
mod shape;
mod topology;

use eval::{EvalCtx, Evaluator};
use params::ParamStore;
use scheduler::Scheduler;
use shape::ShapeSession;
use topology::{PortLists, Topology};

/// The `(node, port)` at the other end of a wire.
type Wire = (NodeId, String);

/// How far a live stream chunk follows wires from one `on_stream` reader to
/// the next before a cycle is left to settle: a reader's own `ui.stream`
/// forwards once more, so a ring of stream readers stops rather than
/// recursing until the stack ends.
const STREAM_HOPS: usize = 8;

/// A node's handle.  Never reused after removal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeId(pub u32);

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("no node {0:?}")]
    NoNode(NodeId),
    #[error("node {node:?} has no {kind} port {port:?}")]
    NoPort { node: NodeId, port: String, kind: &'static str },
    #[error("node {0:?} has no parameter {1:?}")]
    NoParam(NodeId, String),
    #[error("cannot connect {source_type} -> {target_type}")]
    TypeMismatch { source_type: String, target_type: String },
    /// A press of a disabled action (`ui.set_enabled(name, False)`).
    #[error("action {1:?} of node {0:?} is disabled")]
    Disabled(NodeId, String),
    /// A hook (an action's handler) raised; what it asked before that
    /// was applied.
    #[error("{name} of node {node:?} failed: {error}")]
    Hook { node: NodeId, name: String, error: KernelError },
}

/// Converts values whose converter lives in the host (Python callables).
pub trait CastHook: Send + Sync {
    /// `value` from type `source` to type `target` (registry names);
    /// `site` is where the consuming compute runs: `"main"` or `"thread"`.
    fn cast(&self, value: &Value, source: &str, target: &str, site: &str) -> Result<Value, String>;
}

/// Something a host wants to know about, if it asked (`record_events`).
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// The node went from clean to dirty (a GUI schedules evaluation).
    Dirty(NodeId),
    Evaluated(NodeId),
    Failed(NodeId),
    Display(NodeId, String),
    /// A parameter was set by an edit (`set_param`, a document op): a
    /// view shows the new value (R5d-2).
    Param(NodeId, String),
    /// The wire into `input` of the node was made, replaced or cut: a view
    /// draws what the engine now holds (R5d-3).
    Wire(NodeId, String),
    /// The node was renamed by an edit (R5d-4).
    Title(NodeId),
    /// An edit asks for this state. A host-driven engine does not set it:
    /// its host runs its own state change, which writes it back (R5d-4).
    State(NodeId, NodeState),
    /// A port was added to or removed from the node by an edit (R5d-5).
    Ports(NodeId),
    /// A node was added by a document op (R5d-6): a view builds its item.
    NodeAdded(NodeId),
    /// The node with this uid was removed by a document op: a view drops
    /// its item. (Its id is gone, so the event names the uid.)
    NodeRemoved(String),
    /// A hook changed a control's enabled flag or an action's label (C2).
    Ui(NodeId, String),
    /// A hook started or stopped the node's activity indicator.
    Activity(NodeId),
    /// A hook asked a host-driven engine to run the node now: its host
    /// schedules it (`ui.execute()`).
    Execute(NodeId),
    /// The group with this uid was made or dissolved by a document op (C2).
    Group(String),
    /// A dynamic node changed shape (R6): its ports and parameters are
    /// those of its new facts. A view rebuilds its controls; `Ports` and
    /// `Wire` events for what moved come with it.
    Shape(NodeId),
    /// A placeholder was bound to the kind it stood in for, now that its
    /// plugin is loaded (P2, reconcile), or a node's kind was reloaded with
    /// a new kernel (P4, [`Engine::swap_kernels`]): same node, same uid and
    /// wires, ports as the kind now declares them. A view rebuilds its item.
    Rebound(NodeId),
}

impl Event {
    /// `"dirty"`, `"evaluated"`, `"failed"`, `"display"` or `"param"`.
    pub fn kind(&self) -> &'static str {
        match self {
            Event::Dirty(_) => "dirty",
            Event::Evaluated(_) => "evaluated",
            Event::Failed(_) => "failed",
            Event::Display(..) => "display",
            Event::Param(..) => "param",
            Event::Wire(..) => "wire",
            Event::Title(_) => "title",
            Event::State(..) => "state",
            Event::Ports(_) => "ports",
            Event::NodeAdded(_) => "node_added",
            Event::NodeRemoved(_) => "node_removed",
            Event::Ui(..) => "ui",
            Event::Activity(_) => "activity",
            Event::Execute(_) => "execute",
            Event::Group(_) => "group",
            Event::Shape(_) => "shape",
            Event::Rebound(_) => "rebound",
        }
    }
}

/// A wire a shape change took away with its port (R6), kept so a shape
/// that brings the port back brings the wire back: `output` says which
/// side of the dynamic node the port is on, `peer` is the other end.
#[derive(Clone, Debug, PartialEq)]
pub struct ParkedWire {
    pub output: bool,
    pub port: String,
    pub peer: NodeId,
    pub peer_port: String,
}

#[derive(Clone, Debug)]
pub struct CacheEntry {
    pub value: Value,
    pub valid: bool,
}

#[derive(Clone, Debug)]
struct InPort {
    name: String,
    datatype: String,
    ty: TypeId,
    source: Option<(NodeId, String)>,
}

#[derive(Clone, Debug)]
struct OutPort {
    name: String,
    datatype: String,
    ty: TypeId,
    targets: Vec<(NodeId, String)>,
}

#[derive(Clone, Debug)]
pub struct Param {
    pub role: Role,
    pub value: Value,
    pub default: Value,
    pub persist: bool,
    /// Whether the control takes edits and presses (`ui.set_enabled`).
    pub enabled: bool,
    /// How many recent paths a path control keeps (0: none).
    pub history: usize,
    /// Those paths, newest first ([`Engine::remember`]); saved with the
    /// node as `path_history`.
    pub recent: Vec<String>,
}

/// A node's per-port values besides its cache, which a host may own
/// through the engine (R5c-3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeValues {
    /// Served while disabled with `USE_LAST_VALID`.
    LastValid,
    /// Served while disabled with `USE_DEFAULT`.
    PortDefaults,
}

impl NodeValues {
    pub fn parse(name: &str) -> Option<NodeValues> {
        Some(match name {
            "last_valid" => NodeValues::LastValid,
            "port_defaults" => NodeValues::PortDefaults,
            _ => return None,
        })
    }
}

/// What a disabled node hands downstream under `PROPAGATE_DISABLED`.
#[derive(Clone, Debug, PartialEq)]
pub enum Pulled {
    Value(Value),
    Disabled { node: NodeId, port: String },
}

impl Pulled {
    fn into_value(self) -> Value {
        match self {
            Pulled::Value(v) => v,
            Pulled::Disabled { .. } => Value::None,
        }
    }
}

struct NodeData {
    uid: String,
    class_name: String,
    title: String,
    inputs: Vec<InPort>,
    outputs: Vec<OutPort>,
    /// Parameters, displays, streams, progress and the values the node
    /// serves besides its cache.
    store: ParamStore,
    /// Out of the node while a job holds it.
    kernel: Option<Box<dyn Kernel>>,
    /// The kernel's main-thread hooks ([`Kernel::hooks`]): kept here, so
    /// they work while a job holds the kernel.
    hooks: Option<Arc<dyn Hooks>>,
    dirty: bool,
    computing: bool,
    /// Made dirty again while a job held it (an edit, a button, upstream):
    /// the job's result is already stale, so the node stays dirty.
    rerun: bool,
    /// The run the node's kernel started elsewhere (`KernelOutput::Detached`)
    /// and has not ended yet: its token and the generation that owns it.
    /// The node counts as computing meanwhile, without holding a job.
    detached: Option<DetachedRun>,
    /// The node's inputs changed while it ran detached: shown as *inputs
    /// changed*, never a reason to stop the run (`rerun` is a job's).
    inputs_changed: bool,
    /// Monotonic counter incremented every time a job starts computing.
    run_gen: u64,
    /// The host computes the node outside any engine job (a Python
    /// evaluate or worker on its way): a pull leaves it alone.
    busy: bool,
    /// How long its kernel's computes took ([`Engine::timing`]).
    timing: Timing,
    /// The host evaluates and pulls this node itself (a node the engine
    /// only knows for its wires and dirty flag): a plan never enters it.
    opaque: bool,
    manual: bool,
    state: NodeState,
    cache: IndexMap<String, CacheEntry>,
    last_error: Option<KernelError>,
    cancel: Arc<AtomicBool>,
    /// What decides a dynamic node's shape (R6); empty for a static node.
    structure_keys: Vec<String>,
    /// The facts the node's shape was built for.
    facts: Value,
    /// The structure keys' values from the last gather (an upstream value
    /// for a connected key).
    gathered: ValueMap,
    /// Wires a shape change took away, for a later shape that brings their
    /// port back (session memory, never saved).
    parked_wires: Vec<ParkedWire>,
}

enum JobMode {
    Compute,
    /// Inputs already mapped to outputs (`PASSTHROUGH`), or gathering failed.
    Done,
}

/// One evaluation, taken out of the engine to compute anywhere.
pub struct Job {
    node: NodeId,
    run_gen: u64,
    /// Holds the engine's evaluation fence until the job is finished or
    /// dropped ([`crate::fence`]).
    _fence: Option<FenceToken>,
    inputs: ValueMap,
    kernel: Option<Box<dyn Kernel>>,
    ctx: Context,
    mode: JobMode,
    result: Option<Result<KernelOutput, KernelError>>,
    /// How long the kernel's compute took, once it ran.
    elapsed: Option<std::time::Duration>,
}

/// The run a node's kernel started elsewhere (`KernelOutput::Detached`): the
/// token that stops it ([`Kernel::cancel_detached`]) and the `run_gen` that
/// owns it, so an ending from an older run is dropped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DetachedRun {
    pub token: String,
    pub run_gen: u64,
}

/// A node's compute times: the last one and the run so far (the kernel's
/// `compute` alone, without gathering inputs or storing outputs). A
/// failed compute counts; a passthrough or a gather that failed does not.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Timing {
    pub runs: u64,
    pub last: std::time::Duration,
    pub total: std::time::Duration,
    pub min: std::time::Duration,
}

impl Timing {
    fn add(&mut self, d: std::time::Duration) {
        self.min = if self.runs == 0 { d } else { self.min.min(d) };
        self.runs += 1;
        self.last = d;
        self.total += d;
    }

    /// The mean compute time (zero before the first).
    pub fn mean(&self) -> std::time::Duration {
        if self.runs == 0 {
            std::time::Duration::ZERO
        } else {
            self.total / self.runs as u32
        }
    }
}

impl Job {
    pub fn node(&self) -> NodeId {
        self.node
    }

    pub fn run_gen(&self) -> u64 {
        self.run_gen
    }

    /// The gathered inputs (what `compute` receives).
    pub fn inputs(&self) -> &ValueMap {
        &self.inputs
    }

    /// Why the job failed before or while running (a gather that could not
    /// cast, a kernel error), if it did.
    pub fn error(&self) -> Option<&KernelError> {
        match &self.result {
            Some(Err(e)) => Some(e),
            _ => None,
        }
    }

    /// Run the kernel.  Touches nothing but the job: safe on any thread.
    pub fn run(&mut self) {
        if self.result.is_some() || !matches!(self.mode, JobMode::Compute) {
            return;
        }
        let kernel = self.kernel.as_mut().expect("job without kernel");
        let started = std::time::Instant::now();
        self.result = Some(kernel.compute(&self.inputs, &mut self.ctx));
        self.elapsed = Some(started.elapsed());
    }
}

/// One class's part of a reload ([`Engine::swap_kernels`]): its spec as
/// the new kernel declares it, and how to make the new kernel.
pub struct Swap<'a> {
    pub class: &'a str,
    pub spec: &'a NodeSpec,
    pub make: &'a dyn Fn() -> Box<dyn Kernel>,
}

/// Why a reload's swap changed nothing.
#[derive(Debug)]
pub enum SwapError {
    /// These nodes still have a job in flight: wait, then swap.
    Busy(Vec<NodeId>),
    /// This node's state could not be carried to the new kernel.
    Adopt { node: NodeId, error: KernelError },
}

impl std::fmt::Display for SwapError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SwapError::Busy(ids) => write!(f, "{} node(s) still computing", ids.len()),
            SwapError::Adopt { node, error } => write!(f, "node {}: {error}", node.0),
        }
    }
}

/// The engine: nodes, wires, caches.
pub struct Engine {
    /// The node table and its wiring.
    topo: Topology,
    pub types: TypeRegistry,
    /// The run-time state, in the parts that own it (evaluator, effects,
    /// graph runner) and the coordinator that pairs them.
    sched: Scheduler,
}

impl Default for Engine {
    fn default() -> Self {
        Self::new()
    }
}

static UID_COUNTER: AtomicU64 = AtomicU64::new(0);

/// A fresh node uid: a version-4 UUID (see below).
pub fn new_uid() -> String {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let count = UID_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut parts = [0u64; 2];
    for (i, part) in parts.iter_mut().enumerate() {
        let mut h = RandomState::new().build_hasher();
        h.write_u128(nanos);
        h.write_u64(count);
        h.write_usize(i);
        *part = h.finish();
    }
    // An RFC 4122 version-4 UUID in its usual text form, the form every
    // front end keeps (the Qt canvas stores `uuid.UUID`), so a node keeps
    // one uid across hosts and files.
    let (hi, lo) = (parts[0], parts[1]);
    let hi = (hi & !0xF000) | 0x4000; // version 4
    let lo = (lo & !(0b11 << 62)) | (0b10 << 62); // RFC 4122 variant
    format!(
        "{:08x}-{:04x}-{:04x}-{:04x}-{:012x}",
        hi >> 32,
        (hi >> 16) & 0xFFFF,
        hi & 0xFFFF,
        lo >> 48,
        lo & 0xFFFF_FFFF_FFFF
    )
}

impl Engine {
    /// An edit that may reshape a dynamic node, over this engine's parts.
    fn shape(&mut self) -> ShapeSession<'_> {
        ShapeSession::new(&mut self.topo, &self.types, &mut self.sched.fx)
    }

    // ── construction, casts and events ───────────────────────────

    pub fn new() -> Self {
        Engine { topo: Topology::default(), types: TypeRegistry::builtin(), sched: Scheduler::default() }
    }

    /// Evaluations in flight (jobs prepared and not yet finished or
    /// dropped). What the undo history waits on.
    pub fn fence(&self) -> &Fence {
        &self.sched.eval.fence
    }

    pub fn set_cast_hook(&mut self, hook: Option<Arc<dyn CastHook>>) {
        self.sched.eval.casts.hook = hook;
    }

    /// `WEAVE_PORT_CASTS=0`: values cross wires unchanged.
    pub fn set_casts_enabled(&mut self, enabled: bool) {
        self.sched.eval.casts.enabled = enabled;
    }

    /// Start (or stop) recording [`Event`]s for [`Engine::take_events`].
    pub fn record_events(&mut self, on: bool) {
        self.sched.fx.log.record_events(on);
    }

    /// Record only events of these kinds (see [`Event::kind`]); `None`
    /// records every kind. A host that drains some kinds and makes the
    /// others happen itself keeps the queue short.
    pub fn set_event_kinds(&mut self, kinds: Option<Vec<&'static str>>) {
        self.sched.fx.log.set_event_kinds(kinds);
    }

    pub fn take_events(&mut self) -> Vec<Event> {
        self.sched.fx.log.take_events()
    }

    /// Tell the host something a caller of the engine did (the document's
    /// node ops, R5d-6).
    pub fn announce(&mut self, event: Event) {
        self.sched.fx.emit(event);
    }

    // ── the node table ───────────────────────────────────────────

    pub fn add_node(&mut self, spec: &NodeSpec, kernel: Box<dyn Kernel>) -> NodeId {
        self.topo.add(&self.types, spec, kernel)
    }

    pub fn remove_node(&mut self, id: NodeId) -> Result<(), EngineError> {
        self.shape().remove_node(id)
    }

    pub fn node_ids(&self) -> Vec<NodeId> {
        self.topo.ids()
    }

    pub fn contains(&self, id: NodeId) -> bool {
        self.topo.contains(id)
    }

    /// The node with this uid, if any.
    pub fn find_uid(&self, uid: &str) -> Option<NodeId> {
        self.topo.find_uid(uid)
    }

    // ── identity and kernel ──────────────────────────────────────

    pub fn uid(&self, id: NodeId) -> Result<&str, EngineError> {
        Ok(&self.topo.node(id)?.uid)
    }

    pub fn set_uid(&mut self, id: NodeId, uid: &str) -> Result<(), EngineError> {
        self.topo.node_mut(id)?.uid = uid.to_string();
        Ok(())
    }

    pub fn class_name(&self, id: NodeId) -> Result<&str, EngineError> {
        Ok(&self.topo.node(id)?.class_name)
    }

    pub fn title(&self, id: NodeId) -> Result<&str, EngineError> {
        Ok(&self.topo.node(id)?.title)
    }

    pub fn set_title(&mut self, id: NodeId, title: &str) -> Result<(), EngineError> {
        self.topo.node_mut(id)?.title = title.to_string();
        self.sched.fx.emit(Event::Title(id));
        Ok(())
    }

    /// Give the node a new kernel (a host binding its view to a node the
    /// document made, R5d-6). Refused while a job holds the old one.
    pub fn set_kernel(&mut self, id: NodeId, kernel: Box<dyn Kernel>) -> Result<(), EngineError> {
        let node = self.topo.node_mut(id)?;
        if node.computing {
            return Err(EngineError::NoNode(id));
        }
        node.hooks = kernel.hooks();
        node.kernel = Some(kernel);
        Ok(())
    }

    pub fn kernel_state(&self, id: NodeId) -> Result<Value, EngineError> {
        Ok(self.topo.node(id)?.kernel.as_ref().map(|k| k.get_state()).unwrap_or_default())
    }

    pub fn set_kernel_state(&mut self, id: NodeId, state: &Value) -> Result<(), EngineError> {
        if let Some(k) = self.topo.node_mut(id)?.kernel.as_mut() {
            k.set_state(state);
        }
        Ok(())
    }

    /// Bind node *id* to *spec* and *kernel* in place (P2, reconcile: a
    /// placeholder whose plugin has loaded). The node keeps its id, uid,
    /// title, state and every wire into or out of a port the spec keeps;
    /// its ports and parameters become the spec's, kept ones keeping their
    /// values (as a reshape keeps them). A caller that must not lose a
    /// wire passes a spec that includes the node's present ports. Refused
    /// while a job holds the node's kernel.
    pub fn rebind(
        &mut self,
        id: NodeId,
        spec: &NodeSpec,
        kernel: Box<dyn Kernel>,
    ) -> Result<(), EngineError> {
        self.shape().rebind(id, spec, kernel)
    }

    // ── ports ────────────────────────────────────────────────────

    /// `(name, datatype)` of the inputs.
    pub fn inputs(&self, id: NodeId) -> Result<Vec<(String, String)>, EngineError> {
        self.topo.inputs(id)
    }

    pub fn outputs(&self, id: NodeId) -> Result<Vec<(String, String)>, EngineError> {
        self.topo.outputs(id)
    }

    /// The inputs `output` of `id` feeds, in wire order.
    pub fn targets_of(&self, id: NodeId, output: &str) -> Result<Vec<(NodeId, String)>, EngineError> {
        self.topo.targets_of(id, output)
    }

    /// Add one port at the end (an edit, R5d-5). The node's other ports
    /// and their wires stay.
    pub fn add_port(
        &mut self,
        id: NodeId,
        name: &str,
        datatype: &str,
        output: bool,
    ) -> Result<(), EngineError> {
        let ports = self.topo.ports_with(id, name, datatype, output)?;
        self.shape().edit_ports(id, ports)
    }

    /// Remove one port and cut its wires (an edit, R5d-5).
    pub fn remove_port(&mut self, id: NodeId, name: &str, output: bool) -> Result<(), EngineError> {
        let ports = self.topo.ports_without(id, name, output)?;
        self.shape().edit_ports(id, ports)
    }

    /// Replace a node's ports (dynamic ports), keeping the wires of the
    /// names that remain. Wires of removed ports are cut on both ends.
    pub fn set_ports(
        &mut self,
        id: NodeId,
        inputs: Vec<(String, String)>,
        outputs: Vec<(String, String)>,
    ) -> Result<(), EngineError> {
        self.topo.set_ports(&self.types, id, inputs, outputs)
    }

    // ── wires ────────────────────────────────────────────────────

    /// Wire `src.output` to `dst.input`, replacing what fed that input
    /// (single source).  With `check_types`, an incompatible pair is
    /// refused (the canvas rule); the headless Python engine does not
    /// check.
    pub fn connect(
        &mut self,
        src: NodeId,
        output: &str,
        dst: NodeId,
        input: &str,
        check_types: bool,
    ) -> Result<(), EngineError> {
        self.shape().connect(src, output, dst, input, check_types)
    }

    /// Remove the wire feeding `dst.input`, if any. Unplugging a dynamic
    /// node's structure key hands its shape back to the control of that
    /// name at once (`on_port_connection_changed`).
    pub fn disconnect(&mut self, dst: NodeId, input: &str) -> Result<(), EngineError> {
        self.shape().disconnect(dst, input, true)
    }

    /// Where `dst.input` is fed from.
    pub fn source_of(&self, dst: NodeId, input: &str) -> Option<(NodeId, String)> {
        self.topo.source_of(dst, input)
    }

    /// Every wire, as `(src, output, dst, input)`, in node and port order.
    pub fn connections(&self) -> Vec<(NodeId, String, NodeId, String)> {
        self.topo.connections()
    }

    // ── graph walks ──────────────────────────────────────────────

    /// Distinct downstream nodes, in port and wiring order.
    pub fn successors(&self, id: NodeId) -> Vec<NodeId> {
        self.topo.successors(id)
    }

    /// Distinct upstream nodes, in input order, whatever the wire carries
    /// (an exec wire included: a pulse still comes from above).
    pub fn predecessors(&self, id: NodeId) -> Vec<NodeId> {
        self.topo.predecessors(id)
    }

    /// What an edit of the nodes `uids` can set evaluating, as uids: the
    /// nodes themselves, everything downstream of them, and whatever those
    /// wait on -- an upstream node that is computing while a dirty node of
    /// the cascade needs its output. Unknown uids are ignored.
    pub fn cascade_of<'a>(&self, uids: impl IntoIterator<Item = &'a str>) -> HashSet<String> {
        self.topo.cascade_of(uids)
    }

    /// Evaluations in flight that an edit of `uids` waits for: tokens of
    /// nodes in [`Engine::cascade_of`] and every token not tied to a node.
    /// An unrelated long compute elsewhere in the graph is not counted.
    pub fn fence_count_for<'a>(&self, uids: impl IntoIterator<Item = &'a str>) -> usize {
        let scope = self.topo.cascade_of(uids);
        self.sched.eval.fence.count_where(|node| node.is_none_or(|u| scope.contains(u)))
    }

    // ── the parameter store ──────────────────────────────────────

    pub fn param(&self, id: NodeId, name: &str) -> Result<Value, EngineError> {
        self.topo.node(id)?.store.value(id, name)
    }

    pub fn params(&self, id: NodeId) -> Result<&IndexMap<String, Param>, EngineError> {
        Ok(&self.topo.node(id)?.store.params)
    }

    /// Set a parameter as a user edit: set it, say so (`Event::Param`), and
    /// dirty the node and its downstream -- unless the engine is
    /// host-driven, whose host dirties through its own walk once it has
    /// shown the value.
    ///
    /// An edit of a dynamic node's structure key reshapes the node first.
    /// If the new shape cannot be built, the edit is undone and the error
    /// returned: the node stays as it was.
    pub fn set_param(&mut self, id: NodeId, name: &str, value: Value) -> Result<(), EngineError> {
        self.shape().set_param(id, name, value)
    }

    /// Set a parameter without dirtying anything (restoring a saved node).
    pub fn set_param_quiet(&mut self, id: NodeId, name: &str, value: Value) -> Result<(), EngineError> {
        self.topo.node_mut(id)?.store.set_quiet(id, name, value)
    }

    /// Put `path` first among the recent paths of the path control `name`
    /// (moved there if it was already in them), keeping as many as the
    /// control keeps. A control without a history, or a blank path, keeps
    /// nothing. Nothing goes dirty: the list is the node's, not an input.
    pub fn remember(&mut self, id: NodeId, name: &str, path: &str) -> Result<(), EngineError> {
        self.topo.node_mut(id)?.store.remember(id, name, path)
    }

    /// Replace the recent paths of `name` (a saved node's), cut to what
    /// the control keeps.
    pub fn set_recent(&mut self, id: NodeId, name: &str, paths: Vec<String>) -> Result<(), EngineError> {
        self.topo.node_mut(id)?.store.set_recent(id, name, paths)
    }

    pub fn set_disabled_behavior(&mut self, id: NodeId, b: DisabledBehavior) -> Result<(), EngineError> {
        self.topo.node_mut(id)?.store.disabled_behavior = b;
        Ok(())
    }

    pub fn disabled_behavior(&self, id: NodeId) -> Result<DisabledBehavior, EngineError> {
        Ok(self.topo.node(id)?.store.disabled_behavior)
    }

    pub fn set_port_default(&mut self, id: NodeId, port: &str, value: Value) -> Result<(), EngineError> {
        self.topo.node_mut(id)?.store.port_defaults.insert(port.to_string(), value);
        Ok(())
    }

    /// Replace a node's parameters: `(name, role, value)` (a host whose
    /// controls come and go, and whose widgets hold the values).
    pub fn set_params(&mut self, id: NodeId, params: Vec<(String, Role, Value)>) -> Result<(), EngineError> {
        self.topo.node_mut(id)?.store.replace(params);
        Ok(())
    }

    // ── last-valid values and port defaults ──────────────────────

    /// The last-valid values or port defaults, in insertion order.
    pub fn values(&self, id: NodeId, which: NodeValues) -> Result<&ValueMap, EngineError> {
        Ok(self.topo.node(id)?.store.values(which))
    }

    pub fn set_value(
        &mut self,
        id: NodeId,
        which: NodeValues,
        port: &str,
        value: Value,
    ) -> Result<(), EngineError> {
        self.topo.node_mut(id)?.store.values_mut(which).insert(port.to_string(), value);
        Ok(())
    }

    pub fn remove_value(
        &mut self,
        id: NodeId,
        which: NodeValues,
        port: &str,
    ) -> Result<Option<Value>, EngineError> {
        Ok(self.topo.node_mut(id)?.store.values_mut(which).shift_remove(port))
    }

    pub fn clear_values(&mut self, id: NodeId, which: NodeValues) -> Result<(), EngineError> {
        self.topo.node_mut(id)?.store.values_mut(which).clear();
        Ok(())
    }

    // ── main-thread hooks: actions and on_finished (C2) ──────────

    /// Whether the control `name` takes edits and presses.
    pub fn is_enabled(&self, id: NodeId, name: &str) -> Result<bool, EngineError> {
        self.topo.node(id)?.store.is_enabled(id, name)
    }

    /// Enable or grey out the control `name` (`ui.set_enabled`).
    pub fn set_enabled(&mut self, id: NodeId, name: &str, enabled: bool) -> Result<(), EngineError> {
        if self.topo.node_mut(id)?.store.set_enabled(id, name, enabled)? {
            self.sched.fx.emit(Event::Ui(id, name.to_string()));
        }
        Ok(())
    }

    /// The activity indicator a hook set (`ui.set_busy`).
    pub fn activity(&self, id: NodeId) -> Result<bool, EngineError> {
        Ok(self.topo.node(id)?.store.activity)
    }

    /// The action names of the node, in declaration order.
    pub fn actions(&self, id: NodeId) -> Result<Vec<String>, EngineError> {
        Ok(self.topo.node(id)?.store.actions())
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
        let node = self.topo.node(id)?;
        node.store.run_action(id, name, node.hooks.as_ref(), &node.cache)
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
        let mut ctx = EvalCtx::new(&mut self.topo, &self.types, "main");
        self.sched.apply_ui(&mut ctx, id, effects)
    }

    // ── facts and parked wires (R6) ──────────────────────────────

    /// The inputs and parameters that decide the node's shape (empty for
    /// a static node).
    pub fn structure_keys(&self, id: NodeId) -> Result<&[String], EngineError> {
        Ok(&self.topo.node(id)?.structure_keys)
    }

    /// Whether the node changes shape with its structure keys.
    pub fn is_dynamic(&self, id: NodeId) -> Result<bool, EngineError> {
        let node = self.topo.node(id)?;
        Ok(!node.structure_keys.is_empty() && node.hooks.is_some())
    }

    /// The facts the node's current shape was built for (`None`: static).
    pub fn facts(&self, id: NodeId) -> Result<&Value, EngineError> {
        Ok(&self.topo.node(id)?.facts)
    }

    /// Record the facts a host built the node's shape for itself (a canvas
    /// node that reshapes its own widgets), so the document saves them.
    pub fn set_facts_quiet(&mut self, id: NodeId, facts: Value) -> Result<(), EngineError> {
        self.topo.node_mut(id)?.facts = facts;
        Ok(())
    }

    /// Wires a shape change took away and keeps for a shape that brings
    /// their port back.
    pub fn parked_wires(&self, id: NodeId) -> Result<&[ParkedWire], EngineError> {
        Ok(&self.topo.node(id)?.parked_wires)
    }

    /// Re-derive a dynamic node's facts from its structure keys and, if
    /// they moved, make the node match the shape they call for. Returns
    /// whether it changed shape. A static node, or one whose keys are not
    /// known yet, does not change. An error from the node's hooks leaves
    /// it as it was (`EngineError::Hook`).
    pub fn reshape(&mut self, id: NodeId) -> Result<bool, EngineError> {
        self.shape().reshape(id)
    }

    /// Give a dynamic node the shape of saved `facts` outright, with no
    /// comparison and nothing parked (a load, an undone delete). Values
    /// set afterwards land in the controls this makes. A node whose host
    /// builds its shape itself (a canvas view) only keeps the facts.
    pub fn restore_shape(&mut self, id: NodeId, facts: Value) -> Result<(), EngineError> {
        self.shape().restore_shape(id, facts)
    }

    // ── flags and state ──────────────────────────────────────────

    pub fn is_dirty(&self, id: NodeId) -> Result<bool, EngineError> {
        Ok(self.topo.node(id)?.dirty)
    }

    pub fn is_manual(&self, id: NodeId) -> Result<bool, EngineError> {
        Ok(self.topo.node(id)?.manual)
    }

    pub fn set_manual(&mut self, id: NodeId, manual: bool) -> Result<(), EngineError> {
        self.topo.node_mut(id)?.manual = manual;
        Ok(())
    }

    /// Whether a job of the node is out ([`Engine::prepare`]) and not
    /// finished yet.
    pub fn is_computing(&self, id: NodeId) -> Result<bool, EngineError> {
        Ok(self.topo.node(id)?.computing)
    }

    /// Whether the node was made dirty while computing: the result of the
    /// job out now is stale, and the node runs again after it.
    pub fn wants_rerun(&self, id: NodeId) -> Result<bool, EngineError> {
        Ok(self.topo.node(id)?.rerun)
    }

    /// Whether the node's kernel started a run elsewhere
    /// ([`KernelOutput::Detached`]) that has not ended yet. The node counts
    /// as computing ([`Engine::is_computing`]) meanwhile, but holds no job.
    ///
    /// [`NodeState`] keeps its five states: a detached run is `NORMAL` and
    /// computing, which `weave-control` serves as `COMPUTING` plus
    /// `detached: true` (the plan's *Running (detached)*), so no host's
    /// saved state or wire string changes.
    pub fn is_detached(&self, id: NodeId) -> Result<bool, EngineError> {
        Ok(self.topo.node(id)?.detached.is_some())
    }

    /// The detached run out now, with the token that stops it.
    pub fn detached(&self, id: NodeId) -> Result<Option<&DetachedRun>, EngineError> {
        Ok(self.topo.node(id)?.detached.as_ref())
    }

    /// Whether the node's inputs changed while it ran detached: the run is
    /// not stopped for it (as a job's would be, `rerun`), it is shown as
    /// *inputs changed* and the node offers *stop and re-run*. Cleared when
    /// the run ends or is stopped.
    pub fn inputs_changed(&self, id: NodeId) -> Result<bool, EngineError> {
        Ok(self.topo.node(id)?.inputs_changed)
    }

    /// Monotonic generation counter incremented each time a job starts for `id`.
    pub fn run_gen(&self, id: NodeId) -> Result<u64, EngineError> {
        Ok(self.topo.node(id)?.run_gen)
    }

    pub fn state(&self, id: NodeId) -> Result<NodeState, EngineError> {
        Ok(self.topo.node(id)?.state)
    }

    /// A user state change (`NORMAL` / `PASSTHROUGH` / `DISABLED`).
    ///
    /// Disabling snapshots the valid cache as "last valid".  The node
    /// and its downstream go dirty, since what they serve changes. A
    /// disabled node's detached run is stopped
    /// ([`Kernel::cancel_detached`]): a node that serves nothing computes
    /// nothing.
    pub fn set_state(&mut self, id: NodeId, state: NodeState) -> Result<(), EngineError> {
        self.sched.fx.set_state(&mut self.topo, id, state)
    }

    /// Set the state alone ([`Engine::set_state`] also snapshots and
    /// dirties).
    pub fn set_state_quiet(&mut self, id: NodeId, state: NodeState) -> Result<(), EngineError> {
        self.topo.node_mut(id)?.state = state;
        Ok(())
    }

    pub fn last_error(&self, id: NodeId) -> Result<Option<&KernelError>, EngineError> {
        Ok(self.topo.node(id)?.last_error.as_ref())
    }

    pub fn displays(&self, id: NodeId) -> Result<&ValueMap, EngineError> {
        Ok(&self.topo.node(id)?.store.displays)
    }

    pub fn progress(&self, id: NodeId) -> Result<i32, EngineError> {
        Ok(self.topo.node(id)?.store.progress)
    }

    /// Streamed previews since the last call.
    pub fn take_streams(&mut self, id: NodeId) -> Result<Vec<(String, Value)>, EngineError> {
        Ok(std::mem::take(&mut self.topo.node_mut(id)?.store.streams))
    }

    // ── cache and timing ─────────────────────────────────────────

    /// The cached value of an output, without evaluating.
    pub fn cached(&self, id: NodeId, port: &str) -> Result<Value, EngineError> {
        Ok(self.topo.node(id)?.cache.get(port).map(|e| e.value.clone()).unwrap_or_default())
    }

    pub fn cache_entry(&self, id: NodeId, port: &str) -> Result<Option<&CacheEntry>, EngineError> {
        Ok(self.topo.node(id)?.cache.get(port))
    }

    /// Every cache entry, in output order.
    pub fn cache_entries(&self, id: NodeId) -> Result<Vec<(String, CacheEntry)>, EngineError> {
        Ok(self.topo.node(id)?.cache.iter().map(|(k, e)| (k.clone(), e.clone())).collect())
    }

    /// Replace the cache wholesale (a host that applies results itself).
    /// Dirty flag, last-valid values and errors are left alone.
    pub fn replace_cache(
        &mut self,
        id: NodeId,
        entries: Vec<(String, CacheEntry)>,
    ) -> Result<(), EngineError> {
        self.topo.node_mut(id)?.cache = entries.into_iter().collect();
        Ok(())
    }

    pub fn set_cache_entry(&mut self, id: NodeId, port: &str, entry: CacheEntry) -> Result<(), EngineError> {
        self.topo.node_mut(id)?.cache.insert(port.to_string(), entry);
        Ok(())
    }

    pub fn remove_cache_entry(&mut self, id: NodeId, port: &str) -> Result<Option<CacheEntry>, EngineError> {
        Ok(self.topo.node_mut(id)?.cache.shift_remove(port))
    }

    /// Mark one entry valid or not, keeping its value.
    pub fn set_cache_valid(&mut self, id: NodeId, port: &str, valid: bool) -> Result<(), EngineError> {
        if let Some(e) = self.topo.node_mut(id)?.cache.get_mut(port) {
            e.valid = valid;
        }
        Ok(())
    }

    pub fn invalidate_cache(&mut self, id: NodeId, preserve_last_valid: bool) -> Result<(), EngineError> {
        scheduler::invalidate(self.topo.node_mut(id)?, preserve_last_valid);
        Ok(())
    }

    /// How long the node's kernel took to compute: the last time, and
    /// every time since it was added or [`Engine::reset_timing`].
    pub fn timing(&self, id: NodeId) -> Result<Timing, EngineError> {
        Ok(self.topo.node(id)?.timing)
    }

    /// Start the node's [`Timing`] over (a benchmark's warm-up is done).
    pub fn reset_timing(&mut self, id: NodeId) -> Result<(), EngineError> {
        self.topo.node_mut(id)?.timing = Timing::default();
        Ok(())
    }

    // ── host-owned flags (R5c-3) ─────────────────────────────────
    //
    // A host that keeps its own propagation and scheduler (the Weave
    // canvas) writes its nodes' dataflow flags straight through: no
    // events, no downstream dirtying, no snapshot -- the host has
    // already done whatever its own write implies.

    /// The host is computing the node outside an engine job.
    pub fn set_busy(&mut self, id: NodeId, busy: bool) -> Result<(), EngineError> {
        self.topo.node_mut(id)?.busy = busy;
        Ok(())
    }

    pub fn is_busy(&self, id: NodeId) -> Result<bool, EngineError> {
        Ok(self.topo.node(id)?.busy)
    }

    /// The host pulls and evaluates the node itself: plans stop at it.
    pub fn set_opaque(&mut self, id: NodeId, opaque: bool) -> Result<(), EngineError> {
        self.topo.node_mut(id)?.opaque = opaque;
        Ok(())
    }

    pub fn is_opaque(&self, id: NodeId) -> Result<bool, EngineError> {
        Ok(self.topo.node(id)?.opaque)
    }

    // ── dirty propagation ────────────────────────────────────────

    /// Set the dirty flag alone.
    pub fn set_dirty_flag(&mut self, id: NodeId, dirty: bool) -> Result<(), EngineError> {
        self.topo.node_mut(id)?.dirty = dirty;
        Ok(())
    }

    /// Mark the node and its downstream closure dirty (stops at a node
    /// that is already dirty).
    pub fn set_dirty(&mut self, id: NodeId) {
        self.sched.fx.set_dirty(&mut self.topo, id);
    }

    /// Dirty the whole downstream closure of `id` -- iteratively.
    pub fn mark_downstream_dirty(&mut self, id: NodeId) {
        self.sched.fx.mark_downstream_dirty(&mut self.topo, id);
    }

    /// The downstream dirty walk, for a host that runs a hook on every
    /// node it reaches (R5c-5).
    ///
    /// Depth first from `root` (not marked itself): a node's successors
    /// in output order, then wire order, each reached once. Every one is
    /// visited -- marked dirty and listed with whether it was clean until
    /// now -- and only a node this walk turned dirty is expanded: one
    /// already dirty had its downstream dirtied when it became dirty.
    /// That is the walk `DataFlowCore._mark_downstream_dirty` makes, so the
    /// host can run each node's hook in the order it always has.
    pub fn walk_dirty(&mut self, root: NodeId) -> Result<Vec<(NodeId, bool)>, EngineError> {
        self.sched.fx.walk_dirty(&mut self.topo, root)
    }

    // ── pulling ──────────────────────────────────────────────────

    /// Whether a pull would evaluate the node now (`request_data`'s
    /// conditions: not disabled, dirty, not manual unless passing
    /// through, not computing).
    pub fn is_pullable(&self, id: NodeId) -> Result<bool, EngineError> {
        self.topo.node(id)?;
        Ok(self.sched.eval.pullable(&self.topo, id))
    }

    /// The nodes a pull of `id` evaluates, in order (upstream first, `id`
    /// last when it is pullable), skipping `visited`. A host-driven
    /// engine evaluates nothing itself; its host runs this plan.
    pub fn plan_pull(&self, id: NodeId, visited: &[NodeId]) -> Result<Vec<NodeId>, EngineError> {
        self.topo.node(id)?;
        let visited: HashSet<NodeId> = visited.iter().copied().collect();
        if visited.contains(&id) {
            return Ok(Vec::new());
        }
        Ok(self.sched.eval.pull_plan(&self.topo, id, &visited))
    }

    /// The value of `id.port`, evaluating upstream first if needed.
    pub fn request(&mut self, id: NodeId, port: &str) -> Result<Value, EngineError> {
        Ok(self.request_raw(id, port)?.into_value())
    }

    /// As [`Engine::request`], keeping a `PROPAGATE_DISABLED` marker.
    pub fn request_raw(&mut self, id: NodeId, port: &str) -> Result<Pulled, EngineError> {
        self.topo.node(id)?;
        let mut ctx = EvalCtx::new(&mut self.topo, &self.types, "main");
        Ok(self.sched.request_in(&mut ctx, id, port, &mut HashSet::new()))
    }

    // ── evaluating ───────────────────────────────────────────────

    /// Evaluate now (gather, compute, finish), on this thread.
    pub fn evaluate(&mut self, id: NodeId) -> Result<(), EngineError> {
        self.topo.node(id)?;
        let mut ctx = EvalCtx::new(&mut self.topo, &self.types, "main");
        self.sched.evaluate_in(&mut ctx, id, None);
        Ok(())
    }

    /// Evaluate even if not dirty and even if manual (`trigger` / `ui.execute`).
    pub fn trigger(&mut self, id: NodeId) -> Result<(), EngineError> {
        let mut ctx = EvalCtx::new(&mut self.topo, &self.types, "main");
        self.sched.trigger(&mut ctx, id)
    }

    /// Gather the node's inputs and take its kernel: the first step of
    /// an evaluation.  `None` when the node is disabled or already
    /// computing.  Run the job anywhere, then hand it to [`Engine::finish`].
    pub fn prepare(&mut self, id: NodeId) -> Result<Option<Job>, EngineError> {
        self.topo.node(id)?;
        let mut ctx = EvalCtx::new(&mut self.topo, &self.types, "thread");
        Ok(self.sched.prepare_in(&mut ctx, id, None))
    }

    /// As [`Engine::prepare`], attaching a live channel to the job's [`Context`]
    /// so `display`, `progress`, and `stream` calls arrive mid-compute.
    pub fn prepare_live(
        &mut self,
        id: NodeId,
        tx: std::sync::mpsc::Sender<LiveFrame>,
    ) -> Result<Option<Job>, EngineError> {
        self.topo.node(id)?;
        let mut ctx = EvalCtx::new(&mut self.topo, &self.types, "thread");
        Ok(self.sched.prepare_live(&mut ctx, id, tx))
    }

    /// Apply a live effect emitted mid-compute by a running job.
    /// Returns `Ok(false)` when the node is gone, no longer computing, marked
    /// for rerun, or the frame's `run_gen` is stale.
    pub fn apply_live(&mut self, frame: &LiveFrame) -> Result<bool, EngineError> {
        let mut ctx = EvalCtx::new(&mut self.topo, &self.types, "main");
        Ok(self.sched.apply_live(&mut ctx, frame))
    }

    /// A host decides what evaluates (see the field). Pulls serve caches.
    pub fn set_host_driven(&mut self, on: bool) {
        self.sched.fx.host_driven = on;
    }

    pub fn host_driven(&self) -> bool {
        self.sched.fx.host_driven
    }

    /// A job whose inputs the engine gathers by its own rules -- wires
    /// (with casts), parameters backing unconnected inputs, `INTERNAL`
    /// parameters -- except the ports in `overrides`, whose values the
    /// host pulled itself. Nothing is evaluated on the way. A gather that
    /// fails (a cast) comes back as a job that has already failed
    /// ([`Job::error`]). `None` when disabled or already computing.
    pub fn prepare_host(
        &mut self,
        id: NodeId,
        overrides: ValueMap,
        site: &str,
        label: Option<&str>,
    ) -> Result<Option<Job>, EngineError> {
        self.topo.node(id)?;
        let mut ctx = EvalCtx::new(&mut self.topo, &self.types, site);
        Ok(self.sched.prepare_host(&mut ctx, id, overrides, label))
    }

    /// A job over inputs the host gathered itself -- a canvas that still
    /// reads its widgets and pulls its upstream on the GUI thread. Nothing
    /// is pulled or passed through; the node's kernel runs on `inputs` as
    /// given. `None` when the node is disabled or already computing.
    pub fn prepare_with(&mut self, id: NodeId, inputs: ValueMap) -> Result<Option<Job>, EngineError> {
        self.prepare_labelled(id, inputs, None)
    }

    /// As [`Engine::prepare_with`], naming what the job's fence token is
    /// for (`"worker"`, `"evaluate"`) in [`Fence::holders`].
    pub fn prepare_labelled(
        &mut self,
        id: NodeId,
        inputs: ValueMap,
        label: Option<&str>,
    ) -> Result<Option<Job>, EngineError> {
        self.topo.node(id)?;
        let mut ctx = EvalCtx::new(&mut self.topo, &self.types, "main");
        Ok(self.sched.prepare_labelled(&mut ctx, id, inputs, label))
    }

    /// Give a job back without applying its result (the host applies it,
    /// or it was cancelled): the kernel returns to the node, the node stops
    /// computing, and the job's fence token is released.
    pub fn abandon(&mut self, job: Job) {
        Evaluator::abandon(&mut self.topo, job);
    }

    /// Apply a finished job: the last step of an evaluation.
    pub fn finish(&mut self, job: Job) {
        let mut ctx = EvalCtx::new(&mut self.topo, &self.types, "main");
        self.sched.finish(&mut ctx, job);
    }

    /// Apply a detached run's ending: the last step of a run the kernel
    /// started elsewhere ([`KernelOutput::Detached`], [`crate::node::LiveHandle`]).
    ///
    /// `run_gen` must be the generation that owns the run out now. Anything
    /// else -- the node was stopped, or ran again, since -- is stale: the
    /// ending is dropped and `Ok(false)` says so. A matching ending applies
    /// the outputs, the pulses, the displays and the state the run kept, and
    /// leaves the node as [`Engine::finish`] leaves a successful job: no
    /// longer computing, clean, no error, and its downstream dirty, so they
    /// run on the next tick. A failed ending marks the node as a failed job
    /// does and keeps it dirty.
    pub fn finish_detached(
        &mut self,
        id: NodeId,
        run_gen: u64,
        outcome: DetachedOutcome,
    ) -> Result<bool, EngineError> {
        let mut ctx = EvalCtx::new(&mut self.topo, &self.types, "main");
        self.sched.finish_detached(&mut ctx, id, run_gen, outcome)
    }

    // ── exec ─────────────────────────────────────────────────────

    /// Fire output `port`'s pulse (`BaseControlNode.pulse`): each node
    /// wired to it gets the default `on_pulse` -- a manual node runs, as
    /// for `ui.execute()`; any other node is marked dirty. A port the node
    /// does not have pulses nothing.
    pub fn pulse(&mut self, id: NodeId, port: &str) -> Result<(), EngineError> {
        self.pulse_with(id, port, &Value::None)
    }

    /// As [`Engine::pulse`], carrying `payload` to the nodes wired here that
    /// read pulses ([`Hooks::on_pulse`]); a node without that hook takes
    /// the default handling and never sees the payload.
    pub fn pulse_with(&mut self, id: NodeId, port: &str, payload: &Value) -> Result<(), EngineError> {
        let mut ctx = EvalCtx::new(&mut self.topo, &self.types, "main");
        self.sched.pulse_with(&mut ctx, id, port, payload)
    }

    // ── running whole graphs ─────────────────────────────────────

    /// Evaluate every dirty, non-manual node reachable from `roots` (all
    /// nodes if `None`), upstream first (`run_graph`).
    pub fn run(&mut self, roots: Option<&[NodeId]>) {
        let mut ctx = EvalCtx::new(&mut self.topo, &self.types, "main");
        self.sched.run(&mut ctx, roots);
    }

    /// As [`Engine::run`], computing independent nodes at the same time.
    ///
    /// The graph is cut into levels (a node's level is one past its
    /// deepest dirty predecessor).  Per level: gather every job on this
    /// thread, compute them in parallel on `threads` workers (the thread
    /// budget's pool, [`crate::budget::pool`], if `None`), finish them in
    /// order.  A graph with a
    /// cycle runs sequentially.  Results equal [`Engine::run`]'s.
    pub fn run_parallel(&mut self, roots: Option<&[NodeId]>, threads: Option<usize>) {
        let mut ctx = EvalCtx::new(&mut self.topo, &self.types, "thread");
        self.sched.run_parallel(&mut ctx, roots, threads);
    }

    // ── stopping runs ────────────────────────────────────────────

    /// Request cancellation of the node's running compute (thread-safe
    /// through the flag the job holds).
    pub fn cancel(&self, id: NodeId) -> Result<(), EngineError> {
        self.topo.node(id)?.cancel.store(true, Ordering::Relaxed);
        Ok(())
    }

    /// The flag a host can set from another thread to cancel.
    pub fn cancel_flag(&self, id: NodeId) -> Result<Arc<AtomicBool>, EngineError> {
        Ok(self.topo.node(id)?.cancel.clone())
    }

    /// Stop the node's detached run: [`Kernel::cancel_detached`] gets its
    /// token, the node's cancel flag is raised for a task that polls it, and
    /// the detached state goes (the run is no longer the node's current one,
    /// so an ending that still arrives is dropped). The node stays dirty, so
    /// it runs again when asked. `Ok(false)` when no run was out.
    ///
    /// Disabling and deleting a node call this too: their kernel does no
    /// more work.
    pub fn cancel_detached(&mut self, id: NodeId) -> Result<bool, EngineError> {
        Evaluator::cancel_detached(&mut self.topo, id)
    }

    /// [`Engine::cancel_detached`] on every node; how many runs it stopped.
    pub fn cancel_all_detached(&mut self) -> usize {
        let mut stopped = 0;
        for id in self.node_ids() {
            if self.cancel_detached(id).unwrap_or(false) {
                stopped += 1;
            }
        }
        stopped
    }

    // ── reloading (P4) ───────────────────────────────────────────

    /// Hold *class* for a reload: from now on none of its nodes starts a
    /// job (they stay dirty, and a pull serves their caches) until
    /// [`Engine::release`]. Jobs already running finish as they are.
    pub fn hold(&mut self, class: &str) {
        self.sched.eval.hold(class);
    }

    /// Stop holding *class*.
    pub fn release(&mut self, class: &str) {
        self.sched.eval.release(class);
    }

    pub fn is_held(&self, class: &str) -> bool {
        self.sched.eval.is_held(class)
    }

    /// The nodes of *class*.
    pub fn nodes_of(&self, class: &str) -> Vec<NodeId> {
        self.topo.nodes_of(class)
    }

    /// The nodes of *class* with a job in flight.
    pub fn busy(&self, class: &str) -> Vec<NodeId> {
        self.topo.busy_of(class)
    }

    /// Give every node of each swap's class a new kernel and the class's
    /// (new) spec: the swap step of a hot reload (manifest P4).
    ///
    /// All or nothing. First every node's new kernel adopts the state the
    /// old one holds ([`Kernel::adopt`], which migrates it across a state
    /// api change); if any adoption fails, or any node of a class still has
    /// a job in flight, nothing changes and the old kernels stay. Then each
    /// node is rebound as [`Engine::rebind`] does (same id, uid, title,
    /// state and the wires of every port the spec keeps), which dirties it
    /// and emits [`Event::Rebound`]. Not an undo step: the document holds
    /// what it held.
    ///
    /// A caller holds the classes first ([`Engine::hold`]) and calls this
    /// once [`Engine::busy`] is empty, so no job starts in between.
    pub fn swap_kernels(&mut self, swaps: &[Swap<'_>]) -> Result<Vec<NodeId>, SwapError> {
        self.sched.swap_kernels(&mut self.topo, &self.types, swaps)
    }
}

fn normalize(out: KernelOutput, outputs: &[String]) -> Result<ValueMap, KernelError> {
    match out {
        KernelOutput::Map(m) => Ok(m),
        KernelOutput::Nothing => Ok(ValueMap::new()),
        KernelOutput::Scalar(v) => match outputs.len() {
            0 => Ok(ValueMap::new()),
            1 => Ok(ValueMap::from([(outputs[0].clone(), v)])),
            n => Err(KernelError::new(format!("Node returned scalar but has {n} outputs. Return a dict."))),
        },
        // A run elsewhere has no outputs yet: `Engine::finish` keeps the
        // node computing and applies the run's ending when it comes.
        KernelOutput::Detached { .. } => Ok(ValueMap::new()),
    }
}
