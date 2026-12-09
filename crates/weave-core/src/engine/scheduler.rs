// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Scheduling and evaluation: what runs, in what order, and what it leaves.
//!
//! Dirty propagation is the Python worklist walk, rule for rule
//! (`set_dirty`, `mark_downstream_dirty`).  A pull is planned first -- the
//! depth-first post-order the recursive Python pull would evaluate in -- and
//! then run as a loop, so a long chain does not run out of stack.
//!
//! An evaluation is three steps: [`Engine::prepare`] gathers the inputs on the
//! engine's thread, [`Job::run`] computes anywhere without the engine, and
//! [`Engine::finish`] applies the result back on the engine's thread.

use super::*;

use rayon::prelude::*;

use crate::node::{DetachedOutcome, LiveEffect, LiveFrame};
use crate::topo;
use crate::types::{Cast, Conversion};

impl Engine {
    // ── dirty propagation ────────────────────────────────────────

    /// Set the dirty flag alone.
    pub fn set_dirty_flag(&mut self, id: NodeId, dirty: bool) -> Result<(), EngineError> {
        self.node_mut(id)?.dirty = dirty;
        Ok(())
    }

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

    // ── pulling ──────────────────────────────────────────────────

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

    // ── evaluating ───────────────────────────────────────────────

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

    // ── applying a result ────────────────────────────────────────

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

    // ── exec and streams ─────────────────────────────────────────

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
    pub(super) fn forward_stream(&mut self, id: NodeId, port: &str, value: &Value) {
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
    pub(super) fn wake(&mut self, id: NodeId) -> Result<(), EngineError> {
        if self.n(id).computing {
            self.set_dirty(id);
        } else if self.host_driven {
            self.emit(Event::Execute(id));
        } else {
            self.trigger(id)?;
        }
        Ok(())
    }

    // ── running whole graphs ─────────────────────────────────────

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

    // ── reloading (P4) ───────────────────────────────────────────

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
}
