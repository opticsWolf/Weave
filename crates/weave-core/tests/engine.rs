// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Engine semantics, rule by rule against the V6 Python engine (`DataFlowCore`).

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use weave_core::engine::{CastHook, Engine, Event, NodeId, NodeValues, Pulled};
use weave_core::kernels::Catalog;
use weave_core::node::{
    Context, DisabledBehavior, FnKernel, Kernel, KernelError, KernelOutput, NodeSpec, NodeState, Role,
};
use weave_core::serial;
use weave_core::value::{Value, ValueMap};

fn out(name: &str, v: impl Into<Value>) -> Result<KernelOutput, KernelError> {
    Ok(KernelOutput::Map(ValueMap::from([(name.to_string(), v.into())])))
}

/// A source emitting `value`, counting its runs.
fn source(eng: &mut Engine, value: f64, runs: Arc<AtomicUsize>) -> NodeId {
    let spec = NodeSpec::new("Src").output("out", "float").param("v", Role::Internal, value);
    eng.add_node(
        &spec,
        Box::new(FnKernel(move |i: &ValueMap, _: &mut Context| {
            runs.fetch_add(1, Ordering::SeqCst);
            out("out", i["v"].clone())
        })),
    )
}

/// `out = in * k`, counting runs.
fn scale(eng: &mut Engine, k: f64, runs: Arc<AtomicUsize>) -> NodeId {
    let spec =
        NodeSpec::new("Scale").input("in", "float").output("out", "float").param("k", Role::Internal, k);
    eng.add_node(
        &spec,
        Box::new(FnKernel(move |i: &ValueMap, _: &mut Context| {
            runs.fetch_add(1, Ordering::SeqCst);
            match (i["in"].as_f64(), i["k"].as_f64()) {
                (Some(x), Some(k)) => out("out", x * k),
                _ => out("out", Value::None),
            }
        })),
    )
}

fn counter() -> Arc<AtomicUsize> {
    Arc::new(AtomicUsize::new(0))
}

#[test]
fn lazy_pull_evaluates_once_and_caches() {
    let mut eng = Engine::new();
    let (r1, r2) = (counter(), counter());
    let s = source(&mut eng, 3.0, r1.clone());
    let m = scale(&mut eng, 2.0, r2.clone());
    eng.connect(s, "out", m, "in", true).unwrap();
    assert_eq!(eng.request(m, "out").unwrap(), Value::Float(6.0));
    assert_eq!(eng.request(m, "out").unwrap(), Value::Float(6.0));
    assert_eq!((r1.load(Ordering::SeqCst), r2.load(Ordering::SeqCst)), (1, 1));

    // A parameter edit dirties the node and downstream only.
    eng.set_param(m, "k", Value::Float(10.0)).unwrap();
    assert!(!eng.node(s).unwrap().is_dirty() && eng.node(m).unwrap().is_dirty());
    assert_eq!(eng.request(m, "out").unwrap(), Value::Float(30.0));
    assert_eq!((r1.load(Ordering::SeqCst), r2.load(Ordering::SeqCst)), (1, 2));
}

#[test]
fn an_unconnected_input_falls_back_to_its_parameter() {
    let catalog = Catalog::builtin();
    let mut eng = Engine::new();
    let e = catalog.get("weave.math.arithmetic").unwrap();
    let n = eng.add_node(&e.spec, (e.make)());
    // A unconnected and without a parameter: "Waiting for input".
    assert_eq!(eng.request(n, "result").unwrap(), Value::None);
    assert_eq!(eng.node(n).unwrap().displays()["status"], Value::str("Waiting for input"));
    let c = catalog.get("weave.core.constant").unwrap();
    let a = eng.add_node(&c.spec, (c.make)());
    eng.set_param(a, "value", Value::Float(5.0)).unwrap();
    eng.connect(a, "out", n, "A", false).unwrap();
    // B is unconnected: its BIDIRECTIONAL parameter (1.0) stands in.
    assert_eq!(eng.request(n, "result").unwrap(), Value::Float(6.0));
    assert_eq!(eng.node(n).unwrap().displays()["status"], Value::str("Result: 6.000000"));
}

#[test]
fn manual_nodes_run_only_when_triggered() {
    let mut eng = Engine::new();
    let r = counter();
    let s = source(&mut eng, 1.0, counter());
    let spec = NodeSpec::new("M").input("in", "float").output("out", "float").manual(true);
    let rr = r.clone();
    let m = eng.add_node(
        &spec,
        Box::new(FnKernel(move |i: &ValueMap, _: &mut Context| {
            rr.fetch_add(1, Ordering::SeqCst);
            out("out", i["in"].clone())
        })),
    );
    eng.connect(s, "out", m, "in", true).unwrap();
    assert_eq!(eng.request(m, "out").unwrap(), Value::None);
    eng.run(None);
    assert_eq!(r.load(Ordering::SeqCst), 0);
    eng.trigger(m).unwrap();
    assert_eq!(eng.node(m).unwrap().cached("out"), Value::Float(1.0));
}

#[test]
fn disabled_behaviours() {
    let mut eng = Engine::new();
    let s = source(&mut eng, 4.0, counter());
    let m = scale(&mut eng, 1.0, counter());
    eng.connect(s, "out", m, "in", true).unwrap();
    assert_eq!(eng.request(m, "out").unwrap(), Value::Float(4.0));

    eng.set_state(s, NodeState::Disabled).unwrap();
    // USE_NONE (default): downstream sees nothing.
    assert_eq!(eng.request(m, "out").unwrap(), Value::None);
    eng.node_mut(s).unwrap().set_disabled_behavior(DisabledBehavior::UseLastValid);
    eng.set_dirty(m);
    assert_eq!(eng.request(m, "out").unwrap(), Value::Float(4.0));
    eng.node_mut(s).unwrap().set_disabled_behavior(DisabledBehavior::UseDefault);
    eng.node_mut(s).unwrap().set_port_default("out", Value::Float(-1.0));
    eng.set_dirty(m);
    assert_eq!(eng.request(m, "out").unwrap(), Value::Float(-1.0));
    eng.node_mut(s).unwrap().set_disabled_behavior(DisabledBehavior::PropagateDisabled);
    assert!(matches!(eng.request_raw(s, "out").unwrap(), Pulled::Disabled { .. }));
    // A marker is not data: downstream gathers None.
    eng.set_dirty(m);
    assert_eq!(eng.request(m, "out").unwrap(), Value::None);
}

#[test]
fn passthrough_maps_by_name_then_index_then_first_value() {
    let mut eng = Engine::new();
    let s = source(&mut eng, 7.0, counter());
    let spec = NodeSpec::new("P")
        .input("in", "float")
        .input("other", "string")
        .output("in", "float")
        .output("second", "float")
        .output("third", "any");
    let p = eng.add_node(&spec, Box::new(FnKernel(|_: &ValueMap, _: &mut Context| out("in", 0.0))));
    eng.connect(s, "out", p, "in", true).unwrap();
    eng.set_state(p, NodeState::Passthrough).unwrap();
    assert_eq!(eng.request(p, "in").unwrap(), Value::Float(7.0)); // by name
    // index 1: "other" is a string, output is float -> incompatible ->
    // falls to the first non-None input.
    assert_eq!(eng.request(p, "second").unwrap(), Value::Float(7.0));
    assert_eq!(eng.request(p, "third").unwrap(), Value::Float(7.0));
}

#[test]
fn a_failed_compute_keeps_values_records_the_error_and_recovers() {
    let mut eng = Engine::new();
    let s = source(&mut eng, 2.0, counter());
    let spec =
        NodeSpec::new("F").input("in", "float").output("out", "float").param("fail", Role::Internal, false);
    let f = eng.add_node(
        &spec,
        Box::new(FnKernel(|i: &ValueMap, ctx: &mut Context| {
            ctx.display("status", "tried");
            if i["fail"] == Value::Bool(true) {
                return Err(KernelError::new("boom"));
            }
            out("out", i["in"].clone())
        })),
    );
    eng.connect(s, "out", f, "in", true).unwrap();
    assert_eq!(eng.request(f, "out").unwrap(), Value::Float(2.0));

    eng.set_param(f, "fail", Value::Bool(true)).unwrap();
    assert_eq!(eng.request(f, "out").unwrap(), Value::Float(2.0), "old value kept");
    assert!(!eng.node(f).unwrap().cache_entry("out").unwrap().valid);
    assert_eq!(eng.node(f).unwrap().state(), NodeState::Error);
    assert_eq!(eng.node(f).unwrap().last_error().unwrap().message, "boom");
    assert!(eng.node(f).unwrap().is_dirty(), "a failed node stays dirty");
    assert_eq!(
        eng.node(f).unwrap().displays()["status"],
        Value::str("tried"),
        "effects before the error stand"
    );

    eng.set_param(f, "fail", Value::Bool(false)).unwrap();
    eng.request(f, "out").unwrap();
    assert_eq!(eng.node(f).unwrap().state(), NodeState::Normal);
    assert!(eng.node(f).unwrap().last_error().is_none());
}

#[test]
fn a_scalar_from_a_multi_output_node_is_an_error() {
    let mut eng = Engine::new();
    let spec = NodeSpec::new("Two").output("a", "any").output("b", "any");
    let n = eng.add_node(
        &spec,
        Box::new(FnKernel(|_: &ValueMap, _: &mut Context| Ok(KernelOutput::Scalar(1.0.into())))),
    );
    eng.evaluate(n).unwrap();
    assert!(eng.node(n).unwrap().last_error().unwrap().message.contains("Return a dict"));
}

#[test]
fn casts_follow_the_registry() {
    let mut eng = Engine::new();
    let spec = NodeSpec::new("I").output("out", "int");
    let i =
        eng.add_node(&spec, Box::new(FnKernel(|_: &ValueMap, _: &mut Context| out("out", Value::Int(3)))));
    let echo = |dtype: &str| NodeSpec::new("E").input("in", dtype).output("out", "any");
    let id = |i: &ValueMap, _: &mut Context| out("out", i["in"].clone());
    let f = eng.add_node(&echo("float"), Box::new(FnKernel(id)));
    eng.connect(i, "out", f, "in", true).unwrap();
    // Int -> Float is a registered cast: the value becomes a float.
    assert!(matches!(eng.request(f, "out").unwrap(), Value::Float(x) if x == 3.0));
    // Int -> Number is an upcast: unchanged.
    let n = eng.add_node(&echo("number"), Box::new(FnKernel(id)));
    eng.connect(i, "out", n, "in", true).unwrap();
    assert!(matches!(eng.request(n, "out").unwrap(), Value::Int(3)));
    // The canvas rule refuses what get_converter refuses: Float -> Int,
    // and Generic ("any") into Exec. Generic ("any") into a typed data input
    // connects and is checked at run time (Conversion::ByValue).
    let to_int = eng.add_node(&echo("int"), Box::new(FnKernel(id)));
    let float_src = eng.add_node(
        &NodeSpec::new("F").output("out", "float"),
        Box::new(FnKernel(|_: &ValueMap, _: &mut Context| out("out", 1.0))),
    );
    let exec_in = eng.add_node(&echo("exec"), Box::new(FnKernel(id)));
    assert!(eng.connect(float_src, "out", to_int, "in", true).is_err());
    assert!(eng.connect(f, "out", exec_in, "in", true).is_err());
    assert!(eng.connect(f, "out", n, "in", true).is_ok());
    assert!(matches!(eng.request(n, "out").unwrap(), Value::Float(x) if x == 3.0));
    // Headless wiring does not check (as Python's connect()).
    assert!(eng.connect(float_src, "out", to_int, "in", false).is_ok());
}

#[test]
fn host_casts_need_a_hook() {
    struct Upper;
    impl CastHook for Upper {
        fn cast(&self, v: &Value, s: &str, t: &str, site: &str) -> Result<Value, String> {
            Ok(Value::str(format!("{}:{s}->{t}@{site}", v.as_str().unwrap_or("?"))))
        }
    }
    let mut eng = Engine::new();
    let src_ty = eng.types.register(900, "CustomA", -1);
    let dst_ty = eng.types.register(901, "CustomB", -1);
    eng.types.set_cast(src_ty, dst_ty, weave_core::types::Cast::Host);
    let spec = NodeSpec::new("S").output("out", "CustomA");
    let s = eng.add_node(&spec, Box::new(FnKernel(|_: &ValueMap, _: &mut Context| out("out", "x"))));
    let d = eng.add_node(
        &NodeSpec::new("D").input("in", "CustomB").output("out", "any"),
        Box::new(FnKernel(|i: &ValueMap, _: &mut Context| out("out", i["in"].clone()))),
    );
    eng.connect(s, "out", d, "in", true).unwrap();
    eng.evaluate(d).unwrap();
    let msg = &eng.node(d).unwrap().last_error().unwrap().message;
    assert!(msg.contains("no converter is available"), "{msg}");
    assert!(!msg.contains("host function"), "{msg}");
    eng.set_cast_hook(Some(Arc::new(Upper)));
    eng.set_dirty(s);
    assert_eq!(eng.request(d, "out").unwrap(), Value::str("x:CustomA->CustomB@main"));
}

#[test]
fn dirty_propagation_stops_at_dirty_nodes_and_reports_events() {
    let mut eng = Engine::new();
    let s = source(&mut eng, 1.0, counter());
    let a = scale(&mut eng, 1.0, counter());
    let b = scale(&mut eng, 1.0, counter());
    eng.connect(s, "out", a, "in", true).unwrap();
    eng.connect(a, "out", b, "in", true).unwrap();
    eng.run(None);
    eng.events().record_events(true);
    eng.set_param(s, "v", Value::Float(2.0)).unwrap();
    assert_eq!(
        eng.events().take_events(),
        vec![Event::Param(s, "v".into()), Event::Dirty(s), Event::Dirty(a), Event::Dirty(b)]
    );
    eng.set_dirty(s); // already dirty: nothing
    assert!(eng.events().take_events().is_empty());
}

#[test]
fn a_cycle_is_served_from_the_cache() {
    let mut eng = Engine::new();
    let a = scale(&mut eng, 1.0, counter());
    let b = scale(&mut eng, 1.0, counter());
    eng.connect(a, "out", b, "in", true).unwrap();
    eng.connect(b, "out", a, "in", true).unwrap();
    assert_eq!(eng.request(b, "out").unwrap(), Value::None); // terminates
    eng.run(None);
    eng.run_parallel(None, Some(2)); // falls back to sequential
}

#[test]
fn a_very_long_chain_needs_no_stack() {
    let mut eng = Engine::new();
    let s = source(&mut eng, 1.0, counter());
    let mut last = s;
    for _ in 0..200_000 {
        let n = scale(&mut eng, 1.0, counter());
        eng.connect(last, "out", n, "in", true).unwrap();
        last = n;
    }
    assert_eq!(eng.request(last, "out").unwrap(), Value::Float(1.0));
    eng.set_param(s, "v", Value::Float(2.0)).unwrap();
    assert!(eng.node(last).unwrap().is_dirty());
    eng.run(None);
    assert_eq!(eng.node(last).unwrap().cached("out"), Value::Float(2.0));
}

/// A wide graph: `sources -> busy x width -> sum`.
fn wide(eng: &mut Engine, width: usize, iterations: i64) -> (Vec<NodeId>, NodeId) {
    let catalog = Catalog::builtin();
    let busy = catalog.get("weave.demo.busy").unwrap();
    let mut workers = Vec::new();
    for k in 0..width {
        let n = eng.add_node(&busy.spec, (busy.make)());
        eng.set_param(n, "x", Value::Float(k as f64)).unwrap();
        eng.set_param(n, "iterations", Value::Int(iterations)).unwrap();
        workers.push(n);
    }
    let mut spec = NodeSpec::new("Sum").output("total", "float");
    for k in 0..width {
        spec = spec.input(&format!("in{k}"), "float");
    }
    let sum = eng.add_node(
        &spec,
        Box::new(FnKernel(|i: &ValueMap, _: &mut Context| {
            out("total", i.values().filter_map(Value::as_f64).sum::<f64>())
        })),
    );
    for (k, &w) in workers.iter().enumerate() {
        eng.connect(w, "result", sum, &format!("in{k}"), true).unwrap();
    }
    (workers, sum)
}

#[test]
fn run_parallel_equals_run() {
    let (mut a, mut b) = (Engine::new(), Engine::new());
    let (_, sa) = wide(&mut a, 16, 20_000);
    let (_, sb) = wide(&mut b, 16, 20_000);
    a.run(None);
    b.run_parallel(None, Some(4));
    assert_eq!(a.node(sa).unwrap().cached("total"), b.node(sb).unwrap().cached("total"));
    assert!(!b.node(sb).unwrap().is_dirty());
}

#[test]
fn a_job_computes_on_another_thread() {
    let mut eng = Engine::new();
    let (workers, sum) = wide(&mut eng, 2, 1000);
    let mut job = eng.prepare(workers[0]).unwrap().unwrap();
    let job = std::thread::spawn(move || {
        job.run();
        job
    })
    .join()
    .unwrap();
    eng.finish(job);
    assert!(!eng.node(workers[0]).unwrap().is_dirty());
    assert!(eng.node(sum).unwrap().is_dirty());
}

#[test]
fn cancellation_reaches_a_running_kernel() {
    let mut eng = Engine::new();
    let (workers, _) = wide(&mut eng, 1, i64::MAX / 2);
    let flag = eng.node(workers[0]).unwrap().cancel_flag();
    let mut job = eng.prepare(workers[0]).unwrap().unwrap();
    let handle = std::thread::spawn(move || {
        job.run();
        job
    });
    std::thread::sleep(std::time::Duration::from_millis(30));
    flag.store(true, Ordering::Relaxed);
    eng.finish(handle.join().unwrap());
    assert_eq!(eng.node(workers[0]).unwrap().last_error().unwrap().message, "cancelled");
}

#[test]
fn files_round_trip() {
    let catalog = Catalog::builtin();
    let mut eng = Engine::new();
    let c = catalog.get("weave.core.constant").unwrap();
    let ar = catalog.get("weave.math.arithmetic").unwrap();
    let a = eng.add_node(&c.spec, (c.make)());
    let m = eng.add_node(&ar.spec, (ar.make)());
    eng.set_param(a, "value", Value::Float(1.5)).unwrap();
    eng.set_param(m, "op", "power".into()).unwrap();
    eng.set_param(m, "B", Value::Float(2.0)).unwrap();
    eng.connect(a, "out", m, "A", false).unwrap();
    let saved = serial::save(&eng, None).unwrap();
    assert_eq!(saved["nodes"][1]["state"]["widget_data"]["op"], "power");
    assert!(saved["nodes"][1]["state"]["widget_data"].get("status").is_none(), "displays are not saved");

    let mut again = Engine::new();
    let (ids, warnings) = serial::load(&mut again, &saved, &catalog).unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(again.request(ids[1], "result").unwrap(), Value::Float(2.25));
    assert_eq!(serial::save(&again, None).unwrap(), saved);
}

#[test]
fn a_kernel_with_state_saves_it() {
    struct Counter(i64);
    impl Kernel for Counter {
        fn compute(&mut self, _: &ValueMap, _: &mut Context) -> Result<KernelOutput, KernelError> {
            self.0 += 1;
            Ok(KernelOutput::Scalar(Value::Int(self.0)))
        }
        fn get_state(&self) -> Value {
            Value::Int(self.0)
        }
        fn set_state(&mut self, s: &Value) {
            if let Value::Int(i) = s {
                self.0 = *i;
            }
        }
    }
    let mut eng = Engine::new();
    let n = eng.add_node(&NodeSpec::new("Counter").output("n", "int"), Box::new(Counter(0)));
    eng.trigger(n).unwrap();
    eng.trigger(n).unwrap();
    let saved = serial::save(&eng, None).unwrap();
    assert_eq!(saved["nodes"][0]["state"]["logic_state"], 2);
}

/// Written by `weave.engine.serializer.save_graph_file` from a Python
/// headless graph (a plain source, ScalarMath, ScalarFunction).
#[test]
fn a_graph_saved_by_python_runs_here() {
    let data: serde_json::Value = serde_json::from_str(include_str!("data/python_saved_graph.json")).unwrap();
    let mut eng = Engine::new();
    let (ids, warnings) = serial::load(&mut eng, &data, &Catalog::builtin()).unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    eng.run(None);
    assert_eq!(eng.node(ids[2]).unwrap().cached("result"), Value::Float(4.0));
    assert_eq!(eng.node(ids[2]).unwrap().displays()["status"], Value::str("Result: 4.000000"));
    // The old Python file saved float ports; loading binds them to the native
    // kernel's number ports, and saving writes those.
    let mut expected = data;
    for node in expected["nodes"].as_array_mut().unwrap() {
        if matches!(node["class"].as_str(), Some("ScalarMath" | "ScalarFunction")) {
            for port in node["inputs"].as_array_mut().unwrap() {
                port[1] = serde_json::json!("number");
            }
            for port in node["outputs"].as_array_mut().unwrap() {
                port[1] = serde_json::json!("number");
            }
        }
    }
    assert_eq!(serial::save(&eng, None).unwrap(), expected);
}

// ── a host that gathers inputs and applies results itself (the canvas) ──

#[test]
fn a_host_gathered_job_runs_on_the_given_inputs_and_pulls_nothing() {
    let mut eng = Engine::new();
    let (r1, r2) = (counter(), counter());
    let s = source(&mut eng, 3.0, r1.clone());
    let m = scale(&mut eng, 2.0, r2.clone());
    eng.connect(s, "out", m, "in", true).unwrap();
    let inputs =
        ValueMap::from([("in".to_string(), Value::Float(10.0)), ("k".to_string(), Value::Float(3.0))]);
    let mut job = eng.prepare_with(m, inputs).unwrap().expect("job");
    assert_eq!(eng.fence().count(), 1);
    assert!(eng.prepare_with(m, ValueMap::new()).unwrap().is_none(), "already computing");
    std::thread::scope(|t| {
        t.spawn(|| job.run());
    });
    assert_eq!(r1.load(Ordering::SeqCst), 0, "the upstream was not pulled");
    assert_eq!(r2.load(Ordering::SeqCst), 1);
    eng.finish(job);
    assert_eq!(eng.node(m).unwrap().cached("out"), Value::Float(30.0));
    assert!(eng.fence().is_idle());
}

#[test]
fn an_abandoned_job_returns_its_kernel_and_releases_the_fence() {
    let mut eng = Engine::new();
    let runs = counter();
    let s = source(&mut eng, 3.0, runs.clone());
    let job = eng.prepare_with(s, ValueMap::from([("v".to_string(), Value::Float(1.0))])).unwrap().unwrap();
    assert_eq!(eng.fence().count(), 1);
    eng.abandon(job);
    assert!(eng.fence().is_idle());
    assert_eq!(eng.node(s).unwrap().cached("out"), Value::None, "nothing applied");
    // The kernel is back: the node evaluates normally again.
    assert_eq!(eng.request(s, "out").unwrap(), Value::Float(3.0));
    assert_eq!(runs.load(Ordering::SeqCst), 1);
}

#[test]
fn the_host_can_store_the_cache_itself() {
    use weave_core::engine::CacheEntry;
    let mut eng = Engine::new();
    let s = source(&mut eng, 3.0, counter());
    eng.node_mut(s).unwrap().replace_cache(vec![
        ("out".into(), CacheEntry { value: Value::Float(7.0), valid: true }),
        ("extra".into(), CacheEntry { value: Value::Int(1), valid: true }),
    ]);
    assert_eq!(eng.node(s).unwrap().cached("out"), Value::Float(7.0));
    eng.node_mut(s).unwrap().set_cache_valid("out", false);
    let entries = eng.node(s).unwrap().cache_entries();
    assert_eq!(
        entries.iter().map(|(k, e)| (k.as_str(), e.valid)).collect::<Vec<_>>(),
        [("out", false), ("extra", true)]
    );
    assert!(eng.node_mut(s).unwrap().remove_cache_entry("extra").is_some());
    assert_eq!(eng.node(s).unwrap().cache_entries().len(), 1);
}

#[test]
fn a_host_driven_engine_gathers_by_its_rules_but_evaluates_nothing() {
    let mut eng = Engine::new();
    eng.set_host_driven(true);
    let (r1, r2) = (counter(), counter());
    let s = source(&mut eng, 3.0, r1.clone());
    let m = scale(&mut eng, 2.0, r2.clone());
    eng.connect(s, "out", m, "in", true).unwrap();
    // s is dirty and never ran: a host-driven pull serves its (empty) cache.
    let mut job = eng.prepare_host(m, ValueMap::new(), "main", Some("evaluate")).unwrap().unwrap();
    assert_eq!(r1.load(Ordering::SeqCst), 0);
    assert_eq!(job.inputs()["in"], Value::None);
    assert_eq!(job.inputs()["k"], Value::Float(2.0), "INTERNAL parameter");
    job.run();
    eng.abandon(job);
    // The host evaluated s and stored its cache: now the wire carries it.
    use weave_core::engine::CacheEntry;
    eng.node_mut(s)
        .unwrap()
        .replace_cache(vec![("out".into(), CacheEntry { value: Value::Float(5.0), valid: true })]);
    let job = eng.prepare_host(m, ValueMap::new(), "main", None).unwrap().unwrap();
    assert_eq!(job.inputs()["in"], Value::Float(5.0));
    eng.abandon(job);
    // An override replaces what the wire would bring.
    let ov = ValueMap::from([("in".to_string(), Value::Float(9.0))]);
    let job = eng.prepare_host(m, ov, "main", None).unwrap().unwrap();
    assert_eq!(job.inputs()["in"], Value::Float(9.0));
    eng.abandon(job);
}

#[test]
fn an_unconnected_or_none_input_falls_back_to_its_parameter_in_a_host_gather() {
    let mut eng = Engine::new();
    eng.set_host_driven(true);
    let m = scale(&mut eng, 2.0, counter());
    eng.node_mut(m).unwrap().set_params(vec![
        ("in".into(), Role::Input, Value::Float(4.0)),
        ("k".into(), Role::Internal, Value::Float(3.0)),
    ]);
    let ov = ValueMap::from([("in".to_string(), Value::None)]);
    let job = eng.prepare_host(m, ov, "main", None).unwrap().unwrap();
    assert_eq!(job.inputs()["in"], Value::Float(4.0), "None from the host still falls back");
    assert_eq!(job.inputs()["k"], Value::Float(3.0));
    eng.abandon(job);
}

#[test]
fn ports_can_change_and_keep_their_wires() {
    let mut eng = Engine::new();
    let s = source(&mut eng, 3.0, counter());
    let m = scale(&mut eng, 2.0, counter());
    eng.connect(s, "out", m, "in", true).unwrap();
    // m grows a port and keeps "in"'s wire.
    eng.set_ports(
        m,
        vec![("in".into(), "float".into()), ("extra".into(), "any".into())],
        vec![("out".into(), "float".into())],
    )
    .unwrap();
    assert_eq!(eng.node(m).ok().and_then(|n| n.source_of("in")), Some((s, "out".to_string())));
    assert_eq!(eng.node(m).unwrap().inputs().len(), 2);
    // s loses "out": m.in loses its source.
    eng.set_ports(s, vec![], vec![("other".into(), "float".into())]).unwrap();
    assert_eq!(eng.node(m).ok().and_then(|n| n.source_of("in")), None);
    // m loses "in": nothing dangles at the source.
    eng.connect(s, "other", m, "extra", false).unwrap();
    eng.set_ports(m, vec![], vec![("out".into(), "float".into())]).unwrap();
    assert!(eng.graph().connections().is_empty());
}

#[test]
fn a_failed_host_gather_is_a_failed_job() {
    use weave_core::engine::CacheEntry;
    let mut eng = Engine::new();
    eng.set_host_driven(true);
    eng.types.register(900, "Strict", -1);
    eng.types.register(901, "Other", -1);
    eng.types.set_cast(900, 901, weave_core::types::Cast::Host);
    let spec_a = NodeSpec::new("A").output("out", "Strict");
    let a = eng.add_node(&spec_a, Box::new(FnKernel(|_: &ValueMap, _: &mut Context| out("out", 1.0))));
    let spec_b = NodeSpec::new("B").input("in", "Other").output("out", "any");
    let b = eng.add_node(&spec_b, Box::new(FnKernel(|_: &ValueMap, _: &mut Context| out("out", 1.0))));
    eng.connect(a, "out", b, "in", false).unwrap();
    eng.node_mut(a)
        .unwrap()
        .replace_cache(vec![("out".into(), CacheEntry { value: Value::Float(1.0), valid: true })]);
    let job = eng.prepare_host(b, ValueMap::new(), "thread", None).unwrap().unwrap();
    assert!(job.error().is_some(), "no host to cast: the gather failed");
    eng.abandon(job);
    assert!(eng.prepare_host(b, ValueMap::new(), "thread", None).unwrap().is_some(), "not stuck computing");
}

// ── host-owned state and the pull plan (R5c-3) ───────────────────────

#[test]
fn the_host_writes_flags_without_side_effects() {
    let mut eng = Engine::new();
    eng.events().record_events(true);
    let s = source(&mut eng, 1.0, counter());
    let m = scale(&mut eng, 2.0, counter());
    eng.connect(s, "out", m, "in", true).unwrap();
    eng.node_mut(s).unwrap().set_dirty_flag(false);
    eng.node_mut(m).unwrap().set_dirty_flag(false);
    eng.events().take_events();
    eng.node_mut(s).unwrap().set_dirty_flag(true);
    assert!(eng.node(s).unwrap().is_dirty());
    assert!(!eng.node(m).unwrap().is_dirty(), "no downstream dirtying");
    eng.node_mut(s).unwrap().set_state_quiet(NodeState::Disabled);
    assert_eq!(eng.node(s).unwrap().state(), NodeState::Disabled);
    assert!(eng.node(s).unwrap().values(NodeValues::LastValid).is_empty(), "no snapshot");
    assert!(eng.events().take_events().is_empty(), "and no events");
    eng.node_mut(m).unwrap().set_manual(true);
    eng.node_mut(m).unwrap().set_busy(true);
    assert!(eng.node(m).unwrap().is_manual() && eng.node(m).unwrap().is_busy());
}

#[test]
fn a_disabled_source_serves_the_values_its_host_stored() {
    let mut eng = Engine::new();
    eng.set_host_driven(true);
    let s = source(&mut eng, 1.0, counter());
    let m = scale(&mut eng, 2.0, counter());
    eng.connect(s, "out", m, "in", true).unwrap();
    eng.node_mut(s).unwrap().set_state_quiet(NodeState::Disabled);
    eng.node_mut(s).unwrap().set_disabled_behavior(DisabledBehavior::UseLastValid);
    eng.node_mut(s).unwrap().set_value(NodeValues::LastValid, "out", Value::Float(7.0));
    let job = eng.prepare_host(m, ValueMap::new(), "main", None).unwrap().unwrap();
    assert_eq!(job.inputs()["in"], Value::Float(7.0));
    eng.abandon(job);
    eng.node_mut(s).unwrap().set_disabled_behavior(DisabledBehavior::UseDefault);
    eng.node_mut(s).unwrap().set_value(NodeValues::PortDefaults, "out", Value::Float(-1.0));
    let job = eng.prepare_host(m, ValueMap::new(), "main", None).unwrap().unwrap();
    assert_eq!(job.inputs()["in"], Value::Float(-1.0));
    eng.abandon(job);
    assert_eq!(
        eng.node_mut(s).unwrap().remove_value(NodeValues::PortDefaults, "out"),
        Some(Value::Float(-1.0))
    );
    eng.node_mut(s).unwrap().clear_values(NodeValues::LastValid);
    assert!(eng.node(s).unwrap().values(NodeValues::LastValid).is_empty());
}

#[test]
fn the_pull_plan_is_the_order_the_recursion_evaluates_in() {
    // a -> b -> d, c -> d (d's inputs: b first, then c)
    let mut eng = Engine::new();
    let a = source(&mut eng, 1.0, counter());
    let c = source(&mut eng, 2.0, counter());
    let b = scale(&mut eng, 2.0, counter());
    let spec = NodeSpec::new("Add").input("x", "float").input("y", "float").output("out", "float");
    let d = eng.add_node(&spec, Box::new(FnKernel(|_: &ValueMap, _: &mut Context| out("out", 0.0))));
    eng.connect(a, "out", b, "in", true).unwrap();
    eng.connect(b, "out", d, "x", true).unwrap();
    eng.connect(c, "out", d, "y", true).unwrap();
    assert_eq!(eng.plan_pull(d, &[]).unwrap(), vec![a, b, c, d]);
    assert_eq!(eng.plan_pull(d, &[b]).unwrap(), vec![c, d], "visited: served from its cache");
    assert_eq!(eng.plan_pull(d, &[d]).unwrap(), vec![]);
    eng.node_mut(b).unwrap().set_busy(true);
    assert_eq!(eng.plan_pull(d, &[]).unwrap(), vec![c, d], "the host is computing b");
    eng.node_mut(b).unwrap().set_busy(false);
    eng.node_mut(b).unwrap().set_manual(true);
    assert!(!eng.is_pullable(b).unwrap());
    assert_eq!(eng.plan_pull(d, &[]).unwrap(), vec![c, d]);
    eng.node_mut(b).unwrap().set_state_quiet(NodeState::Passthrough);
    assert_eq!(eng.plan_pull(d, &[]).unwrap(), vec![a, b, c, d], "passthrough ignores manual");
    eng.node_mut(b).unwrap().set_state_quiet(NodeState::Disabled);
    assert_eq!(eng.plan_pull(d, &[]).unwrap(), vec![c, d]);
    eng.node_mut(c).unwrap().set_dirty_flag(false);
    eng.node_mut(d).unwrap().set_dirty_flag(false);
    assert_eq!(eng.plan_pull(d, &[]).unwrap(), vec![]);
}

#[test]
fn a_long_chain_plans_without_recursion() {
    let mut eng = Engine::new();
    let mut prev = source(&mut eng, 1.0, counter());
    let first = prev;
    for _ in 0..20_000 {
        let next = scale(&mut eng, 1.0, counter());
        eng.connect(prev, "out", next, "in", true).unwrap();
        prev = next;
    }
    let plan = eng.plan_pull(prev, &[]).unwrap();
    assert_eq!(plan.len(), 20_001);
    assert_eq!((plan[0], *plan.last().unwrap()), (first, prev));
}

#[test]
fn wiring_a_host_driven_engine_leaves_the_dirty_flags_to_the_host() {
    let mut eng = Engine::new();
    eng.set_host_driven(true);
    let s = source(&mut eng, 1.0, counter());
    let m = scale(&mut eng, 2.0, counter());
    eng.node_mut(m).unwrap().set_dirty_flag(false);
    eng.connect(s, "out", m, "in", true).unwrap();
    assert!(!eng.node(m).unwrap().is_dirty());
    eng.disconnect(m, "in").unwrap();
    assert!(!eng.node(m).unwrap().is_dirty());
}

// ── the host's dirty walk (R5c-5) ────────────────────────────────────

#[test]
fn the_dirty_walk_visits_in_pythons_order_and_expands_only_what_it_dirtied() {
    // r -> a -> c, r -> b -> c, b -> d ; c already dirty
    let mut eng = Engine::new();
    eng.set_host_driven(true);
    let r = source(&mut eng, 1.0, counter());
    let a = scale(&mut eng, 1.0, counter());
    let b = scale(&mut eng, 1.0, counter());
    let spec = NodeSpec::new("Add").input("x", "float").input("y", "float").output("out", "float");
    let c = eng.add_node(&spec, Box::new(FnKernel(|_: &ValueMap, _: &mut Context| out("out", 0.0))));
    let d = scale(&mut eng, 1.0, counter());
    let e = scale(&mut eng, 1.0, counter());
    eng.connect(r, "out", a, "in", true).unwrap();
    eng.connect(r, "out", b, "in", true).unwrap();
    eng.connect(a, "out", c, "x", true).unwrap();
    eng.connect(b, "out", c, "y", true).unwrap();
    eng.connect(b, "out", d, "in", true).unwrap();
    eng.connect(c, "out", e, "in", true).unwrap();
    for n in [r, a, b, d, e] {
        eng.node_mut(n).unwrap().set_dirty_flag(false);
    }
    eng.node_mut(c).unwrap().set_dirty_flag(true);
    // Stack: r expands to a, b (both turned); b is popped first (LIFO):
    // c (already dirty: listed, not expanded), d; then a: c seen.
    let visits = eng.walk_dirty(r).unwrap();
    assert_eq!(visits, vec![(a, true), (b, true), (c, false), (d, true)]);
    assert!(!eng.node(r).unwrap().is_dirty(), "the root is the caller's to mark");
    assert!(!eng.node(e).unwrap().is_dirty(), "below an already dirty node: not reached");
    assert!(eng.walk_dirty(r).unwrap().iter().all(|(_, turned)| !turned));
}

#[test]
fn dirtiness_never_crosses_an_exec_wire() {
    // a.done -exec-> b.run, a.out -float-> c.in
    let mut eng = Engine::new();
    let spec = NodeSpec::new("Step").input("run", "exec").output("done", "exec").output("out", "float");
    let step = || Box::new(FnKernel(|_: &ValueMap, _: &mut Context| out("out", 0.0)));
    let a = eng.add_node(&spec, step());
    let b = eng.add_node(&spec, step());
    let c = scale(&mut eng, 1.0, counter());
    eng.connect(a, "done", b, "run", true).unwrap();
    eng.connect(a, "out", c, "in", true).unwrap();
    for n in [a, b, c] {
        eng.node_mut(n).unwrap().set_dirty_flag(false);
    }
    eng.set_host_driven(true);
    assert_eq!(eng.walk_dirty(a).unwrap(), vec![(c, true)]);
    assert!(!eng.node(b).unwrap().is_dirty());
    eng.set_host_driven(false);
    eng.node_mut(c).unwrap().set_dirty_flag(false);
    eng.set_dirty(a);
    assert!(eng.node(c).unwrap().is_dirty() && !eng.node(b).unwrap().is_dirty());
}

#[test]
fn an_opaque_node_is_never_planned() {
    let mut eng = Engine::new();
    let s = source(&mut eng, 1.0, counter());
    let m = scale(&mut eng, 1.0, counter());
    eng.connect(s, "out", m, "in", true).unwrap();
    eng.node_mut(s).unwrap().set_opaque(true);
    assert!(!eng.is_pullable(s).unwrap());
    assert_eq!(eng.plan_pull(m, &[]).unwrap(), vec![m]);
}

// ── parameter events (R5d-2) ─────────────────────────────────────────

#[test]
fn a_parameter_edit_is_an_event_and_a_host_driven_engine_leaves_dirtying_to_its_host() {
    let mut eng = Engine::new();
    eng.set_host_driven(true);
    eng.events().record_events(true);
    eng.events().set_event_kinds(Some(vec!["param"]));
    let s = source(&mut eng, 1.0, counter());
    let m = scale(&mut eng, 2.0, counter());
    eng.connect(s, "out", m, "in", true).unwrap();
    eng.node_mut(s).unwrap().set_dirty_flag(false);
    eng.node_mut(m).unwrap().set_dirty_flag(false);
    eng.set_param(s, "v", Value::Float(4.0)).unwrap();
    assert_eq!(eng.node(s).and_then(|n| n.param("v")).unwrap(), Value::Float(4.0));
    assert!(!eng.node(s).unwrap().is_dirty() && !eng.node(m).unwrap().is_dirty(), "the host dirties");
    eng.walk_dirty(s).unwrap(); // a Dirty event, filtered out
    let events = eng.events().take_events();
    assert_eq!(events.len(), 1);
    assert!(matches!(&events[0], Event::Param(id, name) if *id == s && name == "v"));
    // Not host-driven: an edit dirties the node and its downstream.
    eng.set_host_driven(false);
    eng.set_param(s, "v", Value::Float(5.0)).unwrap();
    assert!(eng.node(s).unwrap().is_dirty() && eng.node(m).unwrap().is_dirty());
}

#[test]
fn wiring_is_an_event_too() {
    let mut eng = Engine::new();
    eng.set_host_driven(true);
    eng.events().record_events(true);
    eng.events().set_event_kinds(Some(vec!["wire"]));
    let s = source(&mut eng, 1.0, counter());
    let m = scale(&mut eng, 2.0, counter());
    eng.connect(s, "out", m, "in", true).unwrap();
    eng.disconnect(m, "in").unwrap();
    eng.disconnect(m, "in").unwrap(); // nothing to cut: no event
    assert_eq!(eng.events().take_events(), vec![Event::Wire(m, "in".into()), Event::Wire(m, "in".into())]);
}

#[test]
fn a_host_driven_engine_asks_its_host_for_a_state_change() {
    let mut eng = Engine::new();
    eng.set_host_driven(true);
    eng.events().record_events(true);
    eng.events().set_event_kinds(Some(vec!["state", "title"]));
    let s = source(&mut eng, 1.0, counter());
    eng.set_state(s, NodeState::Disabled).unwrap();
    assert_eq!(eng.node(s).unwrap().state(), NodeState::Normal, "the host sets it");
    eng.set_title(s, "Renamed").unwrap();
    assert_eq!(eng.node(s).unwrap().title(), "Renamed");
    assert_eq!(eng.events().take_events(), vec![Event::State(s, NodeState::Disabled), Event::Title(s)]);
}

#[test]
fn evaluating_a_node_whose_gather_runs_upstream_leaves_it_clean() {
    // The upstream run dirties its downstream on its way out, while the
    // node's own job is gathering: that is the input the job reads, not an
    // edit that makes its result stale (the C2 rerun rule must not fire).
    let (src_runs, runs) = (counter(), counter());
    let mut eng = Engine::new();
    let src = source(&mut eng, 2.0, src_runs.clone());
    let s = scale(&mut eng, 3.0, runs.clone());
    eng.connect(src, "out", s, "in", false).unwrap();
    eng.evaluate(s).unwrap();
    assert!(!eng.node(s).unwrap().is_dirty() && !eng.node(src).unwrap().is_dirty());
    assert_eq!(eng.request(s, "out").unwrap(), Value::Float(6.0));
    assert_eq!((src_runs.load(Ordering::SeqCst), runs.load(Ordering::SeqCst)), (1, 1), "nothing ran twice");
}

/// A reader with a file path that keeps three recent paths, and a plain one.
fn reader(eng: &mut Engine) -> NodeId {
    let mut spec = NodeSpec::new("Reader").output("out", "string");
    spec.params.push(weave_core::node::ParamSpec {
        name: "path".into(),
        role: Role::Internal,
        default: Value::str(""),
        persist: true,
        enabled: true,
        history: 3,
    });
    spec = spec.param("plain", Role::Internal, Value::str(""));
    eng.add_node(&spec, Box::new(FnKernel(|i: &ValueMap, _: &mut Context| out("out", i["path"].clone()))))
}

#[test]
fn a_path_with_a_history_remembers_the_newest_first_and_saves_them() {
    let mut eng = Engine::new();
    let r = reader(&mut eng);
    eng.evaluate(r).unwrap();
    for p in ["a", "b", "c", "a", "d", "  "] {
        eng.node_mut(r).and_then(|mut n| n.remember("path", p)).unwrap();
    }
    let recent = |eng: &Engine| eng.node(r).unwrap().params()["path"].recent.clone();
    assert_eq!(recent(&eng), ["d", "a", "c"], "moved to the front, cut to three, blanks skipped");
    assert!(!eng.node(r).unwrap().is_dirty(), "remembering is not an edit");
    eng.node_mut(r).and_then(|mut n| n.remember("plain", "x")).unwrap();
    assert!(eng.node(r).unwrap().params()["plain"].recent.is_empty(), "no history: nothing kept");
    assert!(eng.node_mut(r).and_then(|mut n| n.remember("nope", "x")).is_err());

    let saved = serial::path_history_json(&eng, r).expect("something to save");
    assert_eq!(saved, serde_json::json!({"path": ["d", "a", "c"]}));
    let mut again = Engine::new();
    let r2 = reader(&mut again);
    assert_eq!(serial::path_history_json(&again, r2), None);
    serial::restore_path_history(&mut again, r2, &saved);
    assert_eq!(recent(&again), ["d", "a", "c"]);
    // The hand-written Excel nodes saved a plain list: the first history control's.
    serial::restore_path_history(&mut again, r2, &serde_json::json!(["x", "", "y", "z", "w"]));
    assert_eq!(again.node(r2).unwrap().params()["path"].recent, ["x", "y", "z"]);
}

// ── live mid-compute effects (M4 / R3.1) ─────────────────────────────

#[test]
fn live_context_delivers_mid_compute_without_duplication_on_finish() {
    use std::sync::mpsc;
    use weave_core::node::{LiveEffect, LiveFrame};

    let mut eng = Engine::new();
    eng.events().record_events(true);
    let (mid_tx, mid_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let release_rx = Arc::new(std::sync::Mutex::new(release_rx));

    let spec =
        NodeSpec::new("Streamer").output("out", "int").param("status", Role::Display, Value::str("Idle"));
    let n = eng.add_node(
        &spec,
        Box::new(FnKernel(move |_: &ValueMap, ctx: &mut Context| {
            ctx.progress(42);
            ctx.display("status", Value::str("Mid-run"));
            ctx.stream("tokens", Value::str("chunk-1"));
            ctx.stream("tokens", Value::str("chunk-2"));
            let _ = mid_tx.send(());
            let _ = release_rx.lock().unwrap().recv();
            ctx.progress(100);
            ctx.display("status", Value::str("Done"));
            ctx.stream("tokens", Value::str("chunk-3"));
            out("out", 7i64)
        })),
    );

    let (live_tx, live_rx) = mpsc::channel::<LiveFrame>();
    let mut job = eng.prepare_live(n, live_tx).unwrap().unwrap();
    let gen1 = job.run_gen();
    assert_eq!(gen1, 1);
    assert_eq!(eng.node(n).unwrap().run_gen(), 1);

    let handle = std::thread::spawn(move || {
        job.run();
        job
    });

    mid_rx.recv().unwrap();
    // Job is still blocked in compute(): drain live frames right now.
    let mut frames = Vec::new();
    while frames.len() < 4 {
        frames.push(live_rx.recv().unwrap());
    }
    for f in &frames {
        assert!(eng.apply_live(f).unwrap(), "active run_gen must apply");
    }
    assert_eq!(eng.node(n).unwrap().progress(), 42);
    assert_eq!(eng.node(n).unwrap().displays()["status"], Value::str("Mid-run"));
    assert_eq!(
        eng.node_mut(n).unwrap().take_streams(),
        vec![("tokens".into(), Value::str("chunk-1")), ("tokens".into(), Value::str("chunk-2"))]
    );
    let mid_events = eng.events().take_events();
    assert_eq!(mid_events, vec![Event::Display(n, "status".into())]);

    release_tx.send(()).unwrap();
    let job = handle.join().unwrap();
    while let Ok(f) = live_rx.try_recv() {
        assert!(eng.apply_live(&f).unwrap());
    }
    let trailing_live_events = eng.events().take_events();
    assert_eq!(trailing_live_events, vec![Event::Display(n, "status".into())]);
    eng.finish(job);

    // No duplicate streams or duplicate Event::Display on finish.
    assert_eq!(eng.node_mut(n).unwrap().take_streams(), vec![("tokens".into(), Value::str("chunk-3"))]);
    assert_eq!(eng.node(n).unwrap().progress(), 100);
    assert_eq!(eng.node(n).unwrap().displays()["status"], Value::str("Done"));
    let finish_events = eng.events().take_events();
    assert!(
        !finish_events.iter().any(|e| matches!(e, Event::Display(..))),
        "live display already emitted; finish must not duplicate: {finish_events:?}"
    );
    assert!(finish_events.contains(&Event::Evaluated(n)));
    assert_eq!(eng.node(n).unwrap().cached("out"), Value::Int(7));

    // Stale frame after finish (node no longer computing) is rejected.
    let stale = LiveFrame { node: n, run_gen: gen1, effect: LiveEffect::Progress { percent: 11 } };
    assert!(!eng.apply_live(&stale).unwrap());
    assert_eq!(eng.node(n).unwrap().progress(), 100);
}

#[test]
fn live_context_falls_back_to_batch_when_unattached_or_disconnected() {
    use std::sync::mpsc;
    use weave_core::node::LiveFrame;

    // 1. Standard prepare() without live channel buffers and applies on finish.
    let mut eng = Engine::new();
    let spec = NodeSpec::new("Batch").output("out", "int").param("status", Role::Display, Value::str("Idle"));
    let n = eng.add_node(
        &spec,
        Box::new(FnKernel(|_: &ValueMap, ctx: &mut Context| {
            ctx.progress(75);
            ctx.display("status", Value::str("BatchDone"));
            ctx.stream("s", Value::Int(1));
            out("out", 1i64)
        })),
    );
    eng.evaluate(n).unwrap();
    assert_eq!(eng.node(n).unwrap().progress(), 75);
    assert_eq!(eng.node(n).unwrap().displays()["status"], Value::str("BatchDone"));
    assert_eq!(eng.node_mut(n).unwrap().take_streams(), vec![("s".into(), Value::Int(1))]);

    // 2. Dropped receiver falls back to batch buffer cleanly on finish.
    let (live_tx, live_rx) = mpsc::channel::<LiveFrame>();
    drop(live_rx);
    eng.set_dirty(n);
    let mut job = eng.prepare_live(n, live_tx).unwrap().unwrap();
    assert_eq!(job.run_gen(), 2);
    job.run();
    eng.finish(job);
    assert_eq!(eng.node_mut(n).unwrap().take_streams(), vec![("s".into(), Value::Int(1))]);
}

#[test]
fn apply_live_rejects_stale_run_gen_rerun_and_removed_node() {
    use std::sync::mpsc;
    use weave_core::node::{LiveEffect, LiveFrame};

    let mut eng = Engine::new();
    let spec = NodeSpec::new("Guard").output("out", "int");
    let n = eng.add_node(&spec, Box::new(FnKernel(|_: &ValueMap, _: &mut Context| out("out", 1i64))));

    let (live_tx, _live_rx) = mpsc::channel::<LiveFrame>();
    let job = eng.prepare_live(n, live_tx).unwrap().unwrap();
    let gen1 = job.run_gen();

    // Wrong run_gen rejected.
    let wrong_gen = LiveFrame { node: n, run_gen: gen1 + 1, effect: LiveEffect::Progress { percent: 50 } };
    assert!(!eng.apply_live(&wrong_gen).unwrap());
    assert_eq!(eng.node(n).unwrap().progress(), 0);

    // Correct run_gen accepted while computing and !rerun.
    let ok_frame = LiveFrame { node: n, run_gen: gen1, effect: LiveEffect::Progress { percent: 50 } };
    assert!(eng.apply_live(&ok_frame).unwrap());
    assert_eq!(eng.node(n).unwrap().progress(), 50);

    // Dirtying while computing sets rerun=true -> live frames from stale run rejected.
    eng.set_dirty(n);
    assert!(eng.node(n).unwrap().wants_rerun());
    let after_edit = LiveFrame { node: n, run_gen: gen1, effect: LiveEffect::Progress { percent: 80 } };
    assert!(!eng.apply_live(&after_edit).unwrap());
    assert_eq!(eng.node(n).unwrap().progress(), 50);

    eng.abandon(job);
    eng.remove_node(n).unwrap();
    assert!(!eng.apply_live(&ok_frame).unwrap(), "removed node returns Ok(false)");
}

#[test]
fn slow_task_emits_live_progress_and_status_text_mid_compute() {
    use std::sync::mpsc;
    use weave_core::node::{LiveEffect, LiveFrame};

    let cat = Catalog::builtin();
    let entry = cat.get("weave.demo.slow").unwrap();
    let mut eng = Engine::new();
    let n = eng.add_node(&entry.spec, (entry.make)());
    // A shared CI runner can coalesce the kernel's 15 ms sleeps into longer
    // stalls, so a 0.12 s run may finish after one loop step. Give CI enough
    // wall clock for several steps; locally keep the short run.
    let duration = if std::env::var_os("CI").is_some() { 0.8 } else { 0.12 };
    eng.set_param(n, "duration_s", Value::Float(duration)).unwrap();

    let (live_tx, live_rx) = mpsc::channel::<LiveFrame>();
    let mut job = eng.prepare_live(n, live_tx).unwrap().unwrap();
    let handle = std::thread::spawn(move || {
        job.run();
        job
    });
    // Wait for several live frames with a bounded deadline, then join and
    // drain anything else the job sent.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut frames: Vec<LiveFrame> = Vec::new();
    let mut progress_frames = 0usize;
    while progress_frames < 4 && !handle.is_finished() {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        assert!(!left.is_zero(), "SlowTask did not emit progress updates in time");
        match live_rx.recv_timeout(left) {
            Ok(frame) => {
                if matches!(frame.effect, LiveEffect::Progress { .. }) {
                    progress_frames += 1;
                }
                frames.push(frame);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                panic!("SlowTask did not emit progress updates in time");
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    let job = handle.join().unwrap();
    frames.extend(live_rx.try_iter());
    let progresses: Vec<i32> = frames
        .iter()
        .filter_map(|f| match f.effect {
            LiveEffect::Progress { percent } => Some(percent),
            _ => None,
        })
        .collect();
    let displays: Vec<String> = frames
        .iter()
        .filter_map(|f| match &f.effect {
            LiveEffect::Display { name, value } if name == "status_text" => {
                value.as_str().map(str::to_string)
            }
            _ => None,
        })
        .collect();
    assert!(progresses.len() >= 4, "expected multiple progress updates, got {progresses:?}");
    assert_eq!(progresses.last().copied(), Some(100));
    assert!(displays.iter().any(|s| s.starts_with("Running")), "{displays:?}");
    assert!(displays.last().is_some_and(|s| s.starts_with("Done in")), "{displays:?}");
    for f in &frames {
        assert!(eng.apply_live(f).unwrap());
    }
    eng.finish(job);
    assert_eq!(eng.node(n).unwrap().progress(), 100);
}

// ── detached runs (M-S9b, SILK_RUST_PLAN.md §15.3 / §17.3) ───────────

mod detached {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use weave_core::engine::{DetachedRun, Engine, NodeId};
    use weave_core::node::{
        Context, DetachedOutcome, FnKernel, Kernel, KernelError, KernelOutput, LiveEffect, LiveFrame,
        NodeSpec, NodeState, Role,
    };
    use weave_core::value::{Value, ValueMap};

    /// The tokens `Kernel::cancel_detached` was called with.
    type Cancelled = Arc<Mutex<Vec<String>>>;

    /// A kernel that hands its work to a thread and returns at once: the
    /// thread shows `steps` frames, then ends the run with `tag` as its
    /// output and `tag-state` as the kernel state it keeps. With no live sink
    /// (a blocking evaluation) it computes in line.
    struct Detacher {
        tag: String,
        steps: usize,
        step_for: Duration,
        state: Value,
        runs: Arc<AtomicUsize>,
        cancelled: Cancelled,
    }

    impl Detacher {
        fn new(tag: &str, steps: usize) -> (Self, Cancelled) {
            let cancelled: Cancelled = Arc::default();
            let me = Detacher {
                tag: tag.into(),
                steps,
                step_for: Duration::from_millis(2),
                state: Value::str(format!("{tag}-state")),
                runs: Arc::new(AtomicUsize::new(0)),
                cancelled: cancelled.clone(),
            };
            (me, cancelled)
        }
    }

    impl Kernel for Detacher {
        fn compute(&mut self, _: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
            self.runs.fetch_add(1, Ordering::SeqCst);
            let Some(handle) = ctx.live_handle() else {
                // No live channel: nothing would ever end the run.
                return Ok(KernelOutput::Map(ValueMap::from([("out".to_string(), Value::str(&self.tag))])));
            };
            let (tag, steps, step_for) = (self.tag.clone(), self.steps, self.step_for);
            std::thread::spawn(move || {
                for step in 0..steps {
                    std::thread::sleep(step_for);
                    handle.progress((((step + 1) * 100) / steps.max(1)) as i32);
                    handle.display("status", Value::str(format!("{tag}:{step}")));
                    handle.stream("tokens", Value::str(format!("{tag}:{step}")));
                }
                handle.finish(DetachedOutcome::Complete {
                    outputs: ValueMap::from([("out".to_string(), Value::str(&tag))]),
                    pulses: Vec::new(),
                    displays: vec![("status".to_string(), Value::str(format!("{tag}:done")))],
                    state: Some(Value::str(format!("{tag}-state"))),
                });
            });
            Ok(KernelOutput::Detached { token: format!("run-{}", self.tag) })
        }

        fn get_state(&self) -> Value {
            self.state.clone()
        }

        fn set_state(&mut self, state: &Value) {
            self.state = state.clone();
        }

        fn cancel_detached(&mut self, token: &str) {
            self.cancelled.lock().unwrap().push(token.to_string());
        }
    }

    /// The node below a detached one: `out = in!`, counting its runs.
    fn downstream(eng: &mut Engine, runs: Arc<AtomicUsize>) -> NodeId {
        let spec = NodeSpec::new("Add").input("in", "string").output("out", "string");
        eng.add_node(
            &spec,
            Box::new(FnKernel(move |i: &ValueMap, _: &mut Context| {
                runs.fetch_add(1, Ordering::SeqCst);
                let text = i.get("in").and_then(Value::as_str).unwrap_or_default().to_string();
                Ok(KernelOutput::Map(ValueMap::from([("out".to_string(), Value::str(format!("{text}!")))])))
            })),
        )
    }

    /// Run the node's job to completion on this thread and apply it.
    fn evaluate(eng: &mut Engine, id: NodeId, live: &std::sync::mpsc::Sender<LiveFrame>) {
        let Some(mut job) = eng.prepare_live(id, live.clone()).unwrap() else { panic!("no job") };
        job.run();
        eng.finish(job);
    }

    #[test]
    fn a_detached_kernel_keeps_the_node_busy_and_its_ending_fills_the_outputs() {
        let mut eng = Engine::new();
        let (kernel, _) = Detacher::new("chat", 3);
        let runs = kernel.runs.clone();
        let spec = NodeSpec::new("Detacher").output("out", "string").param(
            "status",
            Role::Display,
            Value::str("Idle"),
        );
        let n = eng.add_node(&spec, Box::new(kernel));
        let (tx, rx) = std::sync::mpsc::channel();

        evaluate(&mut eng, n, &tx);

        assert!(eng.node(n).unwrap().is_detached(), "the node runs elsewhere");
        assert!(eng.node(n).unwrap().is_computing(), "and shows as computing");
        assert_eq!(eng.node(n).unwrap().state(), NodeState::Normal);
        assert!(eng.node(n).unwrap().is_dirty(), "its outputs are not there yet");
        assert_eq!(eng.node(n).unwrap().detached().map(|r| r.token.as_str()), Some("run-chat"));
        assert_eq!(eng.node(n).unwrap().cached("out"), Value::None, "no output until the run ends");
        assert_eq!(runs.load(Ordering::SeqCst), 1);
        // Computed once: a second prepare while the run is out is refused.
        assert!(eng.prepare_live(n, tx.clone()).unwrap().is_none());

        // The frames the task sent carry the job's run_gen and apply.
        let generation = eng.node(n).unwrap().run_gen();
        let mut ending = None;
        let deadline = Instant::now() + Duration::from_secs(10);
        while ending.is_none() {
            assert!(Instant::now() < deadline, "the run never ended");
            let Ok(frame) = rx.recv_timeout(Duration::from_secs(10)) else { panic!("no frame") };
            assert_eq!((frame.node, frame.run_gen), (n, generation));
            match frame.effect {
                LiveEffect::Complete(outcome) => ending = Some(*outcome),
                _ => assert!(eng.apply_live(&frame).unwrap(), "an active detached run applies"),
            }
        }
        assert_eq!(eng.node(n).unwrap().progress(), 100);
        assert_eq!(eng.node(n).unwrap().displays()["status"], Value::str("chat:2"));
        assert_eq!(eng.node_mut(n).unwrap().take_streams().len(), 3);

        let ending = ending.expect("the run ended");
        assert!(eng.finish_detached(n, generation, ending).unwrap(), "the ending applies");
        assert!(!eng.node(n).unwrap().is_detached());
        assert!(!eng.node(n).unwrap().is_computing());
        assert!(!eng.node(n).unwrap().is_dirty(), "done: the node is clean");
        assert_eq!(eng.node(n).unwrap().cached("out"), Value::str("chat"));
        assert_eq!(eng.node(n).unwrap().displays()["status"], Value::str("chat:done"));
        assert_eq!(eng.node(n).unwrap().kernel_state(), Value::str("chat-state"), "the run's state is kept");
        // A second ending for the same generation has nothing to apply to.
        assert!(!eng.finish_detached(n, generation, DetachedOutcome::done(ValueMap::new())).unwrap());
    }

    #[test]
    fn a_stale_ending_is_dropped_and_a_stopped_run_stays_the_nodes_until_it_stops() {
        let mut eng = Engine::new();
        let (kernel, _) = Detacher::new("first", 1);
        let spec = NodeSpec::new("Detacher").output("out", "string");
        let n = eng.add_node(&spec, Box::new(kernel));
        let (tx, rx) = std::sync::mpsc::channel();
        evaluate(&mut eng, n, &tx);
        let generation = eng.node(n).unwrap().run_gen();

        // An ending from another generation of the node.
        assert!(!eng.finish_detached(n, generation + 7, DetachedOutcome::done(ValueMap::new())).unwrap());
        assert!(eng.node(n).unwrap().is_detached(), "the run out is still the node's");
        assert_eq!(eng.node(n).unwrap().cached("out"), Value::None);

        // Stopped: the run is no longer the node's, and the ending the task
        // still sends is dropped.
        assert!(eng.cancel_detached(n).unwrap());
        assert!(!eng.node(n).unwrap().is_detached());
        assert!(!eng.node(n).unwrap().is_computing());
        assert!(eng.node(n).unwrap().is_dirty(), "a stopped run leaves the node to run again");
        let late = rx.iter().find(|f| matches!(f.effect, LiveEffect::Complete(_)));
        let late = late.expect("the task still sends its ending");
        let LiveEffect::Complete(outcome) = late.effect else { unreachable!() };
        assert!(!eng.finish_detached(n, late.run_gen, *outcome).unwrap());
        assert_eq!(eng.node(n).unwrap().cached("out"), Value::None);
        assert!(!eng.cancel_detached(n).unwrap(), "nothing left to stop");
    }

    #[test]
    fn an_upstream_edit_marks_a_detached_node_inputs_changed_and_never_cancels_it() {
        let mut eng = Engine::new();
        let up = eng.add_node(
            &NodeSpec::new("Src").output("out", "string").param("v", Role::Internal, Value::str("one")),
            Box::new(FnKernel(|i: &ValueMap, _: &mut Context| {
                Ok(KernelOutput::Map(ValueMap::from([("out".to_string(), i["v"].clone())])))
            })),
        );
        let (kernel, cancelled) = Detacher::new("chat", 1);
        let spec = NodeSpec::new("Detacher").input("in", "string").output("out", "string");
        let n = eng.add_node(&spec, Box::new(kernel));
        eng.connect(up, "out", n, "in", false).unwrap();
        let (tx, _rx) = std::sync::mpsc::channel();
        evaluate(&mut eng, n, &tx);
        assert!(eng.node(n).unwrap().is_detached());

        // An upstream edit: *inputs changed*, and the run is left alone.
        eng.set_param(up, "v", Value::str("two")).unwrap();
        assert!(eng.node(n).unwrap().inputs_changed(), "the node shows inputs changed");
        assert!(!eng.node(n).unwrap().wants_rerun(), "a detached run is never stale");
        assert!(eng.node(n).unwrap().is_detached(), "the run goes on");
        assert!(cancelled.lock().unwrap().is_empty(), "no cancel hook was called");

        // The run's ending clears it.
        let generation = eng.node(n).unwrap().run_gen();
        assert!(eng.finish_detached(n, generation, DetachedOutcome::done(ValueMap::new())).unwrap());
        assert!(!eng.node(n).unwrap().inputs_changed());
    }

    #[test]
    fn disabling_deleting_or_stopping_a_detached_node_calls_the_cancel_hook_with_its_token() {
        let mut eng = Engine::new();
        let spec = NodeSpec::new("Detacher").output("out", "string");
        let (tx, _rx) = std::sync::mpsc::channel();
        let (kernel, cancelled) = Detacher::new("a", 1);
        let n = eng.add_node(&spec, Box::new(kernel));
        evaluate(&mut eng, n, &tx);
        assert!(eng.node(n).unwrap().is_detached());

        eng.set_state(n, NodeState::Disabled).unwrap();
        assert_eq!(*cancelled.lock().unwrap(), ["run-a"], "disable stops the run, by token");
        assert!(!eng.node(n).unwrap().is_detached());

        // Re-enabled and run again, then deleted.
        eng.set_state(n, NodeState::Normal).unwrap();
        evaluate(&mut eng, n, &tx);
        assert!(eng.node(n).unwrap().is_detached());
        eng.remove_node(n).unwrap();
        assert_eq!(*cancelled.lock().unwrap(), ["run-a", "run-a"], "delete stops the run too");

        // An explicit stop, and one sweep of every run.
        let (kernel, cancelled_b) = Detacher::new("b", 1);
        let m = eng.add_node(&spec, Box::new(kernel));
        evaluate(&mut eng, m, &tx);
        assert!(eng.cancel_detached(m).unwrap());
        assert_eq!(*cancelled_b.lock().unwrap(), ["run-b"]);
        let (kernel, cancelled_c) = Detacher::new("c", 1);
        let p = eng.add_node(&spec, Box::new(kernel));
        evaluate(&mut eng, p, &tx);
        assert_eq!(eng.cancel_all_detached(), 1, "one run was out");
        assert_eq!(*cancelled_c.lock().unwrap(), ["run-c"]);
        assert_eq!(eng.cancel_all_detached(), 0);
    }

    #[test]
    fn a_detached_runs_ending_fires_its_pulses_and_wakes_its_downstream() {
        let mut eng = Engine::new();
        let (kernel, _) = Detacher::new("chat", 1);
        let spec = NodeSpec::new("Detacher").output("out", "string").output("done", "string").param(
            "status",
            Role::Display,
            Value::str("Idle"),
        );
        let n = eng.add_node(&spec, Box::new(kernel));
        let runs = Arc::new(AtomicUsize::new(0));
        let below = downstream(&mut eng, runs.clone());
        let woken = Arc::new(AtomicUsize::new(0));
        let manual = eng.add_node(
            &NodeSpec::new("Manual").input("in", "string").output("out", "string").manual(true),
            Box::new(FnKernel({
                let woken = woken.clone();
                move |_: &ValueMap, _: &mut Context| {
                    woken.fetch_add(1, Ordering::SeqCst);
                    Ok(KernelOutput::Map(ValueMap::from([("out".to_string(), Value::str("pulsed"))])))
                }
            })),
        );
        eng.connect(n, "out", below, "in", false).unwrap();
        eng.connect(n, "done", manual, "in", false).unwrap();
        let (tx, _rx) = std::sync::mpsc::channel();
        evaluate(&mut eng, n, &tx);
        assert!(eng.node(below).unwrap().is_dirty());

        let generation = eng.node(n).unwrap().run_gen();
        let outcome = DetachedOutcome::Complete {
            outputs: ValueMap::from([("out".to_string(), Value::str("hi"))]),
            pulses: vec![("done".to_string(), Value::str("go"))],
            displays: vec![("status".to_string(), Value::str("done"))],
            state: None,
        };
        assert!(eng.finish_detached(n, generation, outcome).unwrap());
        assert_eq!(woken.load(Ordering::SeqCst), 1, "the pulse ran the manual node wired to it");
        assert_eq!(eng.node(manual).unwrap().cached("out"), Value::str("pulsed"));
        assert_eq!(eng.request(below, "out").unwrap(), Value::str("hi!"), "downstream reads the outputs");
        assert_eq!(runs.load(Ordering::SeqCst), 1);
        assert_eq!(DetachedRun { token: "t".into(), run_gen: 3 }.token, "t");
    }
}

fn typed_source(eng: &mut Engine, ty: &str, value: Value) -> NodeId {
    let spec = NodeSpec::new("TypedSrc").output("out", ty).param("v", Role::Internal, value);
    eng.add_node(&spec, Box::new(FnKernel(|i: &ValueMap, _: &mut Context| out("out", i["v"].clone()))))
}

#[test]
fn a_failing_math_node_leaves_downstream_without_a_value() {
    let catalog = Catalog::builtin();
    let mut eng = Engine::new();
    let m_entry = catalog.get("weave.math.arithmetic").unwrap();
    let f_entry = catalog.get("weave.math.unary").unwrap();

    let a = typed_source(&mut eng, "int", Value::Int(10));
    let b = typed_source(&mut eng, "int", Value::Int(0));
    let div = eng.add_node(&m_entry.spec, (m_entry.make)());
    eng.set_title(div, "Divide").unwrap();
    let next = eng.add_node(&f_entry.spec, (f_entry.make)());
    eng.set_param(div, "op", Value::str("true_divide")).unwrap();
    eng.set_param(next, "op", Value::str("abs")).unwrap();
    eng.connect(a, "out", div, "A", true).unwrap();
    eng.connect(b, "out", div, "B", true).unwrap();
    eng.connect(div, "result", next, "val", true).unwrap();

    let res = eng.request(next, "result").unwrap();
    assert_eq!(res, Value::None, "downstream receives None instead of 0.0");
    assert_eq!(eng.node(div).unwrap().state(), NodeState::Error);
    let root_err = eng.node(div).unwrap().last_error().unwrap();
    assert_eq!(root_err.message, "Cannot divide by zero");
    assert!(!root_err.upstream);
    assert_eq!(eng.node(div).unwrap().displays()["status"], Value::str(""));
    assert_eq!(eng.node(next).unwrap().state(), NodeState::Error);
    let next_err = eng.node(next).unwrap().last_error().unwrap();
    assert_eq!(next_err.message, "No value for val (Number): \"Divide\" failed");
    assert!(next_err.upstream);
    assert_eq!(eng.node(next).unwrap().displays()["status"], Value::str(""));
}

#[test]
fn scalar_math_division_by_zero_clears_status_instead_of_showing_waiting_for_input() {
    let catalog = Catalog::builtin();
    let mut eng = Engine::new();
    let m_entry = catalog.get("weave.math.arithmetic").unwrap();

    let a = typed_source(&mut eng, "int", Value::Int(10));
    let b = typed_source(&mut eng, "int", Value::Int(2));
    let div = eng.add_node(&m_entry.spec, (m_entry.make)());
    eng.set_param(div, "op", Value::str("true_divide")).unwrap();
    eng.connect(a, "out", div, "A", true).unwrap();
    eng.connect(b, "out", div, "B", true).unwrap();

    assert_eq!(eng.request(div, "result").unwrap(), Value::Float(5.0));
    assert_eq!(eng.node(div).unwrap().displays()["status"], Value::str("Result: 5.000000"));

    eng.set_param(b, "v", Value::Int(0)).unwrap();
    let _ = eng.request(div, "result").unwrap();
    assert!(!eng.node(div).unwrap().cache_entry("result").unwrap().valid);
    assert_eq!(eng.node(div).unwrap().state(), NodeState::Error);
    assert_eq!(eng.node(div).unwrap().last_error().unwrap().message, "Cannot divide by zero");
    assert_eq!(eng.node(div).unwrap().displays()["status"], Value::str(""));

    eng.set_param(b, "v", Value::Int(5)).unwrap();
    assert_eq!(eng.request(div, "result").unwrap(), Value::Float(2.0));
    assert_eq!(eng.node(div).unwrap().state(), NodeState::Normal);
    assert_eq!(eng.node(div).unwrap().displays()["status"], Value::str("Result: 2.000000"));
}

#[test]
fn upstream_failure_blocks_field_fallback_and_recovers() {
    let catalog = Catalog::builtin();
    let mut eng = Engine::new();
    let m_entry = catalog.get("weave.math.arithmetic").unwrap();
    let f_entry = catalog.get("weave.math.unary").unwrap();

    let a = typed_source(&mut eng, "int", Value::Int(10));
    let b = typed_source(&mut eng, "int", Value::Int(2));
    let div = eng.add_node(&m_entry.spec, (m_entry.make)());
    eng.set_title(div, "Divide").unwrap();
    let add = eng.add_node(&m_entry.spec, (m_entry.make)());
    eng.set_title(add, "Add").unwrap();
    let tail = eng.add_node(&f_entry.spec, (f_entry.make)());
    eng.set_title(tail, "Abs").unwrap();

    let one = typed_source(&mut eng, "int", Value::Int(1));
    eng.set_param(div, "op", Value::str("true_divide")).unwrap();
    eng.set_param(add, "B", Value::Float(1.0)).unwrap();
    eng.set_param(tail, "op", Value::str("abs")).unwrap();
    eng.connect(a, "out", div, "A", true).unwrap();
    eng.connect(b, "out", div, "B", true).unwrap();
    eng.connect(one, "out", add, "A", true).unwrap();
    eng.connect(div, "result", add, "B", true).unwrap();
    eng.connect(add, "result", tail, "val", true).unwrap();

    // Works first: 1 + (10 / 2) = 6.0.
    eng.run(None);
    assert_eq!(eng.node(tail).unwrap().cached("result"), Value::Float(6.0));

    // Divide fails: Add must NOT fall back to its B field (1.0).
    eng.set_param(b, "v", Value::Int(0)).unwrap();
    eng.run(None);
    assert_eq!(eng.node(div).unwrap().state(), NodeState::Error);
    assert!(!eng.node(div).unwrap().last_error().unwrap().upstream);
    assert_eq!(eng.node(add).unwrap().state(), NodeState::Error);
    assert_eq!(
        eng.node(add).unwrap().last_error().unwrap().message,
        "No value for B (Number): \"Divide\" failed"
    );
    assert!(eng.node(add).unwrap().last_error().unwrap().upstream);
    assert!(!eng.node(add).unwrap().cache_entry("result").unwrap().valid);
    assert_eq!(eng.node(tail).unwrap().state(), NodeState::Error);
    assert_eq!(
        eng.node(tail).unwrap().last_error().unwrap().message,
        "No value for val (Number): \"Add\" failed"
    );
    assert!(eng.node(tail).unwrap().last_error().unwrap().upstream);

    // Fix root cause: entire chain recovers by itself with no edit to Add or Abs.
    eng.set_param(b, "v", Value::Int(5)).unwrap();
    eng.run(None);
    assert_eq!(eng.node(div).unwrap().state(), NodeState::Normal);
    assert_eq!(eng.node(add).unwrap().state(), NodeState::Normal);
    assert_eq!(eng.node(tail).unwrap().state(), NodeState::Normal);
    assert_eq!(eng.node(tail).unwrap().cached("result"), Value::Float(3.0));

    // Same behaviour in run_parallel.
    eng.set_param(b, "v", Value::Int(0)).unwrap();
    eng.run_parallel(None, Some(2));
    assert_eq!(eng.node(div).unwrap().state(), NodeState::Error);
    assert_eq!(eng.node(add).unwrap().state(), NodeState::Error);
    assert_eq!(eng.node(tail).unwrap().state(), NodeState::Error);
}

#[test]
fn upstream_failure_edge_cases_defaults_disabled_none_passthrough_cancel_and_host() {
    let catalog = Catalog::builtin();
    let m_entry = catalog.get("weave.math.arithmetic").unwrap();

    // 1. Node reading a missing input with a default (like get_or("x", 10)) still fails.
    let mut eng = Engine::new();
    let a = typed_source(&mut eng, "int", Value::Int(1));
    let b = typed_source(&mut eng, "int", Value::Int(0));
    let div = eng.add_node(&m_entry.spec, (m_entry.make)());
    eng.set_title(div, "Div").unwrap();
    eng.set_param(div, "op", Value::str("true_divide")).unwrap();
    eng.connect(a, "out", div, "A", true).unwrap();
    eng.connect(b, "out", div, "B", true).unwrap();

    let default_runs = counter();
    let dr = default_runs.clone();
    let def_node = eng.add_node(
        &NodeSpec::new("WithDefault").input("x", "number").output("out", "int"),
        Box::new(FnKernel(move |i: &ValueMap, _: &mut Context| {
            dr.fetch_add(1, Ordering::SeqCst);
            let v = i.get("x").and_then(Value::as_f64).unwrap_or(10.0) as i64;
            out("out", Value::Int(v))
        })),
    );
    eng.connect(div, "result", def_node, "x", true).unwrap();
    eng.run(None);
    assert_eq!(default_runs.load(Ordering::SeqCst), 0, "downstream kernel must not run");
    assert_eq!(
        eng.node(def_node).unwrap().last_error().unwrap().message,
        "No value for x (Number): \"Div\" failed"
    );

    // 2. Host-gathered inputs (prepare_labelled) also fail when upstream failed.
    let job = eng.prepare_labelled(def_node, ValueMap::new(), None).unwrap().unwrap();
    eng.finish(job);
    assert!(eng.node(def_node).unwrap().last_error().unwrap().upstream);

    // 3. prepare_host with an override on the wire bypasses the failed source.
    let mut overrides = ValueMap::new();
    overrides.insert("x".into(), Value::Int(42));
    let mut job = eng.prepare_host(def_node, overrides, "main", None).unwrap().unwrap();
    job.run();
    eng.finish(job);
    assert_eq!(eng.node(def_node).unwrap().state(), NodeState::Normal);
    assert_eq!(eng.node(def_node).unwrap().cached("out"), Value::Int(42));

    // 4. Two wires from the same failed node fail cleanly on the first input port.
    let both = eng.add_node(&m_entry.spec, (m_entry.make)());
    eng.connect(div, "result", both, "A", true).unwrap();
    eng.connect(div, "result", both, "B", true).unwrap();
    eng.run(None);
    assert_eq!(
        eng.node(both).unwrap().last_error().unwrap().message,
        "No value for A (Number): \"Div\" failed"
    );

    // 5. Passthrough downstream does NOT turn into Error.
    let pass = eng.add_node(&m_entry.spec, (m_entry.make)());
    eng.set_state(pass, NodeState::Passthrough).unwrap();
    eng.connect(div, "result", pass, "A", true).unwrap();
    eng.run(None);
    assert_eq!(eng.node(pass).unwrap().state(), NodeState::Passthrough);
    assert!(eng.node(pass).unwrap().last_error().is_none());

    // 6. Disabled source, Normal-None source, and cancelled source still allow fallback.
    let mut eng2 = Engine::new();
    let src_disabled = typed_source(&mut eng2, "int", Value::Int(99));
    eng2.set_state(src_disabled, NodeState::Disabled).unwrap();
    let src_none = typed_source(&mut eng2, "number", Value::None);
    let src_cancel = eng2.add_node(
        &NodeSpec::new("CancelSrc").output("out", "number"),
        Box::new(FnKernel(|_: &ValueMap, ctx: &mut Context| {
            ctx.cancel_flag().store(true, Ordering::Relaxed);
            Err(KernelError::cancelled("Cancelled"))
        })),
    );
    let one = typed_source(&mut eng2, "int", Value::Int(1));
    for src in [src_disabled, src_none, src_cancel] {
        let m = eng2.add_node(&m_entry.spec, (m_entry.make)());
        eng2.set_param(m, "B", Value::Float(7.0)).unwrap();
        eng2.connect(one, "out", m, "A", true).unwrap();
        eng2.connect(src, "out", m, "B", true).unwrap();
        assert_eq!(eng2.request(m, "result").unwrap(), Value::Int(8));
        assert_eq!(eng2.node(m).unwrap().state(), NodeState::Normal);
    }

    // 7. Cycle with a failed node terminates cleanly and names the direct neighbour.
    let mut eng3 = Engine::new();
    let cyc_a = eng3.add_node(
        &NodeSpec::new("CycA").input("x", "number").output("y", "number"),
        Box::new(FnKernel(|_: &ValueMap, _: &mut Context| Err(KernelError::new("root")))),
    );
    eng3.set_title(cyc_a, "CycA").unwrap();
    let cyc_b = eng3.add_node(
        &NodeSpec::new("CycB").input("x", "number").output("y", "number"),
        Box::new(FnKernel(|i: &ValueMap, _: &mut Context| out("y", i["x"].clone()))),
    );
    eng3.connect(cyc_a, "y", cyc_b, "x", true).unwrap();
    eng3.connect(cyc_b, "y", cyc_a, "x", true).unwrap();
    eng3.run(None);
    assert_eq!(eng3.node(cyc_a).unwrap().last_error().unwrap().message, "root");
    assert_eq!(
        eng3.node(cyc_b).unwrap().last_error().unwrap().message,
        "No value for x (Number): \"CycA\" failed"
    );
}

#[test]
fn unwritten_displays_reset_on_failure_and_recover_in_pull_and_background_paths() {
    let make_spec = || {
        let mut spec = NodeSpec::new("DisplayFail")
            .input("x", "int")
            .output("out", "int")
            .param("fail", Role::Internal, false)
            .param("status", Role::Display, "Waiting for input")
            .param("detail", Role::Display, "")
            .param("content", Role::Display, "")
            .param("count", Role::Display, 0_i64)
            .param("kept", Role::Display, "init");
        spec.params.iter_mut().find(|p| p.name == "kept").unwrap().persist = true;
        spec
    };
    let make_kernel = || {
        Box::new(FnKernel(|i: &ValueMap, ctx: &mut Context| {
            if i.get("fail") == Some(&Value::Bool(true)) {
                ctx.display("detail", "Failed: bad input");
                return Err(KernelError::new("bad input"));
            }
            ctx.display("status", "Shape: (3)");
            ctx.display("detail", "ok");
            ctx.display("content", "# Heading");
            ctx.display("count", Value::Int(7));
            ctx.display("kept", "keep me");
            let x = match i.get("x") {
                Some(Value::Int(v)) => *v,
                _ => 1,
            };
            out("out", Value::Int(x))
        }))
    };

    // 1. Pull path: succeed -> fail -> succeed, plus blocked downstream node.
    let mut eng = Engine::new();
    eng.events().record_events(true);
    let n = eng.add_node(&make_spec(), make_kernel());
    let down = eng.add_node(&make_spec(), make_kernel());
    eng.connect(n, "out", down, "x", true).unwrap();

    assert_eq!(eng.request(down, "out").unwrap(), Value::Int(1));
    assert_eq!(eng.node(n).unwrap().displays()["status"], Value::str("Shape: (3)"));
    assert_eq!(eng.node(n).unwrap().displays()["content"], Value::str("# Heading"));
    assert_eq!(eng.node(down).unwrap().displays()["status"], Value::str("Shape: (3)"));
    let _ = eng.events().take_events();

    eng.set_param(n, "fail", Value::Bool(true)).unwrap();
    let _ = eng.events().take_events();
    eng.run(None);
    let events = eng.events().take_events();
    assert_eq!(eng.node(n).unwrap().displays()["status"], Value::str(""));
    assert_eq!(eng.node(n).unwrap().displays()["content"], Value::str(""));
    assert_eq!(eng.node(n).unwrap().displays()["count"], Value::Int(0));
    assert_eq!(eng.node(n).unwrap().displays()["detail"], Value::str("Failed: bad input"));
    assert_eq!(eng.node(n).unwrap().displays()["kept"], Value::str("keep me"));
    assert!(events.contains(&Event::Display(n, "status".into())));
    assert!(events.contains(&Event::Display(n, "content".into())));
    assert!(events.contains(&Event::Display(n, "count".into())));
    // Downstream blocked by upstream failure clears unwritten text displays and resets others.
    assert_eq!(eng.node(down).unwrap().displays()["status"], Value::str(""));
    assert_eq!(eng.node(down).unwrap().displays()["detail"], Value::str(""));
    assert_eq!(eng.node(down).unwrap().displays()["content"], Value::str(""));
    assert_eq!(eng.node(down).unwrap().displays()["count"], Value::Int(0));
    assert_eq!(eng.node(down).unwrap().displays()["kept"], Value::str("keep me"));
    assert!(events.contains(&Event::Display(down, "status".into())));

    eng.set_param(n, "fail", Value::Bool(false)).unwrap();
    eng.run(None);
    assert_eq!(eng.node(n).unwrap().displays()["status"], Value::str("Shape: (3)"));
    assert_eq!(eng.node(down).unwrap().displays()["status"], Value::str("Shape: (3)"));

    // 2. Background job path with live channel.
    let mut eng2 = Engine::new();
    eng2.events().record_events(true);
    let m = eng2.add_node(&make_spec(), make_kernel());
    let (tx, rx) = std::sync::mpsc::channel();
    let run_live =
        |eng: &mut Engine, id: NodeId, tx: &std::sync::mpsc::Sender<_>, rx: &std::sync::mpsc::Receiver<_>| {
            let mut job = eng.prepare_live(id, tx.clone()).unwrap().unwrap();
            std::thread::spawn(move || {
                job.run();
                job
            })
            .join()
            .map(|job| {
                while let Ok(frame) = rx.try_recv() {
                    let _ = eng.apply_live(&frame);
                }
                eng.finish(job);
            })
            .unwrap();
        };
    run_live(&mut eng2, m, &tx, &rx);
    assert_eq!(eng2.node(m).unwrap().displays()["status"], Value::str("Shape: (3)"));
    assert_eq!(eng2.node(m).unwrap().displays()["content"], Value::str("# Heading"));
    let _ = eng2.events().take_events();

    eng2.set_param(m, "fail", Value::Bool(true)).unwrap();
    let _ = eng2.events().take_events();
    run_live(&mut eng2, m, &tx, &rx);
    let events = eng2.events().take_events();
    assert_eq!(eng2.node(m).unwrap().displays()["status"], Value::str(""));
    assert_eq!(eng2.node(m).unwrap().displays()["content"], Value::str(""));
    assert_eq!(eng2.node(m).unwrap().displays()["count"], Value::Int(0));
    assert_eq!(eng2.node(m).unwrap().displays()["detail"], Value::str("Failed: bad input"));
    assert_eq!(eng2.node(m).unwrap().displays()["kept"], Value::str("keep me"));
    assert!(events.contains(&Event::Display(m, "status".into())));
    assert!(events.contains(&Event::Display(m, "content".into())));

    eng2.set_param(m, "fail", Value::Bool(false)).unwrap();
    run_live(&mut eng2, m, &tx, &rx);
    assert_eq!(eng2.node(m).unwrap().displays()["status"], Value::str("Shape: (3)"));
    assert_eq!(eng2.node(m).unwrap().displays()["detail"], Value::str("ok"));
}

#[test]
fn math_number_output_connects_to_float_int_string_and_array_ports() {
    let catalog = Catalog::builtin();
    let mut eng = Engine::new();
    let m_entry = catalog.get("weave.math.arithmetic").unwrap();
    let big = (1_i64 << 53) + 1;

    let a = typed_source(&mut eng, "int", Value::Int(big));
    let b = typed_source(&mut eng, "int", Value::Int(1));
    let add = eng.add_node(&m_entry.spec, (m_entry.make)());
    eng.connect(a, "out", add, "A", true).unwrap();
    eng.connect(b, "out", add, "B", true).unwrap();

    let echo = |ty: &str| NodeSpec::new("Echo").input("x", ty).output("y", ty);
    let passthrough = |i: &ValueMap, _: &mut Context| out("y", i["x"].clone());
    let to_int = eng.add_node(&echo("int"), Box::new(FnKernel(passthrough)));
    let to_float = eng.add_node(&echo("float"), Box::new(FnKernel(passthrough)));
    let to_str = eng.add_node(&echo("string"), Box::new(FnKernel(passthrough)));
    let to_arr = eng.add_node(&echo("ndarray"), Box::new(FnKernel(passthrough)));

    eng.connect(add, "result", to_int, "x", true).unwrap();
    eng.connect(add, "result", to_float, "x", true).unwrap();
    eng.connect(add, "result", to_str, "x", true).unwrap();
    eng.connect(add, "result", to_arr, "x", true).unwrap();

    assert!(matches!(eng.request(to_int, "y").unwrap(), Value::Int(x) if x == big + 1));
    assert!(matches!(eng.request(to_float, "y").unwrap(), Value::Float(_)));
    assert_eq!(eng.request(to_str, "y").unwrap(), Value::str("9007199254740994"));
    let Value::Array(arr) = eng.request(to_arr, "y").unwrap() else { panic!("expected 0-d array") };
    assert_eq!(arr.as_slice::<i64>().unwrap(), &[big + 1]);
}

#[test]
fn unwired_b_takes_type_of_a_while_wired_b_keeps_its_type_across_save_and_load() {
    let catalog = Catalog::builtin();
    let big = (1_i64 << 53) + 1;
    let m_entry = catalog.get("weave.math.arithmetic").unwrap();
    let c_entry = catalog.get("weave.core.constant").unwrap();

    // Unwired B = 2.0 with integer A gives exact integer result.
    let mut eng = Engine::new();
    let a = eng.add_node(&c_entry.spec, (c_entry.make)());
    let add_unwired = eng.add_node(&m_entry.spec, (m_entry.make)());
    eng.set_param(a, "value", Value::Int(big)).unwrap();
    eng.set_param(add_unwired, "B", Value::Float(2.0)).unwrap();
    eng.connect(a, "out", add_unwired, "A", false).unwrap();
    assert!(matches!(eng.request(add_unwired, "result").unwrap(), Value::Int(x) if x == big + 2));
    assert_eq!(eng.node(add_unwired).unwrap().displays()["status"], Value::str("Result: 9007199254740995"));

    // Unwired B = 2.0 with float A gives float result.
    eng.set_param(a, "value", Value::Float(5.0)).unwrap();
    assert!(matches!(eng.request(add_unwired, "result").unwrap(), Value::Float(x) if x == 7.0));

    // Wired B = 2.0 with integer A keeps float type -> float result.
    let b_float = eng.add_node(&c_entry.spec, (c_entry.make)());
    let add_wired = eng.add_node(&m_entry.spec, (m_entry.make)());
    eng.set_param(a, "value", Value::Int(5)).unwrap();
    eng.set_param(b_float, "value", Value::Float(2.0)).unwrap();
    eng.connect(a, "out", add_wired, "A", false).unwrap();
    eng.connect(b_float, "out", add_wired, "B", false).unwrap();
    assert!(matches!(eng.request(add_wired, "result").unwrap(), Value::Float(x) if x == 7.0));

    // Save and reload keeps Int(5) and Float(2.0) distinct.
    let saved = serial::save(&eng, None).unwrap();
    let mut loaded = Engine::new();
    let (ids, warnings) = serial::load(&mut loaded, &saved, &catalog).unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    let (loaded_a, loaded_unwired, loaded_b, loaded_wired) = (ids[0], ids[1], ids[2], ids[3]);
    assert!(matches!(loaded.node(loaded_a).unwrap().params()["value"].value, Value::Int(5)));
    assert!(matches!(loaded.node(loaded_b).unwrap().params()["value"].value, Value::Float(x) if x == 2.0));
    assert!(matches!(loaded.node(loaded_unwired).unwrap().params()["B"].value, Value::Float(x) if x == 2.0));
    assert!(matches!(loaded.request(loaded_unwired, "result").unwrap(), Value::Int(7)));
    assert!(matches!(loaded.request(loaded_wired, "result").unwrap(), Value::Float(x) if x == 7.0));

    // Wired B = Int(2) with integer A gives exact integer result.
    loaded.set_param(loaded_b, "value", Value::Int(2)).unwrap();
    assert!(matches!(loaded.request(loaded_wired, "result").unwrap(), Value::Int(7)));
}

fn build_failing_fanout(
    wide: bool,
    downstream_count: usize,
) -> (Engine, NodeId, Vec<NodeId>, Arc<AtomicUsize>) {
    let mut eng = Engine::new();
    let runs = Arc::new(AtomicUsize::new(0));
    let runs_c = runs.clone();
    let fail_spec = NodeSpec::new("FailOnce").output("out", "int").param("fail", Role::Internal, true);
    let fail = eng.add_node(
        &fail_spec,
        Box::new(FnKernel(move |i: &ValueMap, _: &mut Context| {
            runs_c.fetch_add(1, Ordering::SeqCst);
            if i.get("fail") == Some(&Value::Bool(true)) {
                Err(KernelError::new("boom"))
            } else {
                out("out", Value::Int(42))
            }
        })),
    );
    eng.set_title(fail, "FailOnce").unwrap();
    let mut down = Vec::with_capacity(downstream_count);
    let mut prev = fail;
    for k in 0..downstream_count {
        let d = eng.add_node(
            &NodeSpec::new("Pass").input("x", "int").output("out", "int").param("x", Role::Input, 1_i64),
            Box::new(FnKernel(|i: &ValueMap, _: &mut Context| out("out", i["x"].clone()))),
        );
        eng.set_title(d, &format!("D{k}")).unwrap();
        let src = if wide { fail } else { prev };
        eng.connect(src, "out", d, "x", true).unwrap();
        down.push(d);
        prev = d;
    }
    (eng, fail, down, runs)
}

#[test]
fn a_failing_node_runs_once_for_chain_and_wide_graphs_across_all_paths() {
    for wide in [false, true] {
        let shape = if wide { "wide" } else { "chain" };

        // 1. evaluate(last)
        let (mut eng, fail, down, runs) = build_failing_fanout(wide, 20);
        let last = *down.last().unwrap();
        eng.evaluate(last).unwrap();
        assert_eq!(runs.load(Ordering::SeqCst), 1, "{shape}: evaluate(last)");
        assert!(eng.node(fail).unwrap().is_dirty(), "{shape}: failed node stays dirty");
        assert!(eng.node(last).unwrap().is_dirty(), "{shape}: blocked node stays dirty");
        assert_eq!(eng.node(fail).unwrap().last_error().unwrap().message, "boom");
        assert!(eng.node(last).unwrap().last_error().unwrap().upstream);

        // 2. evaluate each node in order
        let (mut eng, fail, down, runs) = build_failing_fanout(wide, 20);
        eng.evaluate(fail).unwrap();
        for &d in &down {
            eng.evaluate(d).unwrap();
        }
        assert_eq!(runs.load(Ordering::SeqCst), 1, "{shape}: evaluate each in order");
        assert!(eng.node(down[19]).unwrap().last_error().unwrap().upstream);

        // 3. run(None) and a second run(None)
        let (mut eng, fail, down, runs) = build_failing_fanout(wide, 20);
        eng.run(None);
        assert_eq!(runs.load(Ordering::SeqCst), 1, "{shape}: first run(None)");
        eng.run(None);
        assert_eq!(runs.load(Ordering::SeqCst), 2, "{shape}: second run(None) retries once more");

        // Changing a setting of the failed node recovers the whole graph in one run.
        eng.set_param(fail, "fail", Value::Bool(false)).unwrap();
        eng.run(None);
        assert_eq!(runs.load(Ordering::SeqCst), 3, "{shape}: recovery run");
        for &d in &down {
            assert_eq!(eng.node(d).unwrap().state(), NodeState::Normal, "{shape}: recovered");
            assert_eq!(eng.node(d).unwrap().cache_entry("out").unwrap().value, Value::Int(42));
            assert!(!eng.node(d).unwrap().is_dirty());
        }

        // 4. run_parallel(None, None) and with explicit threads
        let (mut eng, _fail, down, runs) = build_failing_fanout(wide, 20);
        eng.run_parallel(None, None);
        assert_eq!(runs.load(Ordering::SeqCst), 1, "{shape}: run_parallel(None, None)");
        assert!(eng.node(down[19]).unwrap().last_error().unwrap().upstream);

        let (mut eng, _fail, down, runs) = build_failing_fanout(wide, 20);
        eng.run_parallel(None, Some(4));
        assert_eq!(runs.load(Ordering::SeqCst), 1, "{shape}: run_parallel(None, Some(4))");
        assert!(eng.node(down[19]).unwrap().last_error().unwrap().upstream);

        // 5. Background path (prepare_live for each node in order)
        let (mut eng, fail, down, runs) = build_failing_fanout(wide, 20);
        let (tx, rx) = std::sync::mpsc::channel();
        for id in std::iter::once(fail).chain(down.iter().copied()) {
            let mut job = eng.prepare_live(id, tx.clone()).unwrap().unwrap();
            std::thread::spawn(move || {
                job.run();
                job
            })
            .join()
            .map(|job| {
                while let Ok(frame) = rx.try_recv() {
                    let _ = eng.apply_live(&frame);
                }
                eng.finish(job);
            })
            .unwrap();
        }
        assert_eq!(runs.load(Ordering::SeqCst), 1, "{shape}: background prepare_live in order");
        assert!(eng.node(down[19]).unwrap().last_error().unwrap().upstream);
    }
}

#[test]
fn failing_node_with_two_failing_inputs_and_recovery_edges() {
    // 1. Two failing inputs feeding one node: each failing node runs once per graph run.
    let mut eng = Engine::new();
    let r1 = Arc::new(AtomicUsize::new(0));
    let r2 = Arc::new(AtomicUsize::new(0));
    let (r1c, r2c) = (r1.clone(), r2.clone());
    let f1 = eng.add_node(
        &NodeSpec::new("F1").output("out", "int"),
        Box::new(FnKernel(move |_: &ValueMap, _: &mut Context| {
            r1c.fetch_add(1, Ordering::SeqCst);
            Err(KernelError::new("f1 boom"))
        })),
    );
    let f2 = eng.add_node(
        &NodeSpec::new("F2").output("out", "int"),
        Box::new(FnKernel(move |_: &ValueMap, _: &mut Context| {
            r2c.fetch_add(1, Ordering::SeqCst);
            Err(KernelError::new("f2 boom"))
        })),
    );
    let sink = eng.add_node(
        &NodeSpec::new("Sink")
            .input("a", "int")
            .input("b", "int")
            .output("out", "int")
            .param("a", Role::Input, 1_i64)
            .param("b", Role::Input, 2_i64),
        Box::new(FnKernel(|_: &ValueMap, _: &mut Context| out("out", Value::Int(0)))),
    );
    eng.connect(f1, "out", sink, "a", true).unwrap();
    eng.connect(f2, "out", sink, "b", true).unwrap();

    eng.run_parallel(None, None);
    assert_eq!(r1.load(Ordering::SeqCst), 1);
    assert_eq!(r2.load(Ordering::SeqCst), 1);
    assert!(eng.node(sink).unwrap().last_error().unwrap().upstream);

    // Re-evaluating sink directly does not re-run either failed input.
    eng.evaluate(sink).unwrap();
    assert_eq!(r1.load(Ordering::SeqCst), 1);
    assert_eq!(r2.load(Ordering::SeqCst), 1);

    // prepare_host pulling from the already-failed node does not re-run it.
    let job = eng.prepare_host(sink, ValueMap::new(), "main", Some("host")).unwrap().unwrap();
    eng.finish(job);
    assert_eq!(r1.load(Ordering::SeqCst), 1);
    assert_eq!(r2.load(Ordering::SeqCst), 1);

    // prepare_labelled fails immediately with upstream error.
    let mut manual_inputs = ValueMap::new();
    manual_inputs.insert("a".into(), Value::Int(1));
    manual_inputs.insert("b".into(), Value::Int(2));
    let job = eng.prepare_labelled(sink, manual_inputs, Some("host")).unwrap().unwrap();
    eng.finish(job);
    assert!(eng.node(sink).unwrap().last_error().unwrap().upstream);

    // Replacing the kernel clears the cached failure so the next pull runs it.
    eng.node_mut(f1)
        .unwrap()
        .set_kernel(Box::new(FnKernel(|_: &ValueMap, _: &mut Context| out("out", Value::Int(10)))))
        .unwrap();
    assert!(eng.is_pullable(f1).unwrap());
    assert_eq!(eng.request(f1, "out").unwrap(), Value::Int(10));

    // 2. Cancelled is not failed: next pull runs it again.
    let mut eng2 = Engine::new();
    let cancel_runs = Arc::new(AtomicUsize::new(0));
    let cc = cancel_runs.clone();
    let csrc = eng2.add_node(
        &NodeSpec::new("CancelOnce").output("out", "int"),
        Box::new(FnKernel(move |_: &ValueMap, ctx: &mut Context| {
            let n = cc.fetch_add(1, Ordering::SeqCst) + 1;
            if n == 1 {
                ctx.cancel_flag().store(true, Ordering::Relaxed);
                Err(KernelError::cancelled("cancelled"))
            } else {
                out("out", Value::Int(99))
            }
        })),
    );
    let cdown = eng2.add_node(
        &NodeSpec::new("Down").input("x", "int").output("out", "int"),
        Box::new(FnKernel(|i: &ValueMap, _: &mut Context| out("out", i["x"].clone()))),
    );
    eng2.connect(csrc, "out", cdown, "x", true).unwrap();
    eng2.evaluate(csrc).unwrap();
    assert_eq!(cancel_runs.load(Ordering::SeqCst), 1);
    assert!(eng2.is_pullable(csrc).unwrap(), "cancelled node stays pullable");
    assert_eq!(eng2.request(cdown, "out").unwrap(), Value::Int(99));
    assert_eq!(cancel_runs.load(Ordering::SeqCst), 2);

    // 3. Detached failure caches failure so downstream pull does not re-run it.
    let mut eng3 = Engine::new();
    let det_runs = Arc::new(AtomicUsize::new(0));
    let dc = det_runs.clone();
    let det = eng3.add_node(
        &NodeSpec::new("DetFail").output("out", "int"),
        Box::new(FnKernel(move |_: &ValueMap, _: &mut Context| {
            dc.fetch_add(1, Ordering::SeqCst);
            Ok(KernelOutput::Detached { token: "tok-1".into() })
        })),
    );
    let det_down = eng3.add_node(
        &NodeSpec::new("DetDown").input("x", "int").output("out", "int").param("x", Role::Input, 1_i64),
        Box::new(FnKernel(|i: &ValueMap, _: &mut Context| out("out", i["x"].clone()))),
    );
    eng3.connect(det, "out", det_down, "x", true).unwrap();
    let mut job = eng3.prepare(det).unwrap().unwrap();
    let run_gen = job.run_gen();
    job.run();
    eng3.finish(job);
    assert_eq!(det_runs.load(Ordering::SeqCst), 1);
    eng3.finish_detached(
        det,
        run_gen,
        weave_core::node::DetachedOutcome::Failed { message: "remote boom".into(), traceback: None },
    )
    .unwrap();
    assert!(!eng3.is_pullable(det).unwrap());
    eng3.evaluate(det_down).unwrap();
    assert_eq!(det_runs.load(Ordering::SeqCst), 1);
    assert!(eng3.node(det_down).unwrap().last_error().unwrap().upstream);
}
