// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Evaluation in the background (`graph.start`, weave-control 1.1-draft).
//!
//! What Qt's canvas does by itself: a node that turns dirty evaluates on
//! its own, without blocking the window. Each `graph.start`:
//!
//! 1. applies the jobs that finished since the last call
//!    ([`weave_core::engine::Engine::finish`]);
//! 2. cancels a job whose node was edited while it ran (its cancel flag);
//!    the node stays dirty and runs again, as a Qt worker is cancelled and
//!    queued again;
//! 3. starts every dirty, non-manual node whose upstream is settled (no
//!    dirty or computing node above it): its job is prepared on this thread
//!    and computed on the engine's pool;
//! 4. returns at once.
//!
//! A node whose run failed is not started again until the next edit (it
//! stays dirty, and `graph.evaluate` still retries it). A client calls
//! `graph.start` as often as it wants the graph to move on (GPUI: every
//! poll). The blocking evaluations (`graph.evaluate`, `node.request`,
//! `node.trigger`, an action) and a load wait for the jobs out first
//! ([`Flight::collect`] until it is idle).

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{channel, Receiver, Sender};

use serde_json::{json, Value as J};
use weave_core::engine::{Engine, Job, NodeId};
use weave_core::node::NodeState;

/// The jobs out, and what the scheduler remembers between calls.
pub struct Flight {
    tx: Sender<Job>,
    rx: Receiver<Job>,
    /// Jobs computing now, by node.
    running: HashMap<NodeId, String>,
    /// Nodes whose last background run failed: not started again until an
    /// edit ([`Flight::edited`]).
    failed: HashSet<NodeId>,
    /// Nodes asked to run once ([`Flight::run`]): they start even if manual
    /// or failed.
    forced: HashSet<NodeId>,
}

impl Default for Flight {
    fn default() -> Self {
        let (tx, rx) = channel();
        Flight { tx, rx, running: HashMap::new(), failed: HashSet::new(), forced: HashSet::new() }
    }
}

/// What one [`Flight::step`] did.
#[derive(Debug, Default)]
pub struct Step {
    /// The uids whose jobs started.
    pub started: Vec<String>,
    /// The uids whose jobs finished and were applied.
    pub finished: Vec<String>,
}

impl Flight {
    /// Whether any job is out.
    pub fn busy(&self) -> bool {
        !self.running.is_empty()
    }

    /// The uids computing now.
    pub fn running(&self) -> Vec<String> {
        let mut uids: Vec<String> = self.running.values().cloned().collect();
        uids.sort();
        uids
    }

    /// Whether *id* failed in the background and waits for an edit (or a
    /// [`Flight::run`]) before it runs again.
    pub fn waits(&self, id: NodeId) -> bool {
        self.failed.contains(&id)
    }

    /// The document changed: nodes that failed may run again.
    pub fn edited(&mut self) {
        self.failed.clear();
    }

    /// Run *id* once at the next [`Flight::step`], manual or failed too, as
    /// `node.trigger` does but in the background. It and what is below it
    /// turn dirty, so the nodes below follow by themselves; a run out now
    /// is cancelled and started again.
    pub fn run(&mut self, eng: &mut Engine, id: NodeId) {
        eng.set_dirty(id);
        self.forced.insert(id);
    }

    /// Apply the finished jobs, cancel the stale ones, start what is
    /// ready (see the module docs).
    pub fn step(&mut self, eng: &mut Engine) -> Step {
        let mut out = Step { finished: self.collect(eng), ..Step::default() };
        for &id in self.running.keys() {
            if eng.wants_rerun(id).unwrap_or(false) {
                let _ = eng.cancel(id);
            }
        }
        // A node removed or disabled since it was asked to run never starts.
        self.forced.retain(|&id| eng.state(id).is_ok_and(|s| s != NodeState::Disabled));
        for id in self.ready(eng) {
            let Ok(Some(mut job)) = eng.prepare(id) else { continue };
            self.forced.remove(&id);
            let Ok(uid) = eng.uid(id).map(str::to_string) else { continue };
            self.running.insert(id, uid.clone());
            out.started.push(uid);
            let tx = self.tx.clone();
            weave_core::budget::pool().spawn(move || {
                job.run();
                // The receiver is gone only with the server.
                let _ = tx.send(job);
            });
        }
        out
    }

    /// Apply the jobs that have finished; nothing new starts. To wait for
    /// every job, call it until [`Flight::busy`] is false, pausing between
    /// calls without holding the engine (a job may need what the engine's
    /// holder holds: a Python kernel needs the GIL).
    pub fn collect(&mut self, eng: &mut Engine) -> Vec<String> {
        let mut finished = Vec::new();
        while let Ok(job) = self.rx.try_recv() {
            finished.extend(self.apply(eng, job));
        }
        finished
    }

    /// Forget every job and failure (the graph was replaced). Jobs still
    /// out are dropped when they come back.
    pub fn reset(&mut self) {
        let (tx, rx) = channel();
        *self = Flight { tx, rx, running: HashMap::new(), failed: HashSet::new(), forced: HashSet::new() };
    }

    fn apply(&mut self, eng: &mut Engine, job: Job) -> Option<String> {
        let id = job.node();
        let uid = self.running.remove(&id)?;
        // Edited while it ran: its result is stale and it runs again, so a
        // failure (a cancelled kernel's, say) is not one to remember.
        let stale = eng.wants_rerun(id).unwrap_or(false);
        eng.finish(job);
        if !stale && eng.state(id).ok() == Some(NodeState::Error) {
            self.failed.insert(id);
        }
        Some(uid)
    }

    /// The nodes to start now: dirty, not disabled, not computing, not
    /// manual and not failed unless asked to run, and with no node above
    /// them still to run or running. A cycle starts nothing
    /// (`graph.evaluate` runs it).
    fn ready(&self, eng: &Engine) -> Vec<NodeId> {
        let ids = eng.node_ids();
        let to_run = |id: NodeId| {
            eng.is_dirty(id).unwrap_or(false)
                && eng.state(id).ok() != Some(NodeState::Disabled)
                && (self.forced.contains(&id)
                    || (!eng.is_manual(id).unwrap_or(true) && !self.failed.contains(&id)))
        };
        // Everything below a node that is still to run, or running, waits.
        let mut waiting: HashSet<NodeId> = HashSet::new();
        let mut stack: Vec<NodeId> = Vec::new();
        for &id in &ids {
            if to_run(id) || self.running.contains_key(&id) {
                stack.extend(eng.successors(id));
            }
        }
        while let Some(id) = stack.pop() {
            if waiting.insert(id) {
                stack.extend(eng.successors(id));
            }
        }
        ids.into_iter()
            .filter(|&id| {
                to_run(id) && !self.running.contains_key(&id) && !eng.is_computing(id).unwrap_or(true)
                    && !waiting.contains(&id)
            })
            .collect()
    }
}

/// `graph.start`'s answer.
pub fn report(step: &Step, flight: &Flight) -> J {
    json!({"started": step.started, "finished": step.finished, "running": flight.running()})
}
