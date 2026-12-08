// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! §17.2's throughput promise, as two assertions that cannot both be gamed:
//! ten thousand deltas reach a real `weave_core::node::LiveHandle` as **few**
//! frames (≤ 30 Hz per node), and the frames a host received concatenate to the
//! deltas' text **byte for byte**. A coalescer that dropped or reordered a chunk
//! would keep the count small and fail the text; one that sent every chunk would
//! keep the text and fail the count.

use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::json;
use silk_nodes::{DetachedLive, Outputs};
use weave_core::node::{DetachedOutcome, LiveEffect, LiveFrame, LiveHandle};
use weave_silk::live::Clock;
use weave_silk::{COALESCE_WINDOW, CoalescingDetachedLive};

/// How many deltas one streaming run produces: 50–200 a second of real output,
/// compressed into a test that must not sleep for a minute.
const DELTAS: usize = 10_000;

/// A handle and the frames the engine would apply.
fn live() -> (LiveHandle, Receiver<LiveFrame>) {
    let (tx, rx) = std::sync::mpsc::channel();
    (LiveHandle::new(weave_core::engine::NodeId(7), 42, tx), rx)
}

/// The text of the run: a delta's own bytes, each one different, so a chunk lost
/// or repeated cannot cancel out.
fn delta(index: usize) -> String {
    format!("{}:{:04x} ", char::from(b'a' + (index % 26) as u8), index)
}

/// Every frame the handle received, in order.
fn frames(rx: &Receiver<LiveFrame>) -> Vec<LiveFrame> {
    rx.try_iter().collect()
}

/// The streamed text across the frames on *port*, in order.
fn streamed(frames: &[LiveFrame], port: &str) -> String {
    let mut text = String::new();
    for frame in frames {
        if let LiveEffect::Stream { port: shown, value } = &frame.effect
            && shown == port
        {
            text.push_str(value.as_str().unwrap_or_default());
        }
    }
    text
}

#[test]
fn ten_thousand_deltas_are_few_frames_and_the_exact_text() {
    let (handle, rx) = live();
    let live = Arc::new(CoalescingDetachedLive::new(handle));
    let mut expected = String::with_capacity(DELTAS * 8);
    for index in 0..DELTAS {
        let chunk = delta(index);
        expected.push_str(&chunk);
        assert!(live.stream("response", json!(chunk)), "the host listens");
    }
    // The run's own ending: what the engine applies in place of a job's result.
    let outputs = Outputs::new().with("response", expected.clone());
    assert!(live.finish(silk_nodes::DetachedOutcome::done(outputs)));

    let received = frames(&rx);
    let text = streamed(&received, "response");
    assert_eq!(text.len(), expected.len(), "no byte lost: {} of {}", text.len(), expected.len());
    assert!(text == expected, "the concatenation is the run's text, byte for byte");

    // Ten thousand deltas, sent as fast as a test can send them, fit in a
    // handful of frames: one at most for every 33 ms of wall clock, and the
    // ending after them. The bound is what a canvas repaints.
    let ui_frames = received.iter().filter(|frame| matches!(frame.effect, LiveEffect::Stream { .. })).count();
    assert!(ui_frames >= 1, "the text arrived");
    assert!(ui_frames < 64, "{ui_frames} frames for {DELTAS} deltas is not coalescing");
    assert!(live.frames() as usize <= received.len() + 1, "every frame is accounted for");
    assert!(live.is_finished());
}

#[test]
fn the_window_is_what_bounds_the_frames() {
    // A clock the test moves: the coalescer flushes when *it* says the window
    // passed, so the bound is checked rather than hoped for, and the test says
    // exactly how much time passed.
    let start = Instant::now();
    let now = Arc::new(Mutex::new(start));
    let clock: Clock = {
        let now = now.clone();
        Arc::new(move || *now.lock().unwrap_or_else(|e| e.into_inner()))
    };
    let (handle, rx) = live();
    let live = Arc::new(CoalescingDetachedLive::with_window(handle, COALESCE_WINDOW).with_clock(clock));
    assert_eq!(live.window(), COALESCE_WINDOW);

    let per_step = DELTAS / 10;
    let mut expected = String::with_capacity(DELTAS * 8);
    let mut elapsed = Duration::ZERO;
    for index in 0..DELTAS {
        let chunk = delta(index);
        expected.push_str(&chunk);
        live.stream("response", json!(chunk));
        if (index + 1) % per_step == 0 {
            // 40 ms of the window's 33: every step earns one flush, and no
            // flush can be earned twice in the same window.
            elapsed += Duration::from_millis(40);
            *now.lock().unwrap_or_else(|e| e.into_inner()) = start + elapsed;
        }
    }
    let outputs = Outputs::new().with("response", expected.clone());
    assert!(live.finish(silk_nodes::DetachedOutcome::done(outputs)));

    let received = frames(&rx);
    let text = streamed(&received, "response");
    assert!(text == expected, "the concatenation is still exact");

    // Ten steps of 40 ms is 400 ms: at most one frame per 33 ms plus the ending.
    let ui_frames = received.iter().filter(|frame| matches!(frame.effect, LiveEffect::Stream { .. })).count();
    let ceiling = (elapsed.as_millis() / COALESCE_WINDOW.as_millis()) as usize + 1;
    assert_eq!(ui_frames, 10, "one flush per 40 ms step, no more");
    assert!(ui_frames <= ceiling, "{ui_frames} frames over {elapsed:?} is above {} Hz", ceiling);
}

#[test]
fn a_structured_event_flushes_the_text_before_it() {
    // Strict order, not just the bytes: text, then the event that followed it,
    // then the text after it.
    let (handle, rx) = live();
    let live = CoalescingDetachedLive::new(handle);
    live.stream("response", json!("first"));
    live.stream("events", json!({"event": "run_start"}));
    live.stream("response", json!("second"));
    let outputs = Outputs::new();
    assert!(live.finish(silk_nodes::DetachedOutcome::done(outputs)));

    let received = frames(&rx);
    let order: Vec<&str> = received
        .iter()
        .filter_map(|frame| match &frame.effect {
            LiveEffect::Stream { port, .. } => Some(port.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(order, ["response", "events", "response"], "the flush kept the order");
}

#[test]
fn a_failed_run_still_leaves_the_text_it_managed() {
    let (handle, rx) = live();
    let live = CoalescingDetachedLive::new(handle);
    live.stream("response", json!("half an answer"));
    assert!(live.finish(silk_nodes::DetachedOutcome::Failed { message: "the model went away".into() }));

    let received = frames(&rx);
    let text = streamed(&received, "response");
    assert_eq!(text, "half an answer", "what was said before the failure is kept");
    match received.last().map(|frame| &frame.effect) {
        Some(LiveEffect::Complete(outcome)) => match outcome.as_ref() {
            DetachedOutcome::Failed { message, traceback } => {
                assert_eq!(message, "the model went away");
                assert!(traceback.is_none(), "a Silk kind reports a sentence, not a traceback");
            }
            other => panic!("expected a failed ending, got {other:?}"),
        },
        other => panic!("the last frame is the ending, got {other:?}"),
    }
}

#[test]
fn a_display_chat_and_a_stream_are_both_coalesced() {
    // The transcript arrives two ways in Silk: `display("chat", …)` on a
    // ChatDisplay and `stream("response", …)` on an Agent. Both are text, both
    // are coalesced, and both keep their own order.
    let (handle, rx) = live();
    let live = CoalescingDetachedLive::new(handle);
    for index in 0..1_000 {
        live.display("chat", json!(delta(index)));
        live.stream("response", json!(delta(index)));
    }
    let outputs = Outputs::new().with("response", "done");
    assert!(live.finish(silk_nodes::DetachedOutcome::done(outputs)));

    let received = frames(&rx);
    let streams = received.iter().filter(|frame| matches!(frame.effect, LiveEffect::Stream { .. })).count();
    let displays = received.iter().filter(|frame| matches!(frame.effect, LiveEffect::Display { .. })).count();
    assert!(streams < 64 && displays < 64, "{streams} + {displays} frames for 1 000 of each");
    let mut expected = String::new();
    for index in 0..1_000 {
        expected.push_str(&delta(index));
    }
    assert!(streamed(&received, "response") == expected, "the stream's text is exact");
    let chat: String = received
        .iter()
        .filter_map(|frame| match &frame.effect {
            LiveEffect::Display { name, value } if name == "chat" => {
                Some(value.as_str().unwrap_or_default().to_string())
            }
            _ => None,
        })
        .collect();
    assert!(chat == expected, "the transcript's text is exact");
}
