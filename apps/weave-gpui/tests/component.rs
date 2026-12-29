// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Controls a plugin describes, in the window: the nodes of
//! `plugins/component-lab` on the canvas, in the inspector and in mirrors
//! (`docs/PLUGIN_COMPONENTS_PLAN.md` §9.1).

use std::sync::Arc;

use gpui_kit::{
    Bounds, Entity, Modifiers, MouseButton, Pixels, Point, TestAppContext, VisualTestContext, point, px,
};
use serde_json::{Value as J, json};
use weave_control::native::{NativeSession, host_catalog};
use weave_core::declaration::Declaration;
use weave_core::kernels::Entry;
use weave_core::node::{Context, Hooks, Kernel, KernelError, KernelOutput, Ui};
use weave_core::value::ValueMap;
use weave_gpui::{DockHost, WeaveWindow};
use weave_view::Local;

/// Computes nothing, and takes every button.
struct Still;

struct Quiet;

impl Hooks for Quiet {
    fn on_action(&self, _: &str, _: &mut Ui) -> Result<(), KernelError> {
        Ok(())
    }
}

impl Kernel for Still {
    fn compute(&mut self, _: &ValueMap, _: &mut Context) -> Result<KernelOutput, KernelError> {
        Ok(KernelOutput::Nothing)
    }

    fn hooks(&self) -> Option<Arc<dyn Hooks>> {
        Some(Arc::new(Quiet))
    }
}

struct Lab {
    view: Entity<WeaveWindow>,
    vcx: VisualTestContext,
}

fn lab(cx: &mut TestAppContext) -> Lab {
    let mut catalog = host_catalog();
    for raw in component_lab::WEAVE_NODES.declarations() {
        let decl: Declaration = serde_json::from_value(raw).unwrap();
        let kind: &'static str = Box::leak(decl.kind.clone().into_boxed_str());
        catalog.add(Entry::new(kind, decl, || Box::new(Still)));
    }
    let all: Vec<Declaration> =
        catalog.kinds().into_iter().map(|k| catalog.get(k).unwrap().declaration.clone()).collect();
    let client = Local::with_session(Box::new(NativeSession::new(Arc::new(catalog), all)));
    cx.update(gpui_kit::init);
    cx.update(weave_gpui::bind_keys);
    let win = cx.add_window(move |_, _| WeaveWindow::open(Box::new(client)).expect("opens"));
    let view = win.root(cx).unwrap();
    let vcx = VisualTestContext::from_window(win.into(), cx);
    vcx.run_until_parked();
    Lab { view, vcx }
}

impl Lab {
    fn call(&mut self, method: &str, params: J) -> J {
        self.view.update(&mut self.vcx, |w, _| w.canvas.client.call(method, params)).expect(method)
    }

    fn refresh(&mut self) {
        self.view.update(&mut self.vcx, |w, cx| w.sync_canvas(cx));
        self.vcx.update(|w, _| w.refresh());
        self.vcx.run_until_parked();
    }

    fn add(&mut self, kind: &str) -> String {
        let made = self.call("node.add", json!({"kind": kind, "pos": [40.0, 40.0]}));
        self.refresh();
        made["uid"].as_str().unwrap().to_string()
    }

    /// The node's own panel, and the start of its selectors.
    fn mirror(&mut self, uid: &str) -> String {
        let key =
            self.view.update(&mut self.vcx, |w, cx| DockHost::mirror_node(&w.canvas, &mut w.panels, uid, cx));
        self.refresh();
        key
    }

    fn zoom(&mut self, zoom: f64) {
        self.view.update(&mut self.vcx, |w, _| w.canvas.viewport.zoom = zoom);
        self.refresh();
    }

    fn seen(&mut self, selector: &str) -> Option<Bounds<Pixels>> {
        self.vcx.debug_bounds(Box::leak(selector.to_string().into_boxed_str()))
    }

    fn bounds(&mut self, selector: &str) -> Bounds<Pixels> {
        self.seen(selector).unwrap_or_else(|| panic!("nothing drawn as {selector}"))
    }

    fn click(&mut self, selector: &str) {
        let at = self.bounds(selector).center();
        self.vcx.simulate_click(at, Modifiers::none());
        self.vcx.run_until_parked();
    }

    fn down(&mut self, at: Point<Pixels>) {
        self.vcx.simulate_mouse_move(at, None, Modifiers::none());
        self.vcx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        self.vcx.run_until_parked();
    }

    fn to(&mut self, at: Point<Pixels>, modifiers: Modifiers) {
        self.vcx.simulate_mouse_move(at, MouseButton::Left, modifiers);
        self.vcx.run_until_parked();
    }

    fn up(&mut self, at: Point<Pixels>) {
        self.vcx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
        self.vcx.run_until_parked();
    }

    /// What every place shows for control *name*.
    fn shown(&mut self, uid: &str, name: &str) -> f64 {
        let form = self.view.read_with(&self.vcx, |w, _| w.canvas.form(uid)).unwrap();
        form.get(name).unwrap().value.as_f64().unwrap()
    }

    fn held(&mut self, uid: &str, name: &str) -> J {
        let node = self.call("node.describe", json!({"uid": uid}));
        let params = node["params"].as_array().unwrap();
        params.iter().find(|p| p["name"] == name).unwrap()["value"].clone()
    }

    fn steps(&mut self) -> u64 {
        self.call("history.state", json!({}))["undo_depth"].as_u64().unwrap()
    }

    fn undo(&mut self) {
        self.view.update(&mut self.vcx, |w, _| w.canvas.undo()).unwrap();
        self.refresh();
    }

    fn height(&mut self, uid: &str) -> f64 {
        self.view.read_with(&self.vcx, |w, _| w.canvas.graph.nodes[uid].form_height)
    }
}

/// The point *across* and *down* (0 to 1) in *b*.
fn within(b: Bounds<Pixels>, across: f32, down: f32) -> Point<Pixels> {
    point(b.left() + b.size.width * across, b.top() + b.size.height * down)
}

const KINDS: [(&str, &[&str]); 8] = [
    ("LabRange", &["range"]),
    ("LabMixer", &["mixer"]),
    ("LabEnvelope", &["envelope"]),
    ("LabData", &["data"]),
    ("LabSlow", &["slow"]),
    ("LabTwins", &["first", "second"]),
    ("LabPad", &["pad"]),
    ("LabCurve", &["graph"]),
];

#[gpui_kit::test]
fn a_component_is_as_tall_as_the_canvas_measured_it_at_any_zoom(cx: &mut TestAppContext) {
    let mut s = lab(cx);
    for (kind, controls) in KINDS {
        let uid = s.add(kind);
        for zoom in [0.25, 1.0, 2.0] {
            s.zoom(zoom);
            let form = s.view.read_with(&s.vcx, |w, _| w.canvas.form(&uid)).unwrap();
            let plain = form.fields.iter().filter(|f| f.has_row() && f.component.is_none());
            let plain: Vec<_> = plain.map(|f| f.row_size()).collect();
            let drawn: f32 = controls
                .iter()
                .map(|c| f32::from(s.bounds(&format!("node-field:{uid}:{c}")).size.height))
                .sum();
            let metrics = s.view.read_with(&s.vcx, |w, _| w.canvas.metrics);
            let rows: f64 = plain.iter().map(|r| metrics.row_height(*r)).sum();
            let measured = ((s.height(&uid) - metrics.form_gap - rows) * zoom) as f32;
            assert!((drawn - measured).abs() <= 1.5, "{kind} at {zoom}: drawn {drawn}, measured {measured}");
        }
        s.zoom(1.0);
        s.call("node.remove", json!({"uids": [uid]}));
        s.refresh();
    }
}

#[gpui_kit::test]
fn a_slider_moves_the_value_everywhere_and_is_one_step(cx: &mut TestAppContext) {
    let mut s = lab(cx);
    let r = s.add("LabRange");
    s.click(&format!("header:{r}"));
    assert!(s.seen("field:range/low:slider").is_some(), "in the inspector");
    assert!(s.seen(&format!("node-field:{r}:low")).is_none(), "and no row of its own");
    for place in ["node", "inspector", "mirror"] {
        // The mirror opens as a tab over the inspector.
        let place = match place {
            "node" => format!("node-field:{r}:range"),
            "inspector" => "field:range".to_string(),
            _ => format!("{}/field:range", s.mirror(&r)),
        };
        let before = s.steps();
        let b = s.bounds(&format!("{place}/low:slider"));
        s.down(within(b, 0.3, 0.5));
        for at in [0.4, 0.5, 0.6] {
            s.to(within(b, at, 0.5), Modifiers::none());
        }
        let now = s.shown(&r, "low");
        assert!((50.0..70.0).contains(&now), "{place}: {now} while it is dragged");
        s.up(within(b, 0.6, 0.5));
        assert_eq!(s.held(&r, "low"), json!(now), "{place}");
        assert_eq!(s.steps(), before + 1, "{place}: one step");
        s.undo();
        assert_eq!(s.shown(&r, "low"), 20.0);
    }
}

#[gpui_kit::test]
fn escape_puts_a_slider_back_and_the_rest_of_the_press_does_nothing(cx: &mut TestAppContext) {
    let mut s = lab(cx);
    let r = s.add("LabRange");
    let mirror = s.mirror(&r);
    for place in [format!("node-field:{r}:range"), format!("{mirror}/field:range")] {
        let before = s.steps();
        let b = s.bounds(&format!("{place}/high:slider"));
        s.down(within(b, 0.5, 0.5));
        s.to(within(b, 0.3, 0.5), Modifiers::none());
        assert!(s.shown(&r, "high") < 60.0);
        s.vcx.simulate_keystrokes("escape");
        s.vcx.run_until_parked();
        assert_eq!(s.shown(&r, "high"), 80.0, "{place}");
        s.to(within(b, 0.2, 0.5), Modifiers::none());
        s.up(within(b, 0.2, 0.5));
        assert_eq!((s.held(&r, "high"), s.steps()), (json!(80.0), before), "{place}");
    }
    // The next press drags again.
    let b = s.bounds(&format!("node-field:{r}:range/high:slider"));
    s.down(within(b, 0.5, 0.5));
    s.up(within(b, 0.5, 0.5));
    assert!((45.0..55.0).contains(&s.shown(&r, "high")));
}

#[gpui_kit::test]
fn a_wired_value_cannot_be_dragged(cx: &mut TestAppContext) {
    let mut s = lab(cx);
    let (a, r) = (s.add("LabRange"), s.add("LabRange"));
    s.call("node.move", json!({"moves": {(a.clone()): [600.0, 400.0]}}));
    s.call("wire.connect", json!({"src": a, "output": "span", "dst": r, "input": "low"}));
    s.refresh();
    let place = format!("node-field:{r}:range");
    for (name, moves) in [("low", false), ("high", true)] {
        let b = s.bounds(&format!("{place}/{name}:slider"));
        let was = s.held(&r, name);
        s.down(within(b, 0.5, 0.5));
        s.up(within(b, 0.5, 0.5));
        assert_eq!(s.held(&r, name) != was, moves, "{name}");
    }
}

/// Where the decay handle is in a drawing of the envelope as it starts.
fn decay(b: Bounds<Pixels>) -> Point<Pixels> {
    within(b, 21.0 / 240.0, 39.6 / 96.0)
}

#[gpui_kit::test]
fn a_handle_moves_two_values_relative_to_where_they_were(cx: &mut TestAppContext) {
    let mut s = lab(cx);
    let e = s.add("LabEnvelope");
    let mirror = s.mirror(&e);
    for (place, zoom) in [
        (format!("node-field:{e}:envelope"), 1.0),
        (format!("node-field:{e}:envelope"), 2.0),
        (format!("{mirror}/field:envelope"), 1.0),
    ] {
        s.zoom(zoom);
        // The view's first drawing is part 1: the column is 0.
        let b = s.bounds(&format!("{place}/1:draw"));
        let before = s.steps();
        // Taken beside its middle: nothing jumps.
        let from = decay(b) + point(px(2.0), px(-2.0));
        s.down(from);
        s.to(from, Modifiers::none());
        assert_eq!((s.shown(&e, "decay"), s.shown(&e, "sustain")), (400.0, 0.6), "{place}");
        // 14 units right are 400 ms, 8.4 down a tenth.
        let to = from + point(b.size.width * (14.0 / 240.0), b.size.height * (8.4 / 96.0));
        s.to(to, Modifiers::none());
        let (d, u) = (s.shown(&e, "decay"), s.shown(&e, "sustain"));
        assert!((d - 800.0).abs() <= 2.0 && (u - 0.5).abs() <= 0.011, "{place} at {zoom}: {d} {u}");
        s.up(to);
        assert_eq!(s.steps(), before + 1, "{place}");
        s.undo();
        assert_eq!((s.shown(&e, "decay"), s.shown(&e, "sustain")), (400.0, 0.6));
    }
    s.zoom(1.0);
    // Shift moves a tenth of the way.
    let b = s.bounds(&format!("node-field:{e}:envelope/1:draw"));
    let shift = Modifiers { shift: true, ..Modifiers::none() };
    s.down(decay(b));
    let to = decay(b) + point(b.size.width * (14.0 / 240.0), px(0.0));
    s.to(to, shift);
    s.up(to);
    assert!((s.shown(&e, "decay") - 440.0).abs() <= 1.0, "{}", s.shown(&e, "decay"));
    // And the arrow keys go on from there: the handle has the keys.
    let was = s.shown(&e, "decay");
    s.vcx.simulate_keystrokes("right");
    s.vcx.run_until_parked();
    assert_eq!(s.shown(&e, "decay"), was + 1.0);
    let sustain = s.shown(&e, "sustain");
    s.vcx.simulate_keystrokes("up");
    s.vcx.run_until_parked();
    assert!((s.shown(&e, "sustain") - sustain - 0.01).abs() < 1e-9, "up is more");
}

/// Where values (*x*, *y*) are in a drawing of the curve.
fn on_curve(b: Bounds<Pixels>, x: f32, y: f32) -> Point<Pixels> {
    // The graph stands 8 units in from the drawing's edges.
    within(b, (8.0 + 224.0 * x) / 240.0, (132.0 - 124.0 * y) / 140.0)
}

#[gpui_kit::test]
fn points_of_a_graph_are_moved_added_and_removed_in_every_place(cx: &mut TestAppContext) {
    let mut s = lab(cx);
    let c = s.add("LabCurve");
    let mirror = s.mirror(&c);
    let start = json!([[0.0, 0.0], [0.35, 0.2], [0.65, 0.8], [1.0, 1.0]]);
    for (place, zoom) in [
        (format!("node-field:{c}:graph"), 1.0),
        (format!("node-field:{c}:graph"), 2.0),
        (format!("{mirror}/field:graph"), 1.0),
    ] {
        s.zoom(zoom);
        let b = s.bounds(&format!("{place}/1:draw"));
        let before = s.steps();
        // Moved as one step, and no further than the point beside it.
        s.down(on_curve(b, 0.35, 0.2));
        s.to(on_curve(b, 0.45, 0.4), Modifiers::none());
        let form = s.view.read_with(&s.vcx, |w, _| w.canvas.form(&c)).unwrap();
        assert_eq!(form.get("curve").unwrap().value[1], json!([0.45, 0.4]), "{place} at {zoom}, dragged");
        s.to(on_curve(b, 0.9, 0.5), Modifiers::none());
        s.up(on_curve(b, 0.9, 0.5));
        assert_eq!(s.held(&c, "curve")[1], json!([0.65, 0.5]), "{place} at {zoom}");
        assert_eq!(s.steps(), before + 1, "{place}");
        s.undo();
        assert_eq!(s.held(&c, "curve"), start);
        // A double click where nothing is adds one, which has the keys then.
        let free = on_curve(b, 0.5, 0.9);
        s.vcx.simulate_event(gpui_kit::MouseDownEvent {
            position: free,
            button: MouseButton::Left,
            modifiers: Modifiers::none(),
            click_count: 2,
            first_mouse: false,
        });
        s.up(free);
        s.refresh();
        assert_eq!(s.held(&c, "curve")[2], json!([0.5, 0.9]), "{place} at {zoom}");
        assert_eq!(s.steps(), before + 1, "{place}");
        s.vcx.simulate_keystrokes("right shift-down");
        s.vcx.run_until_parked();
        assert_eq!(s.held(&c, "curve")[2], json!([0.51, 0.8]), "{place}: its keys");
        // Delete takes the point, not the node.
        s.vcx.simulate_keystrokes("delete");
        s.refresh();
        assert_eq!(s.held(&c, "curve"), start, "{place}");
        // The next one has the keys: one more after it.
        s.vcx.simulate_keystrokes("insert");
        s.refresh();
        assert_eq!(s.held(&c, "curve").as_array().unwrap().len(), 5, "{place}");
        s.vcx.simulate_keystrokes("delete");
        s.refresh();
        assert_eq!(s.held(&c, "curve"), start, "{place}");
    }
}

#[gpui_kit::test]
fn the_ends_of_a_graph_stay_and_the_menu_removes_a_point(cx: &mut TestAppContext) {
    let mut s = lab(cx);
    let c = s.add("LabCurve");
    let mirror = s.mirror(&c);
    let b = s.bounds(&format!("node-field:{c}:graph/1:draw"));
    s.down(on_curve(b, 1.0, 1.0));
    s.to(on_curve(b, 0.5, 0.5), Modifiers::none());
    s.up(on_curve(b, 0.5, 0.5));
    assert_eq!(s.held(&c, "curve")[3], json!([1.0, 0.5]), "up and down only");
    s.vcx.simulate_keystrokes("delete");
    s.refresh();
    assert_eq!(s.held(&c, "curve").as_array().unwrap().len(), 4, "and it cannot be removed");
    // The same in the mirror.
    let m = s.bounds(&format!("{mirror}/field:graph/1:draw"));
    for (at, offers) in [
        (on_curve(m, 0.35, 0.2), None),
        (on_curve(b, 1.0, 0.5), Some(false)),
        (on_curve(b, 0.35, 0.2), Some(true)),
    ] {
        let (offers, only_look) = (offers.unwrap_or(true), offers.is_none());
        s.vcx.simulate_mouse_move(at, None, Modifiers::none());
        s.vcx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
        s.vcx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
        s.refresh();
        assert!(s.seen("menu:field:copy").is_some(), "the menu of the points' control");
        assert_eq!(s.seen("menu:field:remove-point").is_some(), offers);
        if offers && !only_look {
            s.click("menu:field:remove-point");
            assert_eq!(s.held(&c, "curve"), json!([[0.0, 0.0], [0.65, 0.8], [1.0, 0.5]]));
        } else {
            s.vcx.simulate_keystrokes("escape");
            s.refresh();
        }
    }
}

#[gpui_kit::test]
fn a_section_and_a_tab_open_in_every_place_and_the_node_grows(cx: &mut TestAppContext) {
    let mut s = lab(cx);
    let e = s.add("LabEnvelope");
    let mirror = s.mirror(&e);
    let (node, panel) = (format!("node-field:{e}:envelope"), format!("{mirror}/field:envelope"));
    let closed = s.height(&e);
    assert!(s.seen(&format!("{node}/attack:number")).is_none());
    s.click(&format!("{panel}/numbers:section"));
    assert!(s.seen(&format!("{node}/attack:number")).is_some(), "opened in the mirror, open in the node");
    assert!(s.seen(&format!("{panel}/attack:number")).is_some());
    assert!(s.height(&e) > closed + 40.0);
    s.click(&format!("{node}/numbers:section"));
    assert_eq!(s.height(&e), closed);

    let m = s.add("LabMixer");
    let node = format!("node-field:{m}:mixer");
    assert!(s.seen(&format!("{node}/left:dial")).is_some());
    s.click(&format!("{node}/tab:tab1"));
    assert!(s.seen(&format!("{node}/left:dial")).is_none());
    assert!(s.seen(&format!("{node}/ceiling:number")).is_some());
    // A part that hides takes its room with it.
    let tall = s.height(&m);
    s.click(&format!("{node}/limit:toggle"));
    assert!(s.seen(&format!("{node}/ceiling:number")).is_none());
    assert!(s.height(&m) < tall);
    s.click(&format!("{node}/mute:switch"));
    assert_eq!(s.held(&m, "mute"), json!(true));
}

#[gpui_kit::test]
fn a_dial_turns_by_the_controls_step_as_one_step(cx: &mut TestAppContext) {
    let mut s = lab(cx);
    let m = s.add("LabMixer");
    let b = s.bounds(&format!("node-field:{m}:mixer/left:dial"));
    let before = s.steps();
    // The top of a dial is the middle of its range: -24 of -60 to 12.
    s.down(within(b, 0.5, 0.1));
    s.to(within(b, 0.3, 0.1), Modifiers::none());
    s.to(within(b, 0.5, 0.05), Modifiers::none());
    s.up(within(b, 0.5, 0.05));
    let v = s.held(&m, "left").as_f64().unwrap();
    assert!((v + 24.0).abs() <= 0.5 && (v * 2.0).fract() == 0.0, "{v}");
    assert_eq!(s.steps(), before + 1);
}

#[gpui_kit::test]
fn a_click_in_a_drawing_sets_and_presses_as_one_step(cx: &mut TestAppContext) {
    let mut s = lab(cx);
    let p = s.add("LabPad");
    let b = s.bounds(&format!("node-field:{p}:pad/2:draw"));
    let before = s.steps();
    s.vcx.simulate_click(within(b, 0.5, 0.75), Modifiers::none());
    s.vcx.run_until_parked();
    assert_eq!(s.held(&p, "preset"), json!("hard"));
    assert!(s.steps() <= before + 1);
    assert_eq!(s.view.read_with(&s.vcx, |w, _| w.status.clone()), None);
}

#[gpui_kit::test]
fn a_view_with_mistakes_leaves_the_ordinary_rows(cx: &mut TestAppContext) {
    let mut s = lab(cx);
    let b = s.add("LabBroken");
    let form = s.view.read_with(&s.vcx, |w, _| w.canvas.form(&b)).unwrap();
    let rows: Vec<String> =
        form.fields.iter().filter(|f| f.is_value()).filter_map(|f| f.name.clone()).collect();
    assert!(!rows.is_empty());
    for name in rows {
        assert!(s.seen(&format!("node-field:{b}:{name}")).is_some(), "{name}");
    }
}
