// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The live channel is stream-safe (`09` §A6, W6.1): a kernel that floods it
//! without a host draining mid-burst stays bounded, never blocks the thread
//! that produced it, and keeps every stream chunk it holds in exact order.
//!
//! The floods here are real ones -- 100,000 progress updates and 100,000
//! streamed chunks from one producer thread, with no `take` until the thread
//! is done -- because the failure they guard against (an unbounded
//! `mpsc::channel` between a kernel and a window's tick) only shows up at that
//! scale.
//!
//! Four review findings have their own tests below: a chunk larger than the
//! cap still passes into an empty port (C1), a truncated stream reports its
//! loss out of band instead of injecting a string into typed data (C2), a
//! drain keeps the relative order of displays, progress and chunks across
//! kinds and across nodes (C3), and an interleaved flood of replace-semantics
//! frames stays bounded by its keys instead of growing one item per frame
//! (N1).

use std::time::{Duration, Instant};

use serde_json::{json, Value as J};
use weave_control::flight::{report, Flight};
use weave_control::live_channel::{
    Batch, LiveChannel, Stats, StreamTruncation, DEFAULT_STREAM_CAP, MIN_CHUNK_BYTES,
};
use weave_core::engine::{Engine, NodeId};
use weave_core::node::{Context, DetachedOutcome, FnKernel, KernelOutput, LiveEffect, LiveFrame, NodeSpec};
use weave_core::value::{Value, ValueMap};

/// The frame a run's `ctx.stream(...)` (or `progress`, or `display`) sends.
fn frame(node: u32, run_gen: u64, effect: LiveEffect) -> LiveFrame {
    LiveFrame { node: NodeId(node), run_gen, effect }
}

fn progress(node: u32, run_gen: u64, percent: i32) -> LiveFrame {
    frame(node, run_gen, LiveEffect::Progress { percent })
}

fn chunk(node: u32, run_gen: u64, port: &str, value: Value) -> LiveFrame {
    frame(node, run_gen, LiveEffect::Stream { port: port.to_string(), value })
}

fn display(node: u32, run_gen: u64, name: &str, value: Value) -> LiveFrame {
    frame(node, run_gen, LiveEffect::Display { name: name.to_string(), value })
}

/// Every stream chunk a batch carries, port and value, in the order it kept
/// them.
fn streams(batch: &Batch) -> Vec<(String, Value)> {
    batch
        .updates
        .iter()
        .filter_map(|frame| match &frame.effect {
            LiveEffect::Stream { port, value } => Some((port.clone(), value.clone())),
            _ => None,
        })
        .collect()
}

/// The last percentage a batch carries: what a progress bar would show.
fn last_progress(batch: &Batch) -> Option<i32> {
    batch
        .updates
        .iter()
        .filter_map(|frame| match frame.effect {
            LiveEffect::Progress { percent } => Some(percent),
            _ => None,
        })
        .next_back()
}

/// One drained frame, written so an order assertion reads as the order a run
/// sent.
fn label(frame: &LiveFrame) -> String {
    match &frame.effect {
        LiveEffect::Display { name, value } => {
            format!("display {} {name} {}", frame.node.0, show(value))
        }
        LiveEffect::Progress { percent } => format!("progress {} {percent}", frame.node.0),
        LiveEffect::Stream { port, value } => {
            format!("stream {} {port} {}", frame.node.0, show(value))
        }
        LiveEffect::Complete(_) => format!("complete {}", frame.node.0),
    }
}

/// A value as a reader sees it: a string without its variant wrapper.
fn show(value: &Value) -> String {
    match value {
        Value::Str(text) => format!("{text:?}"),
        other => format!("{other:?}"),
    }
}

/// The text of a chunk that is expected to be a string.
fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_string()
}

// ── a burst of 100,000, with no host draining mid-burst ─────────────────

#[test]
fn a_100k_burst_stays_bounded_never_blocks_and_keeps_its_order() {
    const NODE: u32 = 7;
    const RUN_GEN: u64 = 1;
    // 100,000 streamed chunks and 100,000 progress updates, from one thread.
    const CHUNKS: usize = 100_000;
    // 64 bytes each, so 100,000 of them are ~6 MiB: six times the cap.
    let body = |index: usize| -> Value { Value::str(format!("{index:064}")) };

    let live = LiveChannel::new();
    let sender = live.sender();

    let started = Instant::now();
    let producer = std::thread::spawn(move || {
        // A kernel that never yields and never checks whether a host is
        // listening: exactly the runaway case, with progress and chunks
        // interleaved.
        for index in 0..CHUNKS {
            sender
                .send(progress(NODE, RUN_GEN, (index % 100) as i32))
                .expect("a live frame must never fail to send");
            sender.send(chunk(NODE, RUN_GEN, "out", body(index))).expect("a chunk must send");
        }
    });
    producer.join().expect("the producer thread must never block or panic");
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(30),
        "100,000 chunks and 100,000 progress updates must not be slowed by the \
         mailbox (a blocking channel would have stalled the thread): {elapsed:?}"
    );

    // Every frame the producer sent is now merged: the barrier a flush sends
    // queues behind them.
    live.flush();
    let stats = live.stats();
    assert_eq!(stats.received, (CHUNKS * 2) as u64, "every frame the producer sent reaches the coalescer");
    assert!(
        stats.stream_bytes <= DEFAULT_STREAM_CAP + 64,
        "retention is bounded by the cap, plus the one chunk a soft cap admits: {} > {}",
        stats.stream_bytes,
        DEFAULT_STREAM_CAP
    );

    let batch = live.take();
    let kept = streams(&batch);
    assert_eq!(batch.updates[0].node, NodeId(NODE));
    assert_eq!(batch.updates[0].run_gen, RUN_GEN);

    // The cap holds, in exact send order, and counts what it refused.
    let dropped = batch.dropped();
    assert!(dropped > 0, "6 MiB of chunks cannot fit a 1 MiB cap");
    assert_eq!(dropped, stats.dropped, "the drop count is the one the stats reported");
    assert!(CHUNKS - dropped as usize > 0, "the cap is generous enough to hold a real stream");
    assert_eq!(
        kept.len(),
        CHUNKS - dropped as usize,
        "the kept chunks only: a lost chunk is counted out of band, never pushed back as a marker"
    );
    for (index, (port, value)) in kept.iter().enumerate() {
        assert_eq!(port, "out");
        assert_eq!(
            text(value),
            format!("{index:064}"),
            "chunk {index} is the {index}th one sent, not a reordered or merged one"
        );
    }
    assert_eq!(
        batch.truncations,
        vec![StreamTruncation { node: NodeId(NODE), run_gen: RUN_GEN, port: "out".to_string(), dropped }],
        "the port that hit its cap is named, with the exact count, out of band"
    );
    // The progress that survives at the end is the last one, not 100,000 of
    // them: what came after the cap is only progress, so it coalesces again.
    assert_eq!(last_progress(&batch), Some((CHUNKS - 1) as i32 % 100));
    assert!(live.take().is_empty(), "a take leaves the mailbox empty");
}

#[test]
fn chunks_within_the_cap_are_all_kept_in_order() {
    const NODE: u32 = 3;
    const CHUNKS: usize = 20_000;

    let live = LiveChannel::with_cap(1024 * 1024);
    let sender = live.sender();
    for index in 0..CHUNKS {
        sender.send(progress(NODE, 1, index as i32)).expect("a progress");
        sender.send(chunk(NODE, 1, "answer", Value::str(format!("token-{index}")))).expect("a chunk");
    }

    let batch = live.take();
    assert!(batch.truncations.is_empty(), "nothing is dropped inside the cap");
    let kept = streams(&batch);
    assert_eq!(kept.len(), CHUNKS);
    for (index, (port, value)) in kept.iter().enumerate() {
        assert_eq!(port, "answer");
        assert_eq!(text(value), format!("token-{index}"));
    }
    // A position, not a log: the last one, wherever it fell in the queue.
    assert_eq!(last_progress(&batch), Some((CHUNKS - 1) as i32));
    assert!(live.stats().stream_bytes <= DEFAULT_STREAM_CAP);
}

// ── an interleaved burst of replaced keys stays two items (N1) ──────────

#[test]
fn interleaved_display_and_progress_frames_are_bounded_by_their_keys() {
    const NODE: u32 = 7;
    const RUN_GEN: u64 = 1;
    // The "loss = x; progress i" loop of a training node: 50,000 rounds with no
    // host draining. Each kind replaces what it showed before, so the flood is
    // two items, not one per frame.
    const ROUNDS: usize = 50_000;

    let live = LiveChannel::new();
    let sender = live.sender();
    for round in 0..ROUNDS {
        sender.send(display(NODE, RUN_GEN, "loss", Value::Float(round as f64))).expect("a display");
        sender.send(progress(NODE, RUN_GEN, (round % 100) as i32)).expect("a progress");
    }

    live.flush();
    let stats = live.stats();
    assert_eq!(stats.received, (ROUNDS * 2) as u64, "every frame the producer sent is merged");
    assert_eq!(stats.stream_bytes, 0, "no stream was sent, so no port holds anything");
    assert_eq!(stats.pending, 1, "one run has something waiting, not one frame per round");

    let batch = live.take();
    assert_eq!(
        batch.updates.len(),
        2,
        "retention is bounded by the keys, not by the frames sent: {} item(s) for {} frames",
        batch.updates.len(),
        ROUNDS * 2
    );
    assert_eq!(
        batch.updates[0].effect,
        LiveEffect::Display { name: "loss".to_string(), value: Value::Float((ROUNDS - 1) as f64) },
        "the newest loss value, at the place it was sent"
    );
    assert_eq!(
        batch.updates[1].effect,
        LiveEffect::Progress { percent: ((ROUNDS - 1) % 100) as i32 },
        "the newest percentage, after it: the order the newest values were sent"
    );
    assert!(live.take().is_empty(), "a take leaves the mailbox empty");
}

// ── the cap is soft: one chunk of any size into an empty port (C1) ──────

#[test]
fn a_chunk_larger_than_the_cap_passes_into_an_empty_mailbox() {
    const CAP: usize = 4 * 1024;
    const TILE: usize = 8 * 1024;

    let live = LiveChannel::with_cap(CAP);
    let sender = live.sender();
    // An image tile, twice the cap, drained in the same tick.
    let tile = Value::Bytes(vec![0x5a_u8; TILE].into());
    sender.send(chunk(9, 1, "frame", tile.clone())).expect("a chunk");
    // A second chunk before anything is drained: the port already holds more
    // than its cap, so this one is refused and counted.
    sender.send(chunk(9, 1, "frame", Value::str("behind it"))).expect("a chunk");

    let batch = live.take();
    let kept = streams(&batch);
    assert_eq!(
        kept.len(),
        1,
        "the first chunk is admitted whatever its size, the one behind it is not: {kept:?}"
    );
    assert_eq!(kept[0].0, "frame");
    assert_eq!(kept[0].1, tile, "the tile arrives intact, not replaced by a truncation marker");
    assert_eq!(batch.dropped(), 1, "the chunk behind it is counted");
    assert_eq!(
        batch.truncations,
        vec![StreamTruncation { node: NodeId(9), run_gen: 1, port: "frame".to_string(), dropped: 1 }]
    );
}

// ── truncation is reported out of band, never inside typed data (C2) ────

#[test]
fn a_truncated_numeric_stream_is_never_given_a_string() {
    const CAP: usize = 8 * 1024;
    // 32 KiB of f64 samples against an 8 KiB cap.
    const SAMPLES: usize = 4_000;

    let live = LiveChannel::with_cap(CAP);
    let sender = live.sender();
    for index in 0..SAMPLES {
        sender.send(chunk(2, 1, "samples", Value::Float(index as f64))).expect("a sample");
    }

    live.flush();
    let stats = live.stats();
    let batch = live.take();
    let kept = streams(&batch);
    let dropped = batch.dropped();
    assert_eq!(stats.dropped, dropped, "the stats counted the same chunks the drain reports");
    assert!(dropped > 0, "4,000 f64 samples cannot fit an 8 KiB cap");
    assert_eq!(
        kept.len() + dropped as usize,
        SAMPLES,
        "every sample is either kept or counted, none invented"
    );
    for (port, value) in &kept {
        assert_eq!(port, "samples");
        assert!(
            matches!(value, Value::Float(_)),
            "a typed port keeps its own type: never a string marker inside it ({value:?})"
        );
    }
    for (index, (_, value)) in kept.iter().enumerate() {
        assert_eq!(*value, Value::Float(index as f64), "sample {index} is the {index}th one sent");
    }
    assert_eq!(
        batch.truncations,
        vec![StreamTruncation { node: NodeId(2), run_gen: 1, port: "samples".to_string(), dropped }],
        "the exact count comes back out of band, next to the stream and not in it"
    );
    assert_eq!(live.stats().dropped, 0, "a take clears what the drain reported");
}

// ── a zero-byte or host-object stream still fills its port (P6) ─────────

/// A host object the core carries but cannot inspect: what a port streaming
/// `Value::Opaque` sends, worth a pointer and nothing else.
#[derive(Debug)]
struct HostObject(usize);

impl weave_core::value::Opaque for HostObject {
    fn type_name(&self) -> String {
        format!("host-object({})", self.0)
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

#[test]
fn empty_stream_chunks_fill_the_cap_instead_of_growing_forever() {
    const NODE: u32 = 4;
    const RUN_GEN: u64 = 2;
    const CAP: usize = 1024;
    // What a token streamer sends as a keep-alive between real chunks, and what
    // a port streaming host objects sends: values that report zero (or a
    // pointer's worth of) bytes yet still take a queue slot each.
    const EMPTY: usize = 100_000;
    const OPAQUE: usize = 1_000;

    let live = LiveChannel::with_cap(CAP);
    let sender = live.sender();
    for _ in 0..EMPTY {
        sender.send(chunk(NODE, RUN_GEN, "keep-alive", Value::str(""))).expect("an empty chunk");
    }
    for index in 0..OPAQUE {
        let object = Value::Opaque(std::sync::Arc::new(HostObject(index)));
        sender.send(chunk(NODE, RUN_GEN, "objects", object)).expect("an opaque chunk");
    }

    live.flush();
    let stats = live.stats();
    let batch = live.take();
    let kept = streams(&batch).len();
    let dropped = batch.dropped();
    assert!(dropped > 0, "100,000 zero-byte chunks cannot all fit a {CAP}-byte cap");
    assert_eq!(stats.dropped, dropped, "the stats counted what the drain reports");
    assert_eq!(
        kept as u64 + dropped,
        (EMPTY + OPAQUE) as u64,
        "every chunk is either kept or counted, none invented"
    );
    // The floor is what bounds it: a port holds `cap / MIN_CHUNK_BYTES` chunks,
    // plus the one a soft cap always admits, whatever their values weigh.
    let per_port = CAP / MIN_CHUNK_BYTES + 1;
    assert!(
        kept <= per_port * 2,
        "retention stays inside the cap, measured in chunks: {kept} of {} kept",
        EMPTY + OPAQUE
    );
    let ports: Vec<&str> = batch.truncations.iter().map(|t| t.port.as_str()).collect();
    assert_eq!(ports, vec!["keep-alive", "objects"], "both ports hit the cap, named out of band");
}

// ── the drain keeps send order across kinds and across nodes (C3) ───────

#[test]
fn updates_drain_in_send_order_across_kinds_and_across_nodes() {
    let live = LiveChannel::new();
    let sender = live.sender();
    // One node's tick: a chunk, then its progress, then the display that says
    // it is done -- the order a reader must see them in.
    sender.send(chunk(1, 1, "out", Value::str("a"))).expect("a chunk");
    sender.send(progress(1, 1, 100)).expect("a progress");
    sender.send(display(1, 1, "status", Value::str("done"))).expect("a display");
    // Two nodes streaming at once: interleaved as produced, not regrouped node
    // by node.
    sender.send(chunk(1, 1, "out", Value::str("one-1"))).expect("a chunk");
    sender.send(chunk(2, 1, "out", Value::str("two-1"))).expect("a chunk");
    sender.send(chunk(1, 1, "out", Value::str("one-2"))).expect("a chunk");
    sender.send(chunk(2, 1, "out", Value::str("two-2"))).expect("a chunk");

    let batch = live.take();
    assert_eq!(
        batch.updates.iter().map(label).collect::<Vec<String>>(),
        vec![
            "stream 1 out \"a\"",
            "progress 1 100",
            "display 1 status \"done\"",
            "stream 1 out \"one-1\"",
            "stream 2 out \"two-1\"",
            "stream 1 out \"one-2\"",
            "stream 2 out \"two-2\"",
        ],
        "a drain hands back what the runs sent, in the order they sent it"
    );
}

#[test]
fn a_replaced_value_keeps_the_newest_at_its_latest_place() {
    let live = LiveChannel::new();
    let sender = live.sender();
    // Consecutive progress for one run is a position: the last one wins.
    sender.send(progress(1, 1, 10)).expect("a progress");
    sender.send(progress(1, 1, 20)).expect("a progress");
    sender.send(progress(1, 1, 30)).expect("a progress");
    // A chunk in between does not make an older tick worth keeping: a
    // percentage is where the run is, not an entry in a log.
    sender.send(chunk(1, 1, "out", Value::str("midway"))).expect("a chunk");
    sender.send(progress(1, 1, 40)).expect("a progress");
    // Two displays of one name: the later replaces the earlier, at the place
    // it was sent.
    sender.send(display(1, 1, "status", Value::str("working"))).expect("a display");
    sender.send(display(1, 1, "status", Value::str("done"))).expect("a display");

    let batch = live.take();
    assert_eq!(
        batch.updates.iter().map(label).collect::<Vec<String>>(),
        vec!["stream 1 out \"midway\"", "progress 1 40", "display 1 status \"done\"",],
        "one item per replaced key, holding the newest value, where that value was sent"
    );
}

#[test]
fn a_display_is_coalesced_latest_wins_per_name() {
    let live = LiveChannel::new();
    let sender = live.sender();
    for step in 0..1_000 {
        sender.send(display(1, 1, "status", Value::str(format!("step {step}")))).expect("a display");
    }
    sender.send(display(1, 1, "log", Value::str("kept"))).expect("a display");

    let batch = live.take();
    assert_eq!(batch.updates.len(), 2, "one value per display name, however many were sent");
    assert_eq!(
        batch.updates[0].effect,
        LiveEffect::Display { name: "status".to_string(), value: Value::str("step 999") },
        "the display's own position in the queue, holding the newest value"
    );
    assert_eq!(
        batch.updates[1].effect,
        LiveEffect::Display { name: "log".to_string(), value: Value::str("kept") }
    );
}

#[test]
fn an_ending_is_kept_once_and_waits_for_the_chunks() {
    let live = LiveChannel::new();
    let sender = live.sender();
    sender.send(chunk(2, 4, "out", Value::str("last words"))).expect("a chunk");
    let ending = LiveEffect::Complete(Box::new(DetachedOutcome::done(ValueMap::new())));
    sender.send(frame(2, 4, ending.clone())).expect("an ending");
    sender.send(frame(2, 4, ending)).expect("the same ending again");

    live.flush();
    let stats = live.stats();
    assert_eq!(stats.endings, 1, "a second ending for the same run has nothing left to apply");

    let batch = live.take();
    assert_eq!(streams(&batch).len(), 1, "what the run said before it ended is still there");
    assert_eq!(batch.endings.len(), 1);
    assert_eq!(batch.endings[0].run_gen, 4);
    assert!(matches!(batch.endings[0].effect, LiveEffect::Complete(_)));
}

#[test]
fn a_run_of_another_generation_is_its_own_update() {
    let live = LiveChannel::new();
    let sender = live.sender();
    sender.send(chunk(5, 1, "out", Value::str("old"))).expect("a chunk");
    sender.send(chunk(5, 2, "out", Value::str("new"))).expect("a chunk");

    let batch = live.take();
    assert_eq!(batch.updates.len(), 2, "two runs of one node are not one queue item");
    assert_eq!(batch.updates[0].run_gen, 1);
    assert_eq!(batch.updates[1].run_gen, 2);
}

#[test]
fn a_tick_with_nothing_to_show_waits_and_comes_back_empty() {
    let live = LiveChannel::new();
    assert!(live.take_wait(Duration::from_millis(20)).is_none(), "nothing was sent");
    assert!(live.take().is_empty());
    let stats: Stats = live.stats();
    assert_eq!(stats.received, 0);
    assert_eq!(stats.pending, 0);
}

// ── a real job, through `Flight`, with the host draining as a window does ─

#[test]
fn a_jobs_trailing_frames_are_applied_before_it_finishes() {
    const CHUNKS: usize = 500;

    let mut eng = Engine::new();
    // A kernel that streams, reports progress and shows a status, then
    // returns: its last frames are sent moments before the job comes back.
    let up = eng.add_node(
        &NodeSpec::new("Chunker").output("out", "any"),
        Box::new(FnKernel(move |_: &ValueMap, ctx: &mut Context| {
            for index in 0..CHUNKS {
                ctx.stream("out", Value::str(format!("chunk-{index}")));
                ctx.progress(index as i32);
            }
            ctx.display("state", format!("{CHUNKS} chunks"));
            Ok(KernelOutput::Map(ValueMap::from([("out".to_string(), Value::Int(0))])))
        })),
    );
    let mut flight = Flight::default();
    flight.run(&mut eng, up);

    let mut reported: Vec<(String, Value)> = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let step = flight.step(&mut eng);
        for update in &step.live {
            reported.extend(update.streams.iter().cloned());
        }
        if !flight.busy() {
            break;
        }
        assert!(Instant::now() < deadline, "the job must land: {step:?}");
        std::thread::sleep(Duration::from_millis(2));
    }

    // The engine kept every chunk, in order: a frame sent just before
    // `job.run()` returned is applied while the node still computes, never
    // dropped for arriving after `Engine::finish`.
    let kept = eng.node_mut(up).and_then(|mut n| n.take_streams()).expect("the node's streams");
    assert_eq!(kept.len(), CHUNKS, "no trailing chunk is lost");
    for (index, (port, value)) in kept.iter().enumerate() {
        assert_eq!(port, "out");
        assert_eq!(text(value), format!("chunk-{index}"));
    }
    assert_eq!(reported.len(), CHUNKS, "the host's live updates carry them too");
    assert_eq!(eng.node(up).expect("progress").progress(), (CHUNKS - 1) as i32);
    assert_eq!(
        text(&eng.node(up).expect("displays").displays()["state"]),
        format!("{CHUNKS} chunks"),
        "the display set at the very end of the run survives"
    );
}

#[test]
fn a_runs_overflow_is_reported_out_of_band_and_its_stream_keeps_its_type() {
    // 1.5 MiB of frames against the channel's 1 MiB cap.
    const CHUNKS: usize = 1_500;
    const PAYLOAD: usize = 1024;
    let fits = DEFAULT_STREAM_CAP / PAYLOAD;

    let sent_all = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let sent_all_worker = sent_all.clone();
    let mut eng = Engine::new();
    let up = eng.add_node(
        &NodeSpec::new("Frames").output("out", "any"),
        Box::new(FnKernel(move |_: &ValueMap, ctx: &mut Context| {
            // A frame stream: each chunk is bytes, and a host that ticks
            // slowly must not be handed a string instead of a frame.
            for index in 0..CHUNKS {
                ctx.stream("out", Value::Bytes(vec![index as u8; PAYLOAD].into()));
            }
            sent_all_worker.store(true, std::sync::atomic::Ordering::Release);
            Ok(KernelOutput::Map(ValueMap::from([("out".to_string(), Value::Int(0))])))
        })),
    );
    let mut flight = Flight::default();
    flight.run(&mut eng, up);
    // One step launches the background job; hold off further drains until the
    // whole burst has been posted so the test deterministically exercises an
    // undrained overflow rather than racing a mid-burst tick.
    let first = flight.step(&mut eng);
    let wait_deadline = Instant::now() + Duration::from_secs(30);
    while !sent_all.load(std::sync::atomic::Ordering::Acquire) {
        assert!(Instant::now() < wait_deadline, "the burst must finish posting");
        std::thread::sleep(Duration::from_millis(1));
    }

    let mut reported: Vec<(String, Value)> = Vec::new();
    let mut truncations: Vec<StreamTruncation> = Vec::new();
    let mut announced: Vec<J> = Vec::new();
    for update in &first.live {
        reported.extend(update.streams.iter().cloned());
        truncations.extend(update.truncations.iter().cloned());
    }
    announced.extend(report(&first, &flight)["truncated"].as_array().cloned().unwrap_or_default());
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let step = flight.step(&mut eng);
        for update in &step.live {
            reported.extend(update.streams.iter().cloned());
            truncations.extend(update.truncations.iter().cloned());
        }
        // What `graph.start` tells a host about the loss, per tick.
        announced.extend(report(&step, &flight)["truncated"].as_array().cloned().unwrap_or_default());
        if !flight.busy() {
            break;
        }
        assert!(Instant::now() < deadline, "the job must land: {step:?}");
        std::thread::sleep(Duration::from_millis(2));
    }

    assert!(reported.len() < CHUNKS, "the cap refuses the tail of a 1.5 MiB stream");
    for (port, value) in &reported {
        assert_eq!(port, "out");
        assert!(
            matches!(value, Value::Bytes(_)),
            "a live update for a bytes port carries bytes, never a string marker ({value:?})"
        );
    }
    // The engine's own view of the run holds the same thing.
    let kept = eng.node_mut(up).and_then(|mut n| n.take_streams()).expect("the node's streams");
    assert!(
        kept.iter().all(|(_, value)| matches!(value, Value::Bytes(_))),
        "the engine's stream is the run's own values"
    );

    let dropped: u64 = truncations.iter().map(|truncation| truncation.dropped).sum();
    assert_eq!(
        dropped,
        (CHUNKS - fits) as u64,
        "the exact number of chunks the cap refused: one port, {fits} that fit"
    );
    assert!(
        truncations.iter().all(|truncation| truncation.node == up && truncation.port == "out"),
        "the loss is named per node and port: {truncations:?}"
    );
    let announced_dropped: u64 =
        announced.iter().map(|entry| entry["dropped"].as_u64().expect("a count per truncated port")).sum();
    assert_eq!(announced_dropped, dropped, "graph.start reports the loss, out of band: {announced:?}");
    assert!(
        announced.iter().all(|entry| entry["port"] == json!("out")),
        "each entry names the port it belongs to: {announced:?}"
    );
}
