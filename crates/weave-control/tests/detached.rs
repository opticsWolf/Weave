// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Detached runs in the background scheduler (M-S9b, `SILK_RUST_PLAN.md`
//! §15.3 / §17.3): a kernel hands its work to a run elsewhere and returns
//! `KernelOutput::Detached`, so no compute-pool thread is held while it
//! waits, the pool stays free for other nodes, the run's live frames and its
//! ending reach `Flight`, an ending from a run the node no longer owns is
//! dropped, and an upstream edit marks the node *inputs changed* instead of
//! cancelling the run.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value as J, json};

use weave_control::flight::Flight;
use weave_control::native::NativeSession;
use weave_control::{Control, RpcError, Session};
use weave_core::declaration::Declaration;
use weave_core::document::NodeFactory;
use weave_core::engine::Engine;
use weave_core::node::{
    Context, DetachedOutcome, FnKernel, Hooks, Kernel, KernelError, KernelOutput, NodeSpec, Role, Ui,
};
use weave_core::value::{Value, ValueMap};

// ── a kind that runs elsewhere ───────────────────────────────────────

/// What one detached node recorded: the tokens it was cancelled with, and
/// how often it computed.
#[derive(Clone, Default)]
struct Record {
    computed: Arc<AtomicUsize>,
    cancelled: Arc<Mutex<Vec<String>>>,
}

/// `compute` starts a thread and returns at once; the thread shows `steps`
/// frames and ends the run with the `tag`'s output. With no live channel (a
/// blocking evaluation) it computes in line, as such a kernel must.
#[derive(Clone)]
struct Detacher {
    steps: usize,
    step_for: Duration,
    record: Record,
    state: Value,
}

impl Detacher {
    fn new(steps: usize, step_for: Duration) -> (Self, Record) {
        let record = Record::default();
        (Detacher { steps, step_for, record: record.clone(), state: Value::None }, record)
    }

    fn tag(inputs: &ValueMap) -> String {
        inputs.get("tag").and_then(Value::as_str).unwrap_or("run").to_string()
    }
}

impl Kernel for Detacher {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        self.record.computed.fetch_add(1, Ordering::SeqCst);
        let tag = Self::tag(inputs);
        let Some(handle) = ctx.live_handle() else {
            return Ok(KernelOutput::Map(ValueMap::from([("out".to_string(), Value::str(tag))])));
        };
        let (steps, step_for) = (self.steps, self.step_for);
        let thread_tag = tag.clone();
        std::thread::spawn(move || {
            let tag = thread_tag;
            for step in 0..steps {
                std::thread::sleep(step_for);
                handle.progress(((((step + 1) * 100) / steps.max(1)) as i32).min(99));
                handle.display("status_text", Value::str(format!("{tag}:{step}")));
                handle.stream("tokens", Value::str(format!("{tag}:{step}")));
            }
            handle.finish(DetachedOutcome::Complete {
                outputs: ValueMap::from([("out".to_string(), Value::str(format!("{tag}-out")))]),
                pulses: Vec::new(),
                displays: vec![("status_text".to_string(), Value::str(format!("{tag}:done")))],
                state: Some(Value::str(format!("{tag}-state"))),
            });
        });
        Ok(KernelOutput::Detached { token: format!("token-{tag}") })
    }

    fn get_state(&self) -> Value {
        self.state.clone()
    }

    fn set_state(&mut self, state: &Value) {
        self.state = state.clone();
    }

    fn cancel_detached(&mut self, token: &str) {
        self.record.cancelled.lock().unwrap().push(token.to_string());
    }
}

fn detacher_spec(manual: bool) -> NodeSpec {
    NodeSpec::new("Detacher")
        .output("out", "string")
        // What the run streams as it goes (`LiveHandle::stream`): a reader
        // below it sees the chunks while the run is still out (§17.2).
        .output("tokens", "string")
        .param("tag", Role::Internal, Value::str("run"))
        .param("status_text", Role::Display, Value::str("Idle"))
        .manual(manual)
}

/// The node below a detached one: `out = "{in}+"`, counting its runs.
fn doubler_spec() -> NodeSpec {
    NodeSpec::new("Doubler").input("in", "string").output("out", "string")
}

/// A chat display: it reads the live chunks of the node above it and shows
/// everything it has read so far.
struct StreamSink(Arc<Mutex<String>>);
struct StreamSinkHooks(Arc<Mutex<String>>);

impl Kernel for StreamSink {
    fn compute(&mut self, _inputs: &ValueMap, _ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        Ok(KernelOutput::Map(ValueMap::from([("out".to_string(), Value::str("read"))])))
    }
    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(StreamSinkHooks(self.0.clone())))
    }
}

impl Hooks for StreamSinkHooks {
    fn on_action(&self, _name: &str, _ui: &mut Ui) -> Result<(), KernelError> {
        Ok(())
    }
    fn wants_stream(&self) -> bool {
        true
    }
    fn on_stream(&self, _port: &str, value: &Value, ui: &mut Ui) -> Result<(), KernelError> {
        let mut seen = self.0.lock().unwrap();
        if let Some(text) = value.as_str() {
            seen.push_str(text);
        }
        let shown = seen.clone();
        drop(seen);
        ui.display("text", Value::str(shown));
        Ok(())
    }
}

fn stream_sink_spec() -> NodeSpec {
    let spec = NodeSpec::new("StreamSink").input("tokens", "string").output("out", "string");
    spec.param("text", Role::Display, "")
}

/// A node whose compute always raises: a background run the flight stops
/// retrying until an edit.
struct Failer;

impl Kernel for Failer {
    fn compute(&mut self, _inputs: &ValueMap, _ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        Err(KernelError::new("the model refused"))
    }
}

fn failer_spec() -> NodeSpec {
    let spec = NodeSpec::new("Failer").input("in", "string").output("out", "string");
    spec.param("status", Role::Display, "Idle")
}

/// A factory serving `Detacher` and `Doubler`, one `Record` per detacher.
struct Factory {
    steps: usize,
    step_for: Duration,
    runs: Arc<AtomicUsize>,
    records: Arc<Mutex<Vec<Record>>>,
}

impl Factory {
    fn new(steps: usize, step_for: Duration) -> Self {
        Factory { steps, step_for, runs: Arc::default(), records: Arc::default() }
    }

    fn detacher(&self) -> (NodeSpec, Box<dyn Kernel>) {
        let (kernel, record) = Detacher::new(self.steps, self.step_for);
        self.records.lock().unwrap().push(record);
        (detacher_spec(false), Box::new(kernel) as Box<dyn Kernel>)
    }

    fn doubler(&self) -> (NodeSpec, Box<dyn Kernel>) {
        let runs = self.runs.clone();
        let kernel = FnKernel(move |i: &ValueMap, _: &mut Context| {
            runs.fetch_add(1, Ordering::SeqCst);
            let text = i.get("in").and_then(Value::as_str).unwrap_or_default().to_string();
            Ok(KernelOutput::Map(ValueMap::from([("out".to_string(), Value::str(format!("{text}+")))])))
        });
        (doubler_spec(), Box::new(kernel))
    }
}

impl NodeFactory for Factory {
    fn make(&self, class_name: &str) -> Option<(NodeSpec, Box<dyn Kernel>)> {
        match class_name {
            "Detacher" => Some(self.detacher()),
            "Doubler" => Some(self.doubler()),
            "StreamSink" => Some((stream_sink_spec(), Box::new(StreamSink(Arc::default())))),
            "Failer" => Some((failer_spec(), Box::new(Failer))),
            _ => None,
        }
    }
}

fn declarations() -> Vec<Declaration> {
    vec![
        Declaration::from_spec("Detacher", &detacher_spec(false)),
        Declaration::from_spec("Doubler", &doubler_spec()),
        Declaration::from_spec("StreamSink", &stream_sink_spec()),
        Declaration::from_spec("Failer", &failer_spec()),
    ]
}

fn ok(c: &mut Control, s: &mut dyn Session, method: &str, params: J) -> J {
    c.call(s, method, &params).unwrap_or_else(|e| panic!("{method} failed: {e}"))
}

fn call(c: &mut Control, s: &mut dyn Session, method: &str, params: J) -> Result<J, RpcError> {
    c.call(s, method, &params)
}

/// Poll *cond* (ticking the scheduler on every turn: it drains live frames
/// and applies run endings) until it holds, or panic after five seconds.
fn until(s: &mut dyn Session, c: &mut Control, mut cond: impl FnMut(&mut Control, &mut dyn Session) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if cond(c, s) {
            return;
        }
        assert!(Instant::now() < deadline, "the condition never held");
        c.tick(s);
        std::thread::sleep(Duration::from_millis(2));
    }
}

// ── Flight: the pool is free while a run is out elsewhere ────────────

#[test]
fn a_detached_job_leaves_the_pool_free_while_another_node_computes_and_finishes() {
    let mut eng = Engine::new();
    let (det, _) = Detacher::new(6, Duration::from_millis(50));
    let d = eng.add_node(&detacher_spec(false), Box::new(det));
    let slow = NodeSpec::new("Slow").output("out", "string");
    let s = eng.add_node(
        &slow,
        Box::new(FnKernel(|_: &ValueMap, _: &mut Context| {
            std::thread::sleep(Duration::from_millis(120));
            Ok(KernelOutput::Map(ValueMap::from([("out".to_string(), Value::str("slow"))])))
        })),
    );
    let (duid, suid) = (eng.node(d).unwrap().uid().to_string(), eng.node(s).unwrap().uid().to_string());

    let mut flight = Flight::default();
    let first = flight.step(&mut eng);
    assert_eq!(first.started.len(), 2, "both independent nodes start: {first:?}");
    assert!(flight.busy(), "the pool holds both jobs");

    // The detaching job came back at once: it is no longer a pool job.
    let deadline = Instant::now() + Duration::from_secs(5);
    while !eng.node(d).unwrap().is_detached() {
        assert!(Instant::now() < deadline, "the node never detached");
        flight.step(&mut eng);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(flight.is_detached(d), "the run is the flight's, elsewhere");
    assert_eq!(flight.detached_running(), vec![duid.clone()]);
    assert!(!flight.running().contains(&duid), "it holds no compute thread: {:?}", flight.running());
    assert_eq!(flight.detached_token(d), Some("token-run"));
    assert!(flight.busy(), "the other node's job is still out");
    assert!(eng.node(s).unwrap().is_computing());

    // The pool drains: the slow node finished, the run elsewhere did not.
    while flight.busy() {
        assert!(Instant::now() < deadline, "the pool never drained");
        flight.step(&mut eng);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(eng.node(s).unwrap().cached("out"), Value::str("slow"), "the pool ran the other node");
    assert!(flight.is_detached(d), "the detached run is unaffected");
    assert_eq!(eng.node(d).unwrap().cached("out"), Value::None, "and has no outputs yet");
    assert!(!flight.busy(), "computing elsewhere is not computing here");
    let _ = suid;
}

// ── Flight: live frames and the ending of a detached run ─────────────

#[test]
fn flight_drains_display_progress_and_stream_frames_from_a_detached_run() {
    let mut eng = Engine::new();
    let (det, _) = Detacher::new(6, Duration::from_millis(3));
    let d = eng.add_node(&detacher_spec(false), Box::new(det));
    let uid = eng.node(d).unwrap().uid().to_string();

    let mut flight = Flight::default();
    flight.step(&mut eng);
    let mut live = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(5);
    while eng.node(d).unwrap().cached("out") == Value::None {
        assert!(Instant::now() < deadline, "the run never ended");
        live.extend(flight.step(&mut eng).live);
        std::thread::sleep(Duration::from_millis(1));
    }

    let mine: Vec<_> = live.iter().filter(|u| u.uid == uid).collect();
    assert!(!mine.is_empty(), "no live updates for the detached node: {live:?}");
    assert!(mine.iter().all(|u| u.run_gen == 1), "every frame carries the run's generation: {mine:?}");
    assert!(
        mine.iter().any(|u| u.displays.get("status_text").and_then(Value::as_str).is_some()),
        "a display from the detached thread: {mine:?}"
    );
    assert!(mine.iter().any(|u| u.progress.is_some()), "a progress from it: {mine:?}");
    let streams: Vec<&(String, Value)> = mine.iter().flat_map(|u| u.streams.iter()).collect();
    assert!(!streams.is_empty(), "a stream from it: {mine:?}");
    assert!(streams.iter().all(|(port, _)| port == "tokens"), "{streams:?}");

    // The ending arrived and was applied by the same ticks.
    assert_eq!(eng.node(d).unwrap().cached("out"), Value::str("run-out"));
    assert_eq!(eng.node(d).unwrap().displays()["status_text"], Value::str("run:done"));
    assert_eq!(eng.node(d).unwrap().kernel_state(), Value::str("run-state"));
    assert!(!flight.is_detached(d), "the run is over");
    assert!(!eng.node(d).unwrap().is_detached(), "and the node no longer reports it");
    assert!(flight.detached_running().is_empty());
}

#[test]
fn a_completion_wakes_the_downstream_node_on_the_next_step_and_clears_detached() {
    let mut eng = Engine::new();
    let (det, _) = Detacher::new(2, Duration::from_millis(2));
    let d = eng.add_node(&detacher_spec(false), Box::new(det));
    let runs = Arc::new(AtomicUsize::new(0));
    let runs_for_kernel = runs.clone();
    let kernel = FnKernel(move |i: &ValueMap, _: &mut Context| {
        runs_for_kernel.fetch_add(1, Ordering::SeqCst);
        let text = i.get("in").and_then(Value::as_str).unwrap_or_default().to_string();
        Ok(KernelOutput::Map(ValueMap::from([("out".to_string(), Value::str(format!("{text}+")))])))
    });
    let below = eng.add_node(&doubler_spec(), Box::new(kernel));
    eng.connect(d, "out", below, "in", false).unwrap();
    let duid = eng.node(d).unwrap().uid().to_string();

    let mut flight = Flight::default();
    let first = flight.step(&mut eng);
    assert_eq!(first.started, vec![duid.clone()], "only the detached node starts");
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut steps = Vec::new();
    while eng.node(d).unwrap().cached("out") == Value::None {
        assert!(Instant::now() < deadline, "the run never ended");
        steps.push(flight.step(&mut eng));
        std::thread::sleep(Duration::from_millis(1));
    }
    let applied = steps
        .iter()
        .find(|s| s.finished.contains(&duid))
        .unwrap_or_else(|| panic!("the ending was never reported: {steps:?}"));
    assert!(!applied.started.contains(&duid), "the run is reported finished, not started again: {applied:?}");
    assert!(!flight.is_detached(d));
    assert!(!eng.node(d).unwrap().is_computing(), "no longer computing");

    // The node below reads the run's outputs afterwards.
    while flight.busy() || eng.node(below).unwrap().cached("out") == Value::None {
        assert!(Instant::now() < deadline, "the node below never ran");
        flight.step(&mut eng);
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(eng.node(below).unwrap().cached("out"), Value::str("run-out+"));
    assert_eq!(runs.load(Ordering::SeqCst), 1);
}

#[test]
fn a_completion_from_a_run_the_node_no_longer_owns_is_dropped() {
    let mut eng = Engine::new();
    // Long enough that the detached window cannot close before the loop sees it
    // even when a shared runner delays the pool job by several milliseconds.
    let (det, record) = Detacher::new(4, Duration::from_millis(100));
    let d = eng.add_node(&detacher_spec(true), Box::new(det));
    let mut flight = Flight::default();
    // A manual node runs once, on the tick its flight was asked for it.
    flight.run(&mut eng, d);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !eng.node(d).unwrap().is_detached() {
        assert!(Instant::now() < deadline, "the node never detached");
        flight.step(&mut eng);
        std::thread::sleep(Duration::from_millis(2));
    }

    // Stopped mid-run: the ending that still comes is this node's no more.
    assert!(flight.cancel_detached(&mut eng, d));
    assert_eq!(*record.cancelled.lock().unwrap(), ["token-run"], "the token reached the kernel");
    assert!(!flight.is_detached(d));
    assert!(flight.detached_running().is_empty());

    let settle = Instant::now() + Duration::from_millis(600);
    while Instant::now() < settle {
        flight.step(&mut eng);
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(eng.node(d).unwrap().cached("out"), Value::None, "the stale ending was applied");
    assert!(eng.node(d).unwrap().is_dirty(), "the node still runs again when asked");
    assert!(flight.detached_running().is_empty());
    assert_eq!(record.computed.load(Ordering::SeqCst), 1, "the stopped run is not restarted");

    // The live handle a kernel handed out, and the run's own token.
    let every = eng.cancel_all_detached();
    assert_eq!(every, 0, "nothing is out");
}

// ── the control API ─────────────────────────────────────────────────

#[test]
fn graph_start_reports_a_detached_run_and_an_unrelated_evaluation_never_waits_for_it() {
    let factory = Arc::new(Factory::new(4, Duration::from_millis(60)));
    let mut s = NativeSession::new(factory, declarations());
    let mut c = Control::new().with_drafts(true);
    let uid = ok(&mut c, &mut s, "node.add", json!({"kind": "Detacher", "params": {"tag": "chat"}}))["uid"]
        .as_str()
        .unwrap()
        .to_string();

    let started = ok(&mut c, &mut s, "graph.start", json!({}));
    assert!(
        started["started"].as_array().unwrap().contains(&json!(uid)),
        "the detached node started: {started}"
    );
    assert!(started.get("detached").is_some(), "graph.start names what runs elsewhere: {started}");

    until(&mut s, &mut c, |c, s| ok(c, s, "node.describe", json!({"uid": uid}))["detached"] == json!(true));
    assert_eq!(c.detached(), vec![uid.clone()]);
    let described = ok(&mut c, &mut s, "node.describe", json!({"uid": uid}));
    assert_eq!(described["state"], "COMPUTING", "a run elsewhere shows as busy");
    assert_eq!(described["detached"], json!(true));
    assert_eq!(described["inputs_changed"], json!(false));

    // No background job is out, so a blocking evaluation of another node
    // returns at once instead of waiting for the run. Add that node after the
    // detached one started so it is not itself a background job racing the
    // tick that reports the detach.
    assert!(!c.evaluating(), "a detached run holds no background job");
    let other =
        ok(&mut c, &mut s, "node.add", json!({"kind": "Doubler"}))["uid"].as_str().unwrap().to_string();
    let t0 = Instant::now();
    let evaluated = ok(&mut c, &mut s, "graph.evaluate", json!({"roots": [other]}));
    assert!(t0.elapsed() < Duration::from_millis(80), "graph.evaluate waited on the detached run");
    assert!(evaluated["errors"].as_array().unwrap().is_empty());

    // The ending applies on a tick and the outputs arrive.
    until(&mut s, &mut c, |c, s| ok(c, s, "node.describe", json!({"uid": uid}))["detached"] == json!(false));
    let described = ok(&mut c, &mut s, "node.describe", json!({"uid": uid}));
    assert_eq!(described["state"], "NORMAL");
    assert!(c.detached().is_empty());
    let out = ok(&mut c, &mut s, "node.cached", json!({"uid": uid, "port": "out"}));
    assert_eq!(out["value"], "chat-out");
}

#[test]
fn requesting_a_node_below_a_detached_run_waits_for_it_or_names_it() {
    // Ends within the wait: the blocking request reads the run's outputs.
    let factory = Arc::new(Factory::new(1, Duration::from_millis(40)));
    let mut s = NativeSession::new(factory, declarations());
    let mut c = Control::new().with_drafts(true);
    let up = ok(&mut c, &mut s, "node.add", json!({"kind": "Detacher", "params": {"tag": "chat"}}))["uid"]
        .as_str()
        .unwrap()
        .to_string();
    let below =
        ok(&mut c, &mut s, "node.add", json!({"kind": "Doubler"}))["uid"].as_str().unwrap().to_string();
    ok(&mut c, &mut s, "wire.connect", json!({"src": up, "output": "out", "dst": below, "input": "in"}));
    ok(&mut c, &mut s, "graph.start", json!({}));
    let waited = ok(&mut c, &mut s, "node.request", json!({"uid": below, "port": "out"}));
    assert_eq!(waited["value"], "chat-out+", "the request waited for the run's outputs");
    assert_eq!(waited["state"], "NORMAL");

    // Outlasts the wait: the error names the run that blocks it.
    let factory = Arc::new(Factory::new(4, Duration::from_millis(120)));
    let mut s = NativeSession::new(factory, declarations());
    let mut c = Control::new().with_drafts(true).with_detached_wait(Duration::from_millis(40));
    let slow = ok(&mut c, &mut s, "node.add", json!({"kind": "Detacher", "params": {"tag": "long"}}))["uid"]
        .as_str()
        .unwrap()
        .to_string();
    let below =
        ok(&mut c, &mut s, "node.add", json!({"kind": "Doubler"}))["uid"].as_str().unwrap().to_string();
    ok(&mut c, &mut s, "wire.connect", json!({"src": slow, "output": "out", "dst": below, "input": "in"}));
    ok(&mut c, &mut s, "graph.start", json!({}));
    let t0 = Instant::now();
    let refused = call(&mut c, &mut s, "node.request", json!({"uid": below, "port": "out"})).unwrap_err();
    assert_eq!(refused.code, RpcError::REFUSED);
    assert!(
        refused.message.contains(&slow) && refused.message.contains("detached run"),
        "the error names the blocking run: {}",
        refused.message
    );
    assert!(t0.elapsed() < Duration::from_secs(2), "the wait is bounded");

    // Evaluating everything waits for every run out, and names the one that
    // did not finish: nothing below it can read an input that is not there.
    let refused = call(&mut c, &mut s, "graph.evaluate", json!({})).unwrap_err();
    assert_eq!(refused.code, RpcError::REFUSED);
    assert!(refused.message.contains(&slow), "{}", refused.message);

    // Stopping the run lets the request through.
    ok(&mut c, &mut s, "node.set_state", json!({"uid": slow, "state": "DISABLED"}));
    assert!(c.detached().is_empty(), "a disabled node's run is stopped");
}

#[test]
fn disabling_or_deleting_a_detached_node_stops_its_run_by_token() {
    let factory = Arc::new(Factory::new(4, Duration::from_millis(80)));
    let mut s = NativeSession::new(factory.clone(), declarations());
    let mut c = Control::new().with_drafts(true);
    let first = ok(&mut c, &mut s, "node.add", json!({"kind": "Detacher", "params": {"tag": "one"}}))["uid"]
        .as_str()
        .unwrap()
        .to_string();
    let second = ok(&mut c, &mut s, "node.add", json!({"kind": "Detacher", "params": {"tag": "two"}}))["uid"]
        .as_str()
        .unwrap()
        .to_string();
    ok(&mut c, &mut s, "graph.start", json!({}));
    until(&mut s, &mut c, |c, _| c.detached().len() == 2);

    ok(&mut c, &mut s, "node.set_state", json!({"uid": first, "state": "DISABLED"}));
    assert_eq!(c.detached(), vec![second.clone()], "the disabled node's run is stopped");
    let described = ok(&mut c, &mut s, "node.describe", json!({"uid": first}));
    assert_eq!(described["detached"], json!(false));
    assert_eq!(described["state"], "DISABLED");

    ok(&mut c, &mut s, "node.remove", json!({"uids": [second]}));
    assert!(c.detached().is_empty(), "the deleted node's run is stopped");
    let records = factory.records.lock().unwrap();
    let mut tokens: Vec<String> = records.iter().flat_map(|r| r.cancelled.lock().unwrap().clone()).collect();
    tokens.sort();
    assert_eq!(tokens, ["token-one", "token-two"], "each run's own token reached its kernel");
}

#[test]
fn an_edit_while_a_run_is_out_marks_inputs_changed_and_leaves_the_run_alone() {
    let factory = Arc::new(Factory::new(3, Duration::from_millis(40)));
    let mut s = NativeSession::new(factory.clone(), declarations());
    let mut c = Control::new().with_drafts(true);
    let uid = ok(&mut c, &mut s, "node.add", json!({"kind": "Detacher", "params": {"tag": "chat"}}))["uid"]
        .as_str()
        .unwrap()
        .to_string();
    ok(&mut c, &mut s, "graph.start", json!({}));
    until(&mut s, &mut c, |c, _| c.detached() == [uid.clone()]);

    // An edit of the node itself: *inputs changed*, and the run goes on.
    ok(&mut c, &mut s, "param.set", json!({"uid": uid, "name": "tag", "value": "edited"}));
    let described = ok(&mut c, &mut s, "node.describe", json!({"uid": uid}));
    assert_eq!(described["inputs_changed"], json!(true));
    assert_eq!(described["detached"], json!(true), "an edit never cancels a detached run");
    assert_eq!(described["state"], "COMPUTING");
    assert!(factory.records.lock().unwrap()[0].cancelled.lock().unwrap().is_empty());

    // The run ends with what it started with, and the flag clears.
    until(&mut s, &mut c, |c, _| c.detached().is_empty());
    let described = ok(&mut c, &mut s, "node.describe", json!({"uid": uid}));
    assert_eq!(described["inputs_changed"], json!(false));
    assert_eq!(described["displays"]["status_text"], "chat:done");
    let out = ok(&mut c, &mut s, "node.cached", json!({"uid": uid, "port": "out"}));
    assert_eq!(out["value"], "chat-out", "the run kept the tag it started with");

    // The ending wins: the node is done, not left dirty for the edit (a
    // person decides to re-run it, as the plan's *stop and re-run* says).
    assert_eq!(described["dirty"], json!(false));
    let started = ok(&mut c, &mut s, "graph.start", json!({}));
    assert!(started["started"].as_array().unwrap().is_empty(), "nothing re-runs by itself: {started}");
}

#[test]
fn a_kernel_that_detaches_nonetheless_computes_in_line_when_a_blocking_evaluation_asks_for_it() {
    let mut eng = Engine::new();
    let d = eng.add_node(&detacher_spec(false), Box::new(Detacher::new(2, Duration::from_millis(20)).0));
    // No live channel: `evaluate` runs the kernel in line (a kernel that
    // wants to run elsewhere returns its outputs then).
    eng.evaluate(d).unwrap();
    assert!(!eng.node(d).unwrap().is_detached());
    assert_eq!(eng.node(d).unwrap().cached("out"), Value::str("run"));
    // The same through the API, as a blocking evaluation does it.
    let mut s = NativeSession::new(Arc::new(Factory::new(2, Duration::from_millis(20))), declarations());
    let mut c = Control::new().with_drafts(true);
    let uid =
        ok(&mut c, &mut s, "node.add", json!({"kind": "Detacher"}))["uid"].as_str().unwrap().to_string();
    ok(&mut c, &mut s, "graph.evaluate", json!({"roots": [uid]}));
    let out = ok(&mut c, &mut s, "node.cached", json!({"uid": uid, "port": "out"}));
    assert_eq!(out["value"], "run", "a blocking evaluation needs no run elsewhere");
}

// ── §17.3: node.state over a run out, an edit and a failure ──────────

#[test]
fn node_state_reports_a_run_out_elsewhere_an_edit_and_a_failure_waiting() {
    let factory = Arc::new(Factory::new(6, Duration::from_millis(50)));
    let mut s = NativeSession::new(factory, declarations());
    let mut c = Control::new().with_drafts(true);
    let uid = ok(&mut c, &mut s, "node.add", json!({"kind": "Detacher", "params": {"tag": "chat"}}))["uid"]
        .as_str()
        .unwrap()
        .to_string();
    let fail = ok(&mut c, &mut s, "node.add", json!({"kind": "Failer"}))["uid"].as_str().unwrap().to_string();

    // Nothing has run yet.
    let state = ok(&mut c, &mut s, "node.state", json!({"uid": uid}));
    assert_eq!(state["uid"], json!(uid));
    assert_eq!(state["state"], "NORMAL");
    assert_eq!(
        (state["computing"].clone(), state["detached"].clone(), state["waiting"].clone()),
        (json!(false), json!(false), json!(false))
    );
    assert_eq!(state["error"], J::Null);

    // A run out: computing elsewhere, holding no compute thread, and what an
    // agent waiting on this node is waiting for. The other node fails in the
    // background: it does not run again by itself, so an agent waiting on it
    // keeps waiting for an edit (checked first: any later edit lets it run
    // again).
    ok(&mut c, &mut s, "graph.start", json!({}));
    until(&mut s, &mut c, |c, s| ok(c, s, "node.state", json!({"uid": fail.clone()}))["error"] != J::Null);
    let state = ok(&mut c, &mut s, "node.state", json!({"uid": fail}));
    assert_eq!(state["state"], "ERROR");
    assert_eq!((state["computing"].clone(), state["waiting"].clone()), (json!(false), json!(true)));
    assert_eq!(state["error"]["message"], "the model refused");
    assert_eq!(state["error"]["traceback"], J::Null);

    until(&mut s, &mut c, |c, _| c.detached() == [uid.clone()]);
    let state = ok(&mut c, &mut s, "node.state", json!({"uid": uid}));
    assert_eq!(state["state"], "COMPUTING");
    assert_eq!((state["computing"].clone(), state["detached"].clone()), (json!(true), json!(true)));
    assert_eq!(state["waiting"], json!(true));
    assert_eq!(state["error"], J::Null);

    // An edit while it runs is *inputs changed*; the run is not cancelled.
    ok(&mut c, &mut s, "param.set", json!({"uid": uid, "name": "tag", "value": "edited"}));
    let state = ok(&mut c, &mut s, "node.state", json!({"uid": uid}));
    assert_eq!((state["inputs_changed"].clone(), state["detached"].clone()), (json!(true), json!(true)));

    // The detached run ends clean, and every flag settles.
    until(&mut s, &mut c, |c, _| c.detached().is_empty());
    let state = ok(&mut c, &mut s, "node.state", json!({"uid": uid}));
    assert_eq!(state["state"], "NORMAL");
    assert_eq!(
        (
            state["detached"].clone(),
            state["inputs_changed"].clone(),
            state["waiting"].clone(),
            state["dirty"].clone()
        ),
        (json!(false), json!(false), json!(false), json!(false))
    );
    assert_eq!(state["error"], J::Null);
}

// ── §17.2: a live stream reaches a reader below, mid-run ─────────────

#[test]
fn flight_forwards_a_live_stream_to_a_downstream_reader_before_the_run_ends() {
    let factory = Arc::new(Factory::new(8, Duration::from_millis(40)));
    let mut s = NativeSession::new(factory, declarations());
    let mut c = Control::new().with_drafts(true);
    let up = ok(&mut c, &mut s, "node.add", json!({"kind": "Detacher", "params": {"tag": "chat"}}))["uid"]
        .as_str()
        .unwrap()
        .to_string();
    let sink =
        ok(&mut c, &mut s, "node.add", json!({"kind": "StreamSink"}))["uid"].as_str().unwrap().to_string();
    ok(
        &mut c,
        &mut s,
        "wire.connect",
        json!({"src": up, "output": "tokens", "dst": sink, "input": "tokens"}),
    );

    ok(&mut c, &mut s, "graph.start", json!({}));
    // The reader shows a chunk while the run that streams it is still out.
    until(&mut s, &mut c, |c, s| {
        ok(c, s, "node.describe", json!({"uid": sink.clone()}))["displays"]["text"] != json!("")
    });
    let described = ok(&mut c, &mut s, "node.describe", json!({"uid": up}));
    assert_eq!(described["detached"], json!(true), "the reader read the stream mid-run");
    let seen = ok(&mut c, &mut s, "node.describe", json!({"uid": sink}))["displays"]["text"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(seen.starts_with("chat:0"), "the first chunk reached the reader: {seen:?}");

    // Every chunk follows as the run goes on, and the host was told each
    // time the reader's display changed.
    until(&mut s, &mut c, |c, _| c.detached().is_empty());
    let all = ok(&mut c, &mut s, "node.describe", json!({"uid": sink}))["displays"]["text"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(all, (0..8).map(|step| format!("chat:{step}")).collect::<String>());
    let events = ok(&mut c, &mut s, "events.take", json!({}));
    assert!(
        events["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["kind"] == "display" && e["uid"] == json!(sink)),
        "the reader's display is an event the host reads: {events}"
    );
}

/// A node that failed only because the one above it had runs again when that
/// one recovers, with no edit in between (an agent pressed a second time).
#[test]
fn a_node_below_a_recovered_one_runs_again_without_an_edit() {
    let mut eng = Engine::new();
    let good = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let ok = good.clone();
    let spec = NodeSpec::new("Moody").output("out", "string").manual(true);
    let above = eng.add_node(
        &spec,
        Box::new(FnKernel(move |_: &ValueMap, _: &mut Context| {
            if !ok.load(Ordering::SeqCst) {
                return Err(KernelError::new("not today"));
            }
            Ok(KernelOutput::Map(ValueMap::from([("out".to_string(), Value::str("fine"))])))
        })),
    );
    let mut below = Vec::new();
    for _ in 0..2 {
        let id = eng.add_node(
            &doubler_spec(),
            Box::new(FnKernel(|inputs: &ValueMap, _: &mut Context| {
                let text = inputs.get("in").and_then(Value::as_str).unwrap_or("nothing");
                Ok(KernelOutput::Map(ValueMap::from([("out".to_string(), Value::str(format!("{text}+")))])))
            })),
        );
        eng.connect(*below.last().unwrap_or(&above), "out", id, "in", true).unwrap();
        below.push(id);
    }
    let mut flight = Flight::default();
    let mut again = |eng: &mut Engine| {
        flight.run(eng, above);
        for _ in 0..200 {
            flight.step(eng);
            std::thread::sleep(Duration::from_millis(1));
        }
        below.iter().map(|&id| flight.waits(id)).collect::<Vec<_>>()
    };
    assert_eq!(again(&mut eng), [true, true], "both failed with the node above them");

    good.store(true, Ordering::SeqCst);
    assert_eq!(again(&mut eng), [false, false]);
    assert_eq!(eng.node(*below.last().unwrap()).unwrap().cached("out"), Value::str("fine++"));
}

/// A node with a button that runs it, as an agent's Run button does.
struct Pressed(Detacher);
struct RunButton;

impl Kernel for Pressed {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        self.0.compute(inputs, ctx)
    }
    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(RunButton))
    }
}

impl Hooks for RunButton {
    fn on_action(&self, _name: &str, ui: &mut Ui) -> Result<(), KernelError> {
        ui.execute();
        Ok(())
    }
}

struct PressFactory(Record);

impl NodeFactory for PressFactory {
    fn make(&self, _class_name: &str) -> Option<(NodeSpec, Box<dyn Kernel>)> {
        let kernel = Detacher {
            steps: 2,
            step_for: Duration::from_millis(5),
            record: self.0.clone(),
            state: Value::None,
        };
        Some((detacher_spec(true).param("go", Role::Action, Value::None), Box::new(Pressed(kernel))))
    }
}

/// `node.press` waits for what the button runs, so a window that pressed it
/// stood still for a whole agent run, and the run had nobody to ask.
/// `graph.start`'s `press` starts it in the background instead.
#[test]
fn a_button_pressed_through_graph_start_runs_in_the_background() {
    let record = Record::default();
    let spec = detacher_spec(true).param("go", Role::Action, Value::None);
    let factory = Arc::new(PressFactory(record.clone()));
    let mut s = NativeSession::new(factory, vec![Declaration::from_spec("Detacher", &spec)]);
    let mut c = Control::new().with_drafts(true);
    let uid =
        ok(&mut c, &mut s, "node.add", json!({"kind": "Detacher"}))["uid"].as_str().unwrap().to_string();

    let r = ok(&mut c, &mut s, "graph.start", json!({"press": {"uid": uid, "action": "go"}}));
    assert_eq!(r["started"], json!([uid]), "it started, and the call came back: {r}");
    until(&mut s, &mut c, |c, s| {
        ok(c, s, "node.describe", json!({"uid": uid}))["displays"]["status_text"] == json!("run:done")
    });
    assert_eq!(record.computed.load(Ordering::SeqCst), 1, "once");

    // The plain press still runs it before it answers.
    ok(&mut c, &mut s, "node.press", json!({"uid": uid, "action": "go"}));
    assert_eq!(record.computed.load(Ordering::SeqCst), 2);

    let bad = call(&mut c, &mut s, "graph.start", json!({"press": {"uid": uid}})).unwrap_err();
    assert_eq!(bad.code, RpcError::INVALID_PARAMS, "{bad}");
    assert!(call(&mut c, &mut s, "graph.start", json!({"press": {"uid": "nope", "action": "go"}})).is_err());
}
