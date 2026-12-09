// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Silk's live effects inside Weave (SILK_RUST_PLAN §15.2, §15.3, §17.2).
//!
//! Two seams, one per way a Silk kind can answer:
//!
//! * [`ContextLiveSink`] is `silk_nodes::LiveSink` over
//!   [`weave_core::node::Context`]: a kind that computes in line shows, streams
//!   and reports progress straight onto the engine's context, which the engine
//!   applies when the node finishes (or forwards mid-compute, when a live
//!   channel is attached).
//! * [`CoalescingDetachedLive`] is `silk_nodes::DetachedLive` over
//!   [`weave_core::LiveHandle`]: a kind that hands its work to a run
//!   (`silk.agent`, `silk.orchestrator`) forwards from whatever task it is on,
//!   for as long as the run takes.
//!
//! ## Throughput: ≤ 30 Hz per node (§17.2)
//!
//! A streaming agent produces 50–200 deltas a second, and one `LiveFrame` per
//! delta would be one repaint per delta. So [`CoalescingDetachedLive`] buffers
//! **text** — `stream(port, "…")` chunks per port and `display("chat", "…")`
//! updates — and flushes them to the handle at most once per
//! [`COALESCE_WINDOW`] (33 ms ⇒ 30.3 Hz):
//!
//! * when a chunk arrives and the window has passed since the last flush;
//! * before anything that is **not** text (a structured event, a progress
//!   report, another display), so a run's order on the wire never changes;
//! * immediately before `finish`, so the last tokens are never lost.
//!
//! Coalescing text and sending one chunk per flush is what keeps a transcript
//! exact: the frames a host receives concatenate byte for byte to what the run
//! produced (`tests/throughput.rs` streams 10 000 deltas and checks both halves
//! of that promise).
//!
//! ## Pulses
//!
//! `weave_core`'s live channel has no pulse effect (`LiveEffect` is display,
//! progress, stream and the ending) and neither has `Context`. So a pulse is
//! **held and delivered with the ending**: [`CoalescingDetachedLive::pulse`]
//! buffers it and the run's `DetachedOutcome::Complete` carries it in `pulses`,
//! which the engine applies exactly as it applies a finished job's. A run that
//! fails drops them, as a failed job never had any.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use silk_nodes::{DetachedLive, LiveSink, Outputs, PortValues};
use weave_core::node::{Context, DetachedOutcome, LiveHandle};
use weave_core::value::{Value, ValueMap};

/// The window [`CoalescingDetachedLive`] flushes text at: 33 ms, so a node
/// emits at most ~30 frames a second (30.3 Hz, §17.2's ceiling).
pub const COALESCE_WINDOW: Duration = Duration::from_millis(33);

/// The display name a transcript arrives under (`nodes/chat_display.py`).
pub const CHAT: &str = "chat";

/// A `serde_json::Value` as a [`weave_core::value::Value`]: Silk's side of the
/// boundary is JSON, so every value that crosses it is read here.
pub fn json_to_value(value: &serde_json::Value) -> Value {
    Value::from_json(value)
}

/// A [`weave_core::value::Value`] as a `serde_json::Value`, for Silk.
///
/// A value with no JSON form (a host object in [`Value::Opaque`]) becomes the
/// `{"$type", "$repr"}` stand-in `weave-control` uses, so a kind never sees a
/// missing field where a value was.
pub fn value_to_json(value: &Value) -> serde_json::Value {
    value
        .to_json()
        .unwrap_or_else(|| serde_json::json!({"$type": value.kind(), "$repr": format!("{value:?}")}))
}

/// A node's inputs as Silk reads theirs (`PortValues`, by port name).
pub fn port_values(inputs: &ValueMap) -> PortValues {
    inputs.iter().map(|(port, value)| (port.clone(), value_to_json(value))).collect()
}

/// A Silk kind's outputs as the engine's `KernelOutput::Map`.
pub fn value_map(outputs: &Outputs) -> ValueMap {
    outputs.iter().map(|(port, value)| (port.to_string(), json_to_value(value))).collect()
}

/// Silk's ending as the engine's: `Complete` keeps outputs, pulses, displays
/// and the state to save; `Failed` is one sentence and no traceback (Silk's
/// kinds report a sentence, never a Rust backtrace).
pub fn detached_outcome(outcome: silk_nodes::DetachedOutcome) -> DetachedOutcome {
    match outcome {
        silk_nodes::DetachedOutcome::Complete { outputs, pulses, displays, state } => {
            DetachedOutcome::Complete {
                outputs: value_map(&outputs),
                pulses: pulses.into_iter().map(|(port, value)| (port, json_to_value(&value))).collect(),
                displays: displays.into_iter().map(|(name, value)| (name, json_to_value(&value))).collect(),
                state: state.as_ref().map(json_to_value),
            }
        }
        silk_nodes::DetachedOutcome::Failed { message } => {
            DetachedOutcome::Failed { message, traceback: None }
        }
    }
}

/// `silk_nodes::LiveSink` over [`weave_core::node::Context`]: §15.2's four
/// effects, for a kind that computes in line.
///
/// `display`, `stream` and `progress` are the context's own calls, so the
/// engine applies them exactly as it applies a native kernel's. `pulse` has no
/// context to land on (see this module's note on pulses): it is recorded here,
/// in order, and the adapter ([`crate::kinds::SilkKernelAdapter`]) hands it to
/// the node's hooks after the evaluation, where a host fires it.
pub struct ContextLiveSink<'a> {
    ctx: &'a mut Context,
    pulses: Vec<(String, serde_json::Value)>,
}

impl<'a> ContextLiveSink<'a> {
    /// A sink over *ctx*, borrowed for the length of one `compute`.
    pub fn new(ctx: &'a mut Context) -> Self {
        ContextLiveSink { ctx, pulses: Vec::new() }
    }

    /// The pulses fired so far: `(port, payload)`, in the order they fired.
    pub fn pulses(&self) -> &[(String, serde_json::Value)] {
        &self.pulses
    }

    /// The pulses fired, taken: what the adapter records after the compute.
    pub fn take_pulses(&mut self) -> Vec<(String, serde_json::Value)> {
        std::mem::take(&mut self.pulses)
    }
}

impl LiveSink for ContextLiveSink<'_> {
    fn display(&mut self, name: &str, value: serde_json::Value) {
        self.ctx.display(name, json_to_value(&value));
    }

    fn stream(&mut self, port: &str, value: serde_json::Value) {
        self.ctx.stream(port, json_to_value(&value));
    }

    /// A percentage as the progress bar takes it: rounded, and held to 0–100 so
    /// a run reporting 103% (a model's own count) does not wrap.
    fn progress(&mut self, percent: f64, _message: Option<&str>) {
        self.ctx.progress(percent.round().clamp(0.0, 100.0) as i32);
    }

    fn pulse(&mut self, port: &str, value: serde_json::Value) {
        self.pulses.push((port.to_string(), value));
    }
}

/// A clock the coalescer reads, so a test can move time instead of sleeping.
pub type Clock = Arc<dyn Fn() -> Instant + Send + Sync>;

/// One buffered run of text, waiting for the window to pass.
#[derive(Clone, Debug, PartialEq)]
enum Pending {
    /// A `stream(port, "…")` chunk.
    Stream { port: String, text: String },
    /// A `display("chat", "…")` update.
    Display { name: String, text: String },
}

impl Pending {
    /// Where the text goes: `(is a stream, its port or display name)`.
    fn target(&self) -> (bool, &str) {
        match self {
            Pending::Stream { port, .. } => (true, port),
            Pending::Display { name, .. } => (false, name),
        }
    }

    fn text(&self) -> &str {
        match self {
            Pending::Stream { text, .. } | Pending::Display { text, .. } => text,
        }
    }

    fn push_text(&mut self, more: &str) {
        match self {
            Pending::Stream { text, .. } | Pending::Display { text, .. } => text.push_str(more),
        }
    }
}

/// Which seam a chunk arrived on. The two read a value the same way, so only
/// what counts as text and which handle call takes the rest differ.
#[derive(Clone, Copy)]
enum Channel {
    /// `display(name, value)`.
    Display,
    /// `stream(port, value)`.
    Stream,
}

impl Channel {
    /// Whether the value is text the coalescer holds: a display coalesces under
    /// [`CHAT`] alone (any other display is a status), a stream per port.
    fn is_text(self, name: &str, value: &serde_json::Value) -> bool {
        match self {
            Channel::Display => name == CHAT && value.is_string(),
            Channel::Stream => value.is_string(),
        }
    }

    /// *text* as what waits for the window.
    fn pending(self, name: &str, text: String) -> Pending {
        match self {
            Channel::Display => Pending::Display { name: name.to_string(), text },
            Channel::Stream => Pending::Stream { port: name.to_string(), text },
        }
    }

    /// Hand a value that is not text to *handle*, now.
    fn send(self, handle: &LiveHandle, name: &str, value: Value) -> bool {
        match self {
            Channel::Display => handle.display(name, value),
            Channel::Stream => handle.stream(name, value),
        }
    }
}

/// The coalescer's state, behind one lock: a run forwards from whatever task it
/// is on, and the host may finish the run from another.
struct Coalesce {
    handle: LiveHandle,
    window: Duration,
    clock: Clock,
    /// When the last flush happened: the window is measured from here.
    last_flush: Instant,
    /// Text waiting for the window, in the order the run produced it.
    pending: Vec<Pending>,
    /// Pulses waiting for the ending (see this module's note on pulses).
    pulses: Vec<(String, serde_json::Value)>,
    /// Frames handed to the handle: what "far below 10 000" is measured in.
    frames: u64,
    /// The run has ended: a second `finish` is refused, as the seam says.
    finished: bool,
}

impl Coalesce {
    /// Append *text* to the last pending run when it is for the same target, so
    /// a fast stream is one buffer rather than ten thousand entries.
    fn push(&mut self, pending: Pending) {
        match (self.pending.last_mut(), &pending) {
            (Some(Pending::Stream { port, text }), Pending::Stream { port: next, text: more })
                if port == next =>
            {
                text.push_str(more);
            }
            (Some(Pending::Display { name, text }), Pending::Display { name: next, text: more })
                if name == next =>
            {
                text.push_str(more);
            }
            _ => self.pending.push(pending),
        }
    }

    /// Whether the window has passed since the last flush.
    fn due(&self) -> bool {
        (self.clock)().saturating_duration_since(self.last_flush) >= self.window
    }

    /// Hand the window's text to the handle, **one frame per target**, in the
    /// order each target first spoke: a transcript and a stream that interleave
    /// are two frames, not two thousand, and each keeps its own order exactly.
    fn flush(&mut self) {
        if self.pending.is_empty() {
            return;
        }
        let mut frames: Vec<Pending> = Vec::new();
        for pending in std::mem::take(&mut self.pending) {
            match frames.last_mut() {
                Some(Pending::Stream { port, text }) if pending.target() == (true, port.as_str()) => {
                    text.push_str(pending.text());
                }
                Some(Pending::Display { name, text }) if pending.target() == (false, name.as_str()) => {
                    text.push_str(pending.text());
                }
                _ => match frames.iter_mut().find(|frame| frame.target() == pending.target()) {
                    Some(frame) => frame.push_text(pending.text()),
                    None => frames.push(pending),
                },
            }
        }
        for frame in frames {
            let sent = match frame {
                Pending::Stream { port, text } => self.handle.stream(&port, Value::str(text)),
                Pending::Display { name, text } => self.handle.display(&name, Value::str(text)),
            };
            self.frames += 1;
            if !sent {
                // Nobody is listening any more: keep nothing back, as every
                // `LiveHandle` call asks a producer to stop.
                break;
            }
        }
        self.last_flush = (self.clock)();
    }
}

/// `silk_nodes::DetachedLive` over [`weave_core::LiveHandle`], coalescing text
/// to ≤ 30 Hz per node (§17.2).
///
/// ```ignore
/// let live = Arc::new(CoalescingDetachedLive::new(handle));
/// let cx = SilkCx::new(&runtime, uid, &mut sink).with_detached_live(live);
/// ```
pub struct CoalescingDetachedLive {
    state: Mutex<Coalesce>,
}

impl CoalescingDetachedLive {
    /// A coalescer over *handle*, flushing at [`COALESCE_WINDOW`].
    pub fn new(handle: LiveHandle) -> Self {
        Self::with_window(handle, COALESCE_WINDOW)
    }

    /// A coalescer that flushes text at most once per *window*. A test uses a
    /// short one, or [`with_clock`](Self::with_clock) to move time itself.
    pub fn with_window(handle: LiveHandle, window: Duration) -> Self {
        let clock: Clock = Arc::new(Instant::now);
        let now = clock();
        CoalescingDetachedLive {
            state: Mutex::new(Coalesce {
                handle,
                window,
                clock,
                last_flush: now,
                pending: Vec::new(),
                pulses: Vec::new(),
                frames: 0,
                finished: false,
            }),
        }
    }

    /// Read the window's time from *clock* instead of `Instant::now`: a test
    /// steps time instead of sleeping, so the bound is checked rather than
    /// hoped for.
    pub fn with_clock(self, clock: Clock) -> Self {
        {
            let mut state = self.lock();
            state.last_flush = clock();
            state.clock = clock;
        }
        self
    }

    /// How many frames reached the handle: coalesced text, direct sends,
    /// progress reports and the ending, all of them.
    pub fn frames(&self) -> u64 {
        self.lock().frames
    }

    /// The window text is flushed at.
    pub fn window(&self) -> Duration {
        self.lock().window
    }

    /// Whether the run has handed its ending over.
    pub fn is_finished(&self) -> bool {
        self.lock().finished
    }

    /// The node and run generation this coalescer writes to.
    pub fn handle(&self) -> LiveHandle {
        self.lock().handle.clone()
    }

    fn lock(&self) -> MutexGuard<'_, Coalesce> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A display or a stream chunk: the two seams differ only in what is text
    /// (a display coalesces under [`CHAT`] alone; a stream per port) and in
    /// which handle call takes what is not — so both are sent from here. Text
    /// waits for the window; anything else goes now, after it.
    fn send_coalesced(&self, channel: Channel, name: &str, value: serde_json::Value) -> bool {
        let mut state = self.lock();
        if state.finished {
            return false;
        }
        if channel.is_text(name, &value) {
            let text = value.as_str().unwrap_or_default().to_string();
            state.push(channel.pending(name, text));
            if state.due() {
                state.flush();
            }
            return true;
        }
        state.flush();
        let sent = channel.send(&state.handle, name, json_to_value(&value));
        state.frames += 1;
        sent
    }
}

impl DetachedLive for CoalescingDetachedLive {
    /// A display: text under [`CHAT`] is coalesced (it is the transcript, and
    /// it arrives once per token); anything else is a status or a table and
    /// goes now — after the buffered text, so the order never changes.
    ///
    /// A buffered chunk answers `true` because nothing was sent yet; a host
    /// that has gone away is discovered at the next real send.
    fn display(&self, name: &str, value: serde_json::Value) -> bool {
        self.send_coalesced(Channel::Display, name, value)
    }

    /// A stream chunk: text is coalesced per port; anything else (a structured
    /// event on `events`) goes now, after the text that came before it.
    fn stream(&self, port: &str, value: serde_json::Value) -> bool {
        self.send_coalesced(Channel::Stream, port, value)
    }

    /// Progress is one integer a percentage, not a stream: it goes as it comes,
    /// after the buffered text.
    fn progress(&self, percent: f64, _message: Option<&str>) -> bool {
        let mut state = self.lock();
        if state.finished {
            return false;
        }
        state.flush();
        let percent = percent.round().clamp(0.0, 100.0) as i32;
        let sent = state.handle.progress(percent);
        state.frames += 1;
        sent
    }

    /// A pulse waits for the ending, which is where the engine's live channel
    /// has room for it (this module's note on pulses).
    fn pulse(&self, port: &str, value: serde_json::Value) -> bool {
        let mut state = self.lock();
        if state.finished {
            return false;
        }
        state.pulses.push((port.to_string(), value));
        true
    }

    /// Hand the run's ending over, with the buffered text flushed first and the
    /// pulses it fired attached. Called once: a second call is refused, as the
    /// seam promises a run ends once.
    fn finish(&self, outcome: silk_nodes::DetachedOutcome) -> bool {
        let mut state = self.lock();
        if state.finished {
            return false;
        }
        state.flush();
        let mut outcome = detached_outcome(outcome);
        if let DetachedOutcome::Complete { pulses, .. } = &mut outcome {
            let fired = std::mem::take(&mut state.pulses);
            pulses.splice(0..0, fired.into_iter().map(|(port, value)| (port, json_to_value(&value))));
        }
        state.finished = true;
        let sent = state.handle.finish(outcome);
        state.frames += 1;
        sent
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    fn context() -> Context {
        Context::new(Arc::new(AtomicBool::new(false)), Vec::new())
    }

    #[test]
    fn a_value_round_trips_through_json() {
        let json = serde_json::json!({"b": [1, 2.5, "x", null], "a": true});
        assert_eq!(value_to_json(&json_to_value(&json)), json);
    }

    #[test]
    fn a_sink_shows_on_the_context_and_holds_the_pulses() {
        let mut ctx = context();
        {
            let mut sink = ContextLiveSink::new(&mut ctx);
            sink.display("status", serde_json::json!("Running."));
            sink.stream("response", serde_json::json!("chunk"));
            sink.progress(103.6, Some("past the end"));
            sink.pulse("done", serde_json::json!(true));
            assert_eq!(sink.pulses(), [("done".to_string(), serde_json::json!(true))]);
            assert!(sink.take_pulses().len() == 1);
            assert!(sink.pulses().is_empty(), "take_pulses empties the buffer");
        }
        assert_eq!(ctx.displays().len(), 1);
        assert_eq!(ctx.displays()[0].0, "status");
        assert_eq!(ctx.displays()[0].1, Value::str("Running."));
    }

    /// A channel to a handle, and a reader that collects every frame.
    fn live() -> (LiveHandle, std::sync::mpsc::Receiver<weave_core::node::LiveFrame>) {
        let (tx, rx) = std::sync::mpsc::channel();
        (LiveHandle::new(weave_core::engine::NodeId(0), 1, tx), rx)
    }

    #[test]
    fn text_waits_for_the_window_and_a_structured_event_flushes_it() {
        let (handle, frames) = live();
        let live = CoalescingDetachedLive::with_window(handle, Duration::from_millis(33));
        live.stream("response", serde_json::json!("Hello"));
        live.stream("response", serde_json::json!(", "));
        assert!(frames.try_recv().is_err(), "text is buffered, not sent");
        // Not text: the buffered text goes first, then the value, in order.
        live.stream("response", serde_json::json!({"event": "run_start"}));
        let first = frames.try_recv().expect("the text flushed first");
        assert_eq!(
            first.effect,
            weave_core::node::LiveEffect::Stream { port: "response".into(), value: Value::str("Hello, ") }
        );
        let second = frames.try_recv().expect("then the event");
        assert!(matches!(second.effect, weave_core::node::LiveEffect::Stream { .. }));
        assert_eq!(live.frames(), 2);
        assert!(!live.is_finished());
    }

    #[test]
    fn a_pulse_rides_with_the_ending_and_a_second_finish_is_refused() {
        let (handle, frames) = live();
        let live = CoalescingDetachedLive::new(handle);
        live.display(CHAT, serde_json::json!("the answer"));
        live.pulse("done", serde_json::json!(true));
        let outputs = Outputs::new().with("response", "the answer");
        assert!(live.finish(silk_nodes::DetachedOutcome::done(outputs)));
        let chat = frames.try_recv().expect("the chat text flushed");
        assert_eq!(
            chat.effect,
            weave_core::node::LiveEffect::Display { name: CHAT.into(), value: Value::str("the answer") }
        );
        let ending = frames.try_recv().expect("then the ending");
        match ending.effect {
            weave_core::node::LiveEffect::Complete(outcome) => match *outcome {
                DetachedOutcome::Complete { outputs, pulses, displays, state } => {
                    assert_eq!(outputs.get("response"), Some(&Value::str("the answer")));
                    assert_eq!(pulses, vec![("done".to_string(), Value::Bool(true))]);
                    assert!(displays.is_empty() && state.is_none());
                }
                other => panic!("expected a complete ending, got {other:?}"),
            },
            other => panic!("expected the ending, got {other:?}"),
        }
        assert!(live.is_finished());
        assert!(!live.finish(silk_nodes::DetachedOutcome::Failed { message: "late".into() }));
        assert!(!live.stream("response", serde_json::json!("after the end")));
    }
}
