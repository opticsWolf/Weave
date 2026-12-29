// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Evaluating a node: the pull that decides what runs, the gather that starts
//! it, and the apply that ends it.
//!
//! Python recurses (pull -> evaluate -> gather -> pull upstream), so a long
//! chain runs out of stack.  Here the pull is planned first -- the depth-first
//! post-order the recursion would evaluate in -- and then run as a loop: same
//! nodes, same order, same `visited` semantics, no depth limit.
//!
//! An evaluation is three steps: [`Evaluator::prepare_in`] gathers the inputs
//! on the engine's thread, [`Job::run`] computes anywhere without the engine,
//! and [`Evaluator::finish`] applies the result back on the engine's thread.
//!
//! Every step works over an [`EvalCtx`] -- the graph, the types and the site
//! the compute runs at -- instead of carrying those down through each helper,
//! and hands the effects of what it does (events, dirtiness, hook effects) to
//! the [`Effects`] it is given.

use super::*;

use super::effects::Effects;

use crate::types::{Cast, Conversion};

/// What one evaluation works over: the graph it walks, the types it casts
/// across, and where the compute it starts runs.
pub(super) struct EvalCtx<'a> {
    pub(super) topo: &'a mut Topology,
    pub(super) types: &'a TypeRegistry,
    /// Where the compute runs: `"main"` (the engine's thread) or `"thread"`
    /// (a worker).  A host's converter is told, so it can tell one from the
    /// other ([`CastHook::cast`]).
    pub(super) site: &'a str,
}

impl<'a> EvalCtx<'a> {
    pub(super) fn new(topo: &'a mut Topology, types: &'a TypeRegistry, site: &'a str) -> Self {
        EvalCtx { topo, types, site }
    }

    /// The same context, for an evaluation the engine starts itself: its
    /// computes run on the engine's thread, as Python's do, whatever site
    /// the caller that got here ran at.
    pub(super) fn at_main(&mut self) -> EvalCtx<'_> {
        EvalCtx { topo: &mut *self.topo, types: self.types, site: "main" }
    }
}

/// How values cross a wire: the converter the host gives, when it has one,
/// and whether casts happen at all ([`Engine::set_casts_enabled`]).
pub(super) struct Casts {
    pub(super) hook: Option<Arc<dyn CastHook>>,
    pub(super) enabled: bool,
}

impl Default for Casts {
    fn default() -> Self {
        Casts { hook: None, enabled: true }
    }
}

impl Casts {
    /// A value across a wire (`convert_for_port`): unchanged unless the pair
    /// has a converter; `None` is never converted.
    fn convert(
        &self,
        ctx: &EvalCtx<'_>,
        value: Value,
        source: TypeId,
        target: TypeId,
        port_name: &str,
    ) -> Result<Value, KernelError> {
        if value.is_none() || !self.enabled {
            return Ok(value);
        }
        let cast = match ctx.types.conversion(source, target) {
            Some(Conversion::Cast(cast)) => cast,
            Some(Conversion::ByValue) => {
                return self.convert_by_value(ctx.types, ctx.site, value, target, port_name);
            }
            _ => return Ok(value),
        };
        self.apply_cast(ctx.types, ctx.site, value, (source, target), port_name, cast)
    }

    /// Check and convert a value arriving from a `Generic` (`any`) output
    /// using the value's own runtime type and the registry's existing rules.
    fn convert_by_value(
        &self,
        types: &TypeRegistry,
        site: &str,
        value: Value,
        target: TypeId,
        port_name: &str,
    ) -> Result<Value, KernelError> {
        use crate::types::convert;
        let Some(src_ty) = convert::value_type_id(&value, |name| types.lookup(name)) else {
            if let Value::Opaque(o) = &value {
                if convert::is_custom_type(target) {
                    return Ok(value);
                }
                if let Some(native) = o.to_native()
                    && !matches!(native, Value::Opaque(_))
                    && let Ok(converted) = self.convert_by_value(types, site, native, target, port_name)
                {
                    return Ok(converted);
                }
            }
            return Err(KernelError::new(convert::by_value_mismatch(
                port_name,
                target,
                types.name(target),
                &value,
            )));
        };
        match types.conversion(src_ty, target) {
            Some(Conversion::Keep) => Ok(value),
            Some(Conversion::Cast(cast)) => {
                self.apply_cast(types, site, value, (src_ty, target), port_name, cast)
            }
            None | Some(Conversion::ByValue) => {
                // Stdlib and plugin custom types carry plain lists, dicts, or
                // text whose schema the core cannot inspect; pass them through
                // unchanged so the receiving node judges them.
                if convert::is_custom_type(target) && !matches!(value, Value::Opaque(_)) {
                    return Ok(value);
                }
                Err(KernelError::new(convert::by_value_mismatch(
                    port_name,
                    target,
                    types.name(target),
                    &value,
                )))
            }
        }
    }

    fn apply_cast(
        &self,
        types: &TypeRegistry,
        site: &str,
        value: Value,
        (source, target): (TypeId, TypeId),
        port_name: &str,
        cast: Cast,
    ) -> Result<Value, KernelError> {
        use crate::types::convert;
        let via_host = |value: &Value| -> Result<Value, KernelError> {
            match &self.hook {
                Some(hook) => hook
                    .cast(value, types.name(source), types.name(target), site)
                    .map_err(|e| KernelError::new(convert::format_cast_error(port_name, &e))),
                None => Err(KernelError::new(convert::format_cast_error(
                    port_name,
                    &format!(
                        "Cannot convert {} to {} because no converter is available here.",
                        types.display_name(source),
                        types.display_name(target)
                    ),
                ))),
            }
        };
        match cast {
            Cast::PassThrough => Ok(value),
            Cast::Host => via_host(&value),
            Cast::Native(f) => match (&value, &self.hook) {
                (Value::Opaque(_), Some(_)) => via_host(&value),
                _ => f(&value).map_err(|e| KernelError::new(convert::format_cast_error(port_name, &e))),
            },
        }
    }
}

/// Convert a runtime value arriving at input *port_name* of type *target*
/// through *types*'s native conversions and `ByValue` runtime checking, using
/// the same code path and error wording as the engine.
pub fn convert_input_value(
    types: &TypeRegistry,
    value: Value,
    target: TypeId,
    port_name: &str,
) -> Result<Value, String> {
    if value.is_none() || target == crate::types::EXEC || target == crate::types::DUMMY {
        return Ok(value);
    }
    Casts::default().convert_by_value(types, "main", value, target, port_name).map_err(|e| e.message)
}

/// The mechanics of pulling, gathering and applying an evaluation, and of the
/// runs out that outlive one: the gates that hold it back (the fence, a
/// held class) and how values cross its wires.
pub(super) struct Evaluator {
    /// Every evaluation in flight ([`crate::fence`]); a job holds a token.
    pub(super) fence: Fence,
    /// How values cross the wires of the nodes it gathers.
    pub(super) casts: Casts,
    /// Classes held for a reload ([`Engine::hold`]): none of their nodes
    /// starts a job, and a pull serves their caches.
    held: HashSet<String>,
}

impl Default for Evaluator {
    fn default() -> Self {
        Evaluator { fence: Fence::new(), casts: Casts::default(), held: HashSet::new() }
    }
}

impl Evaluator {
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

    // ── pulling ──────────────────────────────────────────────────

    /// Whether a pull evaluates this node (`request_data`'s conditions).
    pub(super) fn pullable(&self, topo: &Topology, id: NodeId) -> bool {
        let n = topo.n(id);
        if n.opaque || n.failed_unchanged || self.held.contains(&n.class_name) {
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
                if let Some(src) = source
                    && topo.contains(src)
                    && !visited.contains(&src)
                    && !entered.contains(&src)
                    && self.pullable(topo, src)
                {
                    entered.insert(src);
                    stack.push((src, 0));
                }
            } else {
                order.push(node);
                stack.pop();
            }
        }
        order
    }

    /// `request_data`: the pull.
    pub(super) fn request_in(
        &mut self,
        ctx: &mut EvalCtx<'_>,
        fx: &mut Effects,
        id: NodeId,
        port: &str,
        visited: &mut HashSet<NodeId>,
    ) -> Pulled {
        if !ctx.topo.contains(id) {
            return Pulled::Value(Value::None);
        }
        if visited.contains(&id) {
            return Pulled::Value(cached_value(ctx.topo.n(id), port));
        }
        if ctx.topo.n(id).state == NodeState::Disabled {
            return ctx.topo.n(id).store.disabled_value(id, port);
        }
        if !fx.host_driven {
            for node in self.pull_plan(ctx.topo, id, visited) {
                // Python adds a node to `visited` just before evaluating it.
                visited.insert(node);
                self.evaluate_in(ctx, fx, node, Some(visited));
            }
        }
        Pulled::Value(cached_value(ctx.topo.n(id), port))
    }

    // ── evaluating ───────────────────────────────────────────────

    /// Evaluate even if not dirty and even if manual (`trigger` / `ui.execute`).
    pub(super) fn trigger(
        &mut self,
        ctx: &mut EvalCtx<'_>,
        fx: &mut Effects,
        id: NodeId,
    ) -> Result<(), EngineError> {
        let node = ctx.topo.node_mut(id)?;
        node.dirty = true;
        node.failed_unchanged = false;
        let mut ctx = ctx.at_main();
        self.evaluate_in(&mut ctx, fx, id, None);
        Ok(())
    }

    /// Gather, compute and finish on this thread.
    pub(super) fn evaluate_in(
        &mut self,
        ctx: &mut EvalCtx<'_>,
        fx: &mut Effects,
        id: NodeId,
        visited: Option<&mut HashSet<NodeId>>,
    ) {
        if let Some(mut job) = self.prepare_in(ctx, fx, id, visited) {
            job.run();
            self.finish(ctx, fx, job);
        }
    }

    /// As `prepare_in` from no pull, attaching a live channel to the job's
    /// [`Context`] (see [`Engine::prepare_live`]).
    pub(super) fn prepare_live(
        &mut self,
        ctx: &mut EvalCtx<'_>,
        fx: &mut Effects,
        id: NodeId,
        tx: std::sync::mpsc::Sender<LiveFrame>,
    ) -> Option<Job> {
        let mut job = self.prepare_in(ctx, fx, id, None)?;
        if matches!(job.mode, JobMode::Compute) {
            job.ctx = job.ctx.with_live(id, job.run_gen, tx);
        }
        Some(job)
    }

    /// A job whose inputs the engine gathers by its own rules except the
    /// ports in `overrides` (see [`Engine::prepare_host`]).
    pub(super) fn prepare_host(
        &mut self,
        ctx: &mut EvalCtx<'_>,
        fx: &mut Effects,
        id: NodeId,
        overrides: ValueMap,
        label: Option<&str>,
    ) -> Option<Job> {
        if self.held.contains(&ctx.topo.n(id).class_name) {
            return None;
        }
        let run_gen = start_run(ctx.topo.n_mut(id), false)?;
        let output_names: Vec<String> = ctx.topo.n(id).outputs.iter().map(|p| p.name.clone()).collect();
        let mut compute = Context::new(ctx.topo.n(id).cancel.clone(), output_names);
        let mut visited = HashSet::from([id]);
        let passthrough = ctx.topo.n(id).state == NodeState::Passthrough;
        let gathered = self.gather_inputs(ctx, fx, id, Some(&mut visited), Some(&overrides), passthrough);
        let gathered = gathered.map(|(inputs, wired)| {
            compute.wired_inputs = wired;
            inputs
        });
        ctx.topo.n_mut(id).rerun = false; // (see prepare_in)
        let owner = label.map(str::to_string).unwrap_or_else(|| ctx.topo.owner_label(id));
        let token = self.fence.acquire_node(ctx.topo.n(id).uid.clone(), owner);
        let mut job = Job {
            node: id,
            run_gen,
            _fence: Some(token),
            inputs: ValueMap::new(),
            kernel: None,
            ctx: compute,
            mode: JobMode::Done,
            result: None,
            elapsed: None,
        };
        match gathered {
            Err(e) => job.result = Some(Err(e)),
            Ok(inputs) => {
                job.inputs = inputs;
                job.kernel = ctx.topo.n_mut(id).kernel.take();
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
        ctx: &mut EvalCtx<'_>,
        id: NodeId,
        inputs: ValueMap,
        label: Option<&str>,
    ) -> Option<Job> {
        let run_gen = start_run(ctx.topo.n_mut(id), false)?;
        let output_names: Vec<String> = ctx.topo.n(id).outputs.iter().map(|p| p.name.clone()).collect();
        let wired: Vec<String> =
            ctx.topo.n(id).inputs.iter().filter(|p| p.source.is_some()).map(|p| p.name.clone()).collect();
        let compute = Context::new(ctx.topo.n(id).cancel.clone(), output_names).with_wired_inputs(wired);
        let owner = label.map(str::to_string).unwrap_or_else(|| ctx.topo.owner_label(id));
        let passthrough = ctx.topo.n(id).state == NodeState::Passthrough;
        let failed_upstream = if passthrough {
            None
        } else {
            ctx.topo.n(id).inputs.iter().find_map(|p| {
                upstream_error(ctx.topo, p.source.as_ref(), &p.name, ctx.types.display_name(p.ty))
            })
        };
        let (kernel, mode, result) = if let Some(err) = failed_upstream {
            (None, JobMode::Done, Some(Err(err)))
        } else {
            let kernel = ctx.topo.n_mut(id).kernel.take();
            let (mode, result) = match kernel {
                Some(_) => (JobMode::Compute, None),
                None => (JobMode::Done, Some(Err(KernelError::new("node has no kernel")))),
            };
            (kernel, mode, result)
        };
        Some(Job {
            node: id,
            run_gen,
            _fence: Some(self.fence.acquire_node(ctx.topo.n(id).uid.clone(), owner)),
            inputs,
            kernel,
            ctx: compute,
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
        ctx: &mut EvalCtx<'_>,
        fx: &mut Effects,
        id: NodeId,
        visited: Option<&mut HashSet<NodeId>>,
    ) -> Option<Job> {
        if self.held.contains(&ctx.topo.n(id).class_name) {
            // Held for a reload: it stays dirty and runs on the new kernel.
            return None;
        }
        let run_gen = start_run(ctx.topo.n_mut(id), true)?;
        let output_names: Vec<String> = ctx.topo.n(id).outputs.iter().map(|p| p.name.clone()).collect();
        let mut compute = Context::new(ctx.topo.n(id).cancel.clone(), output_names);
        let passthrough = ctx.topo.n(id).state == NodeState::Passthrough;
        let gathered = self.gather_inputs(ctx, fx, id, visited, None, passthrough);
        let gathered = gathered.map(|(inputs, wired)| {
            compute.wired_inputs = wired;
            inputs
        });
        // Upstream evaluated by this gather dirtied the node on its way out:
        // that is the input this job reads, not an edit that makes it stale.
        ctx.topo.n_mut(id).rerun = false;
        let owner = ctx.topo.owner_label(id);
        let mut job = Job {
            node: id,
            run_gen,
            _fence: Some(self.fence.acquire_node(ctx.topo.n(id).uid.clone(), owner)),
            inputs: ValueMap::new(),
            kernel: None,
            ctx: compute,
            mode: JobMode::Done,
            result: None,
            elapsed: None,
        };
        match gathered {
            Err(e) => job.result = Some(Err(e)),
            Ok(inputs) => {
                if ctx.topo.n(id).state == NodeState::Passthrough {
                    job.result = Some(Ok(KernelOutput::Map(apply_passthrough(ctx.topo.n(id), &inputs))));
                } else {
                    job.kernel = ctx.topo.n_mut(id).kernel.take();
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
    pub(super) fn finish(&mut self, ctx: &mut EvalCtx<'_>, fx: &mut Effects, mut job: Job) {
        let id = job.node;
        if !ctx.topo.contains(id) {
            return; // removed while the job ran
        }
        if let Some(kernel) = job.kernel.take() {
            ctx.topo.n_mut(id).kernel = Some(kernel);
        }
        if let Some(d) = job.elapsed {
            ctx.topo.n_mut(id).timing.add(d);
        }
        let was_cancelled = job.ctx.is_cancelled();
        let result = job.result.take().unwrap_or_else(|| Err(KernelError::new("job was not run"))).map_err(
            |mut err| {
                if was_cancelled {
                    err.cancelled = true;
                }
                err
            },
        );
        let output_names: Vec<String> = ctx.topo.n(id).outputs.iter().map(|p| p.name.clone()).collect();

        // Effects the compute made happen whatever its outcome.
        fx.apply_compute_effects(self, ctx, id, std::mem::take(&mut job.ctx));

        // A kernel that handed its work to a run elsewhere: the node keeps
        // computing (without a job) until the run's ending arrives
        // (`finish_detached`), and serves the cache it has until then. An
        // edit that came in mid-compute is *inputs changed*, not a reason to
        // throw the run away.
        if let Ok(KernelOutput::Detached { token }) = &result {
            let node = ctx.topo.n_mut(id);
            node.detached = Some(DetachedRun { token: token.clone(), run_gen: job.run_gen });
            node.inputs_changed |= std::mem::take(&mut node.rerun);
            node.dirty = true;
            node.last_error = None;
            return;
        }

        let normalized = result.and_then(|out| normalize(out, &output_names));
        let succeeded = normalized.is_ok();
        commit_result(ctx.topo.n_mut(id), normalized);
        let mut failed_hook = succeeded && self.reshape_finished(ctx, fx, id, &job.inputs);
        // `on_finished`, while the node still counts as computing (a nested
        // `ui.execute()` is turned away, as in Python). A hook that raises
        // fails the evaluation, as an exception in `on_evaluate_finished`
        // does; downstream is woken all the same.
        if succeeded && !failed_hook {
            failed_hook = self.run_on_finished(ctx, fx, id);
        }
        if !ctx.topo.contains(id) {
            return;
        }
        ctx.topo.n_mut(id).computing = false;
        if succeeded && !failed_hook {
            fx.emit(Event::Evaluated(id));
            fx.mark_downstream_dirty(ctx.topo, id);
        } else {
            fx.reset_unwritten_displays(ctx.topo, id);
            fx.emit(Event::Failed(id));
            fx.mark_downstream_dirty_on_failure(ctx.topo, id);
        }
    }

    /// A dynamic node takes the shape its gathered inputs call for
    /// (`on_evaluate_finished`), before `on_finished` runs. A shape that
    /// cannot be built fails the evaluation, as a raising hook does: returns
    /// whether it did.
    fn reshape_finished(
        &mut self,
        ctx: &mut EvalCtx<'_>,
        fx: &mut Effects,
        id: NodeId,
        inputs: &ValueMap,
    ) -> bool {
        let node = ctx.topo.n_mut(id);
        if node.structure_keys.is_empty() {
            return false;
        }
        for key in node.structure_keys.clone() {
            if let Some(v) = inputs.get(&key) {
                node.gathered.insert(key, v.clone());
            }
        }
        let Err(EngineError::Hook { error, .. }) =
            ShapeSession::new(&mut *ctx.topo, ctx.types, fx).reshape(id)
        else {
            return false;
        };
        fail_node(ctx.topo.n_mut(id), error);
        true
    }

    /// Run the node's `on_finished` hook, if it wants one: returns whether it
    /// raised (and so failed the node).
    fn run_on_finished(&mut self, ctx: &mut EvalCtx<'_>, fx: &mut Effects, id: NodeId) -> bool {
        let node = ctx.topo.n(id);
        let Some(hooks) = node.hooks.clone().filter(|h| h.wants_finished()) else { return false };
        let mut ui = node.store.ui(&node.cache);
        let error = hooks.on_finished(&mut ui).err();
        let _ = fx.apply_ui(self, ctx, id, ui.into_effects());
        let Some(error) = error else { return false };
        if ctx.topo.contains(id) {
            fail_node(ctx.topo.n_mut(id), error);
        }
        true
    }

    /// Apply a detached run's ending (see [`Engine::finish_detached`]).
    pub(super) fn finish_detached(
        &mut self,
        ctx: &mut EvalCtx<'_>,
        fx: &mut Effects,
        id: NodeId,
        run_gen: u64,
        outcome: DetachedOutcome,
    ) -> Result<bool, EngineError> {
        if !ctx.topo.contains(id) {
            return Ok(false);
        }
        match &ctx.topo.n(id).detached {
            Some(run) if run.run_gen == run_gen => {}
            _ => return Ok(false),
        }
        let output_names: Vec<String> = ctx.topo.n(id).outputs.iter().map(|p| p.name.clone()).collect();
        // The run is over: it is no longer the node's current one, so a
        // second ending for this generation (or a stop) finds nothing.
        let changed = {
            let node = ctx.topo.n_mut(id);
            node.detached = None;
            std::mem::take(&mut node.inputs_changed) || node.rerun
        };

        let (outputs, pulses, displays, state) = match outcome {
            DetachedOutcome::Complete { outputs, pulses, displays, state } => {
                (outputs, pulses, displays, state)
            }
            DetachedOutcome::Failed { message, traceback } => {
                {
                    let node = ctx.topo.n_mut(id);
                    let cancelled = node.cancel.load(Ordering::Relaxed);
                    fail_node(
                        node,
                        KernelError { message, traceback, payload: None, upstream: false, cancelled },
                    );
                    if changed {
                        node.failed_unchanged = false;
                    }
                    node.computing = false;
                    node.dirty = true;
                }
                fx.reset_unwritten_displays(ctx.topo, id);
                fx.emit(Event::Failed(id));
                fx.mark_downstream_dirty_on_failure(ctx.topo, id);
                return Ok(true);
            }
        };

        // The displays the run left, then its outputs, then the state it
        // keeps, then the pulses: a node woken by a pulse reads the cache
        // this run filled.
        for (name, value) in displays {
            let node = ctx.topo.n_mut(id);
            node.displays_written.insert(name.clone());
            node.store.displays.insert(name.clone(), value);
            fx.emit(Event::Display(id, name));
        }
        let results = normalize(KernelOutput::Map(outputs), &output_names).unwrap_or_default();
        {
            let node = ctx.topo.n_mut(id);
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
            node.failed_unchanged = false;
            node.dirty = false;
            if let Some(state) = state
                && let Some(k) = node.kernel.as_mut()
            {
                k.set_state(&state);
            }
        }
        // `on_finished`, while the node still counts as computing (a nested
        // `ui.execute()` is turned away, as in Python); a hook that raises
        // fails the run, as it fails a job.
        let failed_hook = self.run_on_finished(ctx, fx, id);
        if !ctx.topo.contains(id) {
            return Ok(true);
        }
        ctx.topo.n_mut(id).computing = false;
        for (port, payload) in pulses {
            fx.pulse_with(self, ctx, id, &port, &payload)?;
        }
        if failed_hook {
            fx.reset_unwritten_displays(ctx.topo, id);
            fx.emit(Event::Failed(id));
            fx.mark_downstream_dirty_on_failure(ctx.topo, id);
        } else {
            fx.emit(Event::Evaluated(id));
            fx.mark_downstream_dirty(ctx.topo, id);
        }
        Ok(true)
    }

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
        node.failed_unchanged = false;
        node.cancel.store(true, Ordering::Relaxed);
        Ok(true)
    }

    // ── gathering ────────────────────────────────────────────────

    /// What the node's inputs hold, pulling each one upstream: an edit that
    /// is not a pull of its own (`request_data` into a job).
    fn gather_inputs(
        &mut self,
        ctx: &mut EvalCtx<'_>,
        fx: &mut Effects,
        id: NodeId,
        mut visited: Option<&mut HashSet<NodeId>>,
        overrides: Option<&ValueMap>,
        ignore_upstream_errors: bool,
    ) -> Result<(ValueMap, Vec<String>), KernelError> {
        let ports: Vec<(String, TypeId, Option<Wire>)> =
            ctx.topo.n(id).inputs.iter().map(|p| (p.name.clone(), p.ty, p.source.clone())).collect();
        let mut gathered = ValueMap::new();
        let mut wired = Vec::new();
        for (name, ty, source) in ports {
            let mut value = match overrides.and_then(|o| o.get(&name)) {
                // The host pulled this one itself (a source it evaluates).
                Some(v) => v.clone(),
                None => self.resolve_port_input(
                    ctx,
                    fx,
                    &name,
                    source,
                    ty,
                    visited.as_deref_mut(),
                    ignore_upstream_errors,
                )?,
            };
            if !value.is_none() {
                wired.push(name.clone());
            } else if let Some(backing) = ctx.topo.n(id).store.backing(&name) {
                value = backing.clone();
            }
            gathered.insert(name, value);
        }
        ctx.topo.n(id).store.add_internals(&mut gathered);
        Ok((gathered, wired))
    }

    /// What an input of type *ty* wired from *source* receives: its source
    /// pulled and converted across the wire; an upstream error if the source
    /// failed (unless cancelled or ignored for passthrough); `None` when it is
    /// unwired, its source is gone, or the source hands on no value.
    #[allow(clippy::too_many_arguments)]
    fn resolve_port_input(
        &mut self,
        ctx: &mut EvalCtx<'_>,
        fx: &mut Effects,
        port_name: &str,
        source: Option<Wire>,
        ty: TypeId,
        visited: Option<&mut HashSet<NodeId>>,
        ignore_upstream_errors: bool,
    ) -> Result<Value, KernelError> {
        let Some((src, out)) = source else { return Ok(Value::None) };
        if !ctx.topo.contains(src) {
            return Ok(Value::None);
        }
        let pulled = match visited {
            Some(v) => self.request_in(ctx, fx, src, &out, v),
            None => self.request_in(ctx, fx, src, &out, &mut HashSet::new()),
        };
        if !ignore_upstream_errors
            && let Some(err) =
                upstream_error(ctx.topo, Some(&(src, out.clone())), port_name, ctx.types.display_name(ty))
        {
            return Err(err);
        }
        let Pulled::Value(v) = pulled else { return Ok(Value::None) };
        match ctx.topo.n(src).outputs.iter().find(|p| p.name == out).map(|p| p.ty) {
            Some(src_ty) => self.casts.convert(ctx, v, src_ty, ty, port_name),
            None => Ok(v),
        }
    }
}

/// Format a port name the way a node shows it (`name (type)`, or just `name`
/// when *type_label* is empty, matching `weave-view`).
fn port_label(name: &str, type_label: &str) -> String {
    if type_label.is_empty() { name.to_string() } else { format!("{name} ({type_label})") }
}

/// If *source* points to a node that failed (and was not merely cancelled),
/// build the follow-up error naming input *port_name* (as the node shows it)
/// and that node's title.
fn upstream_error(
    topo: &Topology,
    source: Option<&Wire>,
    port_name: &str,
    port_datatype: &str,
) -> Option<KernelError> {
    let (src, _) = source?;
    if !topo.contains(*src) {
        return None;
    }
    let node = topo.n(*src);
    if node.state == NodeState::Error && node.last_error.as_ref().is_some_and(|e| !e.cancelled) {
        let label = port_label(port_name, port_datatype);
        return Some(KernelError::upstream(format!("No value for {label}: \"{}\" failed", node.title)));
    }
    None
}

/// Start a run of *node*: refused (`None`) when it is disabled or already
/// computing; else it computes from now on, under a new `run_gen`, with its
/// cancel flag down. `clear_inputs_changed` for an engine pull, which starts
/// over from the inputs as they are.
fn start_run(node: &mut Node, clear_inputs_changed: bool) -> Option<u64> {
    if node.state == NodeState::Disabled || node.computing {
        return None;
    }
    node.computing = true;
    node.rerun = false;
    if clear_inputs_changed {
        node.inputs_changed = false;
    }
    node.run_gen = node.run_gen.wrapping_add(1);
    node.displays_written.clear();
    node.failed_unchanged = false;
    node.cancel.store(false, Ordering::Relaxed);
    Some(node.run_gen)
}

fn cached_value(node: &Node, port: &str) -> Value {
    node.cache.get(port).map(|e| e.value.clone()).unwrap_or_default()
}

/// Commit a compute's normalized outcome: its outputs into the cache, or
/// its error onto the node.
fn commit_result(node: &mut Node, normalized: Result<ValueMap, KernelError>) {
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
    node.failed_unchanged = false;
}

/// `_apply_passthrough`: name match, then index with a type check,
/// then the first non-`None` input.
fn apply_passthrough(node: &Node, gathered: &ValueMap) -> ValueMap {
    let compatible =
        |a: &str, b: &str| a.eq_ignore_ascii_case("any") || b.eq_ignore_ascii_case("any") || a == b;
    let mut out = ValueMap::new();
    for (i, port) in node.outputs.iter().enumerate() {
        let mut value = Value::None;
        if node.inputs.iter().any(|p| p.name == port.name) {
            value = gathered.get(&port.name).cloned().unwrap_or_default();
        } else if let Some(input) = node.inputs.get(i)
            && compatible(&input.datatype, &port.datatype)
        {
            value = gathered.get(&input.name).cloned().unwrap_or_default();
        }
        if value.is_none()
            && let Some(first) = gathered.values().find(|v| !v.is_none())
        {
            value = first.clone();
        }
        out.insert(port.name.clone(), value);
    }
    out
}

/// Fail *node* with *error*: its cache goes invalid and it shows the error.
fn fail_node(node: &mut Node, error: KernelError) {
    for entry in node.cache.values_mut() {
        entry.valid = false;
    }
    node.failed_unchanged = !error.cancelled && !node.rerun;
    node.last_error = Some(error);
    node.state = NodeState::Error;
}
