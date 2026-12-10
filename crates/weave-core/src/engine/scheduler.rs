// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Scheduling and evaluation: what runs, in what order, and what it leaves.
//!
//! Dirty propagation is the Python worklist walk, rule for rule
//! (`set_dirty`, `mark_downstream_dirty`).  A pull is planned first -- the
//! depth-first post-order the recursive Python pull would evaluate in -- and
//! then run as a loop, so a long chain does not run out of stack.
//!
//! An evaluation is three steps: [`Scheduler::prepare_in`] gathers the inputs
//! on the engine's thread, [`Job::run`] computes anywhere without the engine,
//! and [`Scheduler::finish`] applies the result back on the engine's thread.
//!
//! [`Scheduler`] owns the run-time state (the event log, the evaluation fence,
//! held classes, thread pools, cast settings, host-driven mode); the node
//! table it walks is the [`Topology`] each call borrows.

use super::*;

use rayon::prelude::*;

use crate::node::{DetachedOutcome, LiveEffect, LiveFrame, UiEffect};
use crate::topo::{dirty_closure, levels, topological_order};
use crate::types::{Cast, Conversion};

/// The engine's run-time state, and the mechanics of dirtying, pulling and
/// evaluating over a borrowed [`Topology`].
pub(super) struct Scheduler {
    pub(super) cast_hook: Option<Arc<dyn CastHook>>,
    pub(super) casts_enabled: bool,
    events: Option<Vec<Event>>,
    /// Record only these kinds (`None`: every kind).
    event_kinds: Option<Vec<&'static str>>,
    pools: HashMap<usize, rayon::ThreadPool>,
    pub(super) fence: Fence,
    /// Classes held for a reload ([`Engine::hold`]): none of their nodes
    /// starts a job, and a pull serves their caches.
    held: HashSet<String>,
    /// A host (the canvas) decides what evaluates and when: a pull never
    /// evaluates a dirty source, it serves the cache; and the host keeps
    /// the dirty flags (wiring does not dirty anything).
    pub(super) host_driven: bool,
    /// How many `on_stream` forwards are in flight (a wire cycle between
    /// stream readers stops at [`STREAM_HOPS`] instead of recursing).
    stream_hops: usize,
}

impl Default for Scheduler {
    fn default() -> Self {
        Scheduler {
            cast_hook: None,
            casts_enabled: true,
            events: None,
            event_kinds: None,
            pools: HashMap::new(),
            fence: Fence::new(),
            held: HashSet::new(),
            host_driven: false,
            stream_hops: 0,
        }
    }
}

impl Scheduler {
    /// A shape edit over `topo`, with this scheduler for its effects.
    fn shape<'s>(&'s mut self, topo: &'s mut Topology, types: &'s TypeRegistry) -> ShapeSession<'s> {
        ShapeSession::new(topo, types, self)
    }

    // ── events ───────────────────────────────────────────────────

    pub(super) fn record_events(&mut self, on: bool) {
        self.events = if on { Some(self.events.take().unwrap_or_default()) } else { None };
    }

    pub(super) fn set_event_kinds(&mut self, kinds: Option<Vec<&'static str>>) {
        self.event_kinds = kinds;
    }

    pub(super) fn take_events(&mut self) -> Vec<Event> {
        self.events.as_mut().map(std::mem::take).unwrap_or_default()
    }

    pub(super) fn emit(&mut self, event: Event) {
        if let Some(events) = self.events.as_mut() {
            if self.event_kinds.as_ref().is_none_or(|kinds| kinds.contains(&event.kind())) {
                events.push(event);
            }
        }
    }

    // ── reloading (P4) ───────────────────────────────────────────

    pub(super) fn hold(&mut self, class: &str) {
        self.held.insert(class.to_string());
    }

    pub(super) fn release(&mut self, class: &str) {
        self.held.remove(class);
    }

    pub(super) fn is_held(&self, class: &str) -> bool {
        self.held.contains(class)
    }

    /// Give every node of each swap's class a new kernel and the class's
    /// (new) spec, all or nothing (see [`Engine::swap_kernels`]).
    pub(super) fn swap_kernels(
        &mut self,
        topo: &mut Topology,
        types: &TypeRegistry,
        swaps: &[Swap<'_>],
    ) -> Result<Vec<NodeId>, SwapError> {
        let mut busy = Vec::new();
        for swap in swaps {
            busy.extend(topo.busy_of(swap.class));
        }
        if !busy.is_empty() {
            return Err(SwapError::Busy(busy));
        }
        let mut planned: Vec<(NodeId, &NodeSpec, Box<dyn Kernel>)> = Vec::new();
        for swap in swaps {
            for id in topo.nodes_of(swap.class) {
                if !topo.n(id).kernel.as_ref().is_some_and(|k| k.reloads()) {
                    continue;
                }
                let old = topo.n(id).kernel.as_ref().map(|k| k.get_state()).unwrap_or_default();
                let mut kernel = (swap.make)();
                kernel.adopt(&old).map_err(|error| SwapError::Adopt { node: id, error })?;
                planned.push((id, swap.spec, kernel));
            }
        }
        let mut done = Vec::with_capacity(planned.len());
        for (id, spec, kernel) in planned {
            self.shape(topo, types).rebind(id, spec, kernel).map_err(|_| SwapError::Busy(vec![id]))?;
            done.push(id);
        }
        Ok(done)
    }

    // ── dirty propagation ────────────────────────────────────────

    /// Mark the node and its downstream closure dirty (stops at a node
    /// that is already dirty).
    pub(super) fn set_dirty(&mut self, topo: &mut Topology, id: NodeId) {
        let host_driven = self.host_driven;
        let Ok(node) = topo.node_mut(id) else { return };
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
        self.mark_downstream_dirty(topo, id);
    }

    /// Dirty the whole downstream closure of `id` -- iteratively.
    pub(super) fn mark_downstream_dirty(&mut self, topo: &mut Topology, id: NodeId) {
        let mut stack = vec![id];
        let mut seen = HashSet::from([id]);
        while let Some(node) = stack.pop() {
            for downstream in topo.dirty_successors(node) {
                if !seen.insert(downstream) {
                    continue;
                }
                let host_driven = self.host_driven;
                let d = topo.n_mut(downstream);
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

    /// The downstream dirty walk for a host that runs a hook on every node
    /// it reaches (R5c-5; see [`Engine::walk_dirty`]).
    pub(super) fn walk_dirty(
        &mut self,
        topo: &mut Topology,
        root: NodeId,
    ) -> Result<Vec<(NodeId, bool)>, EngineError> {
        topo.node(root)?;
        let mut visits = Vec::new();
        let mut stack = vec![root];
        let mut seen = HashSet::from([root]);
        while let Some(node) = stack.pop() {
            for downstream in topo.dirty_successors(node) {
                if !seen.insert(downstream) {
                    continue;
                }
                let d = topo.n_mut(downstream);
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

    /// A wire into `dst.input` was made: say so and, unless the host
    /// propagates dirtiness itself, dirty the target and everything below
    /// it (`set_dirty` stops at a dirty node; new wiring must still reach
    /// everything downstream of the target).
    pub(super) fn wired(&mut self, topo: &mut Topology, dst: NodeId, input: &str) {
        self.emit(Event::Wire(dst, input.to_string()));
        if !self.host_driven {
            self.set_dirty(topo, dst);
            self.mark_downstream_dirty(topo, dst);
        }
    }

    /// The wire into `dst.input` was cut: say so and, unless the host
    /// drives it, dirty the target.
    pub(super) fn cut(&mut self, topo: &mut Topology, dst: NodeId, input: &str) {
        self.emit(Event::Wire(dst, input.to_string()));
        if !self.host_driven {
            self.set_dirty(topo, dst);
        }
    }

    /// A user state change (see [`Engine::set_state`]).
    pub(super) fn set_state(
        &mut self,
        topo: &mut Topology,
        id: NodeId,
        state: NodeState,
    ) -> Result<(), EngineError> {
        if self.host_driven {
            // The host's own state change does the snapshot, the dirtying
            // and the repaint, and writes the state back (set_state_quiet).
            topo.node(id)?;
            self.emit(Event::State(id, state));
            return Ok(());
        }
        if topo.node(id)?.state == state {
            return Ok(());
        }
        if state == NodeState::Disabled {
            Self::cancel_detached(topo, id)?;
        }
        let node = topo.n_mut(id);
        if state == NodeState::Disabled {
            node.store.snapshot_valid(&node.cache);
        }
        node.state = state;
        node.dirty = true;
        self.emit(Event::Dirty(id));
        self.mark_downstream_dirty(topo, id);
        Ok(())
    }

    // ── stopping runs ────────────────────────────────────────────

    /// Stop the node's detached run, if one is out (see
    /// [`Engine::cancel_detached`]); whether one was.
    pub(super) fn cancel_detached(topo: &mut Topology, id: NodeId) -> Result<bool, EngineError> {
        let node = topo.node_mut(id)?;
        let Some(run) = node.detached.clone() else {
            return Ok(false);
        };
        if let Some(kernel) = node.kernel.as_mut() {
            kernel.cancel_detached(&run.token);
        }
        node.detached = None;
        node.computing = false;
        node.inputs_changed = false;
        node.rerun = false;
        node.dirty = true;
        node.cancel.store(true, Ordering::Relaxed);
        Ok(true)
    }

    // ── pulling ──────────────────────────────────────────────────

    /// `request_data`: the pull.
    ///
    /// Python recurses (pull -> evaluate -> gather -> pull upstream), so
    /// a long chain runs out of stack.  Here the pull is planned first --
    /// the depth-first post-order the recursion would evaluate in -- and
    /// then run as a loop: same nodes, same order, same `visited`
    /// semantics, no depth limit.
    pub(super) fn request_in(
        &mut self,
        topo: &mut Topology,
        types: &TypeRegistry,
        id: NodeId,
        port: &str,
        visited: &mut HashSet<NodeId>,
        site: &str,
    ) -> Pulled {
        if !topo.contains(id) {
            return Pulled::Value(Value::None);
        }
        if visited.contains(&id) {
            return Pulled::Value(cached_value(topo.n(id), port));
        }
        if topo.n(id).state == NodeState::Disabled {
            return topo.n(id).store.disabled_value(id, port);
        }
        if !self.host_driven {
            for node in self.pull_plan(topo, id, visited) {
                // Python adds a node to `visited` just before evaluating it.
                visited.insert(node);
                self.evaluate_in(topo, types, node, Some(visited), site);
            }
        }
        Pulled::Value(cached_value(topo.n(id), port))
    }

    /// Whether a pull evaluates this node (`request_data`'s conditions).
    pub(super) fn pullable(&self, topo: &Topology, id: NodeId) -> bool {
        let n = topo.n(id);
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
    pub(super) fn pull_plan(&self, topo: &Topology, root: NodeId, visited: &HashSet<NodeId>) -> Vec<NodeId> {
        if !self.pullable(topo, root) {
            return Vec::new();
        }
        let mut order = Vec::new();
        let mut entered: HashSet<NodeId> = HashSet::from([root]);
        // (node, index of the next input to look at)
        let mut stack: Vec<(NodeId, usize)> = vec![(root, 0)];
        while let Some(&mut (node, ref mut next)) = stack.last_mut() {
            let inputs = &topo.n(node).inputs;
            if *next < inputs.len() {
                let source = inputs[*next].source.as_ref().map(|(src, _)| *src);
                *next += 1;
                if let Some(src) = source {
                    if topo.contains(src)
                        && !visited.contains(&src)
                        && !entered.contains(&src)
                        && self.pullable(topo, src)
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

    // ── evaluating ───────────────────────────────────────────────

    /// Evaluate even if not dirty and even if manual (`trigger` / `ui.execute`).
    pub(super) fn trigger(
        &mut self,
        topo: &mut Topology,
        types: &TypeRegistry,
        id: NodeId,
    ) -> Result<(), EngineError> {
        topo.node_mut(id)?.dirty = true;
        self.evaluate_in(topo, types, id, None, "main");
        Ok(())
    }

    /// Gather, compute and finish on this thread.
    pub(super) fn evaluate_in(
        &mut self,
        topo: &mut Topology,
        types: &TypeRegistry,
        id: NodeId,
        visited: Option<&mut HashSet<NodeId>>,
        site: &str,
    ) {
        if let Some(mut job) = self.prepare_in(topo, types, id, visited, site) {
            job.run();
            self.finish(topo, types, job);
        }
    }

    /// As `prepare_in` from no pull, attaching a live channel to the job's
    /// [`Context`] (see [`Engine::prepare_live`]).
    pub(super) fn prepare_live(
        &mut self,
        topo: &mut Topology,
        types: &TypeRegistry,
        id: NodeId,
        tx: std::sync::mpsc::Sender<LiveFrame>,
    ) -> Option<Job> {
        let mut job = self.prepare_in(topo, types, id, None, "thread")?;
        if matches!(job.mode, JobMode::Compute) {
            job.ctx = job.ctx.with_live(id, job.run_gen, tx);
        }
        Some(job)
    }

    /// Apply a live effect emitted mid-compute (see [`Engine::apply_live`]).
    pub(super) fn apply_live(
        &mut self,
        topo: &mut Topology,
        types: &TypeRegistry,
        frame: &LiveFrame,
    ) -> bool {
        if !topo.contains(frame.node) {
            return false;
        }
        {
            let node = topo.n(frame.node);
            if !node.computing || node.run_gen != frame.run_gen || node.rerun {
                return false;
            }
        }
        match &frame.effect {
            LiveEffect::Display { name, value } => {
                topo.n_mut(frame.node).store.displays.insert(name.clone(), value.clone());
                self.emit(Event::Display(frame.node, name.clone()));
            }
            LiveEffect::Progress { percent } => {
                topo.n_mut(frame.node).store.progress = *percent;
            }
            LiveEffect::Stream { port, value } => {
                topo.n_mut(frame.node).store.streams.push((port.clone(), value.clone()));
                // §17.2: a reader downstream (a chat display, a hook
                // monitor) sees the chunk while this node is still
                // computing, and its displays reach the host now.
                self.forward_stream(topo, types, frame.node, port, value);
            }
            // A run's ending is not a live effect: it is applied by
            // `finish_detached`, checked against `run_gen`.
            LiveEffect::Complete(_) => return false,
        }
        true
    }

    /// A job whose inputs the engine gathers by its own rules except the
    /// ports in `overrides` (see [`Engine::prepare_host`]).
    pub(super) fn prepare_host(
        &mut self,
        topo: &mut Topology,
        types: &TypeRegistry,
        id: NodeId,
        overrides: ValueMap,
        site: &str,
        label: Option<&str>,
    ) -> Option<Job> {
        if self.held.contains(&topo.n(id).class_name) {
            return None;
        }
        let run_gen = start_run(topo.n_mut(id), false)?;
        let output_names: Vec<String> = topo.n(id).outputs.iter().map(|p| p.name.clone()).collect();
        let ctx = Context::new(topo.n(id).cancel.clone(), output_names);
        let mut visited = HashSet::from([id]);
        let gathered = self.gather_inputs(topo, types, id, Some(&mut visited), site, Some(&overrides));
        topo.n_mut(id).rerun = false; // (see prepare_in)
        let owner = label.map(str::to_string).unwrap_or_else(|| topo.owner_label(id));
        let token = self.fence.acquire_node(topo.n(id).uid.clone(), owner);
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
                job.kernel = topo.n_mut(id).kernel.take();
                if job.kernel.is_some() {
                    job.mode = JobMode::Compute;
                } else {
                    job.result = Some(Err(KernelError::new("node has no kernel")));
                }
            }
        }
        Some(job)
    }

    /// A job over inputs the host gathered itself (see
    /// [`Engine::prepare_labelled`]).
    pub(super) fn prepare_labelled(
        &mut self,
        topo: &mut Topology,
        id: NodeId,
        inputs: ValueMap,
        label: Option<&str>,
    ) -> Option<Job> {
        let run_gen = start_run(topo.n_mut(id), false)?;
        let output_names: Vec<String> = topo.n(id).outputs.iter().map(|p| p.name.clone()).collect();
        let ctx = Context::new(topo.n(id).cancel.clone(), output_names);
        let owner = label.map(str::to_string).unwrap_or_else(|| topo.owner_label(id));
        let kernel = topo.n_mut(id).kernel.take();
        let (mode, result) = match kernel {
            Some(_) => (JobMode::Compute, None),
            None => (JobMode::Done, Some(Err(KernelError::new("node has no kernel")))),
        };
        Some(Job {
            node: id,
            run_gen,
            _fence: Some(self.fence.acquire_node(topo.n(id).uid.clone(), owner)),
            inputs,
            kernel,
            ctx,
            mode,
            result,
            elapsed: None,
        })
    }

    /// Give a job back without applying its result: the kernel returns to
    /// the node, the node stops computing, the fence token is released.
    pub(super) fn abandon(topo: &mut Topology, mut job: Job) {
        let id = job.node;
        if topo.contains(id) {
            if let Some(kernel) = job.kernel.take() {
                topo.n_mut(id).kernel = Some(kernel);
            }
            topo.n_mut(id).computing = false;
        }
    }

    /// Gather the node's inputs (pulling upstream) and take its kernel: the
    /// first step of an evaluation. `None` when the node is held, disabled
    /// or already computing.
    pub(super) fn prepare_in(
        &mut self,
        topo: &mut Topology,
        types: &TypeRegistry,
        id: NodeId,
        visited: Option<&mut HashSet<NodeId>>,
        site: &str,
    ) -> Option<Job> {
        if self.held.contains(&topo.n(id).class_name) {
            // Held for a reload: it stays dirty and runs on the new kernel.
            return None;
        }
        let run_gen = start_run(topo.n_mut(id), true)?;
        let output_names: Vec<String> = topo.n(id).outputs.iter().map(|p| p.name.clone()).collect();
        let ctx = Context::new(topo.n(id).cancel.clone(), output_names);
        let gathered = self.gather_inputs(topo, types, id, visited, site, None);
        // Upstream evaluated by this gather dirtied the node on its way out:
        // that is the input this job reads, not an edit that makes it stale.
        topo.n_mut(id).rerun = false;
        let owner = topo.owner_label(id);
        let mut job = Job {
            node: id,
            run_gen,
            _fence: Some(self.fence.acquire_node(topo.n(id).uid.clone(), owner)),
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
                if topo.n(id).state == NodeState::Passthrough {
                    job.result = Some(Ok(KernelOutput::Map(apply_passthrough(topo.n(id), &inputs))));
                } else {
                    job.kernel = topo.n_mut(id).kernel.take();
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

    // ── applying a result ────────────────────────────────────────

    /// Apply a finished job: the last step of an evaluation.
    pub(super) fn finish(&mut self, topo: &mut Topology, types: &TypeRegistry, mut job: Job) {
        let id = job.node;
        if !topo.contains(id) {
            return; // removed while the job ran
        }
        if let Some(kernel) = job.kernel.take() {
            topo.n_mut(id).kernel = Some(kernel);
        }
        if let Some(d) = job.elapsed {
            topo.n_mut(id).timing.add(d);
        }
        let result = job.result.take().unwrap_or_else(|| Err(KernelError::new("job was not run")));
        let output_names: Vec<String> = topo.n(id).outputs.iter().map(|p| p.name.clone()).collect();

        // Effects the compute made happen whatever its outcome.
        self.apply_compute_effects(topo, types, id, std::mem::take(&mut job.ctx));

        // A kernel that handed its work to a run elsewhere: the node keeps
        // computing (without a job) until the run's ending arrives
        // (`finish_detached`), and serves the cache it has until then. An
        // edit that came in mid-compute is *inputs changed*, not a reason to
        // throw the run away.
        if let Ok(KernelOutput::Detached { token }) = &result {
            let node = topo.n_mut(id);
            node.detached = Some(DetachedRun { token: token.clone(), run_gen: job.run_gen });
            node.inputs_changed |= std::mem::take(&mut node.rerun);
            node.dirty = true;
            node.last_error = None;
            return;
        }

        let normalized = result.and_then(|out| normalize(out, &output_names));
        let succeeded = normalized.is_ok();
        commit_result(topo.n_mut(id), normalized);
        let mut failed_hook = succeeded && self.reshape_finished(topo, types, id, &job.inputs);
        // `on_finished`, while the node still counts as computing (a nested
        // `ui.execute()` is turned away, as in Python). A hook that raises
        // fails the evaluation, as an exception in `on_evaluate_finished`
        // does; downstream is woken all the same.
        if succeeded && !failed_hook {
            failed_hook = self.run_on_finished(topo, types, id);
        }
        if !topo.contains(id) {
            return;
        }
        topo.n_mut(id).computing = false;
        if succeeded && !failed_hook {
            self.emit(Event::Evaluated(id));
            self.mark_downstream_dirty(topo, id);
        } else if failed_hook {
            self.emit(Event::Failed(id));
            self.mark_downstream_dirty(topo, id);
        } else {
            self.emit(Event::Failed(id));
        }
    }

    /// The displays, streams and progress a compute left, whatever its
    /// outcome.
    fn apply_compute_effects(&mut self, topo: &mut Topology, types: &TypeRegistry, id: NodeId, ctx: Context) {
        let mut shown = Vec::new();
        let streams = ctx.streams;
        {
            let store = &mut topo.n_mut(id).store;
            for (name, value) in ctx.displays {
                store.displays.insert(name.clone(), value);
                shown.push(name);
            }
            store.streams.extend(streams.iter().cloned());
            if let Some(p) = ctx.progress {
                store.progress = p;
            }
        }
        for name in shown {
            self.emit(Event::Display(id, name));
        }
        // Chunks gathered while no live channel was attached reach the nodes
        // that read streams, as the live ones did (`forward_stream`).
        for (port, value) in streams {
            self.forward_stream(topo, types, id, &port, &value);
        }
    }

    /// A dynamic node takes the shape its gathered inputs call for
    /// (`on_evaluate_finished`), before `on_finished` runs. A shape that
    /// cannot be built fails the evaluation, as a raising hook does: returns
    /// whether it did.
    fn reshape_finished(
        &mut self,
        topo: &mut Topology,
        types: &TypeRegistry,
        id: NodeId,
        inputs: &ValueMap,
    ) -> bool {
        let node = topo.n_mut(id);
        if node.structure_keys.is_empty() {
            return false;
        }
        for key in node.structure_keys.clone() {
            if let Some(v) = inputs.get(&key) {
                node.gathered.insert(key, v.clone());
            }
        }
        let Err(EngineError::Hook { error, .. }) = self.shape(topo, types).reshape(id) else { return false };
        fail_node(topo.n_mut(id), error);
        true
    }

    /// Run the node's `on_finished` hook, if it wants one: returns whether it
    /// raised (and so failed the node).
    fn run_on_finished(&mut self, topo: &mut Topology, types: &TypeRegistry, id: NodeId) -> bool {
        let node = topo.n(id);
        let Some(hooks) = node.hooks.clone().filter(|h| h.wants_finished()) else { return false };
        let mut ui = node.store.ui(&node.cache);
        let error = hooks.on_finished(&mut ui).err();
        let _ = self.apply_ui(topo, types, id, ui.into_effects());
        let Some(error) = error else { return false };
        if topo.contains(id) {
            fail_node(topo.n_mut(id), error);
        }
        true
    }

    /// Apply a detached run's ending (see [`Engine::finish_detached`]).
    pub(super) fn finish_detached(
        &mut self,
        topo: &mut Topology,
        types: &TypeRegistry,
        id: NodeId,
        run_gen: u64,
        outcome: DetachedOutcome,
    ) -> Result<bool, EngineError> {
        if !topo.contains(id) {
            return Ok(false);
        }
        match &topo.n(id).detached {
            Some(run) if run.run_gen == run_gen => {}
            _ => return Ok(false),
        }
        let output_names: Vec<String> = topo.n(id).outputs.iter().map(|p| p.name.clone()).collect();
        // The run is over: it is no longer the node's current one, so a
        // second ending for this generation (or a stop) finds nothing.
        topo.n_mut(id).detached = None;
        topo.n_mut(id).inputs_changed = false;

        let (outputs, pulses, displays, state) = match outcome {
            DetachedOutcome::Complete { outputs, pulses, displays, state } => {
                (outputs, pulses, displays, state)
            }
            DetachedOutcome::Failed { message, traceback } => {
                let node = topo.n_mut(id);
                fail_node(node, KernelError { message, traceback, payload: None });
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
            topo.n_mut(id).store.displays.insert(name.clone(), value);
            self.emit(Event::Display(id, name));
        }
        let results = normalize(KernelOutput::Map(outputs), &output_names).unwrap_or_default();
        {
            let node = topo.n_mut(id);
            if node.state == NodeState::Error {
                node.state = NodeState::Normal;
            }
            node.cache = results
                .iter()
                .map(|(k, v)| (k.clone(), CacheEntry { value: v.clone(), valid: true }))
                .collect();
            for (k, v) in results {
                node.store.last_valid.insert(k, v);
            }
            node.last_error = None;
            node.dirty = false;
            if let Some(state) = state {
                if let Some(k) = node.kernel.as_mut() {
                    k.set_state(&state);
                }
            }
        }
        // `on_finished`, while the node still counts as computing (a nested
        // `ui.execute()` is turned away, as in Python); a hook that raises
        // fails the run, as it fails a job.
        let failed_hook = self.run_on_finished(topo, types, id);
        if !topo.contains(id) {
            return Ok(true);
        }
        topo.n_mut(id).computing = false;
        for (port, payload) in pulses {
            self.pulse_with(topo, types, id, &port, &payload)?;
        }
        if failed_hook {
            self.emit(Event::Failed(id));
        } else {
            self.emit(Event::Evaluated(id));
        }
        self.mark_downstream_dirty(topo, id);
        Ok(true)
    }

    fn gather_inputs(
        &mut self,
        topo: &mut Topology,
        types: &TypeRegistry,
        id: NodeId,
        mut visited: Option<&mut HashSet<NodeId>>,
        site: &str,
        overrides: Option<&ValueMap>,
    ) -> Result<ValueMap, KernelError> {
        let ports: Vec<(String, TypeId, Option<Wire>)> =
            topo.n(id).inputs.iter().map(|p| (p.name.clone(), p.ty, p.source.clone())).collect();
        let mut gathered = ValueMap::new();
        for (name, ty, source) in ports {
            let mut value = match overrides.and_then(|o| o.get(&name)) {
                // The host pulled this one itself (a source it evaluates).
                Some(v) => v.clone(),
                None => self.resolve_port_input(topo, types, source, ty, visited.as_deref_mut(), site)?,
            };
            if value.is_none() {
                if let Some(backing) = topo.n(id).store.backing(&name) {
                    value = backing.clone();
                }
            }
            gathered.insert(name, value);
        }
        topo.n(id).store.add_internals(&mut gathered);
        Ok(gathered)
    }

    /// What an input of type *ty* wired from *source* receives: its source
    /// pulled and converted across the wire; `None` when it is unwired, its
    /// source is gone, or the source hands on no value (disabled).
    fn resolve_port_input(
        &mut self,
        topo: &mut Topology,
        types: &TypeRegistry,
        source: Option<Wire>,
        ty: TypeId,
        visited: Option<&mut HashSet<NodeId>>,
        site: &str,
    ) -> Result<Value, KernelError> {
        let Some((src, out)) = source else { return Ok(Value::None) };
        if !topo.contains(src) {
            return Ok(Value::None);
        }
        let pulled = match visited {
            Some(v) => self.request_in(topo, types, src, &out, v, site),
            None => self.request_in(topo, types, src, &out, &mut HashSet::new(), site),
        };
        let Pulled::Value(v) = pulled else { return Ok(Value::None) };
        match topo.n(src).outputs.iter().find(|p| p.name == out).map(|p| p.ty) {
            Some(src_ty) => self.convert(types, v, src_ty, ty, site),
            None => Ok(v),
        }
    }

    /// A value across a wire (`convert_for_port`): unchanged unless the
    /// pair has a converter; `None` is never converted.
    fn convert(
        &self,
        types: &TypeRegistry,
        value: Value,
        source: TypeId,
        target: TypeId,
        site: &str,
    ) -> Result<Value, KernelError> {
        if value.is_none() || !self.casts_enabled {
            return Ok(value);
        }
        let cast = match types.conversion(source, target) {
            Some(Conversion::Cast(cast)) => cast,
            _ => return Ok(value),
        };
        let pair = || format!("{} -> {}", types.name(source), types.name(target));
        let via_host = |value: &Value| -> Result<Value, KernelError> {
            match &self.cast_hook {
                Some(hook) => {
                    hook.cast(value, types.name(source), types.name(target), site).map_err(KernelError::new)
                }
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

    // ── hooks, exec and streams ──────────────────────────────────

    /// Apply what a hook asked, in order (see [`Engine::apply_ui`]).
    pub(super) fn apply_ui(
        &mut self,
        topo: &mut Topology,
        types: &TypeRegistry,
        id: NodeId,
        effects: Vec<UiEffect>,
    ) -> Result<(), EngineError> {
        topo.node(id)?;
        let mut first_error = None;
        for effect in effects {
            if !topo.contains(id) {
                break;
            }
            match effect {
                UiEffect::Display(name, value) => {
                    topo.n_mut(id).store.displays.insert(name.clone(), value);
                    self.emit(Event::Display(id, name));
                }
                UiEffect::Set(name, value) => {
                    if let Err(e) = self.shape(topo, types).set_param(id, &name, value) {
                        first_error.get_or_insert(e);
                    }
                }
                UiEffect::Enabled(name, enabled) => {
                    if let Ok(true) = topo.n_mut(id).store.set_enabled(id, &name, enabled) {
                        self.emit(Event::Ui(id, name));
                    }
                }
                UiEffect::Label(name, text) => {
                    if topo.n_mut(id).store.set_label(&name, &text) {
                        self.emit(Event::Ui(id, name));
                    }
                }
                UiEffect::Busy(busy) => {
                    if topo.n_mut(id).store.set_activity(busy) {
                        self.emit(Event::Activity(id));
                    }
                }
                UiEffect::Execute => self.wake(topo, types, id)?,
                UiEffect::Pulse(port, payload) => self.pulse_with(topo, types, id, &port, &payload)?,
                UiEffect::Stream(port, value) => {
                    topo.n_mut(id).store.streams.push((port.clone(), value.clone()));
                    self.forward_stream(topo, types, id, &port, &value);
                }
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    /// Fire output `port`'s pulse, carrying `payload` (see
    /// [`Engine::pulse_with`]).
    pub(super) fn pulse_with(
        &mut self,
        topo: &mut Topology,
        types: &TypeRegistry,
        id: NodeId,
        port: &str,
        payload: &Value,
    ) -> Result<(), EngineError> {
        let targets: Vec<(NodeId, String)> = match topo.node(id)?.outputs.iter().find(|p| p.name == port) {
            Some(p) => p.targets.clone(),
            None => return Ok(()),
        };
        let mut seen = HashSet::new();
        for (dst, in_port) in targets {
            if !topo.contains(dst) {
                continue;
            }
            // A node that reads pulses decides for itself (a *stop* pulse
            // must not start a run), so the default never runs it too.
            let node = topo.n(dst);
            if let Some(hooks) = node.hooks.clone().filter(|h| h.wants_pulse()) {
                let mut ui = node.store.ui(&node.cache);
                // A hook that raises leaves the pulse applied: a pulse is a
                // wake-up, not a call whose result the upstream waits on.
                let _ = hooks.on_pulse(&in_port, payload, &mut ui);
                let _ = self.apply_ui(topo, types, dst, ui.into_effects());
            } else if seen.insert(dst) {
                if node.manual {
                    self.wake(topo, types, dst)?;
                } else {
                    self.set_dirty(topo, dst);
                }
            }
        }
        Ok(())
    }

    /// Forward a live chunk on `id`'s output `port` to the nodes wired to it
    /// that read streams ([`Hooks::on_stream`], §17.2), applying what each
    /// asks; their displays reach the host as the upstream's own do. Nodes
    /// that do not read streams, and disabled ones, are left alone.
    fn forward_stream(
        &mut self,
        topo: &mut Topology,
        types: &TypeRegistry,
        id: NodeId,
        port: &str,
        value: &Value,
    ) {
        if self.stream_hops >= STREAM_HOPS {
            return;
        }
        self.stream_hops += 1;
        for (dst, in_port) in topo.targets_of(id, port).unwrap_or_default() {
            if !topo.contains(dst) || topo.n(dst).state == NodeState::Disabled {
                continue;
            }
            let node = topo.n(dst);
            let Some(hooks) = node.hooks.clone().filter(|h| h.wants_stream()) else { continue };
            let mut ui = node.store.ui(&node.cache);
            // A hook that raises must not fail the run it was reading.
            let _ = hooks.on_stream(&in_port, value, &mut ui);
            let _ = self.apply_ui(topo, types, dst, ui.into_effects());
        }
        self.stream_hops -= 1;
    }

    /// Run the node now (`ui.execute()`, a pulse at a manual node). A node
    /// that is computing is only marked dirty, as in Python, where the
    /// evaluation guard turns the nested run away; a host-driven engine
    /// asks its host to run it (`Event::Execute`).
    fn wake(&mut self, topo: &mut Topology, types: &TypeRegistry, id: NodeId) -> Result<(), EngineError> {
        if topo.n(id).computing {
            self.set_dirty(topo, id);
        } else if self.host_driven {
            self.emit(Event::Execute(id));
        } else {
            self.trigger(topo, types, id)?;
        }
        Ok(())
    }

    // ── running whole graphs ─────────────────────────────────────

    fn closure_order(topo: &Topology, roots: Option<&[NodeId]>) -> (Vec<NodeId>, bool) {
        let all;
        let roots = match roots {
            Some(r) => r,
            None => {
                all = topo.ids();
                &all
            }
        };
        let closure = dirty_closure(roots, |n| topo.successors(n));
        topological_order(&closure, |n| topo.successors(n))
    }

    /// Evaluate every dirty, non-manual node reachable from `roots` (all
    /// nodes if `None`), upstream first (`run_graph`).
    pub(super) fn run(&mut self, topo: &mut Topology, types: &TypeRegistry, roots: Option<&[NodeId]>) {
        let (order, _) = Self::closure_order(topo, roots);
        for id in order {
            let n = topo.n(id);
            if n.dirty && !n.manual {
                self.evaluate_in(topo, types, id, None, "main");
            }
        }
    }

    /// As [`Scheduler::run`], computing independent nodes at the same time
    /// (see [`Engine::run_parallel`]).
    pub(super) fn run_parallel(
        &mut self,
        topo: &mut Topology,
        types: &TypeRegistry,
        roots: Option<&[NodeId]>,
        threads: Option<usize>,
    ) {
        let (order, cyclic) = Self::closure_order(topo, roots);
        if cyclic {
            return self.run(topo, types, roots);
        }
        let pending: Vec<NodeId> =
            order.into_iter().filter(|&id| topo.n(id).dirty && !topo.n(id).manual).collect();
        let members: HashSet<NodeId> = pending.iter().copied().collect();
        let levels = levels(&pending, |n| {
            topo.successors(n).into_iter().filter(|s| members.contains(s)).collect::<Vec<_>>()
        });
        if let Some(n) = threads {
            self.pools.entry(n).or_insert_with(|| {
                rayon::ThreadPoolBuilder::new().num_threads(n).build().expect("thread pool")
            });
        }
        for level in levels {
            let mut jobs: Vec<Job> = Vec::with_capacity(level.len());
            for id in level {
                let n = topo.n(id);
                if n.dirty && !n.manual {
                    if let Some(job) = self.prepare_in(topo, types, id, None, "thread") {
                        jobs.push(job);
                    }
                }
            }
            // In the budget's pool (or the one asked for), a single job too:
            // a kernel's own parallel loops then nest on that pool instead
            // of starting rayon's global one beside it (P4, the budget).
            let pool = match threads.and_then(|n| self.pools.get(&n)) {
                Some(pool) => pool,
                None => crate::budget::pool(),
            };
            if jobs.len() > 1 {
                pool.install(|| jobs.par_iter_mut().for_each(Job::run));
            } else {
                pool.install(|| jobs.iter_mut().for_each(Job::run));
            }
            for job in jobs {
                self.finish(topo, types, job);
            }
        }
    }
}

/// Start a run of *node*: refused (`None`) when it is disabled or already
/// computing; else it computes from now on, under a new `run_gen`, with its
/// cancel flag down. `clear_inputs_changed` for an engine pull, which starts
/// over from the inputs as they are.
fn start_run(node: &mut NodeData, clear_inputs_changed: bool) -> Option<u64> {
    if node.state == NodeState::Disabled || node.computing {
        return None;
    }
    node.computing = true;
    node.rerun = false;
    if clear_inputs_changed {
        node.inputs_changed = false;
    }
    node.run_gen = node.run_gen.wrapping_add(1);
    node.cancel.store(false, Ordering::Relaxed);
    Some(node.run_gen)
}

fn cached_value(node: &NodeData, port: &str) -> Value {
    node.cache.get(port).map(|e| e.value.clone()).unwrap_or_default()
}

/// Commit a compute's normalized outcome: its outputs into the cache, or
/// its error onto the node.
fn commit_result(node: &mut NodeData, normalized: Result<ValueMap, KernelError>) {
    let results = match normalized {
        Ok(results) => results,
        Err(error) => return fail_node(node, error),
    };
    if node.state == NodeState::Error {
        node.state = NodeState::Normal;
    }
    node.cache =
        results.iter().map(|(k, v)| (k.clone(), CacheEntry { value: v.clone(), valid: true })).collect();
    node.dirty = std::mem::take(&mut node.rerun);
    for (k, v) in results {
        node.store.last_valid.insert(k, v);
    }
    node.last_error = None;
}

/// `_apply_passthrough`: name match, then index with a type check,
/// then the first non-`None` input.
fn apply_passthrough(node: &NodeData, gathered: &ValueMap) -> ValueMap {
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

/// Fail *node* with *error*: its cache goes invalid and it shows the error.
fn fail_node(node: &mut NodeData, error: KernelError) {
    for entry in node.cache.values_mut() {
        entry.valid = false;
    }
    node.last_error = Some(error);
    node.state = NodeState::Error;
}

/// Mark every cache entry invalid and the node dirty, keeping the valid
/// values as last-valid first with `preserve_last_valid`.
pub(super) fn invalidate(node: &mut NodeData, preserve_last_valid: bool) {
    if preserve_last_valid {
        node.store.snapshot_valid(&node.cache);
    }
    for entry in node.cache.values_mut() {
        entry.valid = false;
    }
    node.dirty = true;
}
