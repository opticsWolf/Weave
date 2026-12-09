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
//! The facade is [`Engine`]; behind it the work is split by concern:
//!
//! * `topology` -- the node table, ports and wires, and the graph walks
//!   (`successors`, `cascade_of`);
//! * `params` -- the parameter store, control flags and the edits that
//!   touch them;
//! * `shape` -- dynamic nodes: facts, reshaping and parked wires (R6);
//! * `scheduler` -- dirty propagation, pulls, prepare / finish, and
//!   running whole graphs.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use indexmap::IndexMap;

use crate::fence::{Fence, FenceToken};
use crate::node::{
    Context, DisabledBehavior, Hooks, Kernel, KernelError, KernelOutput, NodeSpec, NodeState, Role,
};
use crate::types::{TypeId, TypeRegistry};
use crate::value::{Value, ValueMap};

mod params;
mod scheduler;
mod shape;
mod topology;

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
    params: IndexMap<String, Param>,
    /// Out of the node while a job holds it.
    kernel: Option<Box<dyn Kernel>>,
    /// The kernel's main-thread hooks ([`Kernel::hooks`]): kept here, so
    /// they work while a job holds the kernel.
    hooks: Option<Arc<dyn Hooks>>,
    /// The activity indicator a hook set (`ui.set_busy`).
    activity: bool,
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
    disabled_behavior: DisabledBehavior,
    port_defaults: ValueMap,
    cache: IndexMap<String, CacheEntry>,
    last_valid: ValueMap,
    last_error: Option<KernelError>,
    displays: ValueMap,
    streams: Vec<(String, Value)>,
    progress: i32,
    cancel: Arc<AtomicBool>,
    /// What decides a dynamic node's shape (R6); empty for a static node.
    structure_keys: Vec<String>,
    /// The facts the node's shape was built for.
    facts: Value,
    /// The structure keys' values from the last gather (an upstream value
    /// for a connected key).
    gathered: ValueMap,
    /// Wires and values a shape change took away, for a later shape that
    /// brings their port or control back (session memory, never saved).
    parked_wires: Vec<ParkedWire>,
    parked_values: HashMap<String, Value>,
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
    nodes: Vec<Option<NodeData>>,
    pub types: TypeRegistry,
    cast_hook: Option<Arc<dyn CastHook>>,
    casts_enabled: bool,
    events: Option<Vec<Event>>,
    /// Record only these kinds (`None`: every kind).
    event_kinds: Option<Vec<&'static str>>,
    pools: HashMap<usize, rayon::ThreadPool>,
    fence: Fence,
    /// Classes held for a reload ([`Engine::hold`]): none of their nodes
    /// starts a job, and a pull serves their caches.
    held: HashSet<String>,
    /// A host (the canvas) decides what evaluates and when: a pull never
    /// evaluates a dirty source, it serves the cache; and the host keeps
    /// the dirty flags (wiring does not dirty anything).
    host_driven: bool,
    /// How many `on_stream` forwards are in flight (a wire cycle between
    /// stream readers stops at [`STREAM_HOPS`] instead of recursing).
    stream_hops: usize,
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
    // ── construction, casts and events ───────────────────────────

    pub fn new() -> Self {
        Engine {
            nodes: Vec::new(),
            types: TypeRegistry::builtin(),
            cast_hook: None,
            casts_enabled: true,
            events: None,
            event_kinds: None,
            pools: HashMap::new(),
            host_driven: false,
            fence: Fence::new(),
            held: HashSet::new(),
            stream_hops: 0,
        }
    }

    /// Evaluations in flight (jobs prepared and not yet finished or
    /// dropped). What the undo history waits on.
    pub fn fence(&self) -> &Fence {
        &self.fence
    }

    pub fn set_cast_hook(&mut self, hook: Option<Arc<dyn CastHook>>) {
        self.cast_hook = hook;
    }

    /// `WEAVE_PORT_CASTS=0`: values cross wires unchanged.
    pub fn set_casts_enabled(&mut self, enabled: bool) {
        self.casts_enabled = enabled;
    }

    /// Start (or stop) recording [`Event`]s for [`Engine::take_events`].
    pub fn record_events(&mut self, on: bool) {
        self.events = if on { Some(self.events.take().unwrap_or_default()) } else { None };
    }

    /// Record only events of these kinds (see [`Event::kind`]); `None`
    /// records every kind. A host that drains some kinds and makes the
    /// others happen itself keeps the queue short.
    pub fn set_event_kinds(&mut self, kinds: Option<Vec<&'static str>>) {
        self.event_kinds = kinds;
    }

    pub fn take_events(&mut self) -> Vec<Event> {
        self.events.as_mut().map(std::mem::take).unwrap_or_default()
    }

    pub(super) fn emit(&mut self, event: Event) {
        if let Some(events) = self.events.as_mut() {
            if self.event_kinds.as_ref().is_none_or(|kinds| kinds.contains(&event.kind())) {
                events.push(event);
            }
        }
    }

    /// Tell the host something a caller of the engine did (the document's
    /// node ops, R5d-6).
    pub fn announce(&mut self, event: Event) {
        self.emit(event);
    }

    // ── identity and kernel ──────────────────────────────────────

    pub fn uid(&self, id: NodeId) -> Result<&str, EngineError> {
        Ok(&self.node(id)?.uid)
    }

    pub fn set_uid(&mut self, id: NodeId, uid: &str) -> Result<(), EngineError> {
        self.node_mut(id)?.uid = uid.to_string();
        Ok(())
    }

    pub fn class_name(&self, id: NodeId) -> Result<&str, EngineError> {
        Ok(&self.node(id)?.class_name)
    }

    pub fn title(&self, id: NodeId) -> Result<&str, EngineError> {
        Ok(&self.node(id)?.title)
    }

    pub fn set_title(&mut self, id: NodeId, title: &str) -> Result<(), EngineError> {
        self.node_mut(id)?.title = title.to_string();
        self.emit(Event::Title(id));
        Ok(())
    }

    /// Give the node a new kernel (a host binding its view to a node the
    /// document made, R5d-6). Refused while a job holds the old one.
    pub fn set_kernel(&mut self, id: NodeId, kernel: Box<dyn Kernel>) -> Result<(), EngineError> {
        let node = self.node_mut(id)?;
        if node.computing {
            return Err(EngineError::NoNode(id));
        }
        node.hooks = kernel.hooks();
        node.kernel = Some(kernel);
        Ok(())
    }

    pub fn kernel_state(&self, id: NodeId) -> Result<Value, EngineError> {
        Ok(self.node(id)?.kernel.as_ref().map(|k| k.get_state()).unwrap_or_default())
    }

    pub fn set_kernel_state(&mut self, id: NodeId, state: &Value) -> Result<(), EngineError> {
        if let Some(k) = self.node_mut(id)?.kernel.as_mut() {
            k.set_state(state);
        }
        Ok(())
    }

    // ── flags and state ──────────────────────────────────────────

    pub fn is_dirty(&self, id: NodeId) -> Result<bool, EngineError> {
        Ok(self.node(id)?.dirty)
    }

    pub fn is_manual(&self, id: NodeId) -> Result<bool, EngineError> {
        Ok(self.node(id)?.manual)
    }

    pub fn set_manual(&mut self, id: NodeId, manual: bool) -> Result<(), EngineError> {
        self.node_mut(id)?.manual = manual;
        Ok(())
    }

    /// Whether a job of the node is out ([`Engine::prepare`]) and not
    /// finished yet.
    pub fn is_computing(&self, id: NodeId) -> Result<bool, EngineError> {
        Ok(self.node(id)?.computing)
    }

    /// Whether the node was made dirty while computing: the result of the
    /// job out now is stale, and the node runs again after it.
    pub fn wants_rerun(&self, id: NodeId) -> Result<bool, EngineError> {
        Ok(self.node(id)?.rerun)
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
        Ok(self.node(id)?.detached.is_some())
    }

    /// The detached run out now, with the token that stops it.
    pub fn detached(&self, id: NodeId) -> Result<Option<&DetachedRun>, EngineError> {
        Ok(self.node(id)?.detached.as_ref())
    }

    /// Whether the node's inputs changed while it ran detached: the run is
    /// not stopped for it (as a job's would be, `rerun`), it is shown as
    /// *inputs changed* and the node offers *stop and re-run*. Cleared when
    /// the run ends or is stopped.
    pub fn inputs_changed(&self, id: NodeId) -> Result<bool, EngineError> {
        Ok(self.node(id)?.inputs_changed)
    }

    /// Monotonic generation counter incremented each time a job starts for `id`.
    pub fn run_gen(&self, id: NodeId) -> Result<u64, EngineError> {
        Ok(self.node(id)?.run_gen)
    }

    pub fn state(&self, id: NodeId) -> Result<NodeState, EngineError> {
        Ok(self.node(id)?.state)
    }

    pub fn last_error(&self, id: NodeId) -> Result<Option<&KernelError>, EngineError> {
        Ok(self.node(id)?.last_error.as_ref())
    }

    pub fn displays(&self, id: NodeId) -> Result<&ValueMap, EngineError> {
        Ok(&self.node(id)?.displays)
    }

    pub fn progress(&self, id: NodeId) -> Result<i32, EngineError> {
        Ok(self.node(id)?.progress)
    }

    /// Streamed previews since the last call.
    pub fn take_streams(&mut self, id: NodeId) -> Result<Vec<(String, Value)>, EngineError> {
        Ok(std::mem::take(&mut self.node_mut(id)?.streams))
    }

    // ── cache and timing ─────────────────────────────────────────

    /// The cached value of an output, without evaluating.
    pub fn cached(&self, id: NodeId, port: &str) -> Result<Value, EngineError> {
        Ok(self.node(id)?.cache.get(port).map(|e| e.value.clone()).unwrap_or_default())
    }

    pub fn cache_entry(&self, id: NodeId, port: &str) -> Result<Option<&CacheEntry>, EngineError> {
        Ok(self.node(id)?.cache.get(port))
    }

    /// Every cache entry, in output order.
    pub fn cache_entries(&self, id: NodeId) -> Result<Vec<(String, CacheEntry)>, EngineError> {
        Ok(self.node(id)?.cache.iter().map(|(k, e)| (k.clone(), e.clone())).collect())
    }

    /// Replace the cache wholesale (a host that applies results itself).
    /// Dirty flag, last-valid values and errors are left alone.
    pub fn replace_cache(
        &mut self,
        id: NodeId,
        entries: Vec<(String, CacheEntry)>,
    ) -> Result<(), EngineError> {
        self.node_mut(id)?.cache = entries.into_iter().collect();
        Ok(())
    }

    pub fn set_cache_entry(&mut self, id: NodeId, port: &str, entry: CacheEntry) -> Result<(), EngineError> {
        self.node_mut(id)?.cache.insert(port.to_string(), entry);
        Ok(())
    }

    pub fn remove_cache_entry(&mut self, id: NodeId, port: &str) -> Result<Option<CacheEntry>, EngineError> {
        Ok(self.node_mut(id)?.cache.shift_remove(port))
    }

    /// Mark one entry valid or not, keeping its value.
    pub fn set_cache_valid(&mut self, id: NodeId, port: &str, valid: bool) -> Result<(), EngineError> {
        if let Some(e) = self.node_mut(id)?.cache.get_mut(port) {
            e.valid = valid;
        }
        Ok(())
    }

    pub fn invalidate_cache(&mut self, id: NodeId, preserve_last_valid: bool) -> Result<(), EngineError> {
        let node = self.node_mut(id)?;
        if preserve_last_valid {
            let snapshot: Vec<(String, Value)> = node
                .cache
                .iter()
                .filter(|(_, e)| e.valid)
                .map(|(k, e)| (k.clone(), e.value.clone()))
                .collect();
            node.last_valid.extend(snapshot);
        }
        for entry in node.cache.values_mut() {
            entry.valid = false;
        }
        node.dirty = true;
        Ok(())
    }

    /// How long the node's kernel took to compute: the last time, and
    /// every time since it was added or [`Engine::reset_timing`].
    pub fn timing(&self, id: NodeId) -> Result<Timing, EngineError> {
        Ok(self.node(id)?.timing)
    }

    /// Start the node's [`Timing`] over (a benchmark's warm-up is done).
    pub fn reset_timing(&mut self, id: NodeId) -> Result<(), EngineError> {
        self.node_mut(id)?.timing = Timing::default();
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
        self.node_mut(id)?.busy = busy;
        Ok(())
    }

    pub fn is_busy(&self, id: NodeId) -> Result<bool, EngineError> {
        Ok(self.node(id)?.busy)
    }

    /// The host pulls and evaluates the node itself: plans stop at it.
    pub fn set_opaque(&mut self, id: NodeId, opaque: bool) -> Result<(), EngineError> {
        self.node_mut(id)?.opaque = opaque;
        Ok(())
    }

    pub fn is_opaque(&self, id: NodeId) -> Result<bool, EngineError> {
        Ok(self.node(id)?.opaque)
    }

    // ── stopping runs ────────────────────────────────────────────

    /// Request cancellation of the node's running compute (thread-safe
    /// through the flag the job holds).
    pub fn cancel(&self, id: NodeId) -> Result<(), EngineError> {
        self.node(id)?.cancel.store(true, Ordering::Relaxed);
        Ok(())
    }

    /// The flag a host can set from another thread to cancel.
    pub fn cancel_flag(&self, id: NodeId) -> Result<Arc<AtomicBool>, EngineError> {
        Ok(self.node(id)?.cancel.clone())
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
        let Some(run) = self.node(id)?.detached.clone() else {
            return Ok(false);
        };
        self.stop_detached(id, &run.token);
        Ok(true)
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

    pub(super) fn stop_detached(&mut self, id: NodeId, token: &str) {
        if let Some(kernel) = self.n_mut(id).kernel.as_mut() {
            kernel.cancel_detached(token);
        }
        let node = self.n_mut(id);
        node.detached = None;
        node.computing = false;
        node.inputs_changed = false;
        node.rerun = false;
        node.dirty = true;
        node.cancel.store(true, Ordering::Relaxed);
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
