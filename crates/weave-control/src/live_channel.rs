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
//! ## The merge rules
//!
//! Per `(node, run_gen)` -- one run's frames, never mixed with another
//! generation of the same node:
//!
//! * `display` -- **latest wins** per control name. A display *replaces* what
//!   it shows, so only the newest value is worth keeping, in the order the
//!   names first appeared.
//! * `progress` -- **latest wins**: a percentage is a position, not an event.
//! * `stream` -- **appended**, in the order it was sent, per port. A stream
//!   chunk is a piece of a sequence (`weave-stdlib/tests/display_stream.rs`
//!   checks a chat display grows chunk by chunk), so dropping or reordering
//!   one changes what a person reads. A port's buffer is capped
//!   ([`DEFAULT_STREAM_CAP`], or [`LiveChannel::with_cap`]): past the cap the
//!   chunks are dropped and counted, and the run's next drain ends the port
//!   with an explicit truncation marker, so a reader sees that something was
//!   lost instead of a silently shorter stream.
//! * an ending (`LiveEffect::Complete`) -- **never coalesced away**: at most
//!   one is kept per run, because a second ending for the same run has nothing
//!   left to apply.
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

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use indexmap::IndexMap;
use weave_core::engine::NodeId;
use weave_core::node::{LiveEffect, LiveFrame};
use weave_core::value::Value;

/// How many bytes of stream chunks one `(node, run, port)` may hold before the
/// rest of that port's chunks are dropped: 1 MiB, enough for a long agent
/// answer and far below a leak.
pub const DEFAULT_STREAM_CAP: usize = 1024 * 1024;

/// Bytes kept aside so a capped port plus its truncation marker still fit
/// inside the cap (the marker is a fixed sentence, well under this).
const MARKER_ROOM: usize = 192;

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

/// One run's live updates, coalesced: what a host applies, then shows.
#[derive(Clone, Debug)]
pub struct NodeUpdate {
    /// The node that reported them.
    pub node: NodeId,
    /// Which run of it: frames of any other generation are stale.
    pub run_gen: u64,
    /// The latest value per display control, in the order the names first
    /// appeared.
    pub displays: IndexMap<String, Value>,
    /// The last percentage the run reported, if it reported one.
    pub progress: Option<i32>,
    /// Stream chunks per port, in the order they were sent; a port that hit
    /// its cap ends with the truncation marker named below.
    pub streams: Vec<(String, Value)>,
    /// Chunks dropped because a port hit its cap (the marker repeats this).
    pub dropped: u64,
}

/// What one [`LiveChannel::take`] drained: the runs' updates -- one entry per
/// `(node, run_gen)` -- and their endings, which apply after the updates.
#[derive(Clone, Debug, Default)]
pub struct Batch {
    pub updates: Vec<NodeUpdate>,
    pub endings: Vec<LiveFrame>,
}

impl Batch {
    /// Whether the batch holds nothing at all.
    pub fn is_empty(&self) -> bool {
        self.updates.is_empty() && self.endings.is_empty()
    }

    /// How many stream chunks the batch carries, the truncation markers aside.
    pub fn streams(&self) -> usize {
        self.updates.iter().map(|update| update.streams.len()).sum()
    }
}

/// What a [`LiveChannel`] is holding now: the numbers a stress test (or a
/// diagnostics panel) reads to see that a flood stays bounded.
#[derive(Clone, Copy, Debug, Default)]
pub struct Stats {
    /// Frames the coalescer has merged (every non-control frame it received).
    pub received: u64,
    /// Stream chunks the caps refused, since the channel was made.
    pub dropped: u64,
    /// Stream bytes retained now: never more than [`Stats::cap`] per port.
    pub stream_bytes: usize,
    /// Runs with something waiting to be taken.
    pub pending: usize,
    /// Endings waiting to be taken.
    pub endings: usize,
    /// The per-port byte cap in force.
    pub cap: usize,
}

/// One port's buffer, bounded by the channel's cap.
#[derive(Default)]
struct Port {
    chunks: Vec<Value>,
    bytes: usize,
    dropped: u64,
}

/// One run's coalesced state.
#[derive(Default)]
struct Slot {
    displays: IndexMap<String, Value>,
    progress: Option<i32>,
    ports: IndexMap<String, Port>,
    dropped: u64,
}

/// What the coalescer has merged and what a drain has not taken yet.
#[derive(Default)]
struct State {
    /// Insertion-ordered, so a drain hands updates back in arrival order.
    slots: IndexMap<(NodeId, u64), Slot>,
    endings: Vec<LiveFrame>,
    received: u64,
    /// Barriers a flush has asked for, and the ones the coalescer reached.
    asked: u64,
    merged: u64,
}

impl State {
    fn is_empty(&self) -> bool {
        self.slots.is_empty() && self.endings.is_empty()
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

    /// Merge one frame under the rules in the module docs.
    fn merge(&self, state: &mut State, frame: LiveFrame) {
        let key = (frame.node, frame.run_gen);
        match frame.effect {
            LiveEffect::Complete(outcome) => {
                // One ending per run: the second has nothing left to apply.
                state.endings.retain(|held| held.node != key.0 || held.run_gen != key.1);
                state.endings.push(LiveFrame {
                    node: key.0,
                    run_gen: key.1,
                    effect: LiveEffect::Complete(outcome),
                });
            }
            LiveEffect::Display { name, value } => {
                state.slots.entry(key).or_default().displays.insert(name, value);
            }
            LiveEffect::Progress { percent } => {
                state.slots.entry(key).or_default().progress = Some(percent);
            }
            LiveEffect::Stream { port, value } => {
                let bytes = value_bytes(&value);
                let slot = state.slots.entry(key).or_default();
                let held = slot.ports.entry(port).or_default();
                if held.bytes + bytes + MARKER_ROOM <= self.cap {
                    held.bytes += bytes;
                    held.chunks.push(value);
                } else {
                    held.dropped += 1;
                    slot.dropped += 1;
                }
            }
        }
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

/// The truncation marker a capped port ends with: what a reader sees instead
/// of a stream that quietly stopped.
fn truncation_marker(dropped: u64) -> Value {
    Value::str(format!(
        "[weave] {dropped} stream chunk(s) dropped: this port's buffer hit its cap before a host drained it"
    ))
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
    /// audio or a log wants its own bound).
    pub fn with_cap(cap: usize) -> Self {
        let (sender, receiver) = mpsc::channel();
        let inner = Arc::new(Inner {
            // Room for the marker too, so even a tiny cap has a buffer.
            cap: cap.max(MARKER_ROOM + 1),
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

    /// Everything the runs have reported since the last call, coalesced.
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
        for slot in state.slots.values() {
            dropped += slot.dropped;
            for held in slot.ports.values() {
                stream_bytes += held.bytes;
            }
        }
        Stats {
            received: state.received,
            dropped,
            stream_bytes,
            pending: state.slots.len(),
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
        for ((node, run_gen), slot) in std::mem::take(&mut state.slots) {
            let Slot { displays, progress, ports, dropped } = slot;
            let mut streams: Vec<(String, Value)> = Vec::new();
            for (port, held) in ports {
                // A capped port ends with the marker, after its last chunk.
                let capped = held.dropped > 0;
                for chunk in held.chunks {
                    streams.push((port.clone(), chunk));
                }
                if capped {
                    streams.push((port, truncation_marker(held.dropped)));
                }
            }
            batch.updates.push(NodeUpdate { node, run_gen, displays, progress, streams, dropped });
        }
        batch.endings = std::mem::take(&mut state.endings);
        batch
    }
}

/// The control frame a flush sends: recognised by the coalescer by its node,
/// never merged, never seen by the engine.
fn barrier() -> LiveFrame {
    LiveFrame { node: NodeId(BARRIER_NODE), run_gen: 0, effect: LiveEffect::Progress { percent: 0 } }
}
