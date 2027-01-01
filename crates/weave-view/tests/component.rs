// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Components and drags without a window, on the declarations of
//! `plugins/component-lab`: what every place of a node shares
//! (`docs/PLUGIN_COMPONENTS_PLAN.md` §9.1).

use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value as J, json};
use weave_control::native::{NativeSession, host_catalog};
use weave_core::declaration::Declaration;
use weave_core::kernels::Entry;
use weave_core::node::{Context, Kernel, KernelError, KernelOutput};
use weave_core::value::ValueMap;
use weave_view::canvas::live_edit::SEND_EVERY;
use weave_view::component::{Commit, Env, FOOT, Measure, State, TITLE};
use weave_view::{CanvasView, Client, Local, Metrics};

/// Computes nothing: these tests are about values and rows.
struct Still;

impl Kernel for Still {
    fn compute(&mut self, _: &ValueMap, _: &mut Context) -> Result<KernelOutput, KernelError> {
        Ok(KernelOutput::Nothing)
    }
}

fn view() -> CanvasView<Local> {
    let mut catalog = host_catalog();
    for raw in component_lab::WEAVE_NODES.declarations() {
        let decl: Declaration = serde_json::from_value(raw).unwrap();
        let kind: &'static str = Box::leak(decl.kind.clone().into_boxed_str());
        catalog.add(Entry::new(kind, decl, || Box::new(Still)));
    }
    let all: Vec<Declaration> =
        catalog.kinds().into_iter().map(|k| catalog.get(k).unwrap().declaration.clone()).collect();
    let mut v =
        CanvasView::open(Local::with_session(Box::new(NativeSession::new(Arc::new(catalog), all)))).unwrap();
    v.set_metrics(Metrics {
        field_row: 34.0,
        text_row: 22.0,
        separator_row: 10.0,
        tall_row: 156.0,
        form_gap: 6.0,
        form_char: 7.0,
        form_inset: 10.0,
        ..Metrics::default()
    });
    v
}

fn add(v: &mut CanvasView<Local>, kind: &str) -> String {
    let made = v.client.call("node.add", json!({"kind": kind, "pos": [0.0, 0.0]})).unwrap();
    v.sync().unwrap();
    made["uid"].as_str().unwrap().to_string()
}

/// So long between two sends that a slow machine does not get there.
const NEVER: Duration = Duration::from_secs(3600);

/// What every place shows for control *name*, and what the node holds.
fn shown(v: &CanvasView<Local>, uid: &str, name: &str) -> J {
    v.form(uid).unwrap().get(name).unwrap().value.clone()
}

fn held(v: &mut CanvasView<Local>, uid: &str, name: &str) -> J {
    let node = v.client.call("node.describe", json!({"uid": uid})).unwrap();
    let params = node["params"].as_array().unwrap();
    params.iter().find(|p| p["name"] == name).unwrap()["value"].clone()
}

fn steps(v: &mut CanvasView<Local>) -> u64 {
    v.client.call("history.state", json!({})).unwrap()["undo_depth"].as_u64().unwrap()
}

fn height(v: &CanvasView<Local>, uid: &str) -> f64 {
    v.graph.nodes[uid].form_height
}

#[test]
fn a_drag_shows_at_once_and_is_one_step_however_slow() {
    let mut v = view();
    let e = add(&mut v, "LabEnvelope");
    let before = steps(&mut v);
    v.begin_drag(&e, Commit::Live).unwrap();
    // The decay handle: two controls in one gesture, with pauses past the
    // history's merge window (600 ms) and between single sends.
    for (decay, sustain) in [(500.0, 0.5), (600.0, 0.4), (700.0, 0.3)] {
        v.drag_to("decay", json!(decay)).unwrap();
        v.drag_to("sustain", json!(sustain)).unwrap();
        assert_eq!((shown(&v, &e, "decay"), shown(&v, &e, "sustain")), (json!(decay), json!(sustain)));
        std::thread::sleep(std::time::Duration::from_millis(350));
    }
    v.end_drag().unwrap();
    assert_eq!((held(&mut v, &e, "decay"), held(&mut v, &e, "sustain")), (json!(700.0), json!(0.3)));
    assert_eq!(steps(&mut v), before + 1);
    assert!(v.undo().unwrap());
    assert_eq!((shown(&v, &e, "decay"), shown(&v, &e, "sustain")), (json!(400.0), json!(0.6)));
}

#[test]
fn the_node_hears_of_a_drag_now_and_then_and_on_release_only_once() {
    let mut v = view();
    let s = add(&mut v, "LabSlow");
    v.set_send_every(NEVER);
    v.begin_drag(&s, Commit::Live).unwrap();
    v.drag_to("live", json!(0.6)).unwrap();
    v.drag_to("live", json!(0.7)).unwrap();
    assert_eq!((held(&mut v, &s, "live"), shown(&v, &s, "live")), (json!(0.6), json!(0.7)), "not each one");
    v.set_send_every(Duration::ZERO);
    v.flush_drag().unwrap();
    assert_eq!(held(&mut v, &s, "live"), json!(0.7), "the last is not left waiting");
    v.end_drag().unwrap();

    v.begin_drag(&s, Commit::Release).unwrap();
    v.drag_to("late", json!(0.9)).unwrap();
    v.flush_drag().unwrap();
    assert_eq!((held(&mut v, &s, "late"), shown(&v, &s, "late")), (json!(0.5), json!(0.9)));
    v.end_drag().unwrap();
    assert_eq!(held(&mut v, &s, "late"), json!(0.9));
}

#[test]
fn escape_leaves_no_step_and_an_unchanged_file() {
    let mut v = view();
    let e = add(&mut v, "LabEnvelope");
    v.client.call("history.mark_clean", json!({})).unwrap();
    let before = steps(&mut v);
    v.begin_drag(&e, Commit::Live).unwrap();
    v.drag_to("decay", json!(900.0)).unwrap();
    v.drag_to("sustain", json!(0.1)).unwrap();
    std::thread::sleep(SEND_EVERY * 2);
    v.flush_drag().unwrap();
    v.cancel();
    assert_eq!((held(&mut v, &e, "decay"), held(&mut v, &e, "sustain")), (json!(400.0), json!(0.6)));
    assert_eq!(steps(&mut v), before);
    let state = v.client.call("history.state", json!({})).unwrap();
    assert_eq!(state["dirty"], json!(false), "{state}");
    assert!(!v.is_dragging(&e));
}

#[test]
fn an_agents_edit_during_a_drag_is_a_step_of_its_own() {
    let mut v = view();
    let e = add(&mut v, "LabEnvelope");
    let before = steps(&mut v);
    v.begin_drag(&e, Commit::Live).unwrap();
    v.drag_to("decay", json!(900.0)).unwrap();
    v.client.call("param.set", json!({"uid": e, "name": "decay", "value": 50.0})).unwrap();
    v.client.call("param.set", json!({"uid": e, "name": "attack", "value": 60.0})).unwrap();
    v.sync().unwrap();
    assert_eq!(shown(&v, &e, "decay"), json!(900.0), "the drag wins until it ends");
    assert_eq!(shown(&v, &e, "attack"), json!(60.0));
    std::thread::sleep(SEND_EVERY * 2);
    v.drag_to("decay", json!(950.0)).unwrap();
    v.end_drag().unwrap();
    assert_eq!(held(&mut v, &e, "decay"), json!(950.0));
    assert!(steps(&mut v) >= before + 3, "the drag did not swallow the agent's");
}

#[test]
fn a_drag_ends_when_its_value_is_no_longer_its_own() {
    let mut v = view();
    // A wire takes the input over.
    let r = add(&mut v, "LabRange");
    let c = add(&mut v, "weave.core.constant");
    v.set_send_every(NEVER);
    v.begin_drag(&r, Commit::Live).unwrap();
    v.drag_to("low", json!(30.0)).unwrap();
    v.drag_to("low", json!(40.0)).unwrap();
    let wire = json!({"src": c, "output": "out", "dst": r, "input": "low", "check_types": false});
    v.client.call("wire.connect", wire).unwrap();
    v.sync().unwrap();
    assert!(!v.is_dragging(&r));
    v.end_drag().unwrap();
    assert_eq!(held(&mut v, &r, "low"), json!(30.0), "the last value it was sent");
    // The node goes.
    v.begin_drag(&r, Commit::Live).unwrap();
    v.drag_to("high", json!(90.0)).unwrap();
    v.set_view_state(&r, "range", "x", json!(1));
    v.client.call("node.remove", json!({"uids": [r]})).unwrap();
    v.sync().unwrap();
    assert!(!v.is_dragging(&r) && v.view_state(&r, "range").is_none());
    v.end_drag().unwrap();
}

#[test]
fn a_refused_value_snaps_back_everywhere() {
    let mut v = view();
    let m = add(&mut v, "LabMixer");
    v.begin_drag(&m, Commit::Live).unwrap();
    // Not one of the choices.
    let refused = v.drag_to("mode", json!("quadraphonic")).unwrap_err();
    assert!(refused.message.contains("quadraphonic"), "{refused}");
    assert!(!v.is_dragging(&m));
    assert_eq!(shown(&v, &m, "mode"), json!(0));
}

#[test]
fn a_component_takes_the_rows_it_shows_and_a_broken_one_takes_none() {
    let mut v = view();
    let t = add(&mut v, "LabTwins");
    let rows = |v: &CanvasView<Local>, uid: &str| {
        let form = v.form(uid).unwrap();
        let names = form.fields.iter().filter(|f| f.has_row()).map(|f| f.name.clone().unwrap());
        names.collect::<Vec<_>>()
    };
    assert_eq!(rows(&v, &t), ["first", "plain", "second"]);
    let b = add(&mut v, "LabBroken");
    assert_eq!(rows(&v, &b), ["value", "broken"]);
    assert!(v.form(&b).unwrap().get("broken").unwrap().component.is_none());
    let s = add(&mut v, "LabSlow");
    assert_eq!(rows(&v, &s), ["delay_ms", "slow"], "what it does not own keeps its row");
}

#[test]
fn a_node_is_as_tall_as_what_is_open_in_it() {
    let mut v = view();
    let e = add(&mut v, "LabEnvelope");
    // The drawing, a gap, a closed section, the foot, the form's gap.
    assert_eq!(height(&v, &e), 96.0 + 4.0 + TITLE + FOOT + 6.0);
    let closed = height(&v, &e);
    let width = v.graph.nodes[&e].form_width;
    v.set_view_state(&e, "envelope", "numbers", json!(true));
    assert_eq!(height(&v, &e), closed + 4.0 + 26.0 + 4.0 + 26.0);
    assert_eq!(v.graph.nodes[&e].form_width, width, "it does not jump sideways");
    // Two nodes of a kind do not share it.
    let other = add(&mut v, "LabEnvelope");
    assert_eq!(height(&v, &other), closed);

    // A value can hide a part, and dragging it resizes the node at once.
    let m = add(&mut v, "LabMixer");
    v.set_view_state(&m, "mixer", "tab", json!(1));
    let with = height(&v, &m);
    v.set_param(&m, "limit", json!(false)).unwrap();
    assert_eq!(height(&v, &m), with - 26.0 - 4.0);
    // A tab that is not there is the last one that is.
    v.set_view_state(&m, "mixer", "tab", json!(9));
    assert_eq!(height(&v, &m), with - 26.0 - 4.0);
}

#[test]
fn a_component_stack_aligns_field_widths_like_a_form() {
    let mut v = view();
    let e = add(&mut v, "LabEnvelope");
    // Build a view with two Field parts whose captions differ in width, and check
    // that Measure::stack reserves max(caption) + max(widget) rather than
    // max(caption + widget).
    let form = v.form(&e).unwrap();
    let closed = State::new();
    let node = &v.graph.nodes[&e];
    let source = weave_view::component::NodeSource { form: &form, displays: &node.displays };
    let view_def = weave_component::read(&json!({
        "format": "weave-control-view-1",
        "ui": { "open": true },
        "root": {
            "section": {
                "title": "Settings",
                "open": "ui:open",
                "children": [
                    { "field": "attack" },
                    { "field": "release" }
                ]
            }
        }
    }))
    .0
    .unwrap();
    let env = Env::new(&view_def, &source, &closed, weave_view::component::Place::Node);
    let field =
        |f: &weave_view::Field| (30.0, if f.name.as_deref() == Some("attack") { 140.0 } else { 80.0 });
    let (_, w) = Measure { form: &form, env: &env, field_row: 34.0, ch: 7.0, field: &field }.view(&view_def);
    let a = form.get("attack").unwrap();
    let r = form.get("release").unwrap();
    let max_cap = a.caption_width(7.0).max(r.caption_width(7.0));
    let expected = max_cap + 140.0;
    assert_eq!(w, expected, "stack width must reserve max caption + max widget");
}

#[test]
fn a_separator_above_a_section_is_not_drawn_and_one_below_it_is() {
    let mut form = weave_view::Form::from_rows(&[
        json!({"kind": "float", "name": "a", "default": 1.0}),
        json!({"kind": "separator"}),
        json!({"kind": "float", "name": "limits", "default": 1.0}),
        json!({"kind": "separator"}),
        json!({"kind": "float", "name": "b", "default": 1.0}),
    ]);
    let lines = |form: &weave_view::Form| (form.fields[1].visible, form.fields[3].visible);
    assert_eq!(lines(&form), (true, true));
    let view = json!({
        "format": "weave-control-view-1",
        "ui": { "open": false },
        "root": { "section": { "title": "Limits", "open": "ui:open", "children": [{ "field": "b" }] } }
    });
    form.fields[2].component = Some(Arc::new(weave_component::read(&view).0.unwrap()));
    form.edit("a", json!(2.0));
    assert_eq!(lines(&form), (false, true), "a section's title has a line of its own");
}

#[test]
fn a_label_above_a_list_gives_the_list_the_whole_width() {
    let list = |above: bool| {
        json!({"kind": "tree", "name": "tools", "label": "Tools", "label_above": above, "default": [],
               "options": [{"label": "Read", "value": "read"}]})
    };
    let form = weave_view::Form::from_rows(&[
        list(true),
        // Only a tall row has room for it.
        json!({"kind": "float", "name": "a", "label": "A", "label_above": true, "default": 1.0}),
        json!({"kind": "bool", "name": "all", "text": "Every tool", "default": false}),
    ]);
    let (tools, a) = (form.get("tools").unwrap(), form.get("a").unwrap());
    assert!(tools.label_above && !a.label_above);
    assert!(!tools.in_caption_column() && a.in_caption_column());
    let m = Metrics { field_row: 34.0, tall_row: 156.0, ..Metrics::default() };
    let beside = weave_view::Form::from_rows(&[list(false)]);
    let beside = beside.get("tools").unwrap();
    assert!(beside.in_caption_column());
    assert!(m.row_height(tools.row_size()) > m.row_height(beside.row_size()));

    // In a section it takes a share of a node's spare height while it shows.
    let view = weave_component::read(&json!({
        "format": "weave-control-view-1",
        "ui": { "open": false },
        "root": { "section": { "title": "Tools", "open": "ui:open",
                               "children": [{ "field": "all" }, { "field": "tools" }] } }
    }))
    .0
    .unwrap();
    let displays = Default::default();
    let source = weave_view::component::NodeSource { form: &form, displays: &displays };
    let field = |_: &weave_view::Field| (30.0, 80.0);
    for (open, tall) in [(false, 0), (true, 1)] {
        let state = State::from([("open".to_string(), json!(open))]);
        let env = Env::new(&view, &source, &state, weave_view::component::Place::Node);
        let measure = Measure { form: &form, env: &env, field_row: 34.0, ch: 7.0, field: &field };
        assert_eq!(measure.tall_rows(&view), tall);
    }
}
