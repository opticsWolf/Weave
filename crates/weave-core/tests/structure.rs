// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Dynamic shape hosted by the engine (R6, manifest P1): a node whose
//! ports and parameters are a function of its structure keys, with the
//! rules of the V6 `spec/structure.py` (`StructureTracker`) and of the
//! canvas host (`node/spec_host.py`: keep by name, park what goes,
//! bring it back).

use std::sync::Arc;

use weave_core::bindings::{BindingEvent, Bindings, SurfaceKind};
use weave_core::document::{Document, NodeFactory};
use weave_core::engine::{Engine, EngineError, Event, NodeId, ParkedWire};
use weave_core::history::Coalesce;
use weave_core::node::{
    Context, Hooks, Kernel, KernelError, KernelOutput, NodeSpec, ParamSpec, PortSpec, Role, Shape, Ui,
};
use weave_core::value::{Value, ValueMap};

/// `MultiIntOutputNode`: `count` outputs `o_i`, each with a value control
/// `v_i`; the count comes from the control or, wired, from upstream.
/// A count of 13 cannot be built (`structure()` raises).
struct Multi;
struct MultiHooks;

fn clamp(v: &Value) -> i64 {
    v.as_f64().map_or(2, |f| f as i64).clamp(1, 8)
}

fn port(name: &str, datatype: &str) -> PortSpec {
    PortSpec { name: name.into(), datatype: datatype.into() }
}

fn value_param(name: &str, role: Role, default: Value) -> ParamSpec {
    ParamSpec { name: name.into(), role, default, persist: true, enabled: true, history: 0 }
}

fn shape_for(count: i64) -> Shape {
    let mut params = vec![value_param("count", Role::Bidirectional, Value::Int(2))];
    params.extend((0..count).map(|i| value_param(&format!("v_{i}"), Role::Internal, Value::Int(i))));
    Shape {
        inputs: vec![port("count", "int")],
        outputs: (0..count).map(|i| port(&format!("o_{i}"), "int")).collect(),
        params,
    }
}

fn facts(count: i64) -> Value {
    Value::map([("count".to_string(), Value::Int(count))].into_iter().collect())
}

fn multi_spec() -> NodeSpec {
    let shape = shape_for(2);
    let mut spec = NodeSpec::new("Multi").dynamic(&["count"], facts(2));
    spec.inputs = shape.inputs;
    spec.outputs = shape.outputs;
    spec.params = shape.params;
    spec
}

impl Kernel for Multi {
    fn compute(&mut self, inputs: &ValueMap, _ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        let n = clamp(&inputs["count"]);
        Ok(KernelOutput::Map(
            (0..n)
                .map(|i| (format!("o_{i}"), inputs.get(&format!("v_{i}")).cloned().unwrap_or(Value::Int(-1))))
                .collect(),
        ))
    }
    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(MultiHooks))
    }
}

impl Hooks for MultiHooks {
    fn on_action(&self, _name: &str, _ui: &mut Ui) -> Result<(), KernelError> {
        Ok(())
    }
    fn facts(&self, values: &ValueMap) -> Result<Value, KernelError> {
        if values["count"] == Value::Int(13) {
            return Ok(facts(13));
        }
        Ok(facts(clamp(&values["count"])))
    }
    fn shape(&self, facts: &Value) -> Result<Shape, KernelError> {
        let Value::Map(m) = facts else { return Err(KernelError::new("bad facts")) };
        match m["count"] {
            Value::Int(13) => Err(KernelError::new("duplicate output name 'o_0'")),
            Value::Int(n) => Ok(shape_for(n)),
            _ => Err(KernelError::new("bad facts")),
        }
    }
}

/// `TypeAdapterNode`: `data_out` takes the type of what arrives at `data_in`
/// (a bare input: no control), and shows it.
struct Adapter;
struct AdapterHooks;

fn adapter_shape(datatype: &str) -> Shape {
    Shape {
        inputs: vec![port("data_in", "any")],
        outputs: vec![port("data_out", datatype)],
        params: vec![ParamSpec {
            name: "type".into(),
            role: Role::Display,
            default: Value::str("any"),
            persist: false,
            enabled: true,
            history: 0,
        }],
    }
}

impl Kernel for Adapter {
    fn compute(&mut self, inputs: &ValueMap, ctx: &mut Context) -> Result<KernelOutput, KernelError> {
        ctx.display("type", Value::str(kind(&inputs["data_in"])));
        Ok(KernelOutput::Map(ValueMap::from([("data_out".to_string(), inputs["data_in"].clone())])))
    }
    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(AdapterHooks))
    }
}

fn kind(v: &Value) -> &'static str {
    match v {
        Value::Float(_) | Value::Int(_) => "float",
        Value::Str(_) => "str",
        _ => "any",
    }
}

impl Hooks for AdapterHooks {
    fn on_action(&self, _name: &str, _ui: &mut Ui) -> Result<(), KernelError> {
        Ok(())
    }
    fn facts(&self, values: &ValueMap) -> Result<Value, KernelError> {
        Ok(Value::map([("type".to_string(), Value::str(kind(&values["data_in"])))].into_iter().collect()))
    }
    fn shape(&self, facts: &Value) -> Result<Shape, KernelError> {
        let Value::Map(m) = facts else { return Err(KernelError::new("bad facts")) };
        Ok(adapter_shape(m["type"].as_str().unwrap_or("any")))
    }
}

fn adapter_spec() -> NodeSpec {
    let shape = adapter_shape("any");
    let mut spec = NodeSpec::new("Adapter")
        .dynamic(&["data_in"], Value::map([("type".to_string(), Value::str("any"))].into_iter().collect()));
    spec.inputs = shape.inputs;
    spec.outputs = shape.outputs;
    spec.params = shape.params;
    spec
}

fn sink(eng: &mut Engine) -> NodeId {
    let spec = NodeSpec::new("Sink").input("x", "int").output("y", "int");
    eng.add_node(
        &spec,
        Box::new(weave_core::node::FnKernel(|i: &ValueMap, _c: &mut Context| {
            Ok(KernelOutput::Map(ValueMap::from([("y".to_string(), i["x"].clone())])))
        })),
    )
}

fn outputs(eng: &Engine, id: NodeId) -> Vec<String> {
    eng.node(id).unwrap().outputs().into_iter().map(|(n, _)| n).collect()
}

fn param_names(eng: &Engine, id: NodeId) -> Vec<String> {
    eng.node(id).unwrap().params().keys().cloned().collect()
}

#[test]
fn an_edit_of_a_structure_key_reshapes_the_node() {
    let mut eng = Engine::new();
    eng.events().record_events(true);
    let m = eng.add_node(&multi_spec(), Box::new(Multi));
    assert!(eng.node(m).unwrap().is_dynamic());
    assert_eq!(eng.node(m).unwrap().facts(), &facts(2));
    eng.events().take_events();

    eng.set_param(m, "count", Value::Int(4)).unwrap();
    assert_eq!(outputs(&eng, m), ["o_0", "o_1", "o_2", "o_3"]);
    assert_eq!(param_names(&eng, m), ["count", "v_0", "v_1", "v_2", "v_3"]);
    assert_eq!(
        eng.node(m).and_then(|n| n.param("v_3")).unwrap(),
        Value::Int(3),
        "a new control starts at its default"
    );
    assert_eq!(eng.node(m).unwrap().facts(), &facts(4));
    let events = eng.events().take_events();
    assert!(events.contains(&Event::Shape(m)) && events.contains(&Event::Ports(m)));
    assert_eq!(eng.request(m, "o_3").unwrap(), Value::Int(3));

    // The same facts change nothing (9 clamps to 8, then 8 again).
    eng.set_param(m, "count", Value::Int(9)).unwrap();
    eng.events().take_events();
    eng.set_param(m, "count", Value::Int(8)).unwrap();
    assert!(!eng.events().take_events().contains(&Event::Shape(m)), "unchanged facts: no reshape");

    // `facts_after_param` previews another structure key's facts without
    // touching the node; a key that is not structural leaves its facts as
    // they are.
    let current = eng.node(m).unwrap().facts().clone();
    assert_eq!(eng.facts_after_param(m, "count", &Value::Int(4)), Some(facts(4)));
    assert_eq!(eng.facts_after_param(m, "other", &Value::Int(4)), Some(current.clone()));
    assert_eq!(eng.node(m).unwrap().facts(), &current, "the preview did not reshape the node");
}

#[test]
fn what_a_shape_takes_away_is_parked_and_comes_back() {
    let mut eng = Engine::new();
    let m = eng.add_node(&multi_spec(), Box::new(Multi));
    let s = sink(&mut eng);
    eng.set_param(m, "count", Value::Int(4)).unwrap();
    eng.set_param(m, "v_3", Value::Int(30)).unwrap();
    eng.connect(m, "o_3", s, "x", false).unwrap();
    assert_eq!(eng.request(s, "y").unwrap(), Value::Int(30));

    eng.set_param(m, "count", Value::Int(3)).unwrap();
    assert_eq!(eng.node(s).ok().and_then(|n| n.source_of("x")), None, "the wire went with its port");
    assert!(eng.node(s).unwrap().is_dirty(), "the orphaned input re-evaluates");
    assert_eq!(
        eng.node(m).unwrap().parked_wires(),
        [ParkedWire { output: true, port: "o_3".into(), peer: s, peer_port: "x".into() }]
    );
    assert!(eng.node(m).and_then(|n| n.param("v_3")).is_err());

    eng.set_param(m, "count", Value::Int(4)).unwrap();
    assert_eq!(
        eng.node(s).ok().and_then(|n| n.source_of("x")),
        Some((m, "o_3".to_string())),
        "the parked wire is back"
    );
    assert_eq!(eng.node(m).and_then(|n| n.param("v_3")).unwrap(), Value::Int(30), "and the parked value");
    assert!(eng.node(m).unwrap().parked_wires().is_empty());
    assert_eq!(eng.request(s, "y").unwrap(), Value::Int(30));

    // An input rewired meanwhile is left alone, and the parked wire dropped.
    eng.set_param(m, "count", Value::Int(3)).unwrap();
    let other = sink(&mut eng);
    eng.connect(other, "y", s, "x", false).unwrap();
    eng.set_param(m, "count", Value::Int(4)).unwrap();
    assert_eq!(eng.node(s).ok().and_then(|n| n.source_of("x")), Some((other, "y".to_string())));
    assert!(eng.node(m).unwrap().parked_wires().is_empty());
}

#[test]
fn upstream_drives_the_shape_and_unplugging_hands_it_back_to_the_control() {
    let mut eng = Engine::new();
    let m = eng.add_node(&multi_spec(), Box::new(Multi));
    let src = eng.add_node(
        &NodeSpec::new("Five").output("out", "int"),
        Box::new(weave_core::node::FnKernel(|_: &ValueMap, _c: &mut Context| {
            Ok(KernelOutput::Scalar(Value::Int(5)))
        })),
    );
    eng.connect(src, "out", m, "count", false).unwrap();
    assert_eq!(outputs(&eng, m).len(), 2, "not known until a gather");
    eng.evaluate(m).unwrap();
    assert_eq!(outputs(&eng, m).len(), 5, "reshaped after the run");
    assert_eq!(
        eng.node(m).and_then(|n| n.param("count")).unwrap(),
        Value::Int(2),
        "the control is untouched"
    );
    // The run's values fill the new ports (v_4 was not a control yet).
    assert_eq!(eng.node(m).unwrap().cached("o_4"), Value::Int(-1));
    assert!(!eng.node(m).unwrap().is_dirty());

    eng.disconnect(m, "count").unwrap();
    assert_eq!(eng.node(m).unwrap().facts(), &facts(2), "back to the control at once");
    let cached: Vec<String> = eng.node(m).unwrap().cache_entries().into_iter().map(|(k, _)| k).collect();
    assert_eq!(cached, ["o_0", "o_1"], "values of ports that went are dropped");
}

#[test]
fn a_shape_that_cannot_be_built_keeps_the_node_as_it_was() {
    let mut eng = Engine::new();
    let m = eng.add_node(&multi_spec(), Box::new(Multi));
    eng.set_param(m, "count", Value::Int(3)).unwrap();
    let err = eng.set_param(m, "count", Value::Int(13)).unwrap_err();
    assert!(matches!(err, EngineError::Hook { ref name, .. } if name == "structure()"), "{err}");
    assert_eq!(eng.node(m).and_then(|n| n.param("count")).unwrap(), Value::Int(3), "the edit is undone");
    assert_eq!(eng.node(m).unwrap().facts(), &facts(3));
    assert_eq!(outputs(&eng, m).len(), 3);
}

#[test]
fn a_retype_parks_a_wire_its_type_cannot_carry_and_brings_it_back() {
    let mut eng = Engine::new();
    let a = eng.add_node(&adapter_spec(), Box::new(Adapter));
    let f = eng.add_node(&NodeSpec::new("F").output("out", "float").param("v", Role::Internal, 1.5), {
        Box::new(weave_core::node::FnKernel(|i: &ValueMap, _c: &mut Context| {
            Ok(KernelOutput::Scalar(i["v"].clone()))
        }))
    });
    let target = eng.add_node(
        &NodeSpec::new("T").input("x", "float").output("y", "float"),
        Box::new(weave_core::node::FnKernel(|i: &ValueMap, _c: &mut Context| {
            Ok(KernelOutput::Scalar(i["x"].clone()))
        })),
    );
    eng.connect(f, "out", a, "data_in", false).unwrap();
    eng.evaluate(a).unwrap();
    assert_eq!(eng.node(a).unwrap().outputs(), [("data_out".to_string(), "float".to_string())]);
    assert_eq!(eng.node(a).unwrap().displays()["type"], Value::str("float"));
    eng.connect(a, "data_out", target, "x", true).unwrap();

    // A string arrives: data_out becomes "str", which cannot feed a float.
    eng.set_param(f, "v", Value::str("hi")).unwrap();
    eng.evaluate(f).unwrap();
    eng.evaluate(a).unwrap();
    assert_eq!(eng.node(a).unwrap().outputs()[0].1, "str", "retyped in place");
    assert_eq!(eng.node(target).ok().and_then(|n| n.source_of("x")), None, "the wire is parked");
    // Back to a number: the wire returns.
    eng.set_param(f, "v", Value::Float(2.0)).unwrap();
    eng.evaluate(f).unwrap();
    eng.evaluate(a).unwrap();
    assert_eq!(eng.node(target).ok().and_then(|n| n.source_of("x")), Some((a, "data_out".to_string())));
}

struct Factory;

impl NodeFactory for Factory {
    fn make(&self, class_name: &str) -> Option<(NodeSpec, Box<dyn Kernel>)> {
        match class_name {
            "Multi" => Some((multi_spec(), Box::new(Multi))),
            "Sink" => Some((
                NodeSpec::new("Sink").input("x", "int").output("y", "int"),
                Box::new(weave_core::node::FnKernel(|i: &ValueMap, _c: &mut Context| {
                    Ok(KernelOutput::Map(ValueMap::from([("y".to_string(), i["x"].clone())])))
                })),
            )),
            _ => None,
        }
    }
}

fn settle(doc: &mut Document, eng: &Engine, now: &mut u64) {
    for _ in 0..8 {
        *now += 1;
        doc.tick(eng, *now);
    }
}

/// A document holding a Multi at count 4 with `v_3 = 30`, wired `o_3 -> sink.x`.
fn wired_doc() -> (Engine, Document, String, String, u64) {
    let mut eng = Engine::new();
    let mut doc = Document::new(Arc::new(Factory));
    let mut now = 0;
    let m = doc.add_node(&mut eng, "Multi", (0.0, 0.0), now).unwrap();
    let s = doc.add_node(&mut eng, "Sink", (200.0, 0.0), now).unwrap();
    settle(&mut doc, &eng, &mut now);
    doc.set_param(&mut eng, &m, "count", Value::Int(4), Coalesce::Window, now).unwrap();
    settle(&mut doc, &eng, &mut now);
    now += 10_000;
    doc.set_param(&mut eng, &m, "v_3", Value::Int(30), Coalesce::Window, now).unwrap();
    settle(&mut doc, &eng, &mut now);
    doc.connect(&mut eng, &m, "o_3", &s, "x", now).unwrap();
    settle(&mut doc, &eng, &mut now);
    (eng, doc, m, s, now)
}

#[test]
fn undo_of_a_count_change_brings_back_ports_wires_and_values() {
    let (mut eng, mut doc, m, s, mut now) = wired_doc();
    let (mid, sid) = (doc.resolve(&eng, &m).unwrap(), doc.resolve(&eng, &s).unwrap());
    now += 10_000;
    doc.set_param(&mut eng, &m, "count", Value::Int(2), Coalesce::Window, now).unwrap();
    settle(&mut doc, &eng, &mut now);
    assert_eq!(outputs(&eng, mid), ["o_0", "o_1"]);
    assert_eq!(eng.node(sid).ok().and_then(|n| n.source_of("x")), None);

    doc.undo(&mut eng, now).unwrap();
    settle(&mut doc, &eng, &mut now);
    assert_eq!(outputs(&eng, mid).len(), 4);
    assert_eq!(
        eng.node(sid).ok().and_then(|n| n.source_of("x")),
        Some((mid, "o_3".to_string())),
        "the wire is back"
    );
    assert_eq!(eng.node(mid).and_then(|n| n.param("v_3")).unwrap(), Value::Int(30), "the value is back");
    assert_eq!(eng.request(sid, "y").unwrap(), Value::Int(30));
}

#[test]
fn an_undone_delete_and_a_saved_session_keep_the_shape() {
    let (mut eng, mut doc, m, s, mut now) = wired_doc();
    doc.remove_nodes(&mut eng, std::slice::from_ref(&m), now).unwrap();
    settle(&mut doc, &eng, &mut now);
    doc.undo(&mut eng, now).unwrap();
    settle(&mut doc, &eng, &mut now);
    let mid = doc.resolve(&eng, &m).unwrap();
    let sid = doc.resolve(&eng, &s).unwrap();
    assert_eq!(outputs(&eng, mid).len(), 4, "rebuilt in the shape it had");
    assert_eq!(eng.node(mid).and_then(|n| n.param("v_3")).unwrap(), Value::Int(30));
    assert_eq!(eng.node(sid).ok().and_then(|n| n.source_of("x")), Some((mid, "o_3".to_string())));

    let saved = doc.save(&eng, serde_json::Value::Null).unwrap();
    let entry =
        saved["nodes"].as_array().unwrap().iter().find(|n| n["document"]["uid"] == m.as_str()).unwrap();
    assert_eq!(entry["document"]["facts"], serde_json::json!({"count": 4}));
    let text = weave_core::document::persist::to_text(&saved);

    let mut eng2 = Engine::new();
    let mut doc2 = Document::new(Arc::new(Factory));
    let loaded = doc2.load(&mut eng2, &saved).unwrap();
    assert!(loaded.dropped_wires.is_empty(), "{:?}", loaded.dropped_wires);
    let mid2 = doc2.resolve(&eng2, &m).unwrap();
    assert_eq!(outputs(&eng2, mid2).len(), 4);
    assert_eq!(eng2.node(mid2).and_then(|n| n.param("v_3")).unwrap(), Value::Int(30));
    let again = doc2.save(&eng2, serde_json::Value::Null).unwrap();
    assert_eq!(weave_core::document::persist::to_text(&again), text, "byte-stable");
}

#[test]
fn surfaces_rebuild_when_the_shape_changes() {
    let mut eng = Engine::new();
    eng.events().record_events(true);
    let mut doc = Document::new(Arc::new(Factory));
    let now = 0;
    let m = doc.add_node(&mut eng, "Multi", (0.0, 0.0), now).unwrap();
    let mut b = Bindings::new();
    let (view, params) = b.open(&mut doc, &eng, &m, SurfaceKind::Mirror).unwrap();
    assert_eq!(params.len(), 3);
    eng.events().take_events();
    b.write(&mut doc, &mut eng, view, "count", Value::Int(3), now).unwrap();
    let events = eng.events().take_events();
    b.on_engine_events(&mut doc, &mut eng, &events);
    let rebuilt = b.take_events().into_iter().find_map(|e| match e {
        BindingEvent::Rebuild { surface, params } if surface == view => Some(params),
        _ => None,
    });
    let names: Vec<String> = rebuilt.expect("a rebuild").into_iter().map(|p| p.name).collect();
    assert_eq!(names, ["count", "v_0", "v_1", "v_2"]);
}

#[test]
fn a_shape_change_that_cuts_a_structure_key_reshapes_the_node_it_fed() {
    let mut eng = Engine::new();
    let feed = eng.add_node(&multi_spec(), Box::new(Multi));
    let fed = eng.add_node(&multi_spec(), Box::new(Multi));
    eng.set_param(feed, "count", Value::Int(4)).unwrap();
    eng.set_param(feed, "v_3", Value::Int(5)).unwrap();
    eng.connect(feed, "o_3", fed, "count", false).unwrap();
    eng.evaluate(fed).unwrap();
    assert_eq!(eng.node(fed).unwrap().facts(), &facts(5), "upstream drives it");

    eng.set_param(feed, "count", Value::Int(3)).unwrap();
    assert_eq!(eng.node(fed).unwrap().facts(), &facts(2), "unplugged by the reshape: back to its control");
    eng.set_param(feed, "count", Value::Int(4)).unwrap();
    assert_eq!(
        eng.node(fed).ok().and_then(|n| n.source_of("count")),
        Some((feed, "o_3".to_string())),
        "rewired"
    );
    eng.evaluate(fed).unwrap();
    assert_eq!(eng.node(fed).unwrap().facts(), &facts(5));
}
