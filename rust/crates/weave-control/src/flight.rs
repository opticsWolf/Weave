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

use indexmap::IndexMap;
use serde_json::{json, Value as J};
use weave_core::engine::{Engine, Job, NodeId};
use weave_core::node::{LiveEffect, LiveFrame, NodeState};
use weave_core::value::Value;

#[derive(Clone, Debug)]
struct RunningJob {
    uid: String,
    run_gen: u64,
}

/// Coalesced live updates drained from running jobs during one [`Flight`] tick.
#[derive(Clone, Debug)]
pub struct LiveUpdate {
    pub uid: String,
    pub run_gen: u64,
    pub displays: IndexMap<String, Value>,
    pub progress: Option<i32>,
    pub streams: Vec<(String, Value)>,
}

/// The jobs out, and what the scheduler remembers between calls.
pub struct Flight {
    tx: Sender<Job>,
    rx: Receiver<Job>,
    live_tx: Sender<LiveFrame>,
    live_rx: Receiver<LiveFrame>,
    /// Jobs computing now, by node.
    running: HashMap<NodeId, RunningJob>,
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
        let (live_tx, live_rx) = channel();
        Flight {
            tx,
            rx,
            live_tx,
            live_rx,
            running: HashMap::new(),
            failed: HashSet::new(),
            forced: HashSet::new(),
        }
    }
}

/// What one [`Flight::step`] did.
#[derive(Debug, Default)]
pub struct Step {
    /// The uids whose jobs started.
    pub started: Vec<String>,
    /// The uids whose jobs finished and were applied.
    pub finished: Vec<String>,
    /// Coalesced mid-compute updates drained before applying finished jobs.
    pub live: Vec<LiveUpdate>,
}

impl Flight {
    /// Whether any job is out.
    pub fn busy(&self) -> bool {
        !self.running.is_empty()
    }

    /// The uids computing now.
    pub fn running(&self) -> Vec<String> {
        let mut uids: Vec<String> = self.running.values().map(|r| r.uid.clone()).collect();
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
        let (finished, live) = self.collect_with_live(eng);
        let mut out = Step { finished, live, ..Step::default() };
        for &id in self.running.keys() {
            if eng.wants_rerun(id).unwrap_or(false) {
                let _ = eng.cancel(id);
            }
        }
        // A node removed or disabled since it was asked to run never starts.
        self.forced.retain(|&id| eng.state(id).is_ok_and(|s| s != NodeState::Disabled));
        for id in self.ready(eng) {
            let Ok(uid) = eng.uid(id).map(str::to_string) else { continue };
            let Ok(Some(mut job)) = eng.prepare_live(id, self.live_tx.clone()) else { continue };
            self.forced.remove(&id);
            self.running.insert(id, RunningJob { uid: uid.clone(), run_gen: job.run_gen() });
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

    fn drain_live(&mut self, eng: &mut Engine) -> Vec<LiveUpdate> {
        let mut by_node: HashMap<NodeId, usize> = HashMap::new();
        let mut out: Vec<LiveUpdate> = Vec::new();
        while let Ok(frame) = self.live_rx.try_recv() {
            let Some(active) = self.running.get(&frame.node) else { continue };
            if active.run_gen != frame.run_gen || eng.wants_rerun(frame.node).unwrap_or(true) {
                continue;
            }
            if !eng.apply_live(&frame).unwrap_or(false) {
                continue;
            }
            let idx = match by_node.get(&frame.node).copied() {
                Some(i) => i,
                None => {
                    let i = out.len();
                    by_node.insert(frame.node, i);
                    out.push(LiveUpdate {
                        uid: active.uid.clone(),
                        run_gen: active.run_gen,
                        displays: IndexMap::new(),
                        progress: None,
                        streams: Vec::new(),
                    });
                    i
                }
            };
            let entry = &mut out[idx];
            match frame.effect {
                LiveEffect::Display { name, value } => {
                    entry.displays.insert(name, value);
                }
                LiveEffect::Progress { percent } => {
                    entry.progress = Some(percent);
                }
                LiveEffect::Stream { port, value } => {
                    entry.streams.push((port, value));
                }
            }
        }
        out
    }

    /// Collect finished jobs and drain live mid-compute updates while finished
    /// jobs are still registered in `self.running`, so trailing frames emitted
    /// right before `job.run()` returned are never dropped.
    pub fn collect_with_live(&mut self, eng: &mut Engine) -> (Vec<String>, Vec<LiveUpdate>) {
        let mut finished_jobs = Vec::new();
        while let Ok(job) = self.rx.try_recv() {
            finished_jobs.push(job);
        }
        let live = self.drain_live(eng);
        let mut finished = Vec::new();
        for job in finished_jobs {
            finished.extend(self.apply(eng, job));
        }
        (finished, live)
    }

    /// Apply the jobs that have finished; nothing new starts. To wait for
    /// every job, call it until [`Flight::busy`] is false, pausing between
    /// calls without holding the engine (a job may need what the engine's
    /// holder holds: a Python kernel needs the GIL).
    pub fn collect(&mut self, eng: &mut Engine) -> Vec<String> {
        self.collect_with_live(eng).0
    }

    /// Forget every job and failure (the graph was replaced). Jobs still
    /// out are dropped when they come back.
    pub fn reset(&mut self) {
        *self = Flight::default();
    }

    fn apply(&mut self, eng: &mut Engine, job: Job) -> Option<String> {
        let id = job.node();
        let active = self.running.remove(&id)?;
        // Edited while it ran: its result is stale and it runs again, so a
        // failure (a cancelled kernel's, say) is not one to remember.
        let stale = eng.wants_rerun(id).unwrap_or(false);
        eng.finish(job);
        if !stale && eng.state(id).ok() == Some(NodeState::Error) {
            self.failed.insert(id);
        }
        Some(active.uid)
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
