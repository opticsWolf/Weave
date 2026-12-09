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

use std::time::{Duration, Instant};

use weave_control::flight::Flight;
use weave_control::live_channel::{LiveChannel, Stats, DEFAULT_STREAM_CAP};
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
fn streams(batch: &weave_control::live_channel::Batch) -> Vec<(String, Value)> {
    batch.updates.iter().flat_map(|update| update.streams.iter().cloned()).collect()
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
        stats.stream_bytes <= DEFAULT_STREAM_CAP,
        "retention is bounded by the cap: {} > {}",
        stats.stream_bytes,
        DEFAULT_STREAM_CAP
    );

    let batch = live.take();
    let kept = streams(&batch);
    let update = &batch.updates[0];
    assert_eq!(update.node, NodeId(NODE));
    assert_eq!(update.run_gen, RUN_GEN);

    // The cap holds, in exact send order, and says so at the end.
    let dropped = update.dropped as usize;
    assert!(dropped > 0, "6 MiB of chunks cannot fit a 1 MiB cap");
    assert_eq!(dropped, stats.dropped as usize, "the drop count is the one the stats reported");
    assert_eq!(kept.len(), CHUNKS - dropped + 1, "the kept chunks, then the marker");
    assert!(CHUNKS - dropped > 0, "the cap is generous enough to hold a real stream");
    for (index, (port, value)) in kept.iter().enumerate().take(CHUNKS - dropped) {
        assert_eq!(port, "out");
        assert_eq!(
            text(value),
            format!("{index:064}"),
            "chunk {index} is the {index}th one sent, not a reordered or merged one"
        );
    }
    let (port, marker) = kept.last().expect("the marker");
    assert_eq!(port, "out");
    assert!(
        text(marker).contains("dropped") && text(marker).contains(&dropped.to_string()),
        "a capped port ends with an explicit truncation marker, not a silent stop: {marker:?}"
    );
    // The progress that survives is the last one, not 100,000 of them.
    assert_eq!(update.progress, Some((CHUNKS - 1) as i32 % 100));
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
    let update = &batch.updates[0];
    assert_eq!(update.dropped, 0, "nothing is dropped inside the cap");
    assert_eq!(update.streams.len(), CHUNKS);
    for (index, (port, value)) in update.streams.iter().enumerate() {
        assert_eq!(port, "answer");
        assert_eq!(text(value), format!("token-{index}"));
    }
    // A position, not a log: one value, the last.
    assert_eq!(update.progress, Some((CHUNKS - 1) as i32));
    assert!(live.stats().stream_bytes <= DEFAULT_STREAM_CAP);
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
    let update = &batch.updates[0];
    assert_eq!(update.displays.len(), 2, "one value per display name, however many were sent");
    assert_eq!(
        update.displays.keys().collect::<Vec<_>>(),
        vec!["status", "log"],
        "names keep the order they first appeared in"
    );
    assert_eq!(text(&update.displays["status"]), "step 999");
    assert_eq!(text(&update.displays["log"]), "kept");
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
    assert_eq!(batch.updates.len(), 2, "one update per (node, run_gen)");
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
    let kept = eng.take_streams(up).expect("the node's streams");
    assert_eq!(kept.len(), CHUNKS, "no trailing chunk is lost");
    for (index, (port, value)) in kept.iter().enumerate() {
        assert_eq!(port, "out");
        assert_eq!(text(value), format!("chunk-{index}"));
    }
    assert_eq!(reported.len(), CHUNKS, "the host's live updates carry them too");
    assert_eq!(eng.progress(up).expect("progress"), (CHUNKS - 1) as i32);
    assert_eq!(
        text(&eng.displays(up).expect("displays")["state"]),
        format!("{CHUNKS} chunks"),
        "the display set at the very end of the run survives"
    );
}
