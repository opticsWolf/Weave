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

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use indexmap::IndexMap;
use rayon::prelude::*;

use crate::fence::{Fence, FenceToken};
use crate::node::{
    Context, DetachedOutcome, DisabledBehavior, Hooks, Kernel, KernelError, KernelOutput, LiveEffect,
    LiveFrame, NodeSpec, NodeState, Role, Shape, Ui, UiEffect,
};
use crate::topo;
use crate::types::{Cast, Conversion, TypeId, TypeRegistry, EXEC};
use crate::value::{Value, ValueMap};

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

    fn emit(&mut self, event: Event) {
        if let Some(events) = self.events.as_mut() {
            if self.event_kinds.as_ref().map_or(true, |kinds| kinds.contains(&event.kind())) {
                events.push(event);
            }
        }
    }

    // ── nodes and wires ─────────────────────────────────────────────

    pub fn add_node(&mut self, spec: &NodeSpec, kernel: Box<dyn Kernel>) -> NodeId {
        let id = NodeId(self.nodes.len() as u32);
        let port_in = |p: &crate::node::PortSpec| InPort {
            name: p.name.clone(),
            datatype: p.datatype.clone(),
            ty: self.types.resolve(&p.datatype),
            source: None,
        };
        let inputs = spec.inputs.iter().map(port_in).collect();
        let outputs = spec
            .outputs
            .iter()
            .map(|p| OutPort {
                name: p.name.clone(),
                datatype: p.datatype.clone(),
                ty: self.types.resolve(&p.datatype),
                targets: Vec::new(),
            })
            .collect();
        let mut params = IndexMap::new();
        let mut displays = ValueMap::new();
        for p in &spec.params {
            if p.role == Role::Display {
                displays.insert(p.name.clone(), p.default.clone());
            }
            params.insert(
                p.name.clone(),
                Param {
                    role: p.role,
                    value: p.default.clone(),
                    default: p.default.clone(),
                    persist: p.persist,
                    enabled: p.enabled,
                    history: p.history,
                    recent: Vec::new(),
                },
            );
        }
        let hooks = kernel.hooks();
        self.nodes.push(Some(NodeData {
            uid: new_uid(),
            class_name: spec.class_name.clone(),
            title: spec.title.clone(),
            inputs,
            outputs,
            params,
            kernel: Some(kernel),
            hooks,
            activity: false,
            dirty: true,
            computing: false,
            rerun: false,
            detached: None,
            inputs_changed: false,
            run_gen: 0,
            busy: false,
            timing: Timing::default(),
            opaque: false,
            manual: spec.manual,
            state: NodeState::Normal,
            disabled_behavior: DisabledBehavior::UseNone,
            port_defaults: ValueMap::new(),
            cache: IndexMap::new(),
            last_valid: ValueMap::new(),
            last_error: None,
            displays,
            streams: Vec::new(),
            progress: 0,
            cancel: Arc::new(AtomicBool::new(false)),
            structure_keys: spec.structure_keys.clone(),
            facts: spec.facts.clone(),
            gathered: ValueMap::new(),
            parked_wires: Vec::new(),
            parked_values: HashMap::new(),
        }));
        id
    }

    pub fn remove_node(&mut self, id: NodeId) -> Result<(), EngineError> {
        // The node is going: its detached run is stopped first, while the
        // kernel that holds the token is still here.
        let _ = self.cancel_detached(id);
        let inputs: Vec<String> = self.node(id)?.inputs.iter().map(|p| p.name.clone()).collect();
        for name in inputs {
            // The node is going: no reshape of it for a cut wire.
            self.disconnect_in(id, &name, false)?;
        }
        let targets: Vec<(NodeId, String)> =
            self.node(id)?.outputs.iter().flat_map(|p| p.targets.clone()).collect();
        for (dst, port) in targets {
            self.disconnect(dst, &port)?;
        }
        self.nodes[id.0 as usize] = None;
        Ok(())
    }

    pub fn node_ids(&self) -> Vec<NodeId> {
        (0..self.nodes.len() as u32).map(NodeId).filter(|id| self.nodes[id.0 as usize].is_some()).collect()
    }

    pub fn contains(&self, id: NodeId) -> bool {
        self.nodes.get(id.0 as usize).is_some_and(|n| n.is_some())
    }

    fn node(&self, id: NodeId) -> Result<&NodeData, EngineError> {
        self.nodes.get(id.0 as usize).and_then(|n| n.as_ref()).ok_or(EngineError::NoNode(id))
    }

    fn node_mut(&mut self, id: NodeId) -> Result<&mut NodeData, EngineError> {
        self.nodes.get_mut(id.0 as usize).and_then(|n| n.as_mut()).ok_or(EngineError::NoNode(id))
    }

    fn n(&self, id: NodeId) -> &NodeData {
        self.nodes[id.0 as usize].as_ref().expect("live node")
    }

    fn n_mut(&mut self, id: NodeId) -> &mut NodeData {
        self.nodes[id.0 as usize].as_mut().expect("live node")
    }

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
        let src_ty = self
            .node(src)?
            .outputs
            .iter()
            .find(|p| p.name == output)
            .map(|p| p.ty)
            .ok_or_else(|| EngineError::NoPort { node: src, port: output.into(), kind: "output" })?;
        let dst_ty = self
            .node(dst)?
            .inputs
            .iter()
            .find(|p| p.name == input)
            .map(|p| p.ty)
            .ok_or_else(|| EngineError::NoPort { node: dst, port: input.into(), kind: "input" })?;
        if check_types && !self.types.can_connect(src_ty, dst_ty) {
            return Err(EngineError::TypeMismatch {
                source_type: self.types.name(src_ty).into(),
                target_type: self.types.name(dst_ty).into(),
            });
        }
        self.unlink(dst, input);
        let port = self.n_mut(dst).inputs.iter_mut().find(|p| p.name == input).expect("checked");
        port.source = Some((src, output.to_string()));
        let out = self.n_mut(src).outputs.iter_mut().find(|p| p.name == output).expect("checked");
        out.targets.push((dst, input.to_string()));
        self.emit(Event::Wire(dst, input.to_string()));
        if !self.host_driven {
            // (A host-driven engine's host propagates dirtiness itself.)
            self.set_dirty(dst);
            // set_dirty stops at a dirty node; new wiring must still reach
            // everything downstream of the target.
            self.mark_downstream_dirty(dst);
        }
        Ok(())
    }

    /// Remove the wire feeding `dst.input`, if any. Unplugging a dynamic
    /// node's structure key hands its shape back to the control of that
    /// name at once (`on_port_connection_changed`).
    pub fn disconnect(&mut self, dst: NodeId, input: &str) -> Result<(), EngineError> {
        self.disconnect_in(dst, input, true)
    }

    fn disconnect_in(&mut self, dst: NodeId, input: &str, reshape: bool) -> Result<(), EngineError> {
        self.node(dst)?.inputs.iter().find(|p| p.name == input).ok_or_else(|| EngineError::NoPort {
            node: dst,
            port: input.into(),
            kind: "input",
        })?;
        if self.unlink(dst, input) {
            self.emit(Event::Wire(dst, input.to_string()));
            if !self.host_driven {
                self.set_dirty(dst);
            }
            if reshape && self.n(dst).structure_keys.iter().any(|k| k == input) {
                self.n_mut(dst).gathered.shift_remove(input);
                // A shape that cannot be built keeps the one the node has.
                let _ = self.reshape(dst);
            }
        }
        Ok(())
    }

    fn unlink(&mut self, dst: NodeId, input: &str) -> bool {
        let source =
            self.n_mut(dst).inputs.iter_mut().find(|p| p.name == input).and_then(|p| p.source.take());
        match source {
            Some((src, output)) => {
                if let Some(Some(node)) = self.nodes.get_mut(src.0 as usize) {
                    if let Some(out) = node.outputs.iter_mut().find(|p| p.name == output) {
                        out.targets.retain(|(n, p)| !(*n == dst && p == input));
                    }
                }
                true
            }
            None => false,
        }
    }

    /// Where `dst.input` is fed from.
    pub fn source_of(&self, dst: NodeId, input: &str) -> Option<(NodeId, String)> {
        self.node(dst).ok()?.inputs.iter().find(|p| p.name == input)?.source.clone()
    }

    /// Every wire, as `(src, output, dst, input)`, in node and port order.
    pub fn connections(&self) -> Vec<(NodeId, String, NodeId, String)> {
        let mut out = Vec::new();
        for id in self.node_ids() {
            for port in &self.n(id).outputs {
                for (dst, input) in &port.targets {
                    out.push((id, port.name.clone(), *dst, input.clone()));
                }
            }
        }
        out
    }

    /// What an edit of the nodes `uids` can set evaluating, as uids: the
    /// nodes themselves, everything downstream of them, and whatever those
    /// wait on -- an upstream node that is computing while a dirty node of
    /// the cascade needs its output. Unknown uids are ignored.
    pub fn cascade_of<'a>(&self, uids: impl IntoIterator<Item = &'a str>) -> HashSet<String> {
        let wanted: HashSet<&str> = uids.into_iter().collect();
        let mut stack: Vec<NodeId> =
            self.node_ids().into_iter().filter(|id| wanted.contains(self.n(*id).uid.as_str())).collect();
        let mut down: HashSet<NodeId> = HashSet::new();
        while let Some(id) = stack.pop() {
            if down.insert(id) {
                stack.extend(self.successors(id));
            }
        }
        let mut scope: HashSet<NodeId> = down.clone();
        let mut pending: Vec<NodeId> = down.iter().copied().filter(|id| self.n(*id).dirty).collect();
        let mut seen: HashSet<NodeId> = HashSet::new();
        while let Some(id) = pending.pop() {
            if !seen.insert(id) {
                continue;
            }
            for port in &self.n(id).inputs {
                let Some((src, _)) = &port.source else { continue };
                let n = self.n(*src);
                if n.computing {
                    scope.insert(*src);
                } else if n.dirty {
                    pending.push(*src);
                }
            }
        }
        scope.into_iter().map(|id| self.n(id).uid.clone()).collect()
    }

    /// Evaluations in flight that an edit of `uids` waits for: tokens of
    /// nodes in [`Engine::cascade_of`] and every token not tied to a node.
    /// An unrelated long compute elsewhere in the graph is not counted.
    pub fn fence_count_for<'a>(&self, uids: impl IntoIterator<Item = &'a str>) -> usize {
        let scope = self.cascade_of(uids);
        self.fence.count_where(|node| node.map_or(true, |u| scope.contains(u)))
    }

    /// Distinct downstream nodes, in port and wiring order.
    pub fn successors(&self, id: NodeId) -> Vec<NodeId> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        if let Ok(node) = self.node(id) {
            for port in &node.outputs {
                for (dst, _) in &port.targets {
                    if seen.insert(*dst) {
                        out.push(*dst);
                    }
                }
            }
        }
        out
    }

    /// Distinct upstream nodes, in input order, whatever the wire carries
    /// (an exec wire included: a pulse still comes from above).
    pub fn predecessors(&self, id: NodeId) -> Vec<NodeId> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        if let Ok(node) = self.node(id) {
            for port in &node.inputs {
                if let Some((src, _)) = &port.source {
                    if seen.insert(*src) {
                        out.push(*src);
                    }
                }
            }
        }
        out
    }

    /// As [`Engine::successors`], through data outputs only: an exec
    /// wire carries a pulse, not a value, so dirtiness never crosses it
    /// (`DataFlowCore._iter_downstream_nodes`).
    fn dirty_successors(&self, id: NodeId) -> Vec<NodeId> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        if let Ok(node) = self.node(id) {
            for port in node.outputs.iter().filter(|p| p.ty != EXEC) {
                for (dst, _) in &port.targets {
                    if seen.insert(*dst) {
                        out.push(*dst);
                    }
                }
            }
        }
        out
    }

    // ── node accessors ──────────────────────────────────────────────

    pub fn uid(&self, id: NodeId) -> Result<&str, EngineError> {
        Ok(&self.node(id)?.uid)
    }
    pub fn set_uid(&mut self, id: NodeId, uid: &str) -> Result<(), EngineError> {
        self.node_mut(id)?.uid = uid.to_string();
        Ok(())
    }

    /// The node with this uid, if any.
    pub fn find_uid(&self, uid: &str) -> Option<NodeId> {
        self.nodes.iter().enumerate().find_map(|(i, n)| match n {
            Some(n) if n.uid == uid => Some(NodeId(i as u32)),
            _ => None,
        })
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
        if self.node(id)?.computing {
            return Err(EngineError::NoNode(id));
        }
        let shape =
            Shape { inputs: spec.inputs.clone(), outputs: spec.outputs.clone(), params: spec.params.clone() };
        self.apply_shape(id, shape, false);
        let hooks = kernel.hooks();
        let node = self.n_mut(id);
        node.class_name = spec.class_name.clone();
        node.kernel = Some(kernel);
        node.hooks = hooks;
        node.opaque = false;
        node.manual = spec.manual;
        node.structure_keys = spec.structure_keys.clone();
        node.facts = spec.facts.clone();
        node.last_error = None;
        self.emit(Event::Rebound(id));
        self.set_dirty(id);
        Ok(())
    }

    // ── reloading (P4) ──────────────────────────────────────────────

    /// Hold *class* for a reload: from now on none of its nodes starts a
    /// job (they stay dirty, and a pull serves their caches) until
    /// [`Engine::release`]. Jobs already running finish as they are.
    pub fn hold(&mut self, class: &str) {
        self.held.insert(class.to_string());
    }

    /// Stop holding *class*.
    pub fn release(&mut self, class: &str) {
        self.held.remove(class);
    }

    pub fn is_held(&self, class: &str) -> bool {
        self.held.contains(class)
    }

    /// The nodes of *class*.
    pub fn nodes_of(&self, class: &str) -> Vec<NodeId> {
        self.nodes
            .iter()
            .enumerate()
            .filter_map(|(i, n)| n.as_ref().filter(|n| n.class_name == class).map(|_| NodeId(i as u32)))
            .collect()
    }

    /// The nodes of *class* with a job in flight.
    pub fn busy(&self, class: &str) -> Vec<NodeId> {
        self.nodes_of(class).into_iter().filter(|id| self.n(*id).computing).collect()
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
        let mut busy = Vec::new();
        for swap in swaps {
            busy.extend(self.busy(swap.class));
        }
        if !busy.is_empty() {
            return Err(SwapError::Busy(busy));
        }
        let mut planned: Vec<(NodeId, &NodeSpec, Box<dyn Kernel>)> = Vec::new();
        for swap in swaps {
            for id in self.nodes_of(swap.class) {
                if !self.n(id).kernel.as_ref().is_some_and(|k| k.reloads()) {
                    continue;
                }
                let old = self.n(id).kernel.as_ref().map(|k| k.get_state()).unwrap_or_default();
                let mut kernel = (swap.make)();
                kernel.adopt(&old).map_err(|error| SwapError::Adopt { node: id, error })?;
                planned.push((id, swap.spec, kernel));
            }
        }
        let mut done = Vec::with_capacity(planned.len());
        for (id, spec, kernel) in planned {
            self.rebind(id, spec, kernel).map_err(|_| SwapError::Busy(vec![id]))?;
            done.push(id);
        }
        Ok(done)
    }

    /// Tell the host something a caller of the engine did (the document's
    /// node ops, R5d-6).
    pub fn announce(&mut self, event: Event) {
        self.emit(event);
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
    /// `(name, datatype)` of the inputs.
    pub fn inputs(&self, id: NodeId) -> Result<Vec<(String, String)>, EngineError> {
        Ok(self.node(id)?.inputs.iter().map(|p| (p.name.clone(), p.datatype.clone())).collect())
    }
    pub fn outputs(&self, id: NodeId) -> Result<Vec<(String, String)>, EngineError> {
        Ok(self.node(id)?.outputs.iter().map(|p| (p.name.clone(), p.datatype.clone())).collect())
    }

    /// The inputs `output` of `id` feeds, in wire order.
    pub fn targets_of(&self, id: NodeId, output: &str) -> Result<Vec<(NodeId, String)>, EngineError> {
        let node = self.node(id)?;
        Ok(node.outputs.iter().find(|p| p.name == output).map(|p| p.targets.clone()).unwrap_or_default())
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
        let (mut inputs, mut outputs) = (self.inputs(id)?, self.outputs(id)?);
        let side = if output { &mut outputs } else { &mut inputs };
        if side.iter().any(|(n, _)| n == name) {
            return Err(EngineError::NoPort {
                node: id,
                port: format!("{name} (already there)"),
                kind: "new",
            });
        }
        side.push((name.to_string(), datatype.to_string()));
        self.set_ports(id, inputs, outputs)?;
        self.emit(Event::Ports(id));
        Ok(())
    }

    /// Remove one port and cut its wires (an edit, R5d-5).
    pub fn remove_port(&mut self, id: NodeId, name: &str, output: bool) -> Result<(), EngineError> {
        let (mut inputs, mut outputs) = (self.inputs(id)?, self.outputs(id)?);
        let side = if output { &mut outputs } else { &mut inputs };
        let before = side.len();
        side.retain(|(n, _)| n != name);
        if side.len() == before {
            return Err(EngineError::NoPort {
                node: id,
                port: name.into(),
                kind: if output { "output" } else { "input" },
            });
        }
        self.set_ports(id, inputs, outputs)?;
        self.emit(Event::Ports(id));
        Ok(())
    }
    pub fn params(&self, id: NodeId) -> Result<&IndexMap<String, Param>, EngineError> {
        Ok(&self.node(id)?.params)
    }
    pub fn is_dirty(&self, id: NodeId) -> Result<bool, EngineError> {
        Ok(self.node(id)?.dirty)
    }
    pub fn is_manual(&self, id: NodeId) -> Result<bool, EngineError> {
        Ok(self.node(id)?.manual)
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

    pub fn kernel_state(&self, id: NodeId) -> Result<Value, EngineError> {
        Ok(self.node(id)?.kernel.as_ref().map(|k| k.get_state()).unwrap_or_default())
    }
    pub fn set_kernel_state(&mut self, id: NodeId, state: &Value) -> Result<(), EngineError> {
        if let Some(k) = self.node_mut(id)?.kernel.as_mut() {
            k.set_state(state);
        }
        Ok(())
    }

    // ── parameters and states ───────────────────────────────────────

    pub fn param(&self, id: NodeId, name: &str) -> Result<Value, EngineError> {
        self.node(id)?
            .params
            .get(name)
            .map(|p| p.value.clone())
            .ok_or_else(|| EngineError::NoParam(id, name.into()))
    }

    /// Set a parameter as a user edit: the node and its downstream go dirty.
    /// An edit of a parameter: set it, say so (`Event::Param`), and dirty
    /// the node and its downstream -- unless the engine is host-driven,
    /// whose host dirties through its own walk once it has shown the value.
    ///
    /// An edit of a dynamic node's structure key reshapes the node first.
    /// If the new shape cannot be built, the edit is undone and the error
    /// returned: the node stays as it was.
    pub fn set_param(&mut self, id: NodeId, name: &str, value: Value) -> Result<(), EngineError> {
        let old = self.param(id, name)?;
        self.set_param_quiet(id, name, value)?;
        if self.n(id).structure_keys.iter().any(|k| k == name) {
            if let Err(e) = self.reshape(id) {
                self.set_param_quiet(id, name, old)?;
                return Err(e);
            }
        }
        self.emit(Event::Param(id, name.to_string()));
        if !self.host_driven {
            self.set_dirty(id);
        }
        Ok(())
    }

    /// Put `path` first among the recent paths of the path control `name`
    /// (moved there if it was already in them), keeping as many as the
    /// control keeps. A control without a history, or a blank path, keeps
    /// nothing. Nothing goes dirty: the list is the node's, not an input.
    pub fn remember(&mut self, id: NodeId, name: &str, path: &str) -> Result<(), EngineError> {
        let param =
            self.node_mut(id)?.params.get_mut(name).ok_or_else(|| EngineError::NoParam(id, name.into()))?;
        let path = path.trim();
        if param.history == 0 || path.is_empty() {
            return Ok(());
        }
        param.recent.retain(|p| p != path);
        param.recent.insert(0, path.to_string());
        param.recent.truncate(param.history);
        Ok(())
    }

    /// Replace the recent paths of `name` (a saved node's), cut to what
    /// the control keeps.
    pub fn set_recent(&mut self, id: NodeId, name: &str, paths: Vec<String>) -> Result<(), EngineError> {
        let param =
            self.node_mut(id)?.params.get_mut(name).ok_or_else(|| EngineError::NoParam(id, name.into()))?;
        param.recent = paths.into_iter().filter(|p| !p.trim().is_empty()).take(param.history).collect();
        Ok(())
    }

    /// Set a parameter without dirtying anything (restoring a saved node).
    pub fn set_param_quiet(&mut self, id: NodeId, name: &str, value: Value) -> Result<(), EngineError> {
        let param =
            self.node_mut(id)?.params.get_mut(name).ok_or_else(|| EngineError::NoParam(id, name.into()))?;
        param.value = value;
        Ok(())
    }

    pub fn set_disabled_behavior(&mut self, id: NodeId, b: DisabledBehavior) -> Result<(), EngineError> {
        self.node_mut(id)?.disabled_behavior = b;
        Ok(())
    }

    pub fn set_port_default(&mut self, id: NodeId, port: &str, value: Value) -> Result<(), EngineError> {
        self.node_mut(id)?.port_defaults.insert(port.to_string(), value);
        Ok(())
    }

    /// A user state change (`NORMAL` / `PASSTHROUGH` / `DISABLED`).
    ///
    /// Disabling snapshots the valid cache as "last valid".  The node
    /// and its downstream go dirty, since what they serve changes. A
    /// disabled node's detached run is stopped
    /// ([`Kernel::cancel_detached`]): a node that serves nothing computes
    /// nothing.
    pub fn set_state(&mut self, id: NodeId, state: NodeState) -> Result<(), EngineError> {
        if self.host_driven {
            // The host's own state change does the snapshot, the dirtying
            // and the repaint, and writes the state back (set_state_quiet).
            self.node(id)?;
            self.emit(Event::State(id, state));
            return Ok(());
        }
        if self.state(id)? == state {
            return Ok(());
        }
        if state == NodeState::Disabled {
            self.cancel_detached(id)?;
        }
        let node = self.node_mut(id)?;
        if state == NodeState::Disabled {
            let snapshot: Vec<(String, Value)> = node
                .cache
                .iter()
                .filter(|(_, e)| e.valid)
                .map(|(k, e)| (k.clone(), e.value.clone()))
                .collect();
            node.last_valid.extend(snapshot);
        }
        node.state = state;
        node.dirty = true;
        self.emit(Event::Dirty(id));
        self.mark_downstream_dirty(id);
        Ok(())
    }

    // ── host-owned state (R5c-3) ────────────────────────────────────
    //
    // A host that keeps its own propagation and scheduler (the Weave
    // canvas) writes its nodes' dataflow flags straight through: no
    // events, no downstream dirtying, no snapshot -- the host has
    // already done whatever its own write implies.

    /// Set the dirty flag alone.
    pub fn set_dirty_flag(&mut self, id: NodeId, dirty: bool) -> Result<(), EngineError> {
        self.node_mut(id)?.dirty = dirty;
        Ok(())
    }

    pub fn set_manual(&mut self, id: NodeId, manual: bool) -> Result<(), EngineError> {
        self.node_mut(id)?.manual = manual;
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

    // ── main-thread hooks: actions and on_finished (C2) ─────────────

    /// Whether the control `name` takes edits and presses.
    pub fn is_enabled(&self, id: NodeId, name: &str) -> Result<bool, EngineError> {
        self.node(id)?
            .params
            .get(name)
            .map(|p| p.enabled)
            .ok_or_else(|| EngineError::NoParam(id, name.into()))
    }

    /// Enable or grey out the control `name` (`ui.set_enabled`).
    pub fn set_enabled(&mut self, id: NodeId, name: &str, enabled: bool) -> Result<(), EngineError> {
        let param =
            self.node_mut(id)?.params.get_mut(name).ok_or_else(|| EngineError::NoParam(id, name.into()))?;
        if param.enabled != enabled {
            param.enabled = enabled;
            self.emit(Event::Ui(id, name.to_string()));
        }
        Ok(())
    }

    /// The activity indicator a hook set (`ui.set_busy`).
    pub fn activity(&self, id: NodeId) -> Result<bool, EngineError> {
        Ok(self.node(id)?.activity)
    }

    /// The action names of the node, in declaration order.
    pub fn actions(&self, id: NodeId) -> Result<Vec<String>, EngineError> {
        Ok(self
            .node(id)?
            .params
            .iter()
            .filter(|(_, p)| p.role == Role::Action)
            .map(|(n, _)| n.clone())
            .collect())
    }

    /// What a hook of the node sees: its control values and its cache.
    fn ui_for(&self, id: NodeId) -> Ui {
        let node = self.n(id);
        let params = node.params.iter().map(|(n, p)| (n.clone(), p.value.clone())).collect();
        let cached = node.cache.iter().map(|(n, e)| (n.clone(), e.value.clone())).collect();
        Ui::new(params, cached)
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
        let node = self.node(id)?;
        match node.params.get(name) {
            Some(p) if p.role == Role::Action => {
                if !p.enabled {
                    return Err(EngineError::Disabled(id, name.into()));
                }
            }
            _ => return Err(EngineError::NoParam(id, name.into())),
        }
        let Some(hooks) = node.hooks.clone() else {
            return Ok((Vec::new(), Some(KernelError::new(format!("node has no handler for {name:?}")))));
        };
        let mut ui = self.ui_for(id);
        let error = hooks.on_action(name, &mut ui).err();
        Ok((ui.into_effects(), error))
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
        self.node(id)?;
        let mut first_error = None;
        for effect in effects {
            if !self.contains(id) {
                break;
            }
            match effect {
                UiEffect::Display(name, value) => {
                    self.n_mut(id).displays.insert(name.clone(), value);
                    self.emit(Event::Display(id, name));
                }
                UiEffect::Set(name, value) => {
                    if let Err(e) = self.set_param(id, &name, value) {
                        first_error.get_or_insert(e);
                    }
                }
                UiEffect::Enabled(name, enabled) => {
                    let _ = self.set_enabled(id, &name, enabled);
                }
                UiEffect::Label(name, text) => {
                    if let Some(p) = self.n_mut(id).params.get_mut(&name) {
                        if p.role == Role::Action {
                            p.value = Value::str(&text);
                            self.emit(Event::Ui(id, name));
                        }
                    }
                }
                UiEffect::Busy(busy) => {
                    let node = self.n_mut(id);
                    if node.activity != busy {
                        node.activity = busy;
                        self.emit(Event::Activity(id));
                    }
                }
                UiEffect::Execute => self.wake(id)?,
                UiEffect::Pulse(port, payload) => self.pulse_with(id, &port, &payload)?,
                UiEffect::Stream(port, value) => {
                    self.n_mut(id).streams.push((port.clone(), value.clone()));
                    self.forward_stream(id, &port, &value);
                }
            }
        }
        first_error.map_or(Ok(()), Err)
    }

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
        let targets: Vec<(NodeId, String)> = match self.node(id)?.outputs.iter().find(|p| p.name == port) {
            Some(p) => p.targets.clone(),
            None => return Ok(()),
        };
        let mut seen = HashSet::new();
        for (dst, in_port) in targets {
            if !self.contains(dst) {
                continue;
            }
            // A node that reads pulses decides for itself (a *stop* pulse
            // must not start a run), so the default never runs it too.
            let hooks = self.n(dst).hooks.clone().filter(|h| h.wants_pulse());
            if let Some(hooks) = hooks {
                let mut ui = self.ui_for(dst);
                // A hook that raises leaves the pulse applied: a pulse is a
                // wake-up, not a call whose result the upstream waits on.
                let _ = hooks.on_pulse(&in_port, payload, &mut ui);
                let _ = self.apply_ui(dst, ui.into_effects());
            } else if seen.insert(dst) {
                if self.n(dst).manual {
                    self.wake(dst)?;
                } else {
                    self.set_dirty(dst);
                }
            }
        }
        Ok(())
    }

    /// Forward a live chunk on `id`'s output `port` to the nodes wired to it
    /// that read streams ([`Hooks::on_stream`], §17.2), applying what each
    /// asks; their displays reach the host as the upstream's own do. Nodes
    /// that do not read streams, and disabled ones, are left alone.
    fn forward_stream(&mut self, id: NodeId, port: &str, value: &Value) {
        if self.stream_hops >= STREAM_HOPS {
            return;
        }
        self.stream_hops += 1;
        for (dst, in_port) in self.targets_of(id, port).unwrap_or_default() {
            if !self.contains(dst) || self.n(dst).state == NodeState::Disabled {
                continue;
            }
            let hooks = self.n(dst).hooks.clone().filter(|h| h.wants_stream());
            let Some(hooks) = hooks else { continue };
            let mut ui = self.ui_for(dst);
            // A hook that raises must not fail the run it was reading.
            let _ = hooks.on_stream(&in_port, value, &mut ui);
            let _ = self.apply_ui(dst, ui.into_effects());
        }
        self.stream_hops -= 1;
    }

    /// Run the node now (`ui.execute()`, a pulse at a manual node). A node
    /// that is computing is only marked dirty, as in Python, where the
    /// evaluation guard turns the nested run away; a host-driven engine
    /// asks its host to run it (`Event::Execute`).
    fn wake(&mut self, id: NodeId) -> Result<(), EngineError> {
        if self.n(id).computing {
            self.set_dirty(id);
        } else if self.host_driven {
            self.emit(Event::Execute(id));
        } else {
            self.trigger(id)?;
        }
        Ok(())
    }

    // ── dynamic shape (R6) ──────────────────────────────────────────

    /// The inputs and parameters that decide the node's shape (empty for
    /// a static node).
    pub fn structure_keys(&self, id: NodeId) -> Result<&[String], EngineError> {
        Ok(&self.node(id)?.structure_keys)
    }

    /// Whether the node changes shape with its structure keys.
    pub fn is_dynamic(&self, id: NodeId) -> Result<bool, EngineError> {
        let node = self.node(id)?;
        Ok(!node.structure_keys.is_empty() && node.hooks.is_some())
    }

    /// The facts the node's current shape was built for (`None`: static).
    pub fn facts(&self, id: NodeId) -> Result<&Value, EngineError> {
        Ok(&self.node(id)?.facts)
    }

    /// Record the facts a host built the node's shape for itself (a canvas
    /// node that reshapes its own widgets), so the document saves them.
    pub fn set_facts_quiet(&mut self, id: NodeId, facts: Value) -> Result<(), EngineError> {
        self.node_mut(id)?.facts = facts;
        Ok(())
    }

    /// Wires a shape change took away and keeps for a shape that brings
    /// their port back.
    pub fn parked_wires(&self, id: NodeId) -> Result<&[ParkedWire], EngineError> {
        Ok(&self.node(id)?.parked_wires)
    }

    /// What each structure key is now, as `StructureTracker.effective_values`
    /// works it out: a control whose input is unconnected (or that has no
    /// input) gives its value; a connected input gives its last gathered
    /// upstream value, or its control's value until one has been seen. An
    /// input with no control and no gathered value makes the answer
    /// unknown (`None`): a node keeps its shape until real data arrives.
    fn effective_values(&self, id: NodeId) -> Option<ValueMap> {
        let node = self.n(id);
        let mut values = ValueMap::new();
        for key in &node.structure_keys {
            let control = node.params.get(key).filter(|p| !matches!(p.role, Role::Output | Role::Action));
            let connected = node.inputs.iter().any(|p| &p.name == key && p.source.is_some());
            let value = match (control, connected) {
                (Some(p), false) => p.value.clone(),
                _ => match (node.gathered.get(key), control) {
                    (Some(v), _) => v.clone(),
                    (None, Some(p)) => p.value.clone(),
                    (None, None) => return None,
                },
            };
            values.insert(key.clone(), value);
        }
        Some(values)
    }

    /// Re-derive a dynamic node's facts from its structure keys and, if
    /// they moved, make the node match the shape they call for. Returns
    /// whether it changed shape. A static node, or one whose keys are not
    /// known yet, does not change. An error from the node's hooks leaves
    /// it as it was (`EngineError::Hook`).
    pub fn reshape(&mut self, id: NodeId) -> Result<bool, EngineError> {
        let node = self.node(id)?;
        let Some(hooks) = node.hooks.clone().filter(|_| !node.structure_keys.is_empty()) else {
            return Ok(false);
        };
        let Some(values) = self.effective_values(id) else { return Ok(false) };
        let hook_error = |name: &str, error| EngineError::Hook { node: id, name: name.into(), error };
        let facts = hooks.facts(&values).map_err(|e| hook_error("facts()", e))?;
        if facts == self.n(id).facts {
            return Ok(false);
        }
        let shape = hooks.shape(&facts).map_err(|e| hook_error("structure()", e))?;
        self.apply_shape(id, shape, true);
        self.n_mut(id).facts = facts;
        Ok(true)
    }

    /// Give a dynamic node the shape of saved `facts` outright, with no
    /// comparison and nothing parked (a load, an undone delete). Values
    /// set afterwards land in the controls this makes. A node whose host
    /// builds its shape itself (a canvas view) only keeps the facts.
    pub fn restore_shape(&mut self, id: NodeId, facts: Value) -> Result<(), EngineError> {
        let node = self.node(id)?;
        let Some(hooks) = node.hooks.clone().filter(|_| !node.structure_keys.is_empty()) else {
            self.n_mut(id).facts = facts;
            return Ok(());
        };
        let shape = hooks.shape(&facts).map_err(|error| EngineError::Hook {
            node: id,
            name: "structure()".into(),
            error,
        })?;
        self.apply_shape(id, shape, false);
        self.n_mut(id).facts = facts;
        Ok(())
    }

    /// Make the node match `shape`, keeping what survives by name: a kept
    /// port keeps its wires (a retyped one those its new type can carry), a
    /// kept parameter its value and flag. With `park`, what goes is kept
    /// aside -- a removed port's wires, a removed control's saved value, a
    /// wire a retype cannot carry -- and comes back when a later shape
    /// brings the name back and the other end is still free. That is the
    /// canvas host's rule (`_apply_layout`); a restore parks nothing.
    fn apply_shape(&mut self, id: NodeId, shape: Shape, park: bool) {
        let new_in: HashMap<String, TypeId> =
            shape.inputs.iter().map(|p| (p.name.clone(), self.types.resolve(&p.datatype))).collect();
        let new_out: HashMap<String, TypeId> =
            shape.outputs.iter().map(|p| (p.name.clone(), self.types.resolve(&p.datatype))).collect();

        // 1. The wires that go: with a port that goes, or across a retype
        //    that cannot carry them.
        let mut parked: Vec<ParkedWire> = Vec::new();
        let mut retype_cut: Vec<(NodeId, String)> = Vec::new(); // (dst, input) to unlink
        let node = self.n(id);
        for p in &node.inputs {
            let Some((src, out)) = &p.source else { continue };
            let wire =
                || ParkedWire { output: false, port: p.name.clone(), peer: *src, peer_port: out.clone() };
            match new_in.get(&p.name) {
                None => parked.push(wire()),
                Some(&ty) if ty != p.ty => {
                    let src_ty = self.port_type(*src, out, true);
                    if src_ty.is_some_and(|s| !self.types.can_connect(s, ty)) {
                        parked.push(wire());
                        retype_cut.push((id, p.name.clone()));
                    }
                }
                Some(_) => {}
            }
        }
        for p in &node.outputs {
            let new_ty = new_out.get(&p.name).copied();
            for (dst, input) in &p.targets {
                let wire = || ParkedWire {
                    output: true,
                    port: p.name.clone(),
                    peer: *dst,
                    peer_port: input.clone(),
                };
                match new_ty {
                    None => parked.push(wire()),
                    Some(ty) if ty != p.ty => {
                        let dst_ty = self.port_type(*dst, input, false);
                        if dst_ty.is_some_and(|d| !self.types.can_connect(ty, d)) {
                            parked.push(wire());
                            retype_cut.push((*dst, input.clone()));
                        }
                    }
                    Some(_) => {}
                }
            }
        }
        // Inputs of other nodes that lose their source.
        let mut orphaned: Vec<(NodeId, String)> =
            parked.iter().filter(|w| w.output).map(|w| (w.peer, w.peer_port.clone())).collect();
        orphaned.dedup();
        for (dst, input) in &retype_cut {
            self.unlink(*dst, input);
        }

        // 2. Ports: kept by name, retyped in place, removed with their wires.
        let ports = |list: &[crate::node::PortSpec]| {
            list.iter().map(|p| (p.name.clone(), p.datatype.clone())).collect::<Vec<_>>()
        };
        self.set_ports(id, ports(&shape.inputs), ports(&shape.outputs)).expect("live node");

        // 3. Parameters, in the shape's order: a kept one keeps its value and
        //    flag and takes the new declaration; a new one starts from its
        //    parked value, if any, else its default.
        let mut displays_gone: Vec<String> = Vec::new();
        {
            let node = self.n_mut(id);
            let mut old = std::mem::take(&mut node.params);
            let mut params = IndexMap::new();
            for spec in shape.params {
                let param = match old.shift_remove(&spec.name) {
                    Some(p) => Param {
                        role: spec.role,
                        value: p.value,
                        default: spec.default,
                        persist: spec.persist,
                        enabled: p.enabled,
                        history: spec.history,
                        recent: p.recent.into_iter().take(spec.history).collect(),
                    },
                    None => {
                        let value =
                            node.parked_values.remove(&spec.name).unwrap_or_else(|| spec.default.clone());
                        if spec.role == Role::Display {
                            node.displays.insert(spec.name.clone(), value.clone());
                        }
                        Param {
                            role: spec.role,
                            value,
                            default: spec.default,
                            persist: spec.persist,
                            enabled: spec.enabled,
                            history: spec.history,
                            recent: Vec::new(),
                        }
                    }
                };
                params.insert(spec.name, param);
            }
            for (name, p) in old {
                if park && p.persist {
                    node.parked_values.insert(name.clone(), p.value);
                }
                if p.role == Role::Display {
                    displays_gone.push(name);
                }
            }
            for name in &displays_gone {
                node.displays.shift_remove(name);
            }
            node.params = params;
            // 4. Values of outputs that went.
            node.cache.retain(|k, _| new_out.contains_key(k));
            node.last_valid.retain(|k, _| new_out.contains_key(k));
            node.port_defaults.retain(|k, _| new_out.contains_key(k));
            node.gathered.retain(|k, _| new_in.contains_key(k) || node.params.contains_key(k));
            if park {
                node.parked_wires.extend(parked);
            }
        }
        let cut: Vec<(NodeId, String)> =
            orphaned.into_iter().chain(retype_cut.into_iter().filter(|(d, _)| *d != id)).collect();
        for (dst, input) in &cut {
            if self.contains(*dst) {
                self.emit(Event::Wire(*dst, input.clone()));
                if !self.host_driven {
                    self.set_dirty(*dst);
                }
            }
        }
        self.emit(Event::Ports(id));
        self.emit(Event::Shape(id));
        // A cut wire that fed another dynamic node's structure key hands its
        // shape back to its control, as unplugging it would.
        for (dst, input) in cut {
            if self.contains(dst) && self.n(dst).structure_keys.contains(&input) {
                self.n_mut(dst).gathered.shift_remove(&input);
                let _ = self.reshape(dst);
            }
        }

        // 5. Parked wires whose port is back.
        self.unpark_wires(id);
    }

    fn port_type(&self, id: NodeId, port: &str, output: bool) -> Option<TypeId> {
        let node = self.node(id).ok()?;
        if output {
            node.outputs.iter().find(|p| p.name == port).map(|p| p.ty)
        } else {
            node.inputs.iter().find(|p| p.name == port).map(|p| p.ty)
        }
    }

    /// Reconnect the parked wires whose port the node has again, where the
    /// other end still exists, its input (or the node's) is free, and the
    /// types fit. A wire whose types do not fit yet stays parked (a later
    /// retype may fit); one whose other end is gone or rewired is dropped.
    fn unpark_wires(&mut self, id: NodeId) {
        let parked = std::mem::take(&mut self.n_mut(id).parked_wires);
        let mut keep = Vec::new();
        for wire in parked {
            let here = self.port_type(id, &wire.port, wire.output);
            let there = self.port_type(wire.peer, &wire.peer_port, !wire.output);
            let (Some(here), Some(there)) = (here, there) else {
                if here.is_none() && there.is_some() {
                    keep.push(wire); // the port is still away
                }
                continue;
            };
            let (src, out, dst, input, src_ty, dst_ty) = if wire.output {
                (id, wire.port.clone(), wire.peer, wire.peer_port.clone(), here, there)
            } else {
                (wire.peer, wire.peer_port.clone(), id, wire.port.clone(), there, here)
            };
            if self.source_of(dst, &input).is_some() {
                continue; // rewired meanwhile: leave it
            }
            if !self.types.can_connect(src_ty, dst_ty) {
                keep.push(wire);
                continue;
            }
            let _ = self.connect(src, &out, dst, &input, false);
        }
        if self.contains(id) {
            let node = self.n_mut(id);
            keep.append(&mut node.parked_wires);
            node.parked_wires = keep;
        }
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
        self.node(root)?;
        let mut visits = Vec::new();
        let mut stack = vec![root];
        let mut seen = HashSet::from([root]);
        while let Some(node) = stack.pop() {
            for downstream in self.dirty_successors(node) {
                if !seen.insert(downstream) {
                    continue;
                }
                let d = self.n_mut(downstream);
                let turned = !d.dirty;
                d.dirty = true;
                visits.push((downstream, turned));
                if turned {
                    self.emit(Event::Dirty(downstream));
                    stack.push(downstream);
                }
            }
        }
        Ok(visits)
    }

    /// Set the state alone ([`Engine::set_state`] also snapshots and
    /// dirties).
    pub fn set_state_quiet(&mut self, id: NodeId, state: NodeState) -> Result<(), EngineError> {
        self.node_mut(id)?.state = state;
        Ok(())
    }

    pub fn disabled_behavior(&self, id: NodeId) -> Result<DisabledBehavior, EngineError> {
        Ok(self.node(id)?.disabled_behavior)
    }

    fn values_mut(&mut self, id: NodeId, which: NodeValues) -> Result<&mut ValueMap, EngineError> {
        let node = self.node_mut(id)?;
        Ok(match which {
            NodeValues::LastValid => &mut node.last_valid,
            NodeValues::PortDefaults => &mut node.port_defaults,
        })
    }

    /// The last-valid values or port defaults, in insertion order.
    pub fn values(&self, id: NodeId, which: NodeValues) -> Result<&ValueMap, EngineError> {
        let node = self.node(id)?;
        Ok(match which {
            NodeValues::LastValid => &node.last_valid,
            NodeValues::PortDefaults => &node.port_defaults,
        })
    }

    pub fn set_value(
        &mut self,
        id: NodeId,
        which: NodeValues,
        port: &str,
        value: Value,
    ) -> Result<(), EngineError> {
        self.values_mut(id, which)?.insert(port.to_string(), value);
        Ok(())
    }

    pub fn remove_value(
        &mut self,
        id: NodeId,
        which: NodeValues,
        port: &str,
    ) -> Result<Option<Value>, EngineError> {
        Ok(self.values_mut(id, which)?.shift_remove(port))
    }

    pub fn clear_values(&mut self, id: NodeId, which: NodeValues) -> Result<(), EngineError> {
        self.values_mut(id, which)?.clear();
        Ok(())
    }

    /// Whether a pull would evaluate the node now (`request_data`'s
    /// conditions: not disabled, dirty, not manual unless passing
    /// through, not computing).
    pub fn is_pullable(&self, id: NodeId) -> Result<bool, EngineError> {
        self.node(id)?;
        Ok(self.pullable(id))
    }

    /// The nodes a pull of `id` evaluates, in order (upstream first, `id`
    /// last when it is pullable), skipping `visited`. A host-driven
    /// engine evaluates nothing itself; its host runs this plan.
    pub fn plan_pull(&self, id: NodeId, visited: &[NodeId]) -> Result<Vec<NodeId>, EngineError> {
        self.node(id)?;
        let visited: HashSet<NodeId> = visited.iter().copied().collect();
        if visited.contains(&id) {
            return Ok(Vec::new());
        }
        Ok(self.pull_plan(id, &visited))
    }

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

    fn stop_detached(&mut self, id: NodeId, token: &str) {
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

    // ── dirty propagation ───────────────────────────────────────────

    /// Mark the node and its downstream closure dirty (stops at a node
    /// that is already dirty).
    pub fn set_dirty(&mut self, id: NodeId) {
        let host_driven = self.host_driven;
        let Some(Some(node)) = self.nodes.get_mut(id.0 as usize) else { return };
        if node.computing && !host_driven {
            if node.detached.is_some() {
                node.inputs_changed = true;
            } else {
                node.rerun = true;
            }
        }
        if node.dirty {
            return;
        }
        node.dirty = true;
        self.emit(Event::Dirty(id));
        self.mark_downstream_dirty(id);
    }

    /// Dirty the whole downstream closure of `id` -- iteratively.
    pub fn mark_downstream_dirty(&mut self, id: NodeId) {
        let mut stack = vec![id];
        let mut seen = HashSet::from([id]);
        while let Some(node) = stack.pop() {
            for downstream in self.dirty_successors(node) {
                if !seen.insert(downstream) {
                    continue;
                }
                let host_driven = self.host_driven;
                let d = self.n_mut(downstream);
                if d.computing && !host_driven {
                    if d.detached.is_some() {
                        d.inputs_changed = true;
                    } else {
                        d.rerun = true;
                    }
                }
                if !d.dirty {
                    d.dirty = true;
                    self.emit(Event::Dirty(downstream));
                    stack.push(downstream);
                }
            }
        }
    }

    // ── pulling ─────────────────────────────────────────────────────

    /// The value of `id.port`, evaluating upstream first if needed.
    pub fn request(&mut self, id: NodeId, port: &str) -> Result<Value, EngineError> {
        self.node(id)?;
        Ok(self.request_in(id, port, &mut HashSet::new(), "main").into_value())
    }

    /// As [`Engine::request`], keeping a `PROPAGATE_DISABLED` marker.
    pub fn request_raw(&mut self, id: NodeId, port: &str) -> Result<Pulled, EngineError> {
        self.node(id)?;
        Ok(self.request_in(id, port, &mut HashSet::new(), "main"))
    }

    /// `request_data`: the pull.
    ///
    /// Python recurses (pull -> evaluate -> gather -> pull upstream), so
    /// a long chain runs out of stack.  Here the pull is planned first --
    /// the depth-first post-order the recursion would evaluate in -- and
    /// then run as a loop: same nodes, same order, same `visited`
    /// semantics, no depth limit.
    fn request_in(&mut self, id: NodeId, port: &str, visited: &mut HashSet<NodeId>, site: &str) -> Pulled {
        if !self.contains(id) {
            return Pulled::Value(Value::None);
        }
        if visited.contains(&id) {
            return Pulled::Value(self.cached_value(id, port));
        }
        if self.n(id).state == NodeState::Disabled {
            return self.disabled_value(id, port);
        }
        if !self.host_driven {
            for node in self.pull_plan(id, visited) {
                // Python adds a node to `visited` just before evaluating it.
                visited.insert(node);
                self.evaluate_in(node, Some(visited), site);
            }
        }
        Pulled::Value(self.cached_value(id, port))
    }

    /// Whether a pull evaluates this node (`request_data`'s conditions).
    fn pullable(&self, id: NodeId) -> bool {
        let n = self.n(id);
        if n.opaque || self.held.contains(&n.class_name) {
            return false;
        }
        match n.state {
            NodeState::Disabled => false,
            NodeState::Passthrough => n.dirty && !n.computing && !n.busy,
            _ => n.dirty && !n.manual && !n.computing && !n.busy,
        }
    }

    /// The nodes a recursive pull of `root` would evaluate, in the order
    /// it would evaluate them: inputs in port order, depth first,
    /// upstream before downstream.  A node already visited, on the
    /// current path (a cycle) or not pullable is served from its cache
    /// and not descended into -- as in the recursion.
    fn pull_plan(&self, root: NodeId, visited: &HashSet<NodeId>) -> Vec<NodeId> {
        if !self.pullable(root) {
            return Vec::new();
        }
        let mut order = Vec::new();
        let mut entered: HashSet<NodeId> = HashSet::from([root]);
        // (node, index of the next input to look at)
        let mut stack: Vec<(NodeId, usize)> = vec![(root, 0)];
        while let Some(&mut (node, ref mut next)) = stack.last_mut() {
            let inputs = &self.n(node).inputs;
            if *next < inputs.len() {
                let source = inputs[*next].source.as_ref().map(|(src, _)| *src);
                *next += 1;
                if let Some(src) = source {
                    if self.contains(src)
                        && !visited.contains(&src)
                        && !entered.contains(&src)
                        && self.pullable(src)
                    {
                        entered.insert(src);
                        stack.push((src, 0));
                    }
                }
            } else {
                order.push(node);
                stack.pop();
            }
        }
        order
    }

    fn cached_value(&self, id: NodeId, port: &str) -> Value {
        self.n(id).cache.get(port).map(|e| e.value.clone()).unwrap_or_default()
    }

    fn disabled_value(&self, id: NodeId, port: &str) -> Pulled {
        let node = self.n(id);
        Pulled::Value(match node.disabled_behavior {
            DisabledBehavior::UseLastValid => node.last_valid.get(port).cloned().unwrap_or_default(),
            DisabledBehavior::UseNone => Value::None,
            DisabledBehavior::UseDefault => node.port_defaults.get(port).cloned().unwrap_or_default(),
            DisabledBehavior::PropagateDisabled => {
                return Pulled::Disabled { node: id, port: port.to_string() }
            }
        })
    }

    // ── evaluating ──────────────────────────────────────────────────

    /// Evaluate now (gather, compute, finish), on this thread.
    pub fn evaluate(&mut self, id: NodeId) -> Result<(), EngineError> {
        self.node(id)?;
        self.evaluate_in(id, None, "main");
        Ok(())
    }

    /// Evaluate even if not dirty and even if manual (`trigger` / `ui.execute`).
    pub fn trigger(&mut self, id: NodeId) -> Result<(), EngineError> {
        self.node_mut(id)?.dirty = true;
        self.evaluate_in(id, None, "main");
        Ok(())
    }

    fn evaluate_in(&mut self, id: NodeId, visited: Option<&mut HashSet<NodeId>>, site: &str) {
        if let Some(mut job) = self.prepare_in(id, visited, site) {
            job.run();
            self.finish(job);
        }
    }

    /// Gather the node's inputs and take its kernel: the first step of
    /// an evaluation.  `None` when the node is disabled or already
    /// computing.  Run the job anywhere, then hand it to [`Engine::finish`].
    pub fn prepare(&mut self, id: NodeId) -> Result<Option<Job>, EngineError> {
        self.node(id)?;
        Ok(self.prepare_in(id, None, "thread"))
    }

    /// As [`Engine::prepare`], attaching a live channel to the job's [`Context`]
    /// so `display`, `progress`, and `stream` calls arrive mid-compute.
    pub fn prepare_live(
        &mut self,
        id: NodeId,
        tx: std::sync::mpsc::Sender<LiveFrame>,
    ) -> Result<Option<Job>, EngineError> {
        self.node(id)?;
        let Some(mut job) = self.prepare_in(id, None, "thread") else {
            return Ok(None);
        };
        if matches!(job.mode, JobMode::Compute) {
            job.ctx = job.ctx.with_live(id, job.run_gen, tx);
        }
        Ok(Some(job))
    }

    /// Apply a live effect emitted mid-compute by a running job.
    /// Returns `Ok(false)` when the node is gone, no longer computing, marked
    /// for rerun, or the frame's `run_gen` is stale.
    pub fn apply_live(&mut self, frame: &LiveFrame) -> Result<bool, EngineError> {
        if !self.contains(frame.node) {
            return Ok(false);
        }
        {
            let node = self.n(frame.node);
            if !node.computing || node.run_gen != frame.run_gen || node.rerun {
                return Ok(false);
            }
        }
        match &frame.effect {
            LiveEffect::Display { name, value } => {
                self.n_mut(frame.node).displays.insert(name.clone(), value.clone());
                self.emit(Event::Display(frame.node, name.clone()));
            }
            LiveEffect::Progress { percent } => {
                self.n_mut(frame.node).progress = *percent;
            }
            LiveEffect::Stream { port, value } => {
                self.n_mut(frame.node).streams.push((port.clone(), value.clone()));
                // §17.2: a reader downstream (a chat display, a hook
                // monitor) sees the chunk while this node is still
                // computing, and its displays reach the host now.
                self.forward_stream(frame.node, port, value);
            }
            // A run's ending is not a live effect: it is applied by
            // `Engine::finish_detached`, checked against `run_gen`.
            LiveEffect::Complete(_) => return Ok(false),
        }
        Ok(true)
    }

    /// A host decides what evaluates (see the field). Pulls serve caches.
    pub fn set_host_driven(&mut self, on: bool) {
        self.host_driven = on;
    }

    pub fn host_driven(&self) -> bool {
        self.host_driven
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
        self.node(id)?;
        if self.held.contains(&self.n(id).class_name) {
            return Ok(None);
        }
        let run_gen = {
            let node = self.n_mut(id);
            if node.state == NodeState::Disabled || node.computing {
                return Ok(None);
            }
            node.computing = true;
            node.rerun = false;
            node.run_gen = node.run_gen.wrapping_add(1);
            node.cancel.store(false, Ordering::Relaxed);
            node.run_gen
        };
        let output_names: Vec<String> = self.n(id).outputs.iter().map(|p| p.name.clone()).collect();
        let ctx = Context::new(self.n(id).cancel.clone(), output_names);
        let mut visited = HashSet::from([id]);
        let gathered = self.gather_inputs(id, Some(&mut visited), site, Some(&overrides));
        self.n_mut(id).rerun = false; // (see prepare_in)
        let owner = label.map(str::to_string).unwrap_or_else(|| self.owner_label(id));
        let token = self.fence.acquire_node(self.n(id).uid.clone(), owner);
        let mut job = Job {
            node: id,
            run_gen,
            _fence: Some(token),
            inputs: ValueMap::new(),
            kernel: None,
            ctx,
            mode: JobMode::Done,
            result: None,
            elapsed: None,
        };
        match gathered {
            Err(e) => job.result = Some(Err(e)),
            Ok(inputs) => {
                job.inputs = inputs;
                job.kernel = self.n_mut(id).kernel.take();
                if job.kernel.is_some() {
                    job.mode = JobMode::Compute;
                } else {
                    job.result = Some(Err(KernelError::new("node has no kernel")));
                }
            }
        }
        Ok(Some(job))
    }

    /// Replace a node's ports (dynamic ports), keeping the wires of the
    /// names that remain. Wires of removed ports are cut on both ends.
    pub fn set_ports(
        &mut self,
        id: NodeId,
        inputs: Vec<(String, String)>,
        outputs: Vec<(String, String)>,
    ) -> Result<(), EngineError> {
        self.node(id)?;
        let keep_in: HashSet<&str> = inputs.iter().map(|(n, _)| n.as_str()).collect();
        let keep_out: HashSet<&str> = outputs.iter().map(|(n, _)| n.as_str()).collect();
        // Inputs going away: forget them at their source.
        let gone_in: Vec<(NodeId, String, String)> = self
            .n(id)
            .inputs
            .iter()
            .filter(|p| !keep_in.contains(p.name.as_str()))
            .filter_map(|p| p.source.clone().map(|(src, out)| (src, out, p.name.clone())))
            .collect();
        for (src, out, name) in gone_in {
            if let Some(Some(s)) = self.nodes.get_mut(src.0 as usize) {
                if let Some(port) = s.outputs.iter_mut().find(|p| p.name == out) {
                    port.targets.retain(|(d, i)| !(*d == id && *i == name));
                }
            }
        }
        // Outputs going away: their targets lose their source.
        let gone_out: Vec<(NodeId, String)> = self
            .n(id)
            .outputs
            .iter()
            .filter(|p| !keep_out.contains(p.name.as_str()))
            .flat_map(|p| p.targets.clone())
            .collect();
        for (dst, input) in gone_out {
            if let Some(Some(d)) = self.nodes.get_mut(dst.0 as usize) {
                if let Some(port) = d.inputs.iter_mut().find(|p| p.name == input) {
                    port.source = None;
                }
            }
        }
        let old_in: HashMap<String, Option<Wire>> =
            self.n(id).inputs.iter().map(|p| (p.name.clone(), p.source.clone())).collect();
        let old_out: HashMap<String, Vec<(NodeId, String)>> =
            self.n(id).outputs.iter().map(|p| (p.name.clone(), p.targets.clone())).collect();
        let new_in: Vec<InPort> = inputs
            .into_iter()
            .map(|(name, datatype)| InPort {
                ty: self.types.resolve(&datatype),
                source: old_in.get(&name).cloned().flatten(),
                name,
                datatype,
            })
            .collect();
        let new_out: Vec<OutPort> = outputs
            .into_iter()
            .map(|(name, datatype)| OutPort {
                ty: self.types.resolve(&datatype),
                targets: old_out.get(&name).cloned().unwrap_or_default(),
                name,
                datatype,
            })
            .collect();
        let node = self.n_mut(id);
        node.inputs = new_in;
        node.outputs = new_out;
        Ok(())
    }

    /// Replace a node's parameters: `(name, role, value)` (a host whose
    /// controls come and go, and whose widgets hold the values).
    pub fn set_params(&mut self, id: NodeId, params: Vec<(String, Role, Value)>) -> Result<(), EngineError> {
        let node = self.node_mut(id)?;
        node.params = params
            .into_iter()
            .map(|(name, role, value)| {
                // A control keeps its enabled flag (and its recent paths)
                // across a re-sync.
                let old = node.params.get(&name);
                let enabled = old.map_or(true, |p| p.enabled);
                let (history, recent) = old.map_or((0, Vec::new()), |p| (p.history, p.recent.clone()));
                (
                    name,
                    Param { role, default: value.clone(), value, persist: false, enabled, history, recent },
                )
            })
            .collect();
        Ok(())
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
        self.node(id)?;
        let run_gen = {
            let node = self.n_mut(id);
            if node.state == NodeState::Disabled || node.computing {
                return Ok(None);
            }
            node.computing = true;
            node.rerun = false;
            node.run_gen = node.run_gen.wrapping_add(1);
            node.cancel.store(false, Ordering::Relaxed);
            node.run_gen
        };
        let output_names: Vec<String> = self.n(id).outputs.iter().map(|p| p.name.clone()).collect();
        let ctx = Context::new(self.n(id).cancel.clone(), output_names);
        let owner = label.map(str::to_string).unwrap_or_else(|| self.owner_label(id));
        let kernel = self.n_mut(id).kernel.take();
        let (mode, result) = match kernel {
            Some(_) => (JobMode::Compute, None),
            None => (JobMode::Done, Some(Err(KernelError::new("node has no kernel")))),
        };
        Ok(Some(Job {
            node: id,
            run_gen,
            _fence: Some(self.fence.acquire_node(self.n(id).uid.clone(), owner)),
            inputs,
            kernel,
            ctx,
            mode,
            result,
            elapsed: None,
        }))
    }

    /// Give a job back without applying its result (the host applies it,
    /// or it was cancelled): the kernel returns to the node, the node stops
    /// computing, and the job's fence token is released.
    pub fn abandon(&mut self, mut job: Job) {
        let id = job.node;
        if self.contains(id) {
            if let Some(kernel) = job.kernel.take() {
                self.n_mut(id).kernel = Some(kernel);
            }
            self.n_mut(id).computing = false;
        }
    }

    fn owner_label(&self, id: NodeId) -> String {
        let n = self.n(id);
        if n.title.is_empty() {
            n.uid.clone()
        } else {
            format!("{} ({})", n.title, n.uid)
        }
    }

    fn prepare_in(&mut self, id: NodeId, visited: Option<&mut HashSet<NodeId>>, site: &str) -> Option<Job> {
        if self.held.contains(&self.n(id).class_name) {
            // Held for a reload: it stays dirty and runs on the new kernel.
            return None;
        }
        let run_gen = {
            let node = self.n_mut(id);
            if node.state == NodeState::Disabled || node.computing {
                return None;
            }
            node.computing = true;
            node.rerun = false;
            node.inputs_changed = false;
            node.run_gen = node.run_gen.wrapping_add(1);
            node.cancel.store(false, Ordering::Relaxed);
            node.run_gen
        };
        let output_names: Vec<String> = self.n(id).outputs.iter().map(|p| p.name.clone()).collect();
        let ctx = Context::new(self.n(id).cancel.clone(), output_names);
        let gathered = self.gather_inputs(id, visited, site, None);
        // Upstream evaluated by this gather dirtied the node on its way out:
        // that is the input this job reads, not an edit that makes it stale.
        self.n_mut(id).rerun = false;
        let owner = self.owner_label(id);
        let mut job = Job {
            node: id,
            run_gen,
            _fence: Some(self.fence.acquire_node(self.n(id).uid.clone(), owner)),
            inputs: ValueMap::new(),
            kernel: None,
            ctx,
            mode: JobMode::Done,
            result: None,
            elapsed: None,
        };
        match gathered {
            Err(e) => job.result = Some(Err(e)),
            Ok(inputs) => {
                if self.n(id).state == NodeState::Passthrough {
                    job.result = Some(Ok(KernelOutput::Map(self.apply_passthrough(id, &inputs))));
                } else {
                    job.kernel = self.n_mut(id).kernel.take();
                    job.mode = JobMode::Compute;
                    if job.kernel.is_none() {
                        job.result = Some(Err(KernelError::new("node has no kernel")));
                        job.mode = JobMode::Done;
                    }
                }
                job.inputs = inputs;
            }
        }
        Some(job)
    }

    /// Apply a finished job: the last step of an evaluation.
    pub fn finish(&mut self, mut job: Job) {
        let id = job.node;
        if !self.contains(id) {
            return; // removed while the job ran
        }
        if let Some(kernel) = job.kernel.take() {
            self.n_mut(id).kernel = Some(kernel);
        }
        if let Some(d) = job.elapsed {
            self.n_mut(id).timing.add(d);
        }
        let result = job.result.take().unwrap_or_else(|| Err(KernelError::new("job was not run")));
        let output_names: Vec<String> = self.n(id).outputs.iter().map(|p| p.name.clone()).collect();

        // Effects the compute made happen whatever its outcome.
        let ctx = std::mem::take(&mut job.ctx);
        let mut shown = Vec::new();
        let streams = ctx.streams;
        {
            let node = self.n_mut(id);
            for (name, value) in ctx.displays {
                node.displays.insert(name.clone(), value);
                shown.push(name);
            }
            node.streams.extend(streams.iter().cloned());
            if let Some(p) = ctx.progress {
                node.progress = p;
            }
        }
        for name in shown {
            self.emit(Event::Display(id, name));
        }
        // Chunks gathered while no live channel was attached reach the nodes
        // that read streams, as the live ones did ([`Engine::forward_stream`]).
        for (port, value) in streams {
            self.forward_stream(id, &port, &value);
        }

        // A kernel that handed its work to a run elsewhere: the node keeps
        // computing (without a job) until the run's ending arrives
        // ([`Engine::finish_detached`]), and serves the cache it has until
        // then. An edit that came in mid-compute is *inputs changed*, not a
        // reason to throw the run away.
        if let Ok(KernelOutput::Detached { token }) = &result {
            let node = self.n_mut(id);
            node.detached = Some(DetachedRun { token: token.clone(), run_gen: job.run_gen });
            node.inputs_changed |= std::mem::take(&mut node.rerun);
            node.dirty = true;
            node.last_error = None;
            return;
        }

        let normalized = result.and_then(|out| normalize(out, &output_names));
        let succeeded = normalized.is_ok();
        let node = self.n_mut(id);
        match normalized {
            Ok(results) => {
                if node.state == NodeState::Error {
                    node.state = NodeState::Normal;
                }
                node.cache = results
                    .iter()
                    .map(|(k, v)| (k.clone(), CacheEntry { value: v.clone(), valid: true }))
                    .collect();
                node.dirty = std::mem::take(&mut node.rerun);
                for (k, v) in results {
                    node.last_valid.insert(k, v);
                }
                node.last_error = None;
            }
            Err(error) => {
                for entry in node.cache.values_mut() {
                    entry.valid = false;
                }
                node.last_error = Some(error);
                node.state = NodeState::Error;
            }
        }
        // A dynamic node takes the shape its gathered inputs call for
        // (`on_evaluate_finished`), before `on_finished` runs. A shape that
        // cannot be built fails the evaluation, as a raising hook does.
        let mut failed_hook = false;
        if succeeded && !node.structure_keys.is_empty() {
            for key in node.structure_keys.clone() {
                if let Some(v) = job.inputs.get(&key) {
                    node.gathered.insert(key, v.clone());
                }
            }
            if let Err(EngineError::Hook { error, .. }) = self.reshape(id) {
                let node = self.n_mut(id);
                for entry in node.cache.values_mut() {
                    entry.valid = false;
                }
                node.last_error = Some(error);
                node.state = NodeState::Error;
                failed_hook = true;
            }
        }
        // `on_finished`, while the node still counts as computing (a nested
        // `ui.execute()` is turned away, as in Python). A hook that raises
        // fails the evaluation, as an exception in `on_evaluate_finished`
        // does; downstream is woken all the same.
        let node = self.n_mut(id);
        let hooks =
            if succeeded && !failed_hook { node.hooks.clone().filter(|h| h.wants_finished()) } else { None };
        if let Some(hooks) = hooks {
            let mut ui = self.ui_for(id);
            let error = hooks.on_finished(&mut ui).err();
            let _ = self.apply_ui(id, ui.into_effects());
            if let Some(error) = error {
                if self.contains(id) {
                    let node = self.n_mut(id);
                    for entry in node.cache.values_mut() {
                        entry.valid = false;
                    }
                    node.last_error = Some(error);
                    node.state = NodeState::Error;
                }
                failed_hook = true;
            }
        }
        if !self.contains(id) {
            return;
        }
        self.n_mut(id).computing = false;
        if succeeded && !failed_hook {
            self.emit(Event::Evaluated(id));
            self.mark_downstream_dirty(id);
        } else if failed_hook {
            self.emit(Event::Failed(id));
            self.mark_downstream_dirty(id);
        } else {
            self.emit(Event::Failed(id));
        }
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
        if !self.contains(id) {
            return Ok(false);
        }
        match &self.n(id).detached {
            Some(run) if run.run_gen == run_gen => {}
            _ => return Ok(false),
        }
        let output_names: Vec<String> = self.n(id).outputs.iter().map(|p| p.name.clone()).collect();
        // The run is over: it is no longer the node's current one, so a
        // second ending for this generation (or a stop) finds nothing.
        self.n_mut(id).detached = None;
        self.n_mut(id).inputs_changed = false;

        let (outputs, pulses, displays, state) = match outcome {
            DetachedOutcome::Complete { outputs, pulses, displays, state } => {
                (outputs, pulses, displays, state)
            }
            DetachedOutcome::Failed { message, traceback } => {
                let node = self.n_mut(id);
                for entry in node.cache.values_mut() {
                    entry.valid = false;
                }
                node.last_error = Some(KernelError { message, traceback, payload: None });
                node.state = NodeState::Error;
                node.computing = false;
                node.dirty = true;
                self.emit(Event::Failed(id));
                return Ok(true);
            }
        };

        // The displays the run left, then its outputs, then the state it
        // keeps, then the pulses: a node woken by a pulse reads the cache
        // this run filled.
        for (name, value) in displays {
            self.n_mut(id).displays.insert(name.clone(), value);
            self.emit(Event::Display(id, name));
        }
        let results = normalize(KernelOutput::Map(outputs), &output_names).unwrap_or_default();
        {
            let node = self.n_mut(id);
            if node.state == NodeState::Error {
                node.state = NodeState::Normal;
            }
            node.cache = results
                .iter()
                .map(|(k, v)| (k.clone(), CacheEntry { value: v.clone(), valid: true }))
                .collect();
            for (k, v) in results {
                node.last_valid.insert(k, v);
            }
            node.last_error = None;
            node.dirty = false;
        }
        if let Some(state) = state {
            self.set_kernel_state(id, &state)?;
        }
        // `on_finished`, while the node still counts as computing (a nested
        // `ui.execute()` is turned away, as in Python); a hook that raises
        // fails the run, as it fails a job.
        let node = self.n(id);
        let hooks = node.hooks.clone().filter(|h| h.wants_finished());
        let mut failed_hook = false;
        if let Some(hooks) = hooks {
            let mut ui = self.ui_for(id);
            let error = hooks.on_finished(&mut ui).err();
            let _ = self.apply_ui(id, ui.into_effects());
            if let Some(error) = error {
                if self.contains(id) {
                    let node = self.n_mut(id);
                    for entry in node.cache.values_mut() {
                        entry.valid = false;
                    }
                    node.last_error = Some(error);
                    node.state = NodeState::Error;
                }
                failed_hook = true;
            }
        }
        if !self.contains(id) {
            return Ok(true);
        }
        self.n_mut(id).computing = false;
        for (port, payload) in pulses {
            self.pulse_with(id, &port, &payload)?;
        }
        if failed_hook {
            self.emit(Event::Failed(id));
        } else {
            self.emit(Event::Evaluated(id));
        }
        self.mark_downstream_dirty(id);
        Ok(true)
    }

    fn gather_inputs(
        &mut self,
        id: NodeId,
        mut visited: Option<&mut HashSet<NodeId>>,
        site: &str,
        overrides: Option<&ValueMap>,
    ) -> Result<ValueMap, KernelError> {
        let ports: Vec<(String, TypeId, Option<Wire>)> =
            self.n(id).inputs.iter().map(|p| (p.name.clone(), p.ty, p.source.clone())).collect();
        let mut gathered = ValueMap::new();
        for (name, ty, source) in ports {
            let mut value = Value::None;
            if let Some(v) = overrides.and_then(|o| o.get(&name)) {
                // The host pulled this one itself (a source it evaluates).
                value = v.clone();
            } else if let Some((src, out)) = source {
                if self.contains(src) {
                    let pulled = match visited.as_deref_mut() {
                        Some(v) => self.request_in(src, &out, v, site),
                        None => self.request_in(src, &out, &mut HashSet::new(), site),
                    };
                    if let Pulled::Value(v) = pulled {
                        let src_ty = self.n(src).outputs.iter().find(|p| p.name == out).map(|p| p.ty);
                        value = match src_ty {
                            Some(src_ty) => self.convert(v, src_ty, ty, site)?,
                            None => v,
                        };
                    }
                }
            }
            if value.is_none() {
                if let Some(param) = self.n(id).params.get(&name) {
                    if param.role.backs_input() {
                        value = param.value.clone();
                    }
                }
            }
            gathered.insert(name, value);
        }
        for (name, param) in &self.n(id).params {
            if param.role == Role::Internal && !gathered.contains_key(name) {
                gathered.insert(name.clone(), param.value.clone());
            }
        }
        Ok(gathered)
    }

    /// A value across a wire (`convert_for_port`): unchanged unless the
    /// pair has a converter; `None` is never converted.
    fn convert(
        &self,
        value: Value,
        source: TypeId,
        target: TypeId,
        site: &str,
    ) -> Result<Value, KernelError> {
        if value.is_none() || !self.casts_enabled {
            return Ok(value);
        }
        let cast = match self.types.conversion(source, target) {
            Some(Conversion::Cast(cast)) => cast,
            _ => return Ok(value),
        };
        let pair = || format!("{} -> {}", self.types.name(source), self.types.name(target));
        let via_host = |value: &Value| -> Result<Value, KernelError> {
            match &self.cast_hook {
                Some(hook) => hook
                    .cast(value, self.types.name(source), self.types.name(target), site)
                    .map_err(KernelError::new),
                None => Err(KernelError::new(format!(
                    "{}: the converter is a host function and no host is attached",
                    pair()
                ))),
            }
        };
        match cast {
            Cast::PassThrough => Ok(value),
            Cast::Host => via_host(&value),
            Cast::Native(f) => match (&value, &self.cast_hook) {
                (Value::Opaque(_), Some(_)) => via_host(&value),
                _ => f(&value).map_err(|e| KernelError::new(format!("{}: {}", pair(), e))),
            },
        }
    }

    /// `_apply_passthrough`: name match, then index with a type check,
    /// then the first non-`None` input.
    fn apply_passthrough(&self, id: NodeId, gathered: &ValueMap) -> ValueMap {
        let node = self.n(id);
        let compatible =
            |a: &str, b: &str| a.eq_ignore_ascii_case("any") || b.eq_ignore_ascii_case("any") || a == b;
        let mut out = ValueMap::new();
        for (i, port) in node.outputs.iter().enumerate() {
            let mut value = Value::None;
            if node.inputs.iter().any(|p| p.name == port.name) {
                value = gathered.get(&port.name).cloned().unwrap_or_default();
            } else if let Some(input) = node.inputs.get(i) {
                if compatible(&input.datatype, &port.datatype) {
                    value = gathered.get(&input.name).cloned().unwrap_or_default();
                }
            }
            if value.is_none() {
                if let Some(first) = gathered.values().find(|v| !v.is_none()) {
                    value = first.clone();
                }
            }
            out.insert(port.name.clone(), value);
        }
        out
    }

    // ── running whole graphs ────────────────────────────────────────

    fn closure_order(&self, roots: Option<&[NodeId]>) -> (Vec<NodeId>, bool) {
        let all;
        let roots = match roots {
            Some(r) => r,
            None => {
                all = self.node_ids();
                &all
            }
        };
        let closure = topo::dirty_closure(roots, |n| self.successors(n));
        topo::topological_order(&closure, |n| self.successors(n))
    }

    /// Evaluate every dirty, non-manual node reachable from `roots` (all
    /// nodes if `None`), upstream first (`run_graph`).
    pub fn run(&mut self, roots: Option<&[NodeId]>) {
        let (order, _) = self.closure_order(roots);
        for id in order {
            let n = self.n(id);
            if n.dirty && !n.manual {
                self.evaluate_in(id, None, "main");
            }
        }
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
        let (order, cyclic) = self.closure_order(roots);
        if cyclic {
            return self.run(roots);
        }
        let pending: Vec<NodeId> =
            order.into_iter().filter(|&id| self.n(id).dirty && !self.n(id).manual).collect();
        let members: HashSet<NodeId> = pending.iter().copied().collect();
        let levels = topo::levels(&pending, |n| {
            self.successors(n).into_iter().filter(|s| members.contains(s)).collect::<Vec<_>>()
        });
        if let Some(t) = threads {
            self.pools.entry(t).or_insert_with(|| {
                rayon::ThreadPoolBuilder::new().num_threads(t).build().expect("thread pool")
            });
        }
        for level in levels {
            let mut jobs: Vec<Job> = Vec::with_capacity(level.len());
            for id in level {
                let n = self.n(id);
                if n.dirty && !n.manual {
                    if let Some(job) = self.prepare_in(id, None, "thread") {
                        jobs.push(job);
                    }
                }
            }
            // In the budget's pool (or the one asked for), a single job too:
            // a kernel's own parallel loops then nest on that pool instead
            // of starting rayon's global one beside it (P4, the budget).
            let pool = match threads.and_then(|t| self.pools.get(&t)) {
                Some(pool) => pool,
                None => crate::budget::pool(),
            };
            if jobs.len() > 1 {
                pool.install(|| jobs.par_iter_mut().for_each(Job::run));
            } else {
                pool.install(|| jobs.iter_mut().for_each(Job::run));
            }
            for job in jobs {
                self.finish(job);
            }
        }
    }
}

/// `_normalize_results`.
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
