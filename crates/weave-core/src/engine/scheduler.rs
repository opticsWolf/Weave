// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The scheduler: the parts that hold the engine's run-time state, and the
//! calls that need two of them at once.
//!
//! No part owns the whole of a call: an evaluation gathers over the graph
//! ([`Evaluator`]) and leaves events and dirtiness behind ([`Effects`]), and a
//! hook effect applied by [`Effects`] can start an evaluation on [`Evaluator`].
//! [`Scheduler`] holds the parts and pairs them for a call, so neither needs a
//! reference to the other: a caller hands it the [`EvalCtx`] it works over
//! ([`EvalCtx::new`]) and the coordinator passes both parts on.
//!
//! * [`Evaluator`] -- pulling, `prepare` / `finish`, live and detached runs,
//!   and the run-time gates (the fence, a held class, how values cross a wire);
//! * [`Effects`] -- the event log, dirty propagation, and the effects a hook
//!   asks for;
//! * [`GraphRunner`] -- running whole graphs, level by level, in a pool.
//!
//! What a shape edit leaves is [`ShapeSession`]'s, over [`Effects`].

use super::*;

use super::effects::Effects;
use super::eval::{EvalCtx, Evaluator};
use super::graph::GraphRunner;

/// The engine's run-time state, in the parts that own it.
#[derive(Default)]
pub(super) struct Scheduler {
    /// The pull, the gather and the apply of an evaluation.
    pub(super) eval: Evaluator,
    /// What those leave behind, and what a hook asks for.
    pub(super) fx: Effects,
    /// Running a whole graph, level by level.
    graph: GraphRunner,
}

impl Scheduler {
    /// A pull: the nodes it evaluates, and the effects that leaves.
    pub(super) fn request_in(
        &mut self,
        ctx: &mut EvalCtx<'_>,
        id: NodeId,
        port: &str,
        visited: &mut HashSet<NodeId>,
    ) -> Pulled {
        self.eval.request_in(ctx, &mut self.fx, id, port, visited)
    }

    /// Gather, compute and finish on this thread.
    pub(super) fn evaluate_in(
        &mut self,
        ctx: &mut EvalCtx<'_>,
        id: NodeId,
        visited: Option<&mut HashSet<NodeId>>,
    ) {
        self.eval.evaluate_in(ctx, &mut self.fx, id, visited);
    }

    /// Evaluate even if not dirty and even if manual (`trigger` / `ui.execute`).
    pub(super) fn trigger(&mut self, ctx: &mut EvalCtx<'_>, id: NodeId) -> Result<(), EngineError> {
        self.eval.trigger(ctx, &mut self.fx, id)
    }

    /// The first step of an evaluation (see [`Evaluator::prepare_in`]).
    pub(super) fn prepare_in(
        &mut self,
        ctx: &mut EvalCtx<'_>,
        id: NodeId,
        visited: Option<&mut HashSet<NodeId>>,
    ) -> Option<Job> {
        self.eval.prepare_in(ctx, &mut self.fx, id, visited)
    }

    /// As [`Scheduler::prepare_in`], with a live channel on the job.
    pub(super) fn prepare_live(
        &mut self,
        ctx: &mut EvalCtx<'_>,
        id: NodeId,
        tx: std::sync::mpsc::Sender<LiveFrame>,
    ) -> Option<Job> {
        self.eval.prepare_live(ctx, &mut self.fx, id, tx)
    }

    /// A job whose inputs the engine gathers, but for `overrides`.
    pub(super) fn prepare_host(
        &mut self,
        ctx: &mut EvalCtx<'_>,
        id: NodeId,
        overrides: ValueMap,
        label: Option<&str>,
    ) -> Option<Job> {
        self.eval.prepare_host(ctx, &mut self.fx, id, overrides, label)
    }

    /// A job over inputs the host gathered itself.
    pub(super) fn prepare_labelled(
        &mut self,
        ctx: &mut EvalCtx<'_>,
        id: NodeId,
        inputs: ValueMap,
        label: Option<&str>,
    ) -> Option<Job> {
        self.eval.prepare_labelled(ctx, id, inputs, label)
    }

    /// The last step of an evaluation.
    pub(super) fn finish(&mut self, ctx: &mut EvalCtx<'_>, job: Job) {
        self.eval.finish(ctx, &mut self.fx, job);
    }

    /// The last step of a run the kernel started elsewhere.
    pub(super) fn finish_detached(
        &mut self,
        ctx: &mut EvalCtx<'_>,
        id: NodeId,
        run_gen: u64,
        outcome: DetachedOutcome,
    ) -> Result<bool, EngineError> {
        self.eval.finish_detached(ctx, &mut self.fx, id, run_gen, outcome)
    }

    /// Apply a live effect emitted mid-compute.
    pub(super) fn apply_live(&mut self, ctx: &mut EvalCtx<'_>, frame: &LiveFrame) -> bool {
        self.fx.apply_live(&mut self.eval, ctx, frame)
    }

    /// Apply what a hook asked, in order.
    pub(super) fn apply_ui(
        &mut self,
        ctx: &mut EvalCtx<'_>,
        id: NodeId,
        effects: Vec<UiEffect>,
    ) -> Result<(), EngineError> {
        self.fx.apply_ui(&mut self.eval, ctx, id, effects)
    }

    /// Fire output `port`'s pulse, carrying `payload`.
    pub(super) fn pulse_with(
        &mut self,
        ctx: &mut EvalCtx<'_>,
        id: NodeId,
        port: &str,
        payload: &Value,
    ) -> Result<(), EngineError> {
        self.fx.pulse_with(&mut self.eval, ctx, id, port, payload)
    }

    /// Evaluate every dirty, non-manual node reachable from `roots`.
    pub(super) fn run(&mut self, ctx: &mut EvalCtx<'_>, roots: Option<&[NodeId]>) {
        self.graph.run(&mut self.eval, &mut self.fx, ctx, roots);
    }

    /// As [`Scheduler::run`], computing independent nodes at the same time.
    pub(super) fn run_parallel(
        &mut self,
        ctx: &mut EvalCtx<'_>,
        roots: Option<&[NodeId]>,
        threads: Option<usize>,
    ) {
        self.graph.run_parallel(&mut self.eval, &mut self.fx, ctx, roots, threads);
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
            ShapeSession::new(&mut *topo, types, &mut self.fx)
                .rebind(id, spec, kernel)
                .map_err(|_| SwapError::Busy(vec![id]))?;
            done.push(id);
        }
        Ok(done)
    }
}

/// Mark every cache entry invalid and the node dirty, keeping the valid
/// values as last-valid first with `preserve_last_valid`.
pub(super) fn invalidate(node: &mut Node, preserve_last_valid: bool) {
    if preserve_last_valid {
        node.store.snapshot_valid(&node.cache);
    }
    for entry in node.cache.values_mut() {
        entry.valid = false;
    }
    node.dirty = true;
    node.failed_unchanged = false;
}
