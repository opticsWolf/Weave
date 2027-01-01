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
//!
//! **Detached runs** (`SILK_RUST_PLAN.md` §15.3): a kernel may hand its work
//! to a run elsewhere and return `KernelOutput::Detached { token }` at once.
//! That job leaves `Flight::running` and moves to `Flight::detached`, so
//! the compute pool is free and [`Flight::busy`] -- what `collect`,
//! `graph.evaluate`, a button and a load wait on -- does not count it. The
//! node still shows as computing, its downstream still wait, and its live
//! frames (`display`, `progress`, `stream`) drain as a job's do. When the
//! task sends the run's ending (`LiveEffect::Complete`), `Flight` applies it
//! on its next tick (`Engine::finish_detached`), checked against `run_gen`,
//! so an ending from a run the node no longer owns is dropped.
//!
//! **The live channel is stream-safe** (`09` §A6, W6.1). A run's `display`,
//! `progress` and `stream` frames go to a [`LiveChannel`]: a non-blocking
//! `mpsc` hand-off into a bounded mailbox that keeps one ordered queue of
//! them, holds one item per replace-semantics key (a display name, a run's
//! progress) with the newest value at its latest place, appends each port's
//! stream chunks in order under a soft byte cap, and never waits on a host to
//! drain it. A tick takes one batch and applies it in the order the runs sent
//! it -- across kinds and across nodes -- so a "done" display never overtakes
//! the chunks it refers to. A chunk a cap refused is reported out of band
//! ([`StreamTruncation`]), never as a marker inside a port's own values.
//! Nothing a job sent before it finished is left behind for a later tick (see
//! [`LiveChannel::take`]).

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{Receiver, Sender, channel};

use indexmap::IndexMap;
use serde_json::{Value as J, json};
use weave_core::engine::{Engine, Job, NodeId};
use weave_core::node::{LiveEffect, LiveFrame, NodeState};
use weave_core::value::Value;

use crate::live_channel::{LiveChannel, StreamTruncation};

#[derive(Clone, Debug)]
struct RunningJob {
    uid: String,
    run_gen: u64,
}

/// A run a node's kernel started elsewhere (`KernelOutput::Detached`) and
/// that has not ended yet: no compute-pool job, so nothing here holds a
/// thread while it waits.
#[derive(Clone, Debug)]
struct DetachedJob {
    uid: String,
    run_gen: u64,
    token: String,
}

/// How long a blocking evaluation waits for the detached runs above the
/// node it asks for before it names them and gives up (see
/// `Flight::detached_above`).
pub const DETACHED_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// Coalesced live updates drained from running jobs during one [`Flight`] tick.
#[derive(Clone, Debug)]
pub struct LiveUpdate {
    pub uid: String,
    pub run_gen: u64,
    /// Every display, progress tick and stream chunk the run reported, in the
    /// exact order it sent them: what the tick applied, so a host replays the
    /// interleaving the run produced.
    pub items: Vec<LiveEffect>,
    /// The latest value per display control, in the order the names first
    /// appeared: a view of [`LiveUpdate::items`] for a host that only shows
    /// the values.
    pub displays: IndexMap<String, Value>,
    /// The last percentage the run reported, if it reported one (a view of
    /// [`LiveUpdate::items`]).
    pub progress: Option<i32>,
    /// Each port's stream chunks, in the order the run sent them (a view of
    /// [`LiveUpdate::items`]). A port that lost chunks to its cap still holds
    /// only its own values: the loss is named in
    /// [`LiveUpdate::truncations`].
    pub streams: Vec<(String, Value)>,
    /// Chunks the port caps refused, out of band: what the run's streams do
    /// not say themselves, so a typed port (`f64` samples, arrays, frames)
    /// never carries a string that reports a truncation.
    pub truncations: Vec<StreamTruncation>,
}

impl LiveUpdate {
    fn new(uid: String, run_gen: u64) -> Self {
        LiveUpdate {
            uid,
            run_gen,
            items: Vec::new(),
            displays: IndexMap::new(),
            progress: None,
            streams: Vec::new(),
            truncations: Vec::new(),
        }
    }

    /// How many chunks the caps refused for this run.
    pub fn dropped(&self) -> u64 {
        self.truncations.iter().map(|truncation| truncation.dropped).sum()
    }
}

/// The jobs out, and what the scheduler remembers between calls.
pub struct Flight {
    tx: Sender<Job>,
    rx: Receiver<Job>,
    /// The runs' live frames: coalesced, bounded, and drained once a tick.
    live: LiveChannel,
    /// Jobs computing now, by node.
    running: HashMap<NodeId, RunningJob>,
    /// Runs computing elsewhere, by node: the pool is free while they last.
    detached: HashMap<NodeId, DetachedJob>,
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
        Flight {
            tx,
            rx,
            live: LiveChannel::new(),
            running: HashMap::new(),
            detached: HashMap::new(),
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
    /// The uids whose jobs finished and were applied, and those whose
    /// detached runs ended and were applied.
    pub finished: Vec<String>,
    /// Coalesced mid-compute updates drained before applying finished jobs.
    pub live: Vec<LiveUpdate>,
}

impl Flight {
    /// Whether any job is out.
    pub fn busy(&self) -> bool {
        !self.running.is_empty()
    }

    /// The uids computing now on the pool.
    pub fn running(&self) -> Vec<String> {
        let mut uids: Vec<String> = self.running.values().map(|r| r.uid.clone()).collect();
        uids.sort();
        uids
    }

    /// Whether the node's last job handed its work to a run elsewhere
    /// (`KernelOutput::Detached`) that has not ended yet.
    pub fn is_detached(&self, id: NodeId) -> bool {
        self.detached.contains_key(&id)
    }

    /// The uids running detached now (they hold no compute thread).
    pub fn detached_running(&self) -> Vec<String> {
        let mut uids: Vec<String> = self.detached.values().map(|d| d.uid.clone()).collect();
        uids.sort();
        uids
    }

    pub(crate) fn has_live_work(&self) -> bool {
        self.busy() || !self.detached.is_empty()
    }

    /// The detached run's token, for a host that shows it or logs it.
    pub fn detached_token(&self, id: NodeId) -> Option<&str> {
        self.detached.get(&id).map(|d| d.token.as_str())
    }

    /// The detached runs a blocking evaluation of *id* must wait for: the
    /// node's own run, if it has one, and every run above it (transitively),
    /// because their outputs are not there yet. The uids come back so the
    /// caller can name them when it gives up waiting.
    pub fn detached_above(&self, eng: &Engine, id: NodeId) -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        let mut seen: HashSet<NodeId> = HashSet::new();
        let mut stack: Vec<NodeId> = vec![id];
        while let Some(node) = stack.pop() {
            if !seen.insert(node) {
                continue;
            }
            if let Some(run) = self.detached.get(&node) {
                names.push(run.uid.clone());
            } else {
                stack.extend(eng.graph().predecessors(node));
            }
        }
        names.sort();
        names.dedup();
        names
    }

    /// Stop the node's detached run (`Engine::cancel_detached`, which calls
    /// the kernel's hook) and forget it here. `false` when none was out.
    pub fn cancel_detached(&mut self, eng: &mut Engine, id: NodeId) -> bool {
        let stopped = eng.cancel_detached(id).unwrap_or(false);
        self.detached.remove(&id);
        stopped
    }

    /// Stop every detached run; how many were stopped.
    pub fn cancel_all_detached(&mut self, eng: &mut Engine) -> usize {
        let ids: Vec<NodeId> = self.detached.keys().copied().collect();
        let mut stopped = 0;
        for id in ids {
            stopped += usize::from(self.cancel_detached(eng, id));
        }
        // A run the engine owns but this flight lost track of goes too.
        stopped + eng.cancel_all_detached()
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
        // What a finished node wakes (a `done` wired to the next node's `run`)
        // starts below, in the background too.
        eng.defer_runs(true);
        let (finished, live) = self.collect_with_live(eng);
        for id in eng.defer_runs(false) {
            self.run(eng, id);
        }
        let mut out = Step { finished, live, ..Step::default() };
        for &id in self.running.keys() {
            if eng.node(id).map(|n| n.wants_rerun()).unwrap_or(false) {
                let _ = eng.node(id).map(|n| n.cancel());
            }
        }
        // A node removed or disabled since it was asked to run never starts.
        self.forced.retain(|&id| eng.node(id).map(|n| n.state()).is_ok_and(|s| s != NodeState::Disabled));
        for id in self.ready(eng) {
            let Ok(uid) = eng.node(id).map(|n| n.uid()).map(str::to_string) else { continue };
            let Ok(Some(mut job)) = eng.prepare_live(id, self.live.sender()) else { continue };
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

    /// The run out for *id*, on the pool or elsewhere.
    fn active(&self, id: NodeId) -> Option<(String, u64)> {
        if let Some(run) = self.running.get(&id) {
            return Some((run.uid.clone(), run.run_gen));
        }
        self.detached.get(&id).map(|run| (run.uid.clone(), run.run_gen))
    }

    /// Drain the live frames of the runs out -- pool jobs and detached runs
    /// alike -- as the coalesced batch the channel holds (see
    /// [`LiveChannel`]: one queue in send order, one item per display name and
    /// per run's progress holding the newest value, each port's chunks in order
    /// under a soft byte cap).
    ///
    /// The frames are applied **in the order the runs sent them**, across
    /// kinds and across nodes, so a run's "done" display cannot overtake the
    /// chunks it refers to (`LiveEffect` frames are handed to
    /// `Engine::apply_live` one at a time, in batch order). What a batch may
    /// still be dropped for is decided here, once per run, exactly as one
    /// frame at a time used to be: a run the node no longer owns, a node
    /// edited while it ran, or a node that stopped computing. Truncations a
    /// cap reported come back with the run they belong to instead of inside
    /// its streams.
    ///
    /// A run's ending (`LiveEffect::Complete`) is handed back for
    /// [`Flight::apply_completion`], applied after the finished jobs are in: a
    /// run that ends before the job that detached it came back is still
    /// applied in the same tick.
    fn drain_live(&mut self, eng: &mut Engine) -> (Vec<LiveUpdate>, Vec<LiveFrame>) {
        let batch = self.live.take();
        let mut out: Vec<LiveUpdate> = Vec::new();
        // Where each run's update sits in `out`, and whether its frames may be
        // applied at all: asked once per run, not once per frame.
        let mut slot_of: HashMap<(NodeId, u64), usize> = HashMap::new();
        let mut runs: HashMap<(NodeId, u64), Option<String>> = HashMap::new();
        for frame in batch.updates {
            let key = (frame.node, frame.run_gen);
            let Some(uid) =
                runs.entry(key).or_insert_with(|| self.live_run(eng, frame.node, frame.run_gen)).as_deref()
            else {
                continue;
            };
            if !eng.apply_live(&frame).unwrap_or(false) {
                continue;
            }
            let index = match slot_of.get(&key).copied() {
                Some(index) => index,
                None => {
                    let index = out.len();
                    out.push(LiveUpdate::new(uid.to_string(), frame.run_gen));
                    slot_of.insert(key, index);
                    index
                }
            };
            out[index].items.push(frame.effect);
        }
        // A port that lost chunks is reported even when its run has nothing
        // left to apply this tick: an undrained overflow is not silent.
        for truncation in batch.truncations {
            let key = (truncation.node, truncation.run_gen);
            let index = match slot_of.get(&key).copied() {
                Some(index) => index,
                None => {
                    let Some(uid) = self.live_run(eng, truncation.node, truncation.run_gen) else {
                        continue;
                    };
                    let index = out.len();
                    out.push(LiveUpdate::new(uid, truncation.run_gen));
                    slot_of.insert(key, index);
                    index
                }
            };
            out[index].truncations.push(truncation);
        }
        // The views a host shows, derived from what was applied.
        for update in &mut out {
            for effect in &update.items {
                match effect {
                    LiveEffect::Display { name, value } => {
                        update.displays.insert(name.clone(), value.clone());
                    }
                    LiveEffect::Progress { percent } => update.progress = Some(*percent),
                    LiveEffect::Stream { port, value } => {
                        update.streams.push((port.clone(), value.clone()));
                    }
                    LiveEffect::Complete(_) => {}
                }
            }
        }
        (out, batch.endings)
    }

    /// The uid of *node*'s run *run_gen* if its frames may still be applied:
    /// the node must still own that generation and not be waiting to run again
    /// (it was edited while it ran, so its result is stale).
    fn live_run(&self, eng: &Engine, node: NodeId, run_gen: u64) -> Option<String> {
        let (uid, active) = self.active(node)?;
        if active != run_gen || eng.node(node).map(|n| n.wants_rerun()).unwrap_or(true) {
            return None;
        }
        Some(uid)
    }

    /// Apply a detached run's ending: `Engine::finish_detached` drops it when
    /// the node no longer owns that `run_gen`, and takes the run's outputs,
    /// pulses and state when it does. The uid comes back so the tick reports
    /// the node as finished, which is what wakes its downstream.
    fn apply_completion(&mut self, eng: &mut Engine, frame: LiveFrame) -> Option<String> {
        let LiveEffect::Complete(outcome) = frame.effect else { return None };
        let run = self.detached.get(&frame.node)?.clone();
        eng.finish_detached(frame.node, frame.run_gen, *outcome).ok()?;
        self.detached.remove(&frame.node);
        if eng
            .node(frame.node)
            .is_ok_and(|n| n.state() == NodeState::Error && n.last_error().is_some_and(|e| !e.cancelled))
        {
            self.failed.insert(frame.node);
        } else {
            self.recovered(eng, frame.node);
        }
        Some(run.uid)
    }

    /// Collect finished jobs and drain live mid-compute updates while finished
    /// jobs are still registered in `self.running`, so trailing frames emitted
    /// right before `job.run()` returned are never dropped. A detached run's
    /// ending is applied after the jobs are in, so an ending that arrived
    /// before the job that started it never reads a run the node did not own
    /// yet.
    pub fn collect_with_live(&mut self, eng: &mut Engine) -> (Vec<String>, Vec<LiveUpdate>) {
        let mut finished_jobs = Vec::new();
        while let Ok(job) = self.rx.try_recv() {
            finished_jobs.push(job);
        }
        let (live, endings) = self.drain_live(eng);
        let mut finished = Vec::new();
        for job in finished_jobs {
            finished.extend(self.apply(eng, job));
        }
        self.forget_stopped(eng);
        for frame in endings {
            finished.extend(self.apply_completion(eng, frame));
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

    /// Forget the detached runs the engine no longer owns: a node disabled,
    /// deleted or stopped by an edit started nothing this flight waits for,
    /// and no ending is coming for it.
    pub fn forget_stopped(&mut self, eng: &Engine) {
        self.detached.retain(|&id, _| eng.node(id).map(|n| n.is_detached()).unwrap_or(false));
    }

    fn apply(&mut self, eng: &mut Engine, job: Job) -> Option<String> {
        let id = job.node();
        let active = self.running.remove(&id)?;
        // Edited while it ran: its result is stale and it runs again, so a
        // failure (a cancelled kernel's, say) is not one to remember.
        let stale = eng.node(id).map(|n| n.wants_rerun()).unwrap_or(false);
        eng.finish(job);
        // The kernel handed its work to a run elsewhere: no job holds the
        // node any more -- the pool is free -- but the node counts as
        // computing until that run's ending arrives.
        if let Some(run) = eng.node(id).map(|n| n.detached()).ok().flatten() {
            let token = run.token.clone();
            let run_gen = run.run_gen;
            self.detached.insert(id, DetachedJob { uid: active.uid.clone(), run_gen, token });
            return Some(active.uid);
        }
        if !stale
            && eng
                .node(id)
                .is_ok_and(|n| n.state() == NodeState::Error && n.last_error().is_some_and(|e| !e.cancelled))
        {
            self.failed.insert(id);
        } else if !stale {
            self.recovered(eng, id);
        }
        Some(active.uid)
    }

    /// Node *id* ended without an error: it waits for no edit any more, and
    /// neither does what is below it and failed only because it had.
    fn recovered(&mut self, eng: &Engine, id: NodeId) {
        self.failed.remove(&id);
        let mut stack: Vec<NodeId> = eng.graph().successors(id);
        while let Some(below) = stack.pop() {
            let followed = eng.node(below).is_ok_and(|n| n.last_error().is_some_and(|e| e.upstream));
            if followed && self.failed.remove(&below) {
                stack.extend(eng.graph().successors(below));
            }
        }
    }

    /// The nodes to start now: dirty, not disabled, not computing, not
    /// manual and not failed unless asked to run, and with no node above
    /// them still to run or running. A cycle starts nothing
    /// (`graph.evaluate` runs it).
    fn ready(&self, eng: &Engine) -> Vec<NodeId> {
        let ids = eng.graph().node_ids();
        let to_run = |id: NodeId| {
            eng.node(id).map(|n| n.is_dirty()).unwrap_or(false)
                && eng.node(id).map(|n| n.state()).ok() != Some(NodeState::Disabled)
                && (self.forced.contains(&id)
                    || (!eng.node(id).map(|n| n.is_manual()).unwrap_or(true) && !self.failed.contains(&id)))
        };
        // Everything below a node that is still to run, running, or running
        // detached, waits: a detached run's outputs are not there yet.
        let mut waiting: HashSet<NodeId> = HashSet::new();
        let mut stack: Vec<NodeId> = Vec::new();
        for &id in &ids {
            if to_run(id) || self.running.contains_key(&id) || self.detached.contains_key(&id) {
                stack.extend(eng.graph().successors(id));
            }
        }
        while let Some(id) = stack.pop() {
            if waiting.insert(id) {
                stack.extend(eng.graph().successors(id));
            }
        }
        ids.into_iter()
            .filter(|&id| {
                to_run(id)
                    && !self.running.contains_key(&id)
                    && !eng.node(id).map(|n| n.is_computing()).unwrap_or(true)
                    && !waiting.contains(&id)
            })
            .collect()
    }
}

/// `graph.start`'s answer.
pub fn report(step: &Step, flight: &Flight) -> J {
    // Streams the caps refused under this tick's runs, per port: out of band,
    // so a port's own values never carry a string that says a chunk was lost.
    let mut truncated: Vec<J> = Vec::new();
    for update in &step.live {
        for truncation in &update.truncations {
            truncated.push(json!({
                "uid": update.uid,
                "port": truncation.port,
                "dropped": truncation.dropped,
            }));
        }
    }
    json!({
        "started": step.started,
        "finished": step.finished,
        "running": flight.running(),
        // Runs elsewhere: they hold no compute thread and no tick waits.
        "detached": flight.detached_running(),
        // Chunks the port caps refused this tick: a reader that needs every
        // one of them knows the stream it got is short.
        "truncated": truncated,
    })
}
