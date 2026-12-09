// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Stream-safe live channels (`09` §A6, W6.1).
//!
//! A run reports what it is doing mid-compute -- `display`, `progress`,
//! `stream`, and a detached run's ending -- through the `Sender<LiveFrame>`
//! that [`Engine::prepare_live`](weave_core::engine::Engine::prepare_live)
//! attaches to its [`Context`](weave_core::node::Context). That sender has two
//! demands on it that no plain queue meets:
//!
//! * **It never blocks a kernel thread.** A kernel's thread is a compute
//!   thread of the engine's pool, so a full queue must never park it: a
//!   blocking `sync_channel` would stall (or deadlock) the very worker that
//!   would drain it. `mpsc::Sender::send` never waits, so the producer's side
//!   stays exactly that.
//! * **It never grows without bound.** An unbounded queue is a memory leak
//!   with extra steps: a kernel that streams a language model's tokens into a
//!   window that is minimized, or a progress bar ticked in a loop, fills it
//!   for as long as nobody drains.
//!
//! [`LiveChannel`] is the thing between the two: the producer's `send` hands
//! each frame to a **coalescer thread** that drains it at once and merges it
//! into a bounded mailbox, so what is *retained* is bounded by the rules below
//! and not by how fast a host happens to tick.
//!
//! ## The merge rules: one ordered queue, coalesced only where adjacent
//!
//! What a drain hands back is **in the order the runs sent it**: a `progress`
//! tick that came after a stream's last chunk is applied after it, and a
//! display that says `done` cannot jump ahead of the data it refers to.
//! Order holds across kinds *and* across nodes, so two upstream nodes
//! streaming into one reader stay interleaved as they produced instead of
//! being regrouped node by node.
//!
//! Merging therefore only ever joins **adjacent** items that *replace*
//! something -- two items of the same kind for the same run with nothing else
//! between them:
//!
//! * `display` -- **latest wins** per control name, for consecutive displays
//!   of the same `(node, run_gen, name)`. A display *replaces* what it shows,
//!   so only the newest value is worth keeping.
//! * `progress` -- **latest wins** for consecutive `(node, run_gen)` progress
//!   ticks: a percentage is a position, not an event.
//! * `stream` -- **appended**, in the order it was sent, for consecutive
//!   chunks of one `(node, run_gen, port)`. A stream chunk is a piece of a
//!   sequence (`weave-stdlib/tests/display_stream.rs` checks a chat display
//!   grows chunk by chunk), so dropping or reordering one changes what a
//!   person reads. Anything else arriving in between starts a new item: the
//!   interleaving a run produced is what a host sees.
//! * an ending (`LiveEffect::Complete`) -- **never coalesced away**: at most
//!   one is kept per run, because a second ending for the same run has nothing
//!   left to apply. An ending is not a position in the queue: it is applied
//!   after the updates of every run in the batch ([`Batch::endings`]).
//!
//! ## The stream cap is soft, and truncation is reported out of band
//!
//! Each `(node, run_gen, port)` retains at most [`DEFAULT_STREAM_CAP`] bytes
//! ([`LiveChannel::with_cap`] for a host that streams audio or a log). The cap
//! is **soft**: a port that is holding nothing always admits the chunk it is
//! given, however large. Array and frame streams routinely carry more than a
//! megabyte in one value -- an image tile, a spectrum, a waveform -- and a
//! host that drains promptly sees it whole. A port that is *already* holding
//! something admits a chunk only while it fits, so an undrained backlog still
//! stops at the cap.
//!
//! Past the cap a chunk is dropped and counted **out of band**:
//! [`Batch::truncations`] names the `(node, run_gen, port)` and exactly how
//! many chunks it lost. A port's own values are never touched to say so. A
//! truncation marker appended to the stream would hand an `f64` sample, an
//! array or a frame a string it cannot be, which fails type conversion in the
//! panel or in a downstream reader that `forward_stream` feeds.
//!
//! ## Undrained output above the cap is lost for good
//!
//! The cap bounds what is *retained*, not what a host eventually reads: a run
//! that streams more than the cap while nobody drains -- a minimised window, a
//! paused UI, a panel that only reads at the end -- loses the excess
//! permanently. The backlog a host may catch up on is the cap, not the run's
//! whole output, and a host that records a stream must drain as it goes.
//!
//! ## Nothing sent before a drain is missed
//!
//! A host drains a finished job only once the job's own frame is back, and it
//! applies the job's trailing live frames *before* `Engine::finish` -- after
//! that the node no longer computes and `apply_live` refuses them. The
//! producer's sends to the live channel happen before its send of the job, so
//! a drained job implies its frames are already queued; with a coalescer in
//! between, "queued" is not yet "merged". [`LiveChannel::take`] therefore
//! first waits for a **barrier**: it sends a control frame of its own and waits
//! (bounded) until the coalescer has merged everything ahead of it. That is
//! exact -- a standard channel appends in send order -- and it costs a
//! mutex-and-condvar hand-off per drain, not per frame.
//!
//! ## What stays unbounded
//!
//! The hand-off itself: `std::sync::mpsc::Sender` is the producer-facing type
//! `weave-core`'s API takes, and it has no bounded sibling of the same shape,
//! so a burst can queue frames until the coalescer reaches them. That queue is
//! drained continuously by a thread that does nothing else (it is not the
//! host's tick that drains it), so it holds a burst's tail, not a session's
//! worth of updates, and every frame in it is merged -- bounded by the caps
//! above -- as soon as it is reached.

use std::collections::{HashSet, VecDeque};
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use indexmap::IndexMap;
use weave_core::engine::NodeId;
use weave_core::node::{LiveEffect, LiveFrame};
use weave_core::value::Value;

/// How many bytes of stream chunks one `(node, run_gen, port)` may hold before
/// the rest of that port's chunks are dropped: 1 MiB, enough for a long agent
/// answer and far below a leak. A *soft* cap: the first chunk a port is given
/// is always admitted, whatever its size (see the module docs).
pub const DEFAULT_STREAM_CAP: usize = 1024 * 1024;

/// How long [`LiveChannel::flush`] waits for the coalescer to make *any*
/// progress: a thread that has stopped costs a tick, never a hung window, and
/// one that is merely behind a burst is always waited for.
const FLUSH_BOUND: Duration = Duration::from_millis(250);

/// The node id the mailbox's own control frames carry. No graph hands it out:
/// ids ascend from `0` and a tombstoned slot is never reused, so `u32::MAX`
/// would take four billion nodes to reach.
const BARRIER_NODE: u32 = u32::MAX;

/// How many bytes *value* is worth in a bounded buffer.
///
/// An estimate, not an allocation count: it is what decides whether a stream
/// port is over its cap. A [`Value::Opaque`] is a host object the core only
/// points at, so it counts as the pointer it is.
pub fn value_bytes(value: &Value) -> usize {
    match value {
        Value::None => 0,
        Value::Bool(_) => 1,
        Value::Int(_) | Value::Float(_) => 8,
        Value::Str(text) => text.len(),
        Value::Bytes(bytes) => bytes.len(),
        Value::List(items) => items.iter().map(value_bytes).sum(),
        Value::Map(map) => map.iter().map(|(name, item)| name.len() + value_bytes(item)).sum(),
        Value::Array(array) => array.nbytes(),
        Value::Opaque(_) => std::mem::size_of::<usize>(),
    }
}

/// Chunks one port's cap refused, out of band: which port lost data and how
/// much, without a marker inside the port's own values.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StreamTruncation {
    /// The node that streamed.
    pub node: NodeId,
    /// Which run of it: frames of any other generation are stale.
    pub run_gen: u64,
    /// The port on it.
    pub port: String,
    /// Chunks this port's cap refused since the last drain.
    pub dropped: u64,
}

impl fmt::Display for StreamTruncation {
    /// The one-line warning a host logs: structured data, so a reader can
    /// still tell which port lost how many chunks.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "node {} run {} port {:?}: {} stream chunk(s) dropped, the buffer hit its cap \
             before a host drained it",
            self.node.0, self.run_gen, self.port, self.dropped
        )
    }
}

/// What one [`LiveChannel::take`] drained: the runs' updates in the exact
/// order they were sent, the chunks the caps refused, and the runs' endings,
/// which apply after the updates.
#[derive(Clone, Debug, Default)]
pub struct Batch {
    /// Every `display`, `progress` and `stream` frame a run reported, in the
    /// order it was sent -- across kinds and across nodes.
    pub updates: Vec<LiveFrame>,
    /// Chunks a port's cap refused, per port: never injected into the data.
    pub truncations: Vec<StreamTruncation>,
    /// The runs' endings, which apply after the updates.
    pub endings: Vec<LiveFrame>,
}

impl Batch {
    /// Whether the batch holds nothing at all.
    pub fn is_empty(&self) -> bool {
        self.updates.is_empty() && self.truncations.is_empty() && self.endings.is_empty()
    }

    /// How many stream chunks the batch carries.
    pub fn streams(&self) -> usize {
        self.updates.iter().filter(|frame| matches!(frame.effect, LiveEffect::Stream { .. })).count()
    }

    /// How many chunks the caps refused, over every port.
    pub fn dropped(&self) -> u64 {
        self.truncations.iter().map(|truncation| truncation.dropped).sum()
    }
}

/// What a [`LiveChannel`] is holding now: the numbers a stress test (or a
/// diagnostics panel) reads to see that a flood stays bounded.
#[derive(Clone, Copy, Debug, Default)]
pub struct Stats {
    /// Frames the coalescer has merged (every non-control frame it received).
    pub received: u64,
    /// Stream chunks the caps refused since the last drain.
    pub dropped: u64,
    /// Stream bytes retained now: never more than [`Stats::cap`] per port, plus
    /// at most the one chunk a port's soft cap always admits.
    pub stream_bytes: usize,
    /// Runs with something waiting to be taken.
    pub pending: usize,
    /// Endings waiting to be taken.
    pub endings: usize,
    /// The per-port byte cap in force.
    pub cap: usize,
}

/// What one port holds now, for its cap.
#[derive(Default)]
struct Held {
    /// Bytes retained for the port, over every item still in the queue.
    bytes: usize,
    /// Chunks retained for it: `0` is the port the soft cap always admits to.
    chunks: usize,
    /// Chunks the cap refused since the last drain.
    dropped: u64,
}

/// One entry in the mailbox's ordered queue: a coalesced display, a coalesced
/// progress, or the consecutive chunks of one port.
enum Item {
    Display { node: NodeId, run_gen: u64, name: String, value: Value },
    Progress { node: NodeId, run_gen: u64, percent: i32 },
    Stream { node: NodeId, run_gen: u64, port: String, chunks: Vec<Value> },
}

impl Item {
    /// The run this item belongs to.
    fn run(&self) -> (NodeId, u64) {
        match self {
            Item::Display { node, run_gen, .. }
            | Item::Progress { node, run_gen, .. }
            | Item::Stream { node, run_gen, .. } => (*node, *run_gen),
        }
    }
}

/// What the coalescer has merged and what a drain has not taken yet.
#[derive(Default)]
struct State {
    /// Everything waiting, in the order the runs sent it.
    queue: VecDeque<Item>,
    endings: Vec<LiveFrame>,
    /// What each port holds, for the caps: by run, then by port.
    held: IndexMap<(NodeId, u64), IndexMap<String, Held>>,
    received: u64,
    /// Barriers a flush has asked for, and the ones the coalescer reached.
    asked: u64,
    merged: u64,
}

impl State {
    fn is_empty(&self) -> bool {
        self.queue.is_empty() && self.endings.is_empty() && self.held.is_empty()
    }

    /// The port's budget, made on first use.
    fn port(&mut self, node: NodeId, run_gen: u64, port: &str) -> &mut Held {
        self.held.entry((node, run_gen)).or_default().entry(port.to_owned()).or_default()
    }
}

/// The mailbox the coalescer and its drainers share.
struct Inner {
    cap: usize,
    state: Mutex<State>,
    /// Signalled when a drainer may have something: a frame arrived into an
    /// empty mailbox, a barrier was reached, or a frame was merged while a
    /// flush waits (which is how that wait sees progress).
    ready: Condvar,
    /// Where the coalescer reads. `None` once it has taken it (and again when
    /// it could not start, in which case a drain reads it inline).
    raw: Mutex<Option<Receiver<LiveFrame>>>,
    /// Whether a coalescer thread owns `raw`.
    coalescer: AtomicBool,
}

impl Inner {
    /// Take one frame's worth of work: merge it, or count a barrier.
    fn accept(&self, frame: LiveFrame) {
        let mut state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if frame.node.0 == BARRIER_NODE {
            state.merged += 1;
            drop(state);
            self.ready.notify_all();
            return;
        }
        let was_empty = state.is_empty();
        // A flush waiting on its barrier reads this merge as progress, so it
        // is woken for it (`State::asked` past `State::merged` is "a flush is
        // pending").
        let flushing = state.asked > state.merged;
        state.received += 1;
        self.merge(&mut state, frame);
        drop(state);
        if was_empty || flushing {
            self.ready.notify_all();
        }
    }

    /// Merge one frame: append it in send order, joining the queue's last item
    /// only when that item is the same kind of update for the same thing (see
    /// the module docs).
    fn merge(&self, state: &mut State, frame: LiveFrame) {
        let (node, run_gen) = (frame.node, frame.run_gen);
        match frame.effect {
            LiveEffect::Complete(outcome) => {
                // One ending per run: the second has nothing left to apply.
                state.endings.retain(|held| held.node != node || held.run_gen != run_gen);
                state.endings.push(LiveFrame { node, run_gen, effect: LiveEffect::Complete(outcome) });
            }
            LiveEffect::Display { name, value } => {
                // A display replaces what it shows, so an adjacent display of
                // the same control keeps the queue's position and takes the
                // newest value.
                if let Some(Item::Display {
                    node: held_node,
                    run_gen: held_run,
                    name: held_name,
                    value: held_value,
                }) = state.queue.back_mut()
                {
                    if *held_node == node && *held_run == run_gen && *held_name == name {
                        *held_value = value;
                        return;
                    }
                }
                state.queue.push_back(Item::Display { node, run_gen, name, value });
            }
            LiveEffect::Progress { percent } => {
                // A percentage is a position, not an event: adjacent ticks of
                // one run keep the first one's place and the last one's value.
                if let Some(Item::Progress { node: held_node, run_gen: held_run, percent: held_percent }) =
                    state.queue.back_mut()
                {
                    if *held_node == node && *held_run == run_gen {
                        *held_percent = percent;
                        return;
                    }
                }
                state.queue.push_back(Item::Progress { node, run_gen, percent });
            }
            LiveEffect::Stream { port, value } => self.push_chunk(state, node, run_gen, port, value),
        }
    }

    /// Admit one stream chunk under the port's soft cap, then append it to the
    /// queue's last item when that item is the same port's chunks.
    fn push_chunk(&self, state: &mut State, node: NodeId, run_gen: u64, port: String, value: Value) {
        let bytes = value_bytes(&value);
        // A port holding nothing takes what it is given, so a single chunk
        // larger than the cap -- an image tile, a frame, a spectrum -- is never
        // lost to the bound meant for an undrained backlog.
        let admitted = {
            let held = state.port(node, run_gen, &port);
            if held.chunks == 0 || held.bytes + bytes <= self.cap {
                held.bytes += bytes;
                held.chunks += 1;
                true
            } else {
                held.dropped += 1;
                false
            }
        };
        if !admitted {
            return;
        }
        // Consecutive chunks of one port gather into one item: a burst stays
        // one entry per port per interruption, in the order it was sent.
        if let Some(Item::Stream { node: held_node, run_gen: held_run, port: held_port, chunks }) =
            state.queue.back_mut()
        {
            if *held_node == node && *held_run == run_gen && *held_port == port {
                chunks.push(value);
                return;
            }
        }
        state.queue.push_back(Item::Stream { node, run_gen, port, chunks: vec![value] });
    }

    /// The coalescer's whole life: drain the hand-off until every sender is
    /// gone (the [`LiveChannel`] dropping is what ends it).
    fn coalesce(&self) {
        let raw = self.raw.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).take();
        let Some(raw) = raw else { return };
        while let Ok(frame) = raw.recv() {
            self.accept(frame);
        }
    }

    /// Merge what the hand-off holds, for a channel whose coalescer could not
    /// start: the same rules, applied on the draining thread instead.
    fn drain_inline(&self) {
        if self.coalescer.load(Ordering::Acquire) {
            return;
        }
        let queued: Vec<LiveFrame> = {
            let raw = self.raw.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            match raw.as_ref() {
                Some(raw) => raw.try_iter().collect(),
                None => return,
            }
        };
        for frame in queued {
            self.accept(frame);
        }
    }
}

/// A run's live channel, made stream-safe: the producer's sender and the
/// bounded mailbox a host drains.
///
/// ```text
/// kernel thread ──send──► mpsc hand-off ──► coalescer thread ──► bounded mailbox
///              (never blocks)                (merges at once)          │
///                                                              take() ─┘ (a host's tick)
/// ```
///
/// One thread per channel, and the channel is per host session (one for
/// [`Flight`](crate::flight::Flight), one per `drive_graph`), so the cost is
/// one parked thread while nothing streams.
///
/// **One thread drains.** `take`, `take_wait` and `flush` are meant to be
/// called from the host's own thread (a window's tick, the compiled driver's
/// loop); the barrier a flush waits for is exact for one drainer, and any
/// number of producers may still send.
pub struct LiveChannel {
    /// The producer's handle, and the one that keeps the coalescer alive: a
    /// channel with no sender of its own would go quiet the moment the runs
    /// did, and a later run's frames would have nowhere to be merged.
    sender: Sender<LiveFrame>,
    inner: Arc<Inner>,
}

impl Default for LiveChannel {
    fn default() -> Self {
        LiveChannel::new()
    }
}

impl LiveChannel {
    /// A channel whose ports hold [`DEFAULT_STREAM_CAP`] bytes each.
    pub fn new() -> Self {
        LiveChannel::with_cap(DEFAULT_STREAM_CAP)
    }

    /// A channel whose stream ports hold `cap` bytes each (a host that streams
    /// audio or a log wants its own bound). The cap is soft: a port that is
    /// holding nothing always admits the chunk it is given, however large.
    pub fn with_cap(cap: usize) -> Self {
        let (sender, receiver) = mpsc::channel();
        let inner = Arc::new(Inner {
            cap,
            state: Mutex::new(State::default()),
            ready: Condvar::new(),
            raw: Mutex::new(Some(receiver)),
            coalescer: AtomicBool::new(false),
        });
        // Claimed before the thread runs, so a flush in that window waits for
        // the barrier instead of reading an empty hand-off inline.
        inner.coalescer.store(true, Ordering::Release);
        let owned = Arc::clone(&inner);
        let spawned = std::thread::Builder::new().name("weave-live-coalescer".to_string()).spawn(move || {
            owned.coalesce();
        });
        if spawned.is_err() {
            // No thread: a drain merges the hand-off itself (never blocking a
            // kernel -- the producer only ever sends).
            inner.coalescer.store(false, Ordering::Release);
        }
        LiveChannel { sender, inner }
    }

    /// The producer's handle: what `Engine::prepare_live` attaches to a job, and
    /// what a detached run's [`LiveHandle`](weave_core::node::LiveHandle)
    /// clones.
    pub fn sender(&self) -> Sender<LiveFrame> {
        self.sender.clone()
    }

    /// Everything the runs have reported since the last call, coalesced and in
    /// the order they sent it.
    ///
    /// Waits, bounded, for the coalescer to reach a barrier first, so a frame
    /// sent before this call is never left for the next one: a job's trailing
    /// frames are applied while the node still computes.
    pub fn take(&self) -> Batch {
        self.flush();
        self.drained()
    }

    /// Wait up to *timeout* for something to take, then take it: what a tick
    /// does while a detached run streams.
    pub fn take_wait(&self, timeout: Duration) -> Option<Batch> {
        let deadline = Instant::now() + timeout;
        let mut state = self.state().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        loop {
            if !state.is_empty() {
                return Some(self.new_batch(&mut state));
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            let (guard, _) =
                self.inner.ready.wait_timeout(state, left).unwrap_or_else(|poisoned| poisoned.into_inner());
            state = guard;
        }
    }

    /// What the channel holds now.
    pub fn stats(&self) -> Stats {
        let state = self.state().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut stream_bytes = 0;
        let mut dropped = 0;
        for ports in state.held.values() {
            for held in ports.values() {
                stream_bytes += held.bytes;
                dropped += held.dropped;
            }
        }
        let runs: HashSet<(NodeId, u64)> = state.queue.iter().map(Item::run).collect();
        Stats {
            received: state.received,
            dropped,
            stream_bytes,
            pending: runs.len(),
            endings: state.endings.len(),
            cap: self.inner.cap,
        }
    }

    /// Wait, bounded, for every frame already sent to be merged. Called by
    /// [`LiveChannel::take`]; a host that wants to read [`LiveChannel::stats`]
    /// at a precise moment can call it first.
    pub fn flush(&self) {
        if !self.inner.coalescer.load(Ordering::Acquire) {
            self.inner.drain_inline();
            return;
        }
        let target = {
            let mut state = self.state().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            state.asked += 1;
            state.asked
        };
        if self.sender.send(barrier()).is_err() {
            return;
        }
        // A coalescer that is behind is still waited for -- merging a flood of
        // a hundred thousand frames takes a moment -- so the bound is on
        // *progress*, not on the whole wait: only a coalescer that has merged
        // nothing at all for this long is treated as gone.
        let mut state = self.state().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut seen = (state.merged, state.received);
        let mut deadline = Instant::now() + FLUSH_BOUND;
        while state.merged < target {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return;
            }
            let (guard, _) =
                self.inner.ready.wait_timeout(state, left).unwrap_or_else(|poisoned| poisoned.into_inner());
            state = guard;
            if (state.merged, state.received) != seen {
                seen = (state.merged, state.received);
                deadline = Instant::now() + FLUSH_BOUND;
            }
        }
    }

    fn state(&self) -> &Mutex<State> {
        &self.inner.state
    }

    fn drained(&self) -> Batch {
        self.inner.drain_inline();
        let mut state = self.state().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        self.new_batch(&mut state)
    }

    /// Take the mailbox's contents; *state* is left empty.
    fn new_batch(&self, state: &mut State) -> Batch {
        let mut batch = Batch::default();
        for item in std::mem::take(&mut state.queue) {
            match item {
                Item::Display { node, run_gen, name, value } => batch.updates.push(LiveFrame {
                    node,
                    run_gen,
                    effect: LiveEffect::Display { name, value },
                }),
                Item::Progress { node, run_gen, percent } => {
                    batch.updates.push(LiveFrame { node, run_gen, effect: LiveEffect::Progress { percent } })
                }
                // A port's consecutive chunks go back out one frame each, in
                // the order they were sent.
                Item::Stream { node, run_gen, port, chunks } => {
                    for value in chunks {
                        batch.updates.push(LiveFrame {
                            node,
                            run_gen,
                            effect: LiveEffect::Stream { port: port.clone(), value },
                        });
                    }
                }
            }
        }
        for ((node, run_gen), ports) in std::mem::take(&mut state.held) {
            for (port, held) in ports {
                if held.dropped > 0 {
                    batch.truncations.push(StreamTruncation { node, run_gen, port, dropped: held.dropped });
                }
            }
        }
        // Sorted, so two drains of the same floods report the same list.
        batch.truncations.sort_by(|a, b| {
            (a.node.0, a.run_gen, a.port.as_str()).cmp(&(b.node.0, b.run_gen, b.port.as_str()))
        });
        batch.endings = std::mem::take(&mut state.endings);
        batch
    }
}

/// The control frame a flush sends: recognised by the coalescer by its node,
/// never merged, never seen by the engine.
fn barrier() -> LiveFrame {
    LiveFrame { node: NodeId(BARRIER_NODE), run_gen: 0, effect: LiveEffect::Progress { percent: 0 } }
}
