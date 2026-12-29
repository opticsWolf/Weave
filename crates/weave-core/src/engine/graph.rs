// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Running whole graphs: the order they evaluate in, and the pools they
//! compute in.
//!
//! [`GraphRunner::run`] is Python's `run_graph`: the dirty closure of the
//! roots, upstream first.  [`GraphRunner::run_parallel`] cuts that order into
//! levels -- a node's level is one past its deepest dirty predecessor -- and
//! computes every node of a level at the same time.  A graph with a cycle has
//! no levels, and runs sequentially.

use super::*;

use super::effects::Effects;
use super::eval::{EvalCtx, Evaluator};

use rayon::prelude::*;

use crate::topo::{dirty_closure, levels, topological_order};

/// The pools a graph runs in, and the order it runs in.
#[derive(Default)]
pub(super) struct GraphRunner {
    /// A pool per thread count asked for; a kernel's own parallel loops nest
    /// on it instead of starting rayon's global pool beside it (P4).
    pools: HashMap<usize, rayon::ThreadPool>,
}

impl GraphRunner {
    fn closure_order(topo: &Topology, roots: Option<&[NodeId]>) -> (Vec<NodeId>, bool) {
        let all;
        let roots = match roots {
            Some(r) => r,
            None => {
                all = topo.node_ids();
                &all
            }
        };
        let closure = dirty_closure(roots, |n| topo.successors(n));
        topological_order(&closure, |n| topo.successors(n))
    }

    /// The pool a level computes in: the one asked for, else the budget's.
    fn pool(&mut self, threads: Option<usize>) -> &rayon::ThreadPool {
        match threads {
            Some(n) => self.pools.entry(n).or_insert_with(|| {
                rayon::ThreadPoolBuilder::new().num_threads(n).build().expect("thread pool")
            }),
            None => crate::budget::pool(),
        }
    }

    /// Evaluate every dirty, non-manual node reachable from `roots` (all
    /// nodes if `None`), upstream first (`run_graph`).
    pub(super) fn run(
        &mut self,
        eval: &mut Evaluator,
        fx: &mut Effects,
        ctx: &mut EvalCtx<'_>,
        roots: Option<&[NodeId]>,
    ) {
        let mut ctx = ctx.at_main();
        let (order, _) = Self::closure_order(ctx.topo, roots);
        // Asking to run the graph tries every dirty node in the closure at
        // most once in this call: a node that fails sets `failed_unchanged`
        // and is not pulled or run again for the rest of this call.
        for &id in &order {
            let n = ctx.topo.n_mut(id);
            if n.dirty && !n.manual {
                n.failed_unchanged = false;
            }
        }
        let mut attempted: HashSet<NodeId> = HashSet::new();
        for id in order {
            let n = ctx.topo.n(id);
            if n.dirty && !n.manual && !n.failed_unchanged && attempted.insert(id) {
                eval.evaluate_in(&mut ctx, fx, id, None);
            }
        }
    }

    /// As [`GraphRunner::run`], computing independent nodes at the same time
    /// (see [`Engine::run_parallel`]).
    pub(super) fn run_parallel(
        &mut self,
        eval: &mut Evaluator,
        fx: &mut Effects,
        ctx: &mut EvalCtx<'_>,
        roots: Option<&[NodeId]>,
        threads: Option<usize>,
    ) {
        let (order, cyclic) = Self::closure_order(ctx.topo, roots);
        if cyclic {
            return self.run(eval, fx, ctx, roots);
        }
        for &id in &order {
            let n = ctx.topo.n_mut(id);
            if n.dirty && !n.manual {
                n.failed_unchanged = false;
            }
        }
        let pending: Vec<NodeId> =
            order.into_iter().filter(|&id| ctx.topo.n(id).dirty && !ctx.topo.n(id).manual).collect();
        let members: HashSet<NodeId> = pending.iter().copied().collect();
        let levels = levels(&pending, |n| {
            ctx.topo.successors(n).into_iter().filter(|s| members.contains(s)).collect::<Vec<_>>()
        });
        for level in levels {
            let mut jobs: Vec<Job> = Vec::with_capacity(level.len());
            for id in level {
                let n = ctx.topo.n(id);
                if n.dirty
                    && !n.manual
                    && !n.failed_unchanged
                    && let Some(job) = eval.prepare_in(ctx, fx, id, None)
                {
                    jobs.push(job);
                }
            }
            // In the budget's pool (or the one asked for), a single job too:
            // a kernel's own parallel loops then nest on that pool instead
            // of starting rayon's global one beside it (P4, the budget).
            let pool = self.pool(threads);
            if jobs.len() > 1 {
                pool.install(|| jobs.par_iter_mut().for_each(Job::run));
            } else {
                pool.install(|| jobs.iter_mut().for_each(Job::run));
            }
            for job in jobs {
                eval.finish(ctx, fx, job);
            }
        }
    }
}
