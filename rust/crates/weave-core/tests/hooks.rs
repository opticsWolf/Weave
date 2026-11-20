// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Actions and `on_finished` hosted by the engine (C2): a node's
//! main-thread hooks run without a GUI, against the `NodeUI` rules of
//! `weave/spec/headless.py` (`_HeadlessUI`) and `weave/engine/dataflow.py`
//! (`on_evaluate_finished`).

use std::sync::{Arc, Mutex};

use weave_core::bindings::{BindingError, BindingEvent, Bindings, SurfaceKind};
use weave_core::document::{Document, NodeFactory};
use weave_core::engine::{Engine, EngineError, Event, NodeId};
use weave_core::node::{Context, Hooks, Kernel, KernelError, KernelOutput, NodeSpec, Role, Ui};
use weave_core::value::{Value, ValueMap};

/// What a countdown keeps between its buttons and its compute.
#[derive(Default)]
struct Shared {
    running: bool,
    runs: usize,
    finished_seen: Vec<Value>,
    raise_in_finished: bool,
    execute_in_finished: bool,
    fail_compute: bool,
}

/// A small `CountdownTimerNode`: Start/Stop buttons, a status display,
/// an `on_finished` that reads the cache.
struct Countdown(Arc<Mutex<Shared>>);
struct CountdownHooks(Arc<Mutex<Shared>>);

fn spec() -> NodeSpec {
    NodeSpec::new("Countdown")
        .output("remaining", "float")
        .param("duration", Role::Internal, 3.0)
        .param("status", Role::Display, "Idle")
        .action("start", "Start", true)
        .action("stop", "Stop", false)
        .manual(true)
}

impl Kernel for Countdown {
    fn compute(&mut self, inputs: &ValueMap, _ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        let mut s = self.0.lock().unwrap();
        s.runs += 1;
        if s.fail_compute {
            return Err(KernelError::new("boom"));
        }
        let left = if s.running { inputs["duration"].clone() } else { Value::Float(0.0) };
        Ok(KernelOutput::Map(ValueMap::from([("remaining".to_string(), left)])))
    }
    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(CountdownHooks(self.0.clone())))
    }
}

impl Hooks for CountdownHooks {
    fn on_action(&self, name: &str, ui: &mut Ui) -> Result<(), KernelError> {
        match name {
            "start" => {
                self.0.lock().unwrap().running = true;
                ui.set_enabled("stop", true);
                ui.set_enabled("duration", false);
                ui.set_label("start", "Pause");
                ui.display("status", Value::str("Running"));
                ui.set_busy(true);
                ui.execute();
            }
            "stop" => {
                self.0.lock().unwrap().running = false;
                ui.set("duration", Value::Float(ui.get("duration").as_f64().unwrap_or(0.0) + 1.0));
                ui.set_label("start", "Start");
                ui.set_busy(false);
                return Err(KernelError::new("stop raised after its edit"));
            }
            _ => unreachable!(),
        }
        Ok(())
    }
    fn on_finished(&self, ui: &mut Ui) -> Result<(), KernelError> {
        let mut s = self.0.lock().unwrap();
        s.finished_seen.push(ui.cached("remaining"));
        ui.display("status", Value::str("Finished"));
        if s.execute_in_finished {
            ui.execute();
        }
        if s.raise_in_finished {
            return Err(KernelError::new("on_finished raised"));
        }
        Ok(())
    }
    fn wants_finished(&self) -> bool {
        true
    }
}

fn countdown(eng: &mut Engine) -> (NodeId, Arc<Mutex<Shared>>) {
    let shared = Arc::new(Mutex::new(Shared::default()));
    (eng.add_node(&spec(), Box::new(Countdown(shared.clone()))), shared)
}

#[test]
fn a_press_runs_the_handler_and_applies_what_it_asked_in_order() {
    let mut eng = Engine::new();
    eng.record_events(true);
    let (id, shared) = countdown(&mut eng);
    assert_eq!(eng.actions(id).unwrap(), vec!["start", "stop"]);
    assert!(!eng.is_enabled(id, "stop").unwrap(), "declared disabled");
    eng.take_events();

    eng.press(id, "start").unwrap();
    assert!(eng.is_enabled(id, "stop").unwrap());
    assert!(!eng.is_enabled(id, "duration").unwrap());
    assert_eq!(eng.param(id, "start").unwrap(), Value::str("Pause"), "an action's value is its label");
    assert_eq!(eng.displays(id).unwrap()["status"], Value::str("Finished"), "on_finished ran after execute");
    assert!(eng.activity(id).unwrap());
    // `execute` ran the manual node, and on_finished saw the new cache.
    assert_eq!(shared.lock().unwrap().runs, 1);
    assert_eq!(shared.lock().unwrap().finished_seen, vec![Value::Float(3.0)]);
    let kinds: Vec<&str> = eng.take_events().iter().map(Event::kind).collect();
    assert_eq!(
        &kinds[..5],
        ["ui", "ui", "ui", "display", "activity"],
        "flags, label, display, indicator, in the handler's order"
    );
    assert!(kinds.contains(&"evaluated"));
}

#[test]
fn a_disabled_or_unknown_action_is_refused_and_a_raising_handler_keeps_its_effects() {
    let mut eng = Engine::new();
    let (id, shared) = countdown(&mut eng);
    assert!(matches!(eng.press(id, "stop"), Err(EngineError::Disabled(..))));
    assert!(matches!(eng.press(id, "duration"), Err(EngineError::NoParam(..))), "not an action");
    assert!(matches!(eng.press(id, "nope"), Err(EngineError::NoParam(..))));
    assert_eq!(shared.lock().unwrap().runs, 0);

    eng.set_enabled(id, "stop", true).unwrap();
    let err = eng.press(id, "stop").unwrap_err();
    assert!(matches!(err, EngineError::Hook { ref name, .. } if name == "stop"));
    // What it asked before raising stands, as in Python.
    assert_eq!(eng.param(id, "duration").unwrap(), Value::Float(4.0));
    assert_eq!(eng.param(id, "start").unwrap(), Value::str("Start"));
    assert!(eng.is_dirty(id).unwrap(), "ui.set is an edit: the node goes dirty");
}

#[test]
fn a_button_works_while_a_job_holds_the_kernel() {
    let mut eng = Engine::new();
    let (id, shared) = countdown(&mut eng);
    eng.trigger(id).unwrap(); // a first run, so the node is clean
    let mut job = eng.prepare(id).unwrap().expect("a job");
    // The kernel is out of the node; its hooks are not.
    eng.press(id, "start").unwrap();
    assert!(shared.lock().unwrap().running);
    // `execute` while the node computes only marks it dirty.
    assert!(eng.is_dirty(id).unwrap());
    job.run();
    eng.finish(job);
    assert_eq!(shared.lock().unwrap().runs, 2);
    // Made dirty while the job ran: its result is already stale.
    assert!(eng.is_dirty(id).unwrap());
    eng.trigger(id).unwrap();
    assert!(!eng.is_dirty(id).unwrap());
}

#[test]
fn on_finished_runs_after_a_success_only() {
    let mut eng = Engine::new();
    let (id, shared) = countdown(&mut eng);
    shared.lock().unwrap().fail_compute = true;
    eng.trigger(id).unwrap();
    assert!(shared.lock().unwrap().finished_seen.is_empty(), "not after a failure");
    assert_eq!(eng.displays(id).unwrap()["status"], Value::str("Idle"));
    shared.lock().unwrap().fail_compute = false;
    eng.trigger(id).unwrap();
    assert_eq!(shared.lock().unwrap().finished_seen, vec![Value::Float(0.0)]);
    assert!(!eng.is_dirty(id).unwrap());
}

#[test]
fn execute_from_on_finished_only_marks_the_node_dirty() {
    let mut eng = Engine::new();
    let (id, shared) = countdown(&mut eng);
    shared.lock().unwrap().execute_in_finished = true;
    eng.trigger(id).unwrap();
    assert_eq!(shared.lock().unwrap().runs, 1, "the nested run is turned away");
    assert!(eng.is_dirty(id).unwrap());
}

#[test]
fn a_raising_on_finished_fails_the_evaluation() {
    let mut eng = Engine::new();
    let (id, shared) = countdown(&mut eng);
    shared.lock().unwrap().raise_in_finished = true;
    eng.trigger(id).unwrap();
    assert_eq!(eng.state(id).unwrap().name(), "ERROR");
    assert_eq!(eng.last_error(id).unwrap().unwrap().message, "on_finished raised");
    assert!(!eng.cache_entry(id, "remaining").unwrap().unwrap().valid, "kept, marked invalid");
    // What it asked before raising stands.
    assert_eq!(eng.displays(id).unwrap()["status"], Value::str("Finished"));
}

#[test]
fn a_host_driven_engine_hands_execute_to_its_host() {
    let mut eng = Engine::new();
    eng.set_host_driven(true);
    eng.record_events(true);
    let (id, shared) = countdown(&mut eng);
    eng.press(id, "start").unwrap();
    assert_eq!(shared.lock().unwrap().runs, 0);
    assert!(eng.take_events().contains(&Event::Execute(id)));
}

/// Builds countdowns for a document (undo of a delete, loads).
struct Factory(Arc<Mutex<Shared>>);

impl NodeFactory for Factory {
    fn make(&self, class_name: &str) -> Option<(NodeSpec, Box<dyn Kernel>)> {
        (class_name == "Countdown").then(|| (spec(), Box::new(Countdown(self.0.clone())) as Box<dyn Kernel>))
    }
}

fn settle(doc: &mut Document, eng: &Engine, now: &mut u64) {
    for _ in 0..8 {
        *now += 1;
        doc.tick(eng, *now);
    }
}

#[test]
fn a_document_press_records_the_handlers_edits_as_one_step() {
    let shared = Arc::new(Mutex::new(Shared::default()));
    let mut eng = Engine::new();
    let mut doc = Document::new(Arc::new(Factory(shared.clone())));
    let mut now = 0;
    let uid = doc.add_node(&mut eng, "Countdown", (0.0, 0.0), now).unwrap();
    settle(&mut doc, &eng, &mut now);
    let id = doc.resolve(&eng, &uid).unwrap();

    // Start edits nothing: no undo step, but its flags and label apply.
    assert!(doc.press(&mut eng, &uid, "start", now).unwrap().is_none());
    settle(&mut doc, &eng, &mut now);
    assert_eq!(doc.history().undo_len(), 1, "only the add");
    assert!(eng.is_enabled(id, "stop").unwrap());

    // Stop edits the duration, then raises: the edit is recorded first.
    let err = doc.press(&mut eng, &uid, "stop", now).unwrap_err();
    assert!(err.to_string().contains("stop raised"));
    settle(&mut doc, &eng, &mut now);
    assert_eq!(doc.history().undo_len(), 2);
    assert_eq!(doc.history().next_undo_label(), Some("Press 'Stop'"), "named after the button's text");
    assert_eq!(eng.param(id, "duration").unwrap(), Value::Float(4.0));
    doc.undo(&mut eng, now).unwrap();
    settle(&mut doc, &eng, &mut now);
    assert_eq!(eng.param(id, "duration").unwrap(), Value::Float(3.0));
    // A label is not part of the document: it is the handler's.
    assert_eq!(eng.param(id, "start").unwrap(), Value::str("Start"));
}

#[test]
fn surfaces_press_through_the_engine_and_follow_its_flags() {
    let shared = Arc::new(Mutex::new(Shared::default()));
    let mut eng = Engine::new();
    eng.record_events(true);
    let mut doc = Document::new(Arc::new(Factory(shared.clone())));
    let mut now = 0;
    let uid = doc.add_node(&mut eng, "Countdown", (0.0, 0.0), now).unwrap();
    settle(&mut doc, &eng, &mut now);
    let mut b = Bindings::new();
    let (view, params) = b.open(&mut doc, &eng, &uid, SurfaceKind::Mirror).unwrap();
    let stop = params.iter().find(|p| p.name == "stop").unwrap();
    assert_eq!((stop.role, stop.enabled), (Role::Action, false), "a surface builds the button greyed out");
    assert!(matches!(b.press(&mut doc, &mut eng, view, "stop", now), Err(BindingError::Disabled(_))));
    assert!(matches!(b.admit(&mut doc, &eng, view, "start"), Err(BindingError::ReadOnly(_, "action"))));

    b.press(&mut doc, &mut eng, view, "start", now).unwrap();
    let events = eng.take_events();
    b.on_engine_events(&mut doc, &mut eng, &events);
    let got = b.take_events();
    assert!(got.contains(&BindingEvent::Ui {
        surface: view,
        name: "stop".into(),
        visible: true,
        enabled: true
    }));
    assert!(got.iter().any(|e| matches!(e,
        BindingEvent::Value { surface, name, value, .. }
            if *surface == view && name == "start" && *value == Value::str("Pause"))));
    // Now enabled, the stop button presses.
    assert!(b.press(&mut doc, &mut eng, view, "stop", now).is_err(), "its handler raises");
}

/// A node that counts its runs: the far end of an exec wire.
struct Probe(Arc<Mutex<usize>>);

impl Kernel for Probe {
    fn compute(&mut self, _inputs: &ValueMap, _ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        *self.0.lock().unwrap() += 1;
        Ok(KernelOutput::Map(ValueMap::from([("out".to_string(), Value::Float(1.0))])))
    }
}

/// A saver whose Save button pulses `on_saved` (`ui.pulse`).
struct Pulser;
struct PulserHooks;

impl Kernel for Pulser {
    fn compute(&mut self, _inputs: &ValueMap, _ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        Ok(KernelOutput::Map(ValueMap::new()))
    }
    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(PulserHooks))
    }
}

impl Hooks for PulserHooks {
    fn on_action(&self, name: &str, ui: &mut Ui) -> Result<(), KernelError> {
        match name {
            "save" => ui.pulse("on_saved", Value::Bool(true)),
            "nowhere" => ui.pulse("no_such_port", Value::default()),
            _ => unreachable!(),
        }
        Ok(())
    }
}

#[test]
fn a_pulse_runs_a_manual_node_downstream_and_dirties_any_other() {
    let mut eng = Engine::new();
    let saver = eng.add_node(
        &NodeSpec::new("Saver").output("on_saved", "exec").action("save", "Save", true).action("nowhere", "N", true),
        Box::new(Pulser),
    );
    let probe = |manual: bool| {
        NodeSpec::new("Probe").input("go", "exec").output("out", "float").manual(manual)
    };
    let (manual_runs, auto_runs) = (Arc::new(Mutex::new(0)), Arc::new(Mutex::new(0)));
    let manual = eng.add_node(&probe(true), Box::new(Probe(manual_runs.clone())));
    let auto = eng.add_node(&probe(false), Box::new(Probe(auto_runs.clone())));
    eng.connect(saver, "on_saved", manual, "go", true).unwrap();
    eng.connect(saver, "on_saved", auto, "go", true).unwrap();
    eng.set_dirty_flag(auto, false).unwrap();

    eng.press(saver, "save").unwrap();
    assert_eq!(*manual_runs.lock().unwrap(), 1, "a manual node runs on a pulse");
    assert_eq!(*auto_runs.lock().unwrap(), 0, "any other node is only marked dirty");
    assert!(eng.is_dirty(auto).unwrap());

    eng.press(saver, "nowhere").unwrap();
    assert_eq!(*manual_runs.lock().unwrap(), 1, "a port the node lacks pulses nothing");
}

#[test]
fn a_host_driven_engine_hands_a_pulsed_manual_node_to_its_host() {
    let mut eng = Engine::new();
    eng.set_host_driven(true);
    eng.record_events(true);
    let saver = eng.add_node(&NodeSpec::new("Saver").output("on_saved", "exec").action("save", "Save", true), Box::new(Pulser));
    let runs = Arc::new(Mutex::new(0));
    let manual = eng.add_node(
        &NodeSpec::new("Probe").input("go", "exec").output("out", "float").manual(true),
        Box::new(Probe(runs.clone())),
    );
    eng.connect(saver, "on_saved", manual, "go", true).unwrap();
    eng.take_events();
    eng.press(saver, "save").unwrap();
    assert_eq!(*runs.lock().unwrap(), 0);
    assert!(eng.take_events().contains(&Event::Execute(manual)));
}
