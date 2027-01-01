// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The GPUI shell, headless (GPUI's test platform: real layout, real hit
//! testing, simulated input), on a native document and over TCP.

use gpui_kit::{AppContext, Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext, WindowHandle};
use serde_json::{Value as J, json};
use weave_gpui::inspector_pane::{InspectorCommand, menu_field};
use weave_gpui::menu::{self, MenuCommand, MenuOp, MenuSnapshot, MenuTarget, StyleCommand};
use weave_gpui::{CanvasRenderer, DockHost, WeaveWindow};
use weave_view::actions::{self, EVALUATE, GROUP, UNDO};
use weave_view::{Client, LineClient, Local, Outcome};

/// Run *command* as a menu entry or a canvas key does:
/// through the window's one menu entry point.
fn menu_command(s: &mut Shell, command: MenuCommand) -> bool {
    let view = s.view.clone();
    s.vcx.update(|window, cx| view.update(cx, |w, cx| w.dispatch_menu_command(command, window, cx)))
}

/// Run the canvas command *id*, and let the window draw what it did.
fn act(s: &mut Shell, id: &'static str) {
    assert!(menu_command(s, MenuCommand::Action(id)), "{id}");
    s.vcx.run_until_parked();
}

/// Open the canvas's own menu, where no node is.
fn open_canvas_menu(s: &mut Shell) {
    let open = MenuOp::Open { target: MenuTarget::Canvas, at: weave_view::Point::new(8.0, 8.0) };
    assert!(menu_command(s, MenuCommand::Menu(open)));
    s.vcx.run_until_parked();
}

fn leak(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}

/// Apply layout *name* as the window's handler does: the dock keeps the
/// arrangement it makes, and the window it draws in arranges it.
fn apply_layout(w: &mut WeaveWindow, name: &str, cx: &mut gpui_kit::Context<WeaveWindow>) -> bool {
    let applied = w.docks.apply_layout(&w.canvas, &mut w.panels, name, cx);
    if applied {
        DockHost::apply_pending_layout(w, cx);
    }
    applied
}

struct Shell {
    view: Entity<WeaveWindow>,
    vcx: VisualTestContext,
}

fn open(cx: &mut TestAppContext, client: Box<dyn Client>) -> Shell {
    cx.update(gpui_kit::init);
    let win: WindowHandle<WeaveWindow> =
        cx.add_window(move |_w, _cx| WeaveWindow::open(client).expect("opens"));
    let view = win.root(cx).unwrap();
    let vcx = VisualTestContext::from_window(win.into(), cx);
    vcx.run_until_parked();
    Shell { view, vcx }
}

/// The native document, with arithmetic's `op` declared as free text rather
/// than a choice. A test that redraws `op` as a text, code, list or tree field
/// needs the session to agree: it refuses a choice value it does not list.
fn text_op_client() -> Local {
    use weave_control::native::{NativeSession, host_catalog};
    let mut catalog = host_catalog();
    let mut entry = catalog.get("weave.math.arithmetic").expect("arithmetic is listed").clone();
    let op = entry.declaration.controls.iter_mut().find(|c| c.name.as_deref() == Some("op")).unwrap();
    op.kind = "text".into();
    op.options = None;
    catalog.add(entry);
    let declarations =
        catalog.kinds().into_iter().map(|k| catalog.get(k).expect("listed").declaration.clone()).collect();
    Local::with_session(Box::new(NativeSession::new(std::sync::Arc::new(catalog), declarations)))
}

fn call(s: &mut Shell, method: &str, params: J) -> J {
    s.view.update(&mut s.vcx, |w, _| w.canvas.client.call(method, params)).expect(method)
}

/// Repaint and let layout settle (after an edit made outside the window).
fn refresh(s: &mut Shell) {
    s.view.update(&mut s.vcx, |w, cx| w.sync_canvas(cx));
    s.vcx.update(|w, _| w.refresh());
    s.vcx.run_until_parked();
}

fn center(s: &mut Shell, selector: String) -> gpui_kit::Point<gpui_kit::Pixels> {
    s.vcx
        .debug_bounds(leak(selector.clone()))
        .unwrap_or_else(|| panic!("nothing drawn as {selector}"))
        .center()
}

fn click(s: &mut Shell, selector: String) {
    let at = center(s, selector);
    s.vcx.simulate_click(at, Modifiers::none());
    s.vcx.run_until_parked();
}

/// A double-click at *at*: a click, then a press and release that count two.
fn double_click(s: &mut Shell, at: gpui_kit::Point<gpui_kit::Pixels>, modifiers: Modifiers) {
    s.vcx.simulate_click(at, modifiers);
    s.vcx.simulate_event(gpui_kit::MouseDownEvent {
        position: at,
        modifiers,
        button: MouseButton::Left,
        click_count: 2,
        first_mouse: false,
    });
    s.vcx.simulate_event(gpui_kit::MouseUpEvent {
        position: at,
        modifiers,
        button: MouseButton::Left,
        click_count: 2,
    });
    s.vcx.run_until_parked();
}

fn drag(s: &mut Shell, from: gpui_kit::Point<gpui_kit::Pixels>, to: gpui_kit::Point<gpui_kit::Pixels>) {
    s.vcx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    let mid = gpui_kit::point((from.x + to.x) / 2.0, (from.y + to.y) / 2.0);
    s.vcx.simulate_mouse_move(mid, MouseButton::Left, Modifiers::none());
    s.vcx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    s.vcx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    s.vcx.run_until_parked();
}

fn add(s: &mut Shell, kind: &str, pos: [f64; 2], params: J) -> String {
    let uid = call(s, "node.add", json!({"kind": kind, "pos": pos, "params": params}))["uid"]
        .as_str()
        .unwrap()
        .to_string();
    refresh(s);
    uid
}

fn param(s: &mut Shell, uid: &str, name: &str) -> J {
    let node = call(s, "node.describe", json!({"uid": uid}));
    node["params"].as_array().unwrap().iter().find(|p| p["name"] == name).unwrap()["value"].clone()
}

#[gpui_kit::test]
fn the_shell_draws_the_graph_and_its_inspector_edits_it(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    let m = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({"B": 2.0}));
    assert!(s.vcx.debug_bounds(leak(format!("node:{m}"))).is_some(), "the node is drawn");
    assert!(s.vcx.debug_bounds(leak(format!("port:{m}:in:A"))).is_some());
    assert!(s.vcx.debug_bounds(leak(format!("port:{m}:out:result"))).is_some());

    click(&mut s, format!("header:{m}"));
    assert!(s.view.read_with(&s.vcx, |w, _| w.canvas.selection.contains(&m)), "a click selects");
    assert!(s.vcx.debug_bounds("field:B").is_some(), "the inspector shows the node's form");
    step(&mut s, "field:B:input".into(), true);
    assert_eq!(param(&mut s, &m, "B"), json!(3.0), "a spin box step is a param.set");
    act(&mut s, actions::UNDO);
    assert_eq!(param(&mut s, &m, "B"), json!(2.0), "undone");
    act(&mut s, actions::REDO);
    assert_eq!(param(&mut s, &m, "B"), json!(3.0));
}

#[gpui_kit::test]
fn dragging_a_header_moves_the_node_in_one_step(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    let a = add(&mut s, "weave.core.constant", [40.0, 40.0], json!({}));
    let depth = call(&mut s, "history.state", json!({}))["undo_depth"].as_u64().unwrap();
    let from = center(&mut s, format!("header:{a}"));
    drag(&mut s, from, gpui_kit::point(from.x + gpui_kit::px(120.0), from.y + gpui_kit::px(60.0)));
    let outcome = s.view.read_with(&s.vcx, |w, _| w.last_outcome.clone());
    assert!(matches!(outcome, Some(Outcome::Moved(_))), "{outcome:?}");
    let graph = call(&mut s, "graph.describe", json!({}));
    assert_eq!(graph["nodes"][0]["pos"], json!([160.0, 100.0]));
    assert_eq!(call(&mut s, "history.state", json!({}))["undo_depth"].as_u64().unwrap(), depth + 1);
    refresh(&mut s);
    let moved = center(&mut s, format!("header:{a}"));
    assert!((moved.x - from.x - gpui_kit::px(120.0)).abs() < gpui_kit::px(1.0), "drawn where it went");
}

#[gpui_kit::test]
fn a_wire_dragged_port_to_port_connects_and_evaluates(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    let a = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({"B": 2.0}));
    let b = add(&mut s, "weave.math.arithmetic", [360.0, 40.0], json!({"B": 5.0}));
    let from = center(&mut s, format!("port:{a}:out:result"));
    let to = center(&mut s, format!("port:{b}:in:A"));
    drag(&mut s, from, to);
    let outcome = s.view.read_with(&s.vcx, |w, _| w.last_outcome.clone());
    assert!(matches!(outcome, Some(Outcome::Connected { .. })), "{outcome:?}");
    assert_eq!(call(&mut s, "graph.describe", json!({}))["wires"], json!([[a, "result", b, "A"]]));
    act(&mut s, actions::EVALUATE);
    // Neither node has a value for A, so both wait for input with null.
    let first = call(&mut s, "node.cached", json!({"uid": a, "port": "result"}));
    let second = call(&mut s, "node.cached", json!({"uid": b, "port": "result"}));
    assert!(first["value"].is_null(), "{first}");
    assert!(second["value"].is_null(), "{second}");
}

/// Poll as the live window does until nothing is dirty; the polls it took.
fn poll_until_clean(s: &mut Shell, uids: &[&str]) -> usize {
    for polls in 1..400 {
        s.view.update(&mut s.vcx, |w, cx| w.poll_canvas(cx));
        s.vcx.run_until_parked();
        let clean = s.view.read_with(&s.vcx, |w, _| {
            uids.iter().all(|u| w.canvas.graph.nodes.get(*u).is_some_and(|n| !n.dirty && n.state == "NORMAL"))
        });
        if clean {
            return polls;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!("never evaluated by itself");
}

#[gpui_kit::test]
fn the_poll_evaluates_what_turned_dirty_without_f5(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    let a = add(&mut s, "weave.core.constant", [40.0, 40.0], json!({"value": 1.0}));
    let b = add(&mut s, "weave.math.arithmetic", [360.0, 40.0], json!({"B": 5.0}));
    call(
        &mut s,
        "wire.connect",
        json!({"src": a, "output": "out", "dst": b, "input": "A", "check_types": false}),
    );
    poll_until_clean(&mut s, &[&a, &b]);
    let value = |s: &mut Shell| {
        call(s, "node.cached", json!({"uid": b, "port": "result"}))["value"].as_f64().unwrap()
    };
    assert_eq!(value(&mut s), 6.0, "evaluated without F5");
    call(&mut s, "param.set", json!({"uid": a, "name": "value", "value": 10.0}));
    poll_until_clean(&mut s, &[&a, &b]);
    assert_eq!(value(&mut s), 15.0, "an edit upstream re-evaluates downstream by itself");
}

#[gpui_kit::test]
fn the_shell_follows_another_client_over_tcp(cx: &mut TestAppContext) {
    use weave_control::server::{Protocol, Server, TcpConfig};
    use weave_control::{Control, native::NativeSession};
    let mut server = Server::new();
    let addr = server.listen_tcp(TcpConfig::loopback("127.0.0.1:0"), Protocol::Control).unwrap().to_string();
    let serving = std::thread::spawn(move || {
        let (mut control, mut session) = (Control::new(), NativeSession::with_catalog());
        server.serve(&mut control, &mut session, Some(std::time::Duration::from_secs(3)));
    });
    let mut s = open(cx, Box::new(LineClient::connect(&addr).unwrap()));
    let mut other = LineClient::connect(&addr).unwrap();
    let uid = other.call("node.add", json!({"kind": "weave.core.constant", "pos": [10, 10]})).unwrap()["uid"]
        .as_str()
        .unwrap()
        .to_string();
    refresh(&mut s);
    assert!(s.vcx.debug_bounds(leak(format!("node:{uid}"))).is_some(), "another client's node is drawn");
    other.call("node.rename", json!({"uid": uid, "title": "Renamed"})).unwrap();
    refresh(&mut s);
    assert_eq!(s.view.read_with(&s.vcx, |w, _| w.canvas.graph.nodes[&uid].title.clone()), "Renamed");
    // The window keeps its connection; the server stops once idle.
    drop(other);
    serving.join().unwrap();
}

fn type_into(s: &mut Shell, selector: String, text: &str) {
    click(s, selector);
    s.vcx.simulate_keystrokes("secondary-a");
    s.vcx.simulate_input(text);
    s.vcx.simulate_keystrokes("enter");
    s.vcx.run_until_parked();
}

/// A click on a spin box's up or down chevron, at the right edge of its
/// bounds.
fn step(s: &mut Shell, selector: String, up: bool) {
    let b =
        s.vcx.debug_bounds(leak(selector.clone())).unwrap_or_else(|| panic!("nothing drawn as {selector}"));
    let y = if up { b.top() + b.size.height / 4.0 } else { b.bottom() - b.size.height / 4.0 };
    s.vcx.simulate_click(gpui_kit::point(b.right() - gpui_kit::px(6.0), y), Modifiers::none());
    s.vcx.run_until_parked();
}

/// Zoom the canvas to *zoom* about its origin and let it repaint.
fn set_zoom(s: &mut Shell, zoom: f64) {
    s.view.update(&mut s.vcx, |w, _| w.canvas.viewport.zoom = zoom);
    refresh(s);
}

fn size(s: &mut Shell, selector: String) -> (f32, f32) {
    let b =
        s.vcx.debug_bounds(leak(selector.clone())).unwrap_or_else(|| panic!("nothing drawn as {selector}"));
    (f32::from(b.size.width), f32::from(b.size.height))
}

/// Whether *selector* is drawn now.
fn drawn(s: &mut Shell, selector: String) -> bool {
    s.vcx.debug_bounds(leak(selector)).is_some()
}

#[gpui_kit::test]
fn the_button_gallery_follows_its_category_and_its_search(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    let g = add(&mut s, "ButtonGallery", [20.0, 20.0], json!({}));
    refresh(&mut s);
    let press = |label: &str| format!("node-field:{g}:btn_{label}:press");
    assert!(drawn(&mut s, press("start")) && !drawn(&mut s, press("undo")), "its first category");
    let tall = size(&mut s, format!("node:{g}")).1;

    // Another category.
    call(&mut s, "param.set", json!({"uid": g, "name": "category", "value": "Editing"}));
    refresh(&mut s);
    assert_eq!(param(&mut s, &g, "category"), json!("Editing"));
    assert!(drawn(&mut s, press("undo")) && !drawn(&mut s, press("start")));

    // The search works while one types, and the field keeps the keyboard.
    click(&mut s, format!("node-field:{g}:search:input"));
    for (typed, seen, gone) in [("un", "undo", "redo"), ("do", "undo", "redo")] {
        s.vcx.simulate_input(typed);
        s.vcx.run_until_parked();
        refresh(&mut s);
        assert!(drawn(&mut s, press(seen)) && !drawn(&mut s, press(gone)), "after {typed:?}");
    }
    assert_eq!(param(&mut s, &g, "search"), json!("undo"));
    assert!(size(&mut s, format!("node:{g}")).1 < tall, "the node fits its buttons");

    click(&mut s, press("undo"));
    refresh(&mut s);
    let status = s
        .view
        .update(&mut s.vcx, |w, _| w.canvas.form(&g).and_then(|f| f.get("status").map(|f| f.value.clone())));
    assert_eq!(status, Some(json!("Pressed Undo")));

    // Nothing in this category: the others' are shown.
    type_into(&mut s, format!("node-field:{g}:search:input"), "trash");
    refresh(&mut s);
    assert!(drawn(&mut s, press("discard")) && drawn(&mut s, press("delete")));
}

#[gpui_kit::test]
fn icon_buttons_share_a_line_and_press_their_own_action(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    let g = add(&mut s, "IconButtonGallery", [20.0, 20.0], json!({}));
    refresh(&mut s);
    let press = |label: &str| format!("node-field:{g}:btn_{label}:press");
    let mut at = |label: &str| {
        let b = s.vcx.debug_bounds(leak(press(label))).unwrap_or_else(|| panic!("{label} is not drawn"));
        (f32::from(b.left()), f32::from(b.top()), f32::from(b.right()))
    };
    // Nine in "File & System Ops": eight on the first line, one below.
    let (new, open_, import, exit) = (at("new"), at("open"), at("import"), at("exit"));
    assert!(new.1 == import.1 && new.0 < open_.0 && new.2 <= open_.0, "{new:?} {open_:?} {import:?}");
    assert!(exit.1 > new.1 && (exit.0 - new.0).abs() < 0.5, "{exit:?} under {new:?}");
    let node = s.vcx.debug_bounds(leak(format!("node:{g}"))).expect("the node");
    assert!(import.2 <= f32::from(node.right()), "the line fits the node");

    // The third on the line presses its own action, not the line's first.
    click(&mut s, press("save"));
    refresh(&mut s);
    let status = s
        .view
        .update(&mut s.vcx, |w, _| w.canvas.form(&g).and_then(|f| f.get("status").map(|f| f.value.clone())));
    assert_eq!(status, Some(json!("Pressed Save")));

    // Zoomed out, they scale with the node.
    let full = size(&mut s, press("save"));
    set_zoom(&mut s, 0.5);
    let half = size(&mut s, press("save"));
    assert!((half.0 - full.0 / 2.0).abs() <= 1.0, "{half:?} of {full:?}");
}

#[gpui_kit::test]
fn a_nodes_form_widgets_scale_with_the_canvas_zoom(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    let m = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({"B": 2.0}));
    let input = format!("node-field:{m}:B:input");
    let mut at = Vec::new();
    for z in [1.0, 2.0, 0.75] {
        set_zoom(&mut s, z);
        at.push((z, size(&mut s, format!("node:{m}")), size(&mut s, input.clone())));
    }
    let (_, node1, input1) = at[0];
    for &(z, node, input) in &at[1..] {
        let z = z as f32;
        let near = |a: f32, b: f32| (a - b).abs() <= 1.5_f32.max(b * 0.04);
        assert!(
            near(node.0, node1.0 * z) && near(node.1, node1.1 * z),
            "the node scales: {node:?} at {z} vs {node1:?}"
        );
        assert!(
            near(input.0, input1.0 * z) && near(input.1, input1.1 * z),
            "the input in the node scales with it: {input:?} at {z} vs {input1:?} at 1"
        );
    }
}

#[gpui_kit::test]
fn the_kit_form_takes_typed_numbers_and_text(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(text_op_client()));
    let m = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({"B": 2.0}));
    click(&mut s, format!("header:{m}"));
    assert!(s.vcx.debug_bounds("field:B:input").is_some(), "a kit input for B");
    type_into(&mut s, "field:B:input".into(), "4.5");
    assert_eq!(param(&mut s, &m, "B"), json!(4.5), "typed and entered: one param.set");
    // Redeclare op as text to test a kit text input; B stays a spin box.
    redeclare_op(&mut s, &m, json!({"kind": "text"}), None);
    click(&mut s, format!("header:{m}"));
    type_into(&mut s, "field:op:input".into(), "Add (A + B)");
    assert_eq!(param(&mut s, &m, "op"), json!("Add (A + B)"));
    // Garbage is refused in the window, not sent: the spin box goes back
    // to its value, as a QSpinBox does.
    type_into(&mut s, "field:B:input".into(), "abc");
    assert_eq!(param(&mut s, &m, "B"), json!(4.5));
    // Up / Down step it from the keyboard, the wheel's way.
    click(&mut s, "field:B:input".into());
    s.vcx.simulate_keystrokes("up");
    s.vcx.run_until_parked();
    assert_eq!(param(&mut s, &m, "B"), json!(5.5), "Up steps the focused spin box");
    step(&mut s, "field:B:input".into(), false);
    assert_eq!(param(&mut s, &m, "B"), json!(4.5), "the down chevron steps back");
}

#[gpui_kit::test]
fn a_path_field_is_a_text_input_with_a_browse_button(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(text_op_client()));
    let m = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({}));
    // No bundled kind declares a path yet: make arithmetic's text row one.
    let kind = s.view.read_with(&s.vcx, |w, _| w.canvas.graph.nodes[&m].kind.clone());
    s.view.update(&mut s.vcx, |w, _| {
        let decl = w.canvas.kinds.get_mut(&kind).expect("the kind is listed");
        let row = decl["controls"].as_array_mut().unwrap().iter_mut().find(|c| c["name"] == "op").unwrap();
        row["kind"] = json!("path");
        row["mode"] = json!("save_file");
    });
    refresh(&mut s);
    assert!(s.vcx.debug_bounds(leak(format!("node-field:{m}:op:browse"))).is_some(), "on the node");
    click(&mut s, format!("header:{m}"));
    assert!(s.vcx.debug_bounds("field:op:browse").is_some(), "and in the inspector");
    type_into(&mut s, "field:op:input".into(), "Add (A + B)");
    assert_eq!(param(&mut s, &m, "op"), json!("Add (A + B)"), "typed: the path as text");
}

#[gpui_kit::test]
fn a_history_path_field_offers_its_recent_paths(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(text_op_client()));
    let m = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({}));
    // No native kind keeps a path history: declare arithmetic's text row as
    // one, and give it the recent paths a `node.describe` would report.
    let kind = s.view.read_with(&s.vcx, |w, _| w.canvas.graph.nodes[&m].kind.clone());
    s.view.update(&mut s.vcx, |w, _| {
        let decl = w.canvas.kinds.get_mut(&kind).expect("the kind is listed");
        let row = decl["controls"].as_array_mut().unwrap().iter_mut().find(|c| c["name"] == "op").unwrap();
        row["kind"] = json!("path");
        row["history"] = json!(4);
    });
    refresh(&mut s);
    // An editable combo from the start, as Qt's history `PathPicker` is.
    assert!(
        s.vcx.debug_bounds(leak(format!("node-field:{m}:op:recent"))).is_some(),
        "a combo before it remembers any"
    );
    s.view.update(&mut s.vcx, |w, _| {
        let node = w.canvas.graph.nodes.get_mut(&m).unwrap();
        let p = node.params.iter_mut().find(|p| p.name == "op").unwrap();
        p.recent = Some(vec!["Subtract (A - B)".into(), "Add (A + B)".into()]);
    });
    s.vcx.update(|w, _| w.refresh());
    s.vcx.run_until_parked();
    assert!(s.vcx.debug_bounds(leak(format!("node-field:{m}:op:recent"))).is_some(), "on the node");
    click(&mut s, format!("header:{m}"));
    assert!(s.vcx.debug_bounds("field:op:recent").is_some(), "and in the inspector");
    // A recent path picked from the menu becomes the value.
    let f = s.view.read_with(&s.vcx, |w, _| {
        w.canvas.form(&m).unwrap().fields.into_iter().find(|f| f.name.as_deref() == Some("op")).unwrap()
    });
    let choose = InspectorCommand::ChoosePath { uid: m.clone(), field: f, path: "Subtract (A - B)".into() };
    s.view.update(&mut s.vcx, |w, cx| w.inspector_command(choose, cx));
    assert_eq!(param(&mut s, &m, "op"), json!("Subtract (A - B)"));
}

#[gpui_kit::test]
fn a_markdown_field_renders_and_edits_its_source_on_a_click(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(text_op_client()));
    let m = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({}));
    let before = s.view.read_with(&s.vcx, |w, _| w.canvas.graph.nodes[&m].form_height);
    // No bundled kind declares Markdown yet: make arithmetic's text row one.
    let kind = s.view.read_with(&s.vcx, |w, _| w.canvas.graph.nodes[&m].kind.clone());
    s.view.update(&mut s.vcx, |w, _| {
        let decl = w.canvas.kinds.get_mut(&kind).expect("the kind is listed");
        let row = decl["controls"].as_array_mut().unwrap().iter_mut().find(|c| c["name"] == "op").unwrap();
        row["kind"] = json!("markdown");
    });
    // Another node lays the graph out again, with the new row.
    add(&mut s, "weave.math.arithmetic", [400.0, 40.0], json!({}));
    let after = s.view.read_with(&s.vcx, |w, _| w.canvas.graph.nodes[&m].form_height);
    assert_eq!(after - before, weave_gpui::TALL_ROW - weave_gpui::TYPED_ROW, "a tall row on the node");
    let view = format!("node-field:{m}:op:markdown:view");
    assert!(s.vcx.debug_bounds(leak(view.clone())).is_some(), "rendered on the node");
    assert!(s.vcx.debug_bounds(leak(format!("node-field:{m}:op:markdown:source"))).is_none());
    // A click opens the source; leaving it commits the text.
    click(&mut s, view);
    assert!(
        s.vcx.debug_bounds(leak(format!("node-field:{m}:op:markdown:source"))).is_some(),
        "the source to edit"
    );
    s.vcx.simulate_keystrokes("secondary-a");
    s.vcx.simulate_input("Multiply (A * B)");
    s.vcx.run_until_parked();
    let (view_, m_) = (s.view.clone(), m.clone());
    let source =
        s.vcx.update(|window, cx| view_.read(cx).edits.markdown_source(&m_, "op", "node", window, cx));
    assert_eq!(source, Some(("Multiply (A * B)".to_string(), true)), "typed, with the keyboard");
    assert_eq!(param(&mut s, &m, "op"), json!("Multiply (A * B)"), "sent while typing");
    click(&mut s, format!("header:{m}"));
    refresh(&mut s);
    assert_eq!(param(&mut s, &m, "op"), json!("Multiply (A * B)"), "committed on leaving it");
    let (view_, m_) = (s.view.clone(), m.clone());
    let source =
        s.vcx.update(|window, cx| view_.read(cx).edits.markdown_source(&m_, "op", "node", window, cx));
    assert_eq!(source, None, "the source is closed");
    assert!(s.vcx.debug_bounds(leak(format!("node-field:{m}:op:markdown:view"))).is_some(), "rendered again");
    // In the inspector, too.
    assert!(s.vcx.debug_bounds("field:op:markdown:view").is_some(), "in the inspector");
}

#[gpui_kit::test]
fn markdown_display_renders_mordant_features_and_edge_cases(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    let rich = "\
---
title: Notes
---

# Rich Markdown

| A | B |
|---|---|
| 1 | 2 |

- [x] done
- [ ] todo

Note[^1] and $x^2$.

$$\\frac{a}{b}$$

```rust
let n = 42;
```

<script>alert(1)</script>

![remote](https://example.invalid/never-fetched.png)

[bad](javascript:alert(1)) [ok](https://example.com)

[^1]: Footnote detail.
";
    let src = add(&mut s, "TextInput", [40.0, 40.0], json!({ "internal_text": rich }));
    let disp = add(&mut s, "MarkdownDisplay", [340.0, 40.0], json!({}));
    call(
        &mut s,
        "wire.connect",
        json!({"src": src, "output": "text", "dst": disp, "input": "markdown", "check_types": false}),
    );
    poll_until_clean(&mut s, &[&src, &disp]);
    click(&mut s, format!("header:{disp}"));
    refresh(&mut s);

    assert!(
        s.vcx.debug_bounds(leak(format!("node-field:{disp}:rendered_html:markdown:view"))).is_some(),
        "rich markdown rendered on the node"
    );
    assert!(
        s.vcx.debug_bounds("field:rendered_html:markdown:view").is_some(),
        "rich markdown rendered in the inspector"
    );

    // Zoom changes still render without panicking and keep the view on screen.
    s.view.update(&mut s.vcx, |w, cx| {
        w.canvas.viewport.zoom = 1.5;
        cx.notify();
    });
    refresh(&mut s);
    assert!(
        s.vcx.debug_bounds(leak(format!("node-field:{disp}:rendered_html:markdown:view"))).is_some(),
        "rich markdown rendered when zoomed"
    );

    // Empty and very long documents both render without panicking.
    let long = "# Section\n\nParagraph with **bold** and `code`.\n\n".repeat(400);
    for text in ["", long.as_str()] {
        call(&mut s, "param.set", json!({ "uid": src, "name": "internal_text", "value": text }));
        poll_until_clean(&mut s, &[&src, &disp]);
        refresh(&mut s);
        assert!(
            s.vcx.debug_bounds(leak(format!("node-field:{disp}:rendered_html:markdown:view"))).is_some(),
            "markdown view still present for len={}",
            text.len()
        );
    }
}

#[gpui_kit::test]
fn a_code_field_edits_in_an_editor_and_a_code_display_is_read_only(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(text_op_client()));
    let m = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({}));
    let before = s.view.read_with(&s.vcx, |w, _| w.canvas.graph.nodes[&m].form_height);
    // No bundled definition declares code yet: make arithmetic's text row
    // a `code` field and add a diff readout.
    let kind = s.view.read_with(&s.vcx, |w, _| w.canvas.graph.nodes[&m].kind.clone());
    s.view.update(&mut s.vcx, |w, _| {
        let decl = w.canvas.kinds.get_mut(&kind).expect("the kind is listed");
        let rows = decl["controls"].as_array_mut().unwrap();
        let row = rows.iter_mut().find(|c| c["name"] == "op").unwrap();
        row["kind"] = json!("code");
        row["language"] = json!("rust");
        rows.push(json!({"kind": "display", "name": "changes", "role": "DISPLAY", "format": "diff",
                         "default": "-a\n+b"}));
    });
    add(&mut s, "weave.math.arithmetic", [400.0, 40.0], json!({}));
    let after = s.view.read_with(&s.vcx, |w, _| w.canvas.graph.nodes[&m].form_height);
    assert_eq!(after - before, 2.0 * weave_gpui::TALL_ROW - weave_gpui::TYPED_ROW, "two tall rows");
    assert!(s.vcx.debug_bounds(leak(format!("node-field:{m}:op:code"))).is_some(), "the editor on the node");
    assert!(
        s.vcx.debug_bounds(leak(format!("node-field:{m}:changes:code"))).is_some(),
        "the diff on the node"
    );
    let (view_, m_) = (s.view.clone(), m.clone());
    let diff = s.vcx.update(|window, cx| view_.read(cx).edits.code_text(&m_, "changes", "node", window, cx));
    assert_eq!(diff.map(|d| d.0), Some("-a\n+b".to_string()), "the diff's text");
    // Type into the editor; leaving it commits the text.
    click(&mut s, format!("node-field:{m}:op:code"));
    s.vcx.simulate_keystrokes("secondary-a");
    s.vcx.simulate_input("fn main() {}");
    s.vcx.run_until_parked();
    let (view_, m_) = (s.view.clone(), m.clone());
    let text = s.vcx.update(|window, cx| view_.read(cx).edits.code_text(&m_, "op", "node", window, cx));
    assert_eq!(text, Some(("fn main() {}".to_string(), true)), "typed, with the keyboard");
    assert_eq!(param(&mut s, &m, "op"), json!("fn main() {}"), "sent while typing");
    click(&mut s, format!("header:{m}"));
    refresh(&mut s);
    assert_eq!(param(&mut s, &m, "op"), json!("fn main() {}"), "committed on leaving it");
    // The read-only diff takes no typing.
    click(&mut s, format!("node-field:{m}:changes:code"));
    s.vcx.simulate_input("x");
    s.vcx.run_until_parked();
    let (view_, m_) = (s.view.clone(), m.clone());
    let diff = s.vcx.update(|window, cx| view_.read(cx).edits.code_text(&m_, "changes", "node", window, cx));
    assert_eq!(diff.map(|d| d.0), Some("-a\n+b".to_string()), "read-only");
    assert!(s.vcx.debug_bounds("field:op:code").is_some(), "in the inspector");
}

#[gpui_kit::test]
fn a_multiline_text_field_takes_several_lines_and_commits_on_leaving(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(text_op_client()));
    let m = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({}));
    let before = s.view.read_with(&s.vcx, |w, _| w.canvas.graph.nodes[&m].form_height);
    redeclare_op(&mut s, &m, json!({"kind": "text", "multiline": true, "placeholder": "one per line"}), None);
    let after = s.view.read_with(&s.vcx, |w, _| w.canvas.graph.nodes[&m].form_height);
    assert_eq!(after - before, weave_gpui::TALL_ROW - weave_gpui::TYPED_ROW, "a tall row");
    let input = format!("node-field:{m}:op:input");
    assert!(s.vcx.debug_bounds(leak(input.clone())).is_some(), "the box on the node");
    // Enter starts a new line rather than committing.
    click(&mut s, input);
    s.vcx.simulate_keystrokes("secondary-a");
    s.vcx.simulate_input("one");
    s.vcx.simulate_keystrokes("enter");
    s.vcx.simulate_input("two");
    s.vcx.run_until_parked();
    let (view_, m_) = (s.view.clone(), m.clone());
    let text = s.vcx.update(|window, cx| view_.read(cx).edits.text_area_text(&m_, "op", "node", window, cx));
    assert_eq!(text, Some(("one\ntwo".to_string(), true)), "two lines, with the keyboard");
    click(&mut s, format!("header:{m}"));
    refresh(&mut s);
    assert_eq!(param(&mut s, &m, "op"), json!("one\ntwo"), "committed on leaving it");
    assert!(s.vcx.debug_bounds("field:op:input").is_some(), "in the inspector");
}

/// Re-declare arithmetic's `op` row as *row* and lay the graph out again.
fn redeclare_op(s: &mut Shell, m: &str, row: J, extra: Option<J>) {
    let kind = s.view.read_with(&s.vcx, |w, _| w.canvas.graph.nodes[m].kind.clone());
    s.view.update(&mut s.vcx, |w, _| {
        let decl = w.canvas.kinds.get_mut(&kind).expect("the kind is listed");
        let rows = decl["controls"].as_array_mut().unwrap();
        let op = rows.iter_mut().find(|c| c["name"] == "op").unwrap();
        for (k, v) in row.as_object().unwrap() {
            op[k] = v.clone();
        }
        rows.extend(extra);
    });
    add(s, "weave.math.arithmetic", [400.0, 400.0], json!({}));
}

#[gpui_kit::test]
fn tree_and_table_fields_pick_tick_and_edit_in_an_item_view(cx: &mut TestAppContext) {
    use lace_widgets::controls::CheckState;
    use lace_widgets::views::{ModelEvent, Value};
    let mut s = open(cx, Box::new(text_op_client()));
    let m = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({}));
    let tree = json!([{"label": "Math", "value": "math", "children": [
        {"label": "Add", "value": "Add"}, {"label": "Multiply", "value": "Multiply"}]}]);
    // A pick tree, with a read-only table beside it.
    redeclare_op(
        &mut s,
        &m,
        json!({"kind": "tree", "options": tree, "checkable": false}),
        Some(json!({"kind": "display", "name": "grid", "role": "DISPLAY", "format": "table",
                    "columns": ["a"], "default": [[1, "x"]]})),
    );
    assert!(s.vcx.debug_bounds(leak(format!("node-field:{m}:op:items"))).is_some(), "the tree on the node");
    assert!(
        s.vcx.debug_bounds(leak(format!("node-field:{m}:grid:items"))).is_some(),
        "the table on the node"
    );
    let grid =
        s.view.read_with(&s.vcx, |w, _| w.inspector.item_model(&m, "grid", "node")).expect("a table model");
    let (headers, rows) = s.vcx.update(|_, cx| (grid.read(cx).headers().to_vec(), grid.read(cx).rows()));
    assert_eq!(headers, vec!["a", ""], "padded headers");
    assert_eq!(rows, vec![vec![Value::Int(1), Value::from("x")]]);
    let view = s.view.read_with(&s.vcx, |w, _| w.inspector.item_view(&m, "op", "node")).expect("a tree view");
    s.vcx.update(|_, cx| view.update(cx, |v, cx| v.select(2, cx)));
    refresh(&mut s);
    assert_eq!(param(&mut s, &m, "op"), json!("Multiply"), "the picked item's value");
    // Ticks: a ticked parent ticks its children.
    redeclare_op(&mut s, &m, json!({"kind": "tree", "options": tree, "checkable": true}), None);
    let model =
        s.view.read_with(&s.vcx, |w, _| w.inspector.item_model(&m, "op", "node")).expect("a tree model");
    s.vcx.update(|_, cx| {
        model.update(cx, |md, cx| {
            for (node, state) in md.set_check(0, CheckState::Checked) {
                cx.emit(ModelEvent::Checked { node, state });
            }
        })
    });
    refresh(&mut s);
    assert_eq!(param(&mut s, &m, "op"), json!(["math", "Add", "Multiply"]), "ticked in tree order");
    // A table edited in place.
    redeclare_op(&mut s, &m, json!({"kind": "table", "columns": ["x", "y"], "editable": true}), None);
    s.view.update(&mut s.vcx, |w, cx| {
        let f =
            w.canvas.form(&m).unwrap().fields.into_iter().find(|f| f.name.as_deref() == Some("op")).unwrap();
        w.edit_field(&m, &f, json!([[1, 2.5]]), cx);
    });
    refresh(&mut s);
    let model =
        s.view.read_with(&s.vcx, |w, _| w.inspector.item_model(&m, "op", "node")).expect("a table model");
    s.vcx.update(|_, cx| {
        model.update(cx, |md, cx| {
            md.set(0, 1, 4.0);
            cx.emit(ModelEvent::Edited { node: 0, column: 1 });
        })
    });
    refresh(&mut s);
    assert_eq!(param(&mut s, &m, "op"), json!([[1, 4.0]]), "the edited cell");
    click(&mut s, format!("header:{m}"));
    assert!(s.vcx.debug_bounds("field:op:items").is_some(), "in the inspector");
}

/// A native kind whose permission tree `modes` shows its `root` parameter.
mod scoped {
    use weave_core::declaration::Declaration;
    use weave_core::document::NodeFactory;
    use weave_core::node::{Context, FnKernel, Kernel, KernelOutput, NodeSpec, Role};
    use weave_core::value::{Value, ValueMap};

    pub const KIND: &str = "Scoped";

    fn spec() -> NodeSpec {
        NodeSpec::new(KIND).output("out", "int").param("root", Role::Internal, Value::str("")).param(
            "modes",
            Role::Internal,
            Value::list(Vec::new()),
        )
    }

    struct Factory;

    impl NodeFactory for Factory {
        fn make(&self, class_name: &str) -> Option<(NodeSpec, Box<dyn Kernel>)> {
            let kernel = FnKernel(|i: &ValueMap, ctx: &mut Context| {
                let root = match &i["root"] {
                    Value::Str(s) => s.to_string(),
                    _ => String::new(),
                };
                ctx.display(
                    "modes",
                    Value::from_json(&serde_json::json!({"roots": [root], "ceiling": null})),
                );
                Ok(KernelOutput::Scalar(Value::Int(1)))
            });
            (class_name == KIND).then(|| (spec(), Box::new(kernel) as Box<dyn Kernel>))
        }
    }

    pub fn local() -> weave_view::Local {
        let mut d = Declaration::from_spec(KIND, &spec());
        for c in &mut d.controls {
            if c.name.as_deref() == Some("modes") {
                c.kind = "permission_tree".into();
            }
        }
        weave_view::Local {
            control: weave_control::Control::new().with_drafts(true),
            session: Box::new(weave_control::native::NativeSession::new(
                std::sync::Arc::new(Factory),
                vec![d],
            )),
        }
    }
}

/// A native kind with a tick list whose first entry has settings of its own.
mod ticked {
    use serde_json::json;
    use weave_core::declaration::{ControlDecl, Declaration, OptionDecl, SETTINGS_KIND};
    use weave_core::document::NodeFactory;
    use weave_core::node::{Context, FnKernel, Kernel, KernelOutput, NodeSpec, Role};
    use weave_core::value::{Value, ValueMap};

    pub const KIND: &str = "Ticked";

    fn spec() -> NodeSpec {
        NodeSpec::new(KIND)
            .output("out", "int")
            .param("ticks", Role::Internal, Value::from_json(&json!(["log"])))
            .param("kept", Role::Internal, Value::from_json(&json!({})))
    }

    struct Factory;

    impl NodeFactory for Factory {
        fn make(&self, class_name: &str) -> Option<(NodeSpec, Box<dyn Kernel>)> {
            let kernel = FnKernel(|_: &ValueMap, _: &mut Context| Ok(KernelOutput::Scalar(Value::Int(1))));
            (class_name == KIND).then(|| (spec(), Box::new(kernel) as Box<dyn Kernel>))
        }
    }

    fn setting(kind: &str, name: &str, default: serde_json::Value) -> ControlDecl {
        ControlDecl {
            kind: kind.into(),
            name: Some(name.into()),
            default: Some(default),
            ..Default::default()
        }
    }

    pub fn local() -> weave_view::Local {
        let mut d = Declaration::from_spec(KIND, &spec());
        for c in &mut d.controls {
            match c.name.as_deref() {
                Some("ticks") => {
                    c.kind = "tree".into();
                    c.checkable = Some(true);
                    c.settings_in = Some("kept".into());
                    let budget = vec![
                        ControlDecl { maximum: Some(50.0), ..setting("int", "max", json!(25)) },
                        setting("bool", "strict", json!(false)),
                        setting("list", "words", json!(["a"])),
                    ];
                    c.options = Some(vec![
                        OptionDecl {
                            label: "Budget".into(),
                            value: json!("budget"),
                            settings: budget,
                            ..Default::default()
                        },
                        OptionDecl { label: "Log".into(), value: json!("log"), ..Default::default() },
                    ]);
                }
                Some("kept") => c.kind = SETTINGS_KIND.into(),
                _ => {}
            }
        }
        weave_view::Local {
            control: weave_control::Control::new().with_drafts(true),
            session: Box::new(weave_control::native::NativeSession::new(
                std::sync::Arc::new(Factory),
                vec![d],
            )),
        }
    }
}

#[gpui_kit::test]
fn the_pencil_of_a_tick_list_entry_opens_its_settings_and_ok_saves_what_differs(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(ticked::local()));
    cx.update(weave_gpui::bind_keys);
    let m = add(&mut s, ticked::KIND, [40.0, 40.0], json!({}));
    refresh(&mut s);
    assert!(s.vcx.debug_bounds(leak(format!("node-field:{m}:ticks:items"))).is_some(), "the list");
    assert!(s.vcx.debug_bounds(leak(format!("node-field:{m}:kept"))).is_none(), "what keeps them: no row");
    assert!(s.vcx.debug_bounds("option-edit:budget").is_some(), "a pencil for the entry with settings");
    assert!(s.vcx.debug_bounds("option-edit:log").is_none(), "and none for the other");
    let dialog = |s: &Shell| s.view.read_with(&s.vcx, |w, _| w.option_dialog.clone());

    // Changed and given up: nothing is saved.
    click(&mut s, "option-edit:budget".into());
    assert!(s.vcx.debug_bounds("option-dialog").is_some(), "the dialog is open");
    click(&mut s, "option-setting:strict".into());
    s.vcx.simulate_keystrokes("escape");
    s.vcx.run_until_parked();
    assert!(dialog(&s).is_none(), "Escape closes it");
    assert_eq!(param(&mut s, &m, "kept"), json!({}));

    // OK keeps what differs from the defaults, and the ticks stay.
    click(&mut s, "option-edit:budget".into());
    let open_one = dialog(&s).expect("open again");
    s.vcx.update(|_, cx| open_one.update(cx, |d, cx| d.set("strict", json!(true), cx)));
    click(&mut s, "option:ok".into());
    refresh(&mut s);
    assert!(dialog(&s).is_none(), "OK closes it");
    assert_eq!(param(&mut s, &m, "kept"), json!({"budget": {"strict": true}}));
    assert_eq!(param(&mut s, &m, "ticks"), json!(["log"]));

    // Reset goes back to the defaults: nothing is left to keep.
    click(&mut s, "option-edit:budget".into());
    click(&mut s, "option:reset".into());
    click(&mut s, "option:ok".into());
    refresh(&mut s);
    assert_eq!(param(&mut s, &m, "kept"), json!({}));
}

#[gpui_kit::test]
fn a_permission_tree_lists_through_the_host_and_cycles_a_paths_mode(cx: &mut TestAppContext) {
    use lace_widgets::controls::CheckState;
    use lace_widgets::views::ModelEvent;
    let tmp = std::env::temp_dir().join(format!("weave-gpui-perm-{}", std::process::id()));
    let root = tmp.join("root");
    std::fs::create_dir_all(root.join("sub")).unwrap();
    std::fs::write(root.join("sub").join("inner.txt"), "x").unwrap();
    std::fs::write(root.join("a.txt"), "x").unwrap();
    let r = root.to_string_lossy().replace('\\', "/");

    let mut s = open(cx, Box::new(scoped::local()));
    let m = add(&mut s, scoped::KIND, [40.0, 40.0], json!({"root": r}));
    call(&mut s, "graph.evaluate", json!({}));
    refresh(&mut s);
    assert!(
        s.vcx.debug_bounds(leak(format!("node-field:{m}:modes:items"))).is_some(),
        "the tree on the node"
    );
    let model =
        s.view.read_with(&s.vcx, |w, _| w.inspector.item_model(&m, "modes", "node")).expect("a tree model");
    let rows = |s: &mut Shell, parent: Option<usize>| {
        s.vcx.update(|_, cx| {
            let md = model.read(cx);
            md.children(parent)
                .iter()
                .map(|&id| (id, md.cells(id)[0].display(None).to_string()))
                .collect::<Vec<_>>()
        })
    };
    let top = rows(&mut s, None);
    assert_eq!(top.iter().map(|r| r.1.as_str()).collect::<Vec<_>>(), ["root"], "the root, by name");
    let below = rows(&mut s, Some(top[0].0));
    assert_eq!(
        below.iter().map(|r| r.1.as_str()).collect::<Vec<_>>(),
        ["sub", "a.txt"],
        "listed, folders first"
    );
    let (sub, a) = (below[0].0, below[1].0);
    assert_eq!(rows(&mut s, Some(sub)).len(), 1, "a folder not opened yet holds a stand-in row");

    // A click cycles blocked -> read, sent as a rule.
    let check =
        |s: &mut Shell, id: usize| s.vcx.update(|_, cx| model.read(cx).node(id).and_then(|n| n.check));
    assert_eq!(check(&mut s, a), Some(CheckState::Unchecked), "no rule: blocked");
    let tick = |s: &mut Shell, id: usize| {
        s.vcx.update(|_, cx| {
            model.update(cx, |md, cx| {
                for (node, state) in md.set_check(id, CheckState::Checked) {
                    cx.emit(ModelEvent::Checked { node, state });
                }
            })
        });
        refresh(s);
    };
    tick(&mut s, a);
    assert_eq!(param(&mut s, &m, "modes"), json!([{"path": format!("{r}/a.txt"), "mode": "read"}]));
    assert_eq!(check(&mut s, a), Some(CheckState::Partial), "read shows partly checked");
    // The root twice: read, then read and write, over everything below
    // but a.txt's own rule.
    tick(&mut s, top[0].0);
    tick(&mut s, top[0].0);
    assert_eq!(
        param(&mut s, &m, "modes"),
        json!([{"path": r, "mode": "read_write"}, {"path": format!("{r}/a.txt"), "mode": "read"}])
    );
    assert_eq!(check(&mut s, sub), Some(CheckState::Checked));

    // Opening the folder lists it, its rows taking their folder's mode.
    s.vcx.update(|_, cx| {
        model.update(cx, |md, cx| {
            md.set_expanded(sub, true);
            cx.notify();
        })
    });
    s.vcx.run_until_parked();
    let inner = rows(&mut s, Some(sub));
    assert_eq!(inner.iter().map(|r| r.1.as_str()).collect::<Vec<_>>(), ["inner.txt"]);
    assert_eq!(check(&mut s, inner[0].0), Some(CheckState::Checked));
    let _ = std::fs::remove_dir_all(&tmp);
}

#[gpui_kit::test]
fn a_permission_tree_opens_and_closes_its_folders_in_every_place_it_shows(cx: &mut TestAppContext) {
    let tmp = std::env::temp_dir().join(format!("weave-gpui-permsync-{}", std::process::id()));
    let root = tmp.join("root");
    std::fs::create_dir_all(root.join("sub").join("deep")).unwrap();
    std::fs::write(root.join("sub").join("deep").join("leaf.txt"), "x").unwrap();
    let r = root.to_string_lossy().replace('\\', "/");

    let mut s = open(cx, Box::new(scoped::local()));
    let m = add(&mut s, scoped::KIND, [40.0, 40.0], json!({"root": r}));
    call(&mut s, "graph.evaluate", json!({}));
    refresh(&mut s);
    let node = s
        .view
        .read_with(&s.vcx, |w, _| w.inspector.item_model(&m, "modes", "node"))
        .expect("the node's tree");
    let first =
        |s: &mut Shell, md: &gpui_kit::Entity<lace_widgets::views::ItemModel>, parent: Option<usize>| {
            s.vcx.update(|_, cx| md.read(cx).children(parent).first().copied())
        };
    let open = |s: &mut Shell, md: &gpui_kit::Entity<lace_widgets::views::ItemModel>, id: usize, on: bool| {
        s.vcx.update(|_, cx| {
            md.update(cx, |m, cx| {
                m.set_expanded(id, on);
                cx.notify();
            })
        });
        s.vcx.run_until_parked();
    };
    let is_open = |s: &mut Shell, md: &gpui_kit::Entity<lace_widgets::views::ItemModel>, id: usize| {
        s.vcx.update(|_, cx| md.read(cx).node(id).is_some_and(|n| n.expanded))
    };
    // Opened two levels deep on the node, before the inspector shows it.
    let top = first(&mut s, &node, None).unwrap();
    let sub = first(&mut s, &node, Some(top)).unwrap();
    open(&mut s, &node, sub, true);
    let deep = first(&mut s, &node, Some(sub)).unwrap();
    open(&mut s, &node, deep, true);

    click(&mut s, format!("header:{m}"));
    refresh(&mut s);
    let place = s
        .view
        .read_with(&s.vcx, |w, _| w.inspector.item_places(&m, "modes"))
        .into_iter()
        .find(|p| p != "node")
        .expect("the inspector shows the tree too");
    let panel = s.view.read_with(&s.vcx, |w, _| w.inspector.item_model(&m, "modes", &place)).unwrap();
    let ptop = first(&mut s, &panel, None).unwrap();
    let psub = first(&mut s, &panel, Some(ptop)).unwrap();
    let pdeep = first(&mut s, &panel, Some(psub)).unwrap();
    assert!(
        is_open(&mut s, &panel, psub) && is_open(&mut s, &panel, pdeep),
        "built open as the node shows it"
    );
    let leaf = s.vcx.update(|_, cx| {
        panel
            .read(cx)
            .children(Some(pdeep))
            .iter()
            .map(|&c| panel.read(cx).cells(c)[0].display(None).to_string())
            .collect::<Vec<_>>()
    });
    assert_eq!(leaf, ["leaf.txt"], "and listed");

    // Closed in the panel: closed on the node; opened again: open there.
    open(&mut s, &panel, psub, false);
    assert!(!is_open(&mut s, &node, sub), "closing follows");
    assert!(is_open(&mut s, &node, deep), "what was open below stays open");
    open(&mut s, &panel, psub, true);
    assert!(is_open(&mut s, &node, sub), "opening follows");
    let _ = std::fs::remove_dir_all(&tmp);
}

#[gpui_kit::test]
fn a_permission_trees_menu_sets_a_level_or_everything_and_keeps_folders_open(cx: &mut TestAppContext) {
    use lace_widgets::controls::CheckState;
    let tmp = std::env::temp_dir().join(format!("weave-gpui-permmenu-{}", std::process::id()));
    let root = tmp.join("root");
    std::fs::create_dir_all(root.join("sub")).unwrap();
    std::fs::write(root.join("sub").join("inner.txt"), "x").unwrap();
    std::fs::write(root.join("a.txt"), "x").unwrap();
    let r = root.to_string_lossy().replace('\\', "/");

    let mut s = open(cx, Box::new(scoped::local()));
    cx.update(weave_gpui::bind_keys);
    let m = add(&mut s, scoped::KIND, [40.0, 40.0], json!({"root": r}));
    call(&mut s, "graph.evaluate", json!({}));
    refresh(&mut s);
    let model =
        s.view.read_with(&s.vcx, |w, _| w.inspector.item_model(&m, "modes", "node")).expect("a tree model");
    let view =
        s.view.read_with(&s.vcx, |w, _| w.inspector.item_view(&m, "modes", "node")).expect("a tree view");
    let child = |s: &mut Shell, parent: usize, i: usize| {
        s.vcx.update(|_, cx| model.read(cx).children(Some(parent))[i])
    };
    let top = s.vcx.update(|_, cx| model.read(cx).children(None)[0]);
    let sub = child(&mut s, top, 0);
    s.vcx.update(|_, cx| {
        model.update(cx, |md, cx| {
            md.set_expanded(sub, true);
            cx.notify();
        })
    });
    s.vcx.run_until_parked();
    let inner = child(&mut s, sub, 0);
    let check =
        |s: &mut Shell, id: usize| s.vcx.update(|_, cx| model.read(cx).node(id).and_then(|n| n.check));

    // No row selected: only the entries over every root.
    let at = field_row(&mut s, &m, "modes");
    right_click(&mut s, at);
    assert_eq!(enabled(&mut s, "menu:field:access:all:read_write"), Some(true));
    assert_eq!(enabled(&mut s, "menu:field:access:row:read"), None, "no row: no level entries");
    s.vcx.simulate_keystrokes("escape");
    s.vcx.run_until_parked();

    // The selected folder and below, as one rule.
    s.vcx.update(|_, cx| view.update(cx, |v, cx| v.select(sub, cx)));
    right_click(&mut s, at);
    choose(&mut s, "menu:field:access:row:read_write");
    assert_eq!(param(&mut s, &m, "modes"), json!([{"path": format!("{r}/sub"), "mode": "read_write"}]));
    let expanded = s.vcx.update(|_, cx| model.read(cx).node(sub).is_some_and(|n| n.expanded));
    assert!(expanded, "the folder stays open");
    assert_eq!(check(&mut s, inner), Some(CheckState::Checked), "repainted in place");

    // Copy Path puts the selected row's path on the clipboard.
    right_click(&mut s, at);
    choose(&mut s, "menu:field:copy-path");
    let copied = s.vcx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text()));
    assert_eq!(copied.as_deref(), Some(format!("{r}/sub").as_str()));

    // Everything: one rule on the root; blocked is no rule at all.
    right_click(&mut s, at);
    choose(&mut s, "menu:field:access:all:read");
    assert_eq!(param(&mut s, &m, "modes"), json!([{"path": r, "mode": "read"}]));
    assert_eq!(check(&mut s, inner), Some(CheckState::Partial));
    right_click(&mut s, at);
    choose(&mut s, "menu:field:access:all:blocked");
    assert_eq!(param(&mut s, &m, "modes"), json!([]));
    assert_eq!(check(&mut s, inner), Some(CheckState::Unchecked));
    let _ = std::fs::remove_dir_all(&tmp);
}

/// A native document whose nodes all display a `rows` × 3 array on `grid`
/// (as `node.describe` reports one under weave-control 1.1-draft), with
/// the `node.table` windows asked for kept in *asked*.
struct ArrayDisplay {
    inner: Local,
    rows: usize,
    asked: std::rc::Rc<std::cell::RefCell<Vec<(usize, usize)>>>,
}

impl Client for ArrayDisplay {
    fn call(&mut self, method: &str, params: J) -> Result<J, weave_view::ViewError> {
        let n = self.rows;
        match method {
            "node.table" => {
                let row = params["row"].as_u64().unwrap_or(0) as usize;
                let end = params["rows"].as_u64().map_or(n, |k| (row + k as usize).min(n));
                if end > row {
                    self.asked.borrow_mut().push((row, end - row));
                }
                let cells: Vec<J> = (row..end)
                    .map(|r| json!([format!("{r},0"), format!("{r},1"), format!("{r},2")]))
                    .collect();
                Ok(
                    json!({"rows": n, "cols": 3, "row": row, "column": 0, "columns": ["a", "1", "2"], "cells": cells}),
                )
            }
            "node.describe" => {
                let mut out = self.inner.call(method, params)?;
                out["displays"]["grid"] = json!({"$table": {"rows": n, "cols": 3, "shape": [n, 3], "dtype": "float64", "columns": []}});
                Ok(out)
            }
            _ => self.inner.call(method, params),
        }
    }

    fn needs_resync(&mut self) -> bool {
        self.inner.needs_resync()
    }
}

#[gpui_kit::test]
fn an_array_table_display_reads_only_the_rows_it_draws(cx: &mut TestAppContext) {
    use lace_widgets::views::Value;
    const ROWS: usize = 1_000_000;
    let asked = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let client = ArrayDisplay { inner: Local::native(), rows: ROWS, asked: asked.clone() };
    let mut s = open(cx, Box::new(client));
    let m = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({}));
    redeclare_op(
        &mut s,
        &m,
        json!({"kind": "number"}),
        Some(json!({"kind": "display", "name": "grid", "role": "DISPLAY", "format": "table",
                    "columns": ["a"], "default": []})),
    );
    let m = s.view.read_with(&s.vcx, |w, _| w.canvas.graph.order.last().cloned()).unwrap();
    assert!(
        s.vcx.debug_bounds(leak(format!("node-field:{m}:grid:items"))).is_some(),
        "the table on the node"
    );
    let grid =
        s.view.read_with(&s.vcx, |w, _| w.inspector.item_model(&m, "grid", "node")).expect("a table model");
    let fetched = |asked: &std::rc::Rc<std::cell::RefCell<Vec<(usize, usize)>>>| -> usize {
        asked.borrow().iter().map(|w| w.1).sum()
    };
    s.vcx.update(|_, cx| {
        let g = grid.read(cx);
        assert!(g.is_lazy());
        assert_eq!(g.len(), ROWS);
        assert_eq!(g.headers().to_vec(), vec!["a", "1", "2"]);
        assert_eq!(g.value(0, 1), Value::from("0,1"), "the rows on screen are read");
        assert!(!g.is_loaded(500_000), "the rest are not");
    });
    assert!(fetched(&asked) < 2_000, "a window, not the array: {:?}", asked.borrow());
    // Scrolled half-way: that window is read, and only it.
    let view =
        s.view.read_with(&s.vcx, |w, _| w.inspector.item_view(&m, "grid", "node")).expect("a table view");
    let before = fetched(&asked);
    s.vcx.update(|_, cx| view.update(cx, |v, cx| v.select(500_000, cx)));
    s.vcx.update(|w, _| w.refresh());
    s.vcx.run_until_parked();
    s.vcx.update(|_, cx| assert_eq!(grid.read(cx).value(500_000, 2), Value::from("500000,2")));
    assert!(fetched(&asked) - before < 2_000, "{:?}", asked.borrow());
    // A new array (another describe): the same view, read again.
    call(&mut s, "node.rename", json!({"uid": m, "title": "Again"}));
    refresh(&mut s);
    let again =
        s.view.read_with(&s.vcx, |w, _| w.inspector.item_view(&m, "grid", "node")).expect("a table view");
    assert_eq!(again.entity_id(), view.entity_id(), "it keeps its view and scroll");
    let model = s.view.read_with(&s.vcx, |w, _| w.inspector.item_model(&m, "grid", "node")).unwrap();
    assert_eq!(model.entity_id(), grid.entity_id());
}

struct MissingCellsDisplay {
    inner: Local,
}

impl Client for MissingCellsDisplay {
    fn call(&mut self, method: &str, params: J) -> Result<J, weave_view::ViewError> {
        match method {
            "node.table" => Ok(json!({
                "rows": 2,
                "cols": 4,
                "row": 0,
                "column": 0,
                "columns": ["missing", "empty", "word", "flag"],
                "cells": [
                    [null, "", "null", "true"],
                    ["x", null, "", "false"]
                ]
            })),
            "node.describe" => {
                let mut out = self.inner.call(method, params)?;
                out["displays"]["grid"] = json!({
                    "$table": {
                        "rows": 2,
                        "cols": 4,
                        "shape": [2, 4],
                        "dtype": "DataFrame",
                        "dtypes": ["String", "String", "String", "Boolean"],
                        "columns": ["missing", "empty", "word", "flag"]
                    }
                });
                Ok(out)
            }
            _ => self.inner.call(method, params),
        }
    }

    fn needs_resync(&mut self) -> bool {
        self.inner.needs_resync()
    }
}

#[gpui_kit::test]
fn table_display_marks_missing_cells_apart_from_empty_and_null_text(cx: &mut TestAppContext) {
    use lace_widgets::views::Value;
    let mut s = open(cx, Box::new(MissingCellsDisplay { inner: Local::native() }));
    let m = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({}));
    redeclare_op(
        &mut s,
        &m,
        json!({"kind": "number"}),
        Some(json!({
            "kind": "display",
            "name": "grid",
            "role": "DISPLAY",
            "format": "table",
            "columns": ["missing", "empty", "word", "flag"],
            "default": []
        })),
    );
    let m = s.view.read_with(&s.vcx, |w, _| w.canvas.graph.order.last().cloned()).unwrap();
    let grid =
        s.view.read_with(&s.vcx, |w, _| w.inspector.item_model(&m, "grid", "node")).expect("a table model");
    s.vcx.update(|_, cx| {
        let g = grid.read(cx);
        assert_eq!(g.value(0, 0), Value::Empty, "missing cell arrives as Empty");
        assert_eq!(g.value(0, 0).display(None).as_ref(), "", "copying missing yields nothing");
        assert_eq!(g.value(0, 1), Value::from(""), "empty text stays Empty text, not missing");
        assert_eq!(g.value(0, 2), Value::from("null"), "literal word null stays text");
        assert_eq!(g.value(0, 3), Value::from("true"));
        assert_eq!(g.value(1, 3), Value::from("false"));
    });
    assert!(s.vcx.debug_bounds("missing-cell:0:0").is_some(), "missing cell (0,0) draws mark");
    assert!(s.vcx.debug_bounds("missing-cell:0:1").is_none(), "empty text cell (0,1) draws no mark");
    assert!(s.vcx.debug_bounds("missing-cell:0:2").is_none(), "literal 'null' cell (0,2) draws no mark");
    assert!(s.vcx.debug_bounds("missing-cell:1:1").is_some(), "missing cell (1,1) draws mark");
}

#[gpui_kit::test]
fn a_plot_display_draws_its_series_in_a_tall_box(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    let m = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({}));
    let before = s.view.read_with(&s.vcx, |w, _| w.canvas.graph.nodes[&m].form_height);
    redeclare_op(
        &mut s,
        &m,
        json!({}),
        Some(json!({"kind": "display", "name": "curve", "role": "DISPLAY", "format": "plot",
                    "default": {"x": [0, 1, 2], "ys": [[1, 4, 9], [2, 3]]}})),
    );
    let after = s.view.read_with(&s.vcx, |w, _| w.canvas.graph.nodes[&m].form_height);
    assert_eq!(after - before, weave_gpui::TALL_ROW, "a tall row on the node");
    let plot = s.vcx.debug_bounds(leak(format!("node-field:{m}:curve:plot"))).expect("the plot on the node");
    assert!(f32::from(plot.size.height) > 50.0, "a box to draw in");
    click(&mut s, format!("header:{m}"));
    assert!(s.vcx.debug_bounds("field:curve:plot").is_some(), "in the inspector");
}

#[gpui_kit::test]
fn a_list_field_adds_moves_removes_and_edits_its_items(cx: &mut TestAppContext) {
    use lace_widgets::views::ModelEvent;
    let mut s = open(cx, Box::new(text_op_client()));
    let m = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({}));
    redeclare_op(&mut s, &m, json!({"kind": "list", "placeholder": "an item", "editable": true}), None);
    let op = param(&mut s, &m, "op");
    let first = op.as_str().expect("arithmetic's op is text").to_string();
    assert!(
        s.vcx.debug_bounds(leak(format!("node-field:{m}:op:list:items"))).is_some(),
        "the items on the node"
    );
    // Type into the add field; Enter adds the item.
    click(&mut s, format!("node-field:{m}:op:list:entry"));
    s.vcx.simulate_input("second");
    s.vcx.simulate_keystrokes("enter");
    refresh(&mut s);
    assert_eq!(param(&mut s, &m, "op"), json!([first, "second"]), "added last");
    // The added item is current: move it up, then remove it.
    click(&mut s, format!("node-field:{m}:op:list:up"));
    refresh(&mut s);
    assert_eq!(param(&mut s, &m, "op"), json!(["second", first]), "moved up");
    click(&mut s, format!("node-field:{m}:op:list:remove"));
    refresh(&mut s);
    assert_eq!(param(&mut s, &m, "op"), json!([first]), "removed");
    // An item edited in place.
    let model =
        s.view.read_with(&s.vcx, |w, _| w.inspector.item_model(&m, "op", "node")).expect("a list model");
    s.vcx.update(|_, cx| {
        model.update(cx, |md, cx| {
            md.set(0, 0, "edited");
            cx.emit(ModelEvent::Edited { node: 0, column: 0 });
        })
    });
    refresh(&mut s);
    assert_eq!(param(&mut s, &m, "op"), json!(["edited"]), "edited in place");
    click(&mut s, format!("header:{m}"));
    assert!(s.vcx.debug_bounds("field:op:list:entry").is_some(), "in the inspector");
    assert!(s.vcx.debug_bounds("field:op:list:browse").is_none(), "typed only: no browse button");
}

#[gpui_kit::test]
fn a_folder_list_adds_each_picked_folder_once(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(text_op_client()));
    let m = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({}));
    redeclare_op(&mut s, &m, json!({"kind": "list", "mode": "folder", "editable": true}), None);
    assert!(s.vcx.debug_bounds(leak(format!("node-field:{m}:op:list:browse"))).is_some(), "a browse button");
    let first = param(&mut s, &m, "op").as_str().expect("arithmetic's op is text").to_string();
    // What the folder dialog hands back goes through list_add_path.
    let slot = (m.clone(), "op".to_string(), "node".to_string());
    for picked in ["D:/data/a", "D:/data/b", "D:/data/a"] {
        let add = InspectorCommand::ListAddPath { slot: slot.clone(), path: picked.into() };
        s.view.update(&mut s.vcx, |w, cx| w.inspector_command(add, cx));
        refresh(&mut s);
    }
    assert_eq!(
        param(&mut s, &m, "op"),
        json!([first, "D:/data/a", "D:/data/b"]),
        "each folder once, in order"
    );
}

#[gpui_kit::test]
fn a_wire_let_go_over_nothing_opens_the_catalog_and_places_a_connected_node(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    let a = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({}));
    let from = center(&mut s, format!("port:{a}:out:result"));
    let empty = gpui_kit::point(from.x + gpui_kit::px(260.0), from.y + gpui_kit::px(160.0));
    drag(&mut s, from, empty);
    assert!(s.vcx.debug_bounds("catalog").is_some(), "the catalog opens where the wire was let go");
    assert!(s.vcx.debug_bounds("catalog:Constant").is_none(), "a constant takes no wire");
    s.vcx.simulate_input("arith");
    s.vcx.run_until_parked();
    click(&mut s, "catalog:ScalarMath".into());
    let graph = call(&mut s, "graph.describe", json!({}));
    assert_eq!(graph["nodes"].as_array().unwrap().len(), 2);
    assert_eq!(graph["wires"].as_array().unwrap().len(), 1, "placed and connected in one step");
    assert!(s.vcx.debug_bounds("catalog").is_none());
}

#[gpui_kit::test]
fn arrange_copy_paste_and_routed_wires(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    let c = add(&mut s, "weave.core.constant", [400.0, 300.0], json!({"value": 1.0}));
    let m = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({"B": 2.0}));
    call(
        &mut s,
        "wire.connect",
        json!({"src": c, "output": "out", "dst": m, "input": "A", "check_types": false}),
    );
    refresh(&mut s);
    act(&mut s, actions::ARRANGE);
    let graph = call(&mut s, "graph.describe", json!({}));
    let x = |uid: &str| {
        graph["nodes"].as_array().unwrap().iter().find(|n| n["uid"] == uid).unwrap()["pos"][0]
            .as_f64()
            .unwrap()
    };
    assert!(x(&c) < x(&m), "the source comes first");
    act(&mut s, actions::WIRE_STYLE);
    assert!(s.view.read_with(&s.vcx, |w, _| !w.canvas.layout.wires[0].route.is_empty()), "routed wires");
    // Select both with a band, copy, paste.
    s.view.update(&mut s.vcx, |w, _| w.canvas.selection = [c.clone(), m.clone()].into_iter().collect());
    act(&mut s, actions::COPY);
    act(&mut s, actions::PASTE);
    let graph = call(&mut s, "graph.describe", json!({}));
    assert_eq!(graph["nodes"].as_array().unwrap().len(), 4);
    assert_eq!(graph["wires"].as_array().unwrap().len(), 2);
    act(&mut s, actions::DELETE);
    assert_eq!(
        call(&mut s, "graph.describe", json!({}))["nodes"].as_array().unwrap().len(),
        2,
        "the pasted pair goes"
    );
}

#[gpui_kit::test]
fn only_nodes_on_screen_are_drawn(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    let near = add(&mut s, "weave.core.constant", [40.0, 40.0], json!({}));
    let far = add(&mut s, "weave.core.constant", [3000.0, 3000.0], json!({}));
    assert!(s.vcx.debug_bounds(leak(format!("node:{near}"))).is_some());
    assert!(s.vcx.debug_bounds(leak(format!("node:{far}"))).is_none(), "culled");
    act(&mut s, actions::FIT);
    refresh(&mut s);
    assert!(s.vcx.debug_bounds(leak(format!("node:{far}"))).is_some(), "fitted: both on screen");
}

#[gpui_kit::test]
fn a_scratch_sets_kind_is_marked_unreviewed_on_its_header(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    let a = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({}));
    assert!(s.vcx.debug_bounds(leak(format!("unreviewed:{a}"))).is_none(), "a reviewed kind has no badge");
    // A scratch set's kinds carry the tag in their declarations (weave_plugin::UNREVIEWED).
    let kind = s.view.read_with(&s.vcx, |w, _| w.canvas.graph.nodes[&a].kind.clone());
    s.view.update(&mut s.vcx, |w, _| {
        let decl = w.canvas.kinds.get_mut(&kind).expect("the kind is listed");
        decl["meta"]["tags"] = json!(["unreviewed"]);
        assert_eq!(weave_view::kind_label(&kind, Some(decl)).rsplit(' ').next(), Some("(unreviewed)"));
    });
    refresh(&mut s);
    assert!(s.vcx.debug_bounds(leak(format!("unreviewed:{a}"))).is_some(), "the header says unreviewed");
}

#[gpui_kit::test]
fn a_node_of_a_kind_not_loaded_is_drawn_as_a_ghost(cx: &mut TestAppContext) {
    // A file whose node's class nothing here registers ...
    let mut c = Local::native();
    let m = c.call("node.add", json!({"kind": "weave.math.arithmetic", "pos": [40.0, 40.0]})).unwrap()["uid"]
        .as_str()
        .unwrap()
        .to_string();
    let text = c.call("session.save", json!({})).unwrap()["text"].as_str().unwrap().to_string();
    // (the file names the node by its class)
    let ghostly = text.replace("\"ScalarMath\"", "\"weave.test.missing\"");
    assert_ne!(ghostly, text);
    let mut c = Local::native();
    c.call("session.load", json!({"text": ghostly})).unwrap();
    // ... opens with a ghost for that node.
    let mut s = open(cx, Box::new(c));

    // Its title is marked, its body says what it stands for, and it has no form.
    assert!(s.view.read_with(&s.vcx, |w, _| w.canvas.is_ghost(&m)));
    let note = s.view.read_with(&s.vcx, |w, _| w.canvas.ghost_note(&m)).unwrap();
    assert!(note.contains("weave.test.missing"), "{note}");
    let node = s.vcx.debug_bounds(leak(format!("node:{m}"))).expect("drawn");
    let body = s.vcx.debug_bounds(leak(format!("ghost:{m}"))).expect("its note, in the node");
    assert!(
        body.top() > node.top() && body.bottom() <= node.bottom() + gpui_kit::px(1.0),
        "{body:?} in {node:?}"
    );
    assert!(s.vcx.debug_bounds(leak(format!("form:{m}"))).is_none(), "a ghost has no form");
    // A known kind is not a ghost.
    let k = add(&mut s, "weave.math.arithmetic", [400.0, 40.0], json!({}));
    assert!(!s.view.read_with(&s.vcx, |w, _| w.canvas.is_ghost(&k)));
    assert!(s.vcx.debug_bounds(leak(format!("ghost:{k}"))).is_none());
}

#[gpui_kit::test]
fn a_node_draws_its_form_in_its_body_and_its_widgets_edit_it(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    let m = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({"B": 2.0}));
    let node = s.vcx.debug_bounds(leak(format!("node:{m}"))).expect("drawn");
    let form = s.vcx.debug_bounds(leak(format!("form:{m}"))).expect("its form, in the node");
    assert!(
        form.top() > node.top() && form.bottom() <= node.bottom() + gpui_kit::px(1.0),
        "inside the body: {form:?} in {node:?}"
    );
    let input = format!("node-field:{m}:B:input");
    assert!(s.vcx.debug_bounds(leak(input.clone())).is_some(), "B as a spin box in the node");
    type_into(&mut s, input, "6.25");
    assert_eq!(param(&mut s, &m, "B"), json!(6.25), "typed in the node: one param.set");
    // The node's box grew to hold the form: taller than ports alone.
    let h = s.view.read_with(&s.vcx, |w, _| w.canvas.layout.boxes[0].rect.h);
    let m2 = s.view.read_with(&s.vcx, |w, _| w.canvas.metrics);
    assert!(h > m2.header + 2.0 * m2.port_row + 2.0 * m2.body_padding, "{h}");
}

/// Pick entry *i* of node *uid*'s dropdown *name*: open it with a click,
/// then click the row in its list. Lace's `ComboBox` list has rows
/// `control_height - 2` tall and hangs 2 px below the combo, with a 1 px
/// border and 3 px before its first row.
fn pick(s: &mut Shell, uid: &str, name: &str, i: usize) {
    use lace_widgets::ActiveStyle as _;
    let b = s
        .vcx
        .debug_bounds(leak(format!("node-field:{uid}:{name}:select")))
        .unwrap_or_else(|| panic!("no dropdown {name} on {uid}"));
    s.vcx.simulate_click(b.center(), Modifiers::none());
    s.vcx.run_until_parked();
    let h = s.vcx.update(|_, cx| cx.lace().control_height);
    let y = b.bottom() + gpui_kit::px(6.0 + (h - 2.0) * (i as f32 + 0.5));
    s.vcx.simulate_click(gpui_kit::point(b.left() + gpui_kit::px(20.0), y), Modifiers::none());
    s.vcx.run_until_parked();
    refresh(s);
}

#[gpui_kit::test]
fn a_dropdown_changes_again_and_again_back_to_its_first_value_too(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    let m = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({}));
    let ops = ["add", "subtract", "multiply"];
    let labels = ["Add (A + B)", "Subtract (A - B)", "Multiply (A * B)"];
    let options: Vec<J> =
        ops.iter().zip(labels).map(|(value, label)| json!({"label": label, "value": value})).collect();
    redeclare_op(&mut s, &m, json!({"kind": "choice", "options": options}), None);
    assert!(
        s.vcx.debug_bounds(leak(format!("node-field:{m}:op:select"))).is_some(),
        "a dropdown on the node"
    );
    assert_eq!(param(&mut s, &m, "op"), json!(ops[0]));
    for i in [1, 2, 0, 2, 1] {
        pick(&mut s, &m, "op", i);
        assert_eq!(param(&mut s, &m, "op"), json!(ops[i]), "picked {}", ops[i]);
    }
}

#[gpui_kit::test]
fn the_header_slider_and_button_set_state_and_minimize(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    let m = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({}));
    click(&mut s, format!("state:{m}"));
    assert_eq!(call(&mut s, "node.describe", json!({"uid": m}))["state"], json!("PASSTHROUGH"));
    assert!(
        s.view.read_with(&s.vcx, |w, _| w.canvas.selection.is_empty()),
        "the slider is not a header click"
    );
    // Qt's two steps: the ports fold into the summary ports, the body and
    // its form stay; then the node minimizes; then it comes back in full.
    let full = s.view.read_with(&s.vcx, |w, _| w.canvas.layout.node(&m).unwrap().rect.h);
    let folded = |s: &mut Shell| {
        let d = call(s, "node.describe", json!({"uid": m}));
        (d["ports_collapsed"].as_bool().unwrap_or(false), d["minimized"].as_bool().unwrap())
    };
    click(&mut s, format!("minimize:{m}"));
    assert_eq!(folded(&mut s), (true, false), "first the ports fold");
    std::thread::sleep(std::time::Duration::from_millis(80));
    refresh(&mut s);
    let h = s.view.read_with(&s.vcx, |w, _| w.canvas.layout.node(&m).unwrap().rect.h);
    let m2 = s.view.read_with(&s.vcx, |w, _| w.canvas.metrics);
    assert!((full - h - 2.0 * m2.port_row).abs() < 0.5, "the port rows go: {full} -> {h}");
    assert!(s.vcx.debug_bounds(leak(format!("port:{m}:in:A"))).is_none(), "no port of its own");
    assert!(s.vcx.debug_bounds(leak(format!("summary:{m}:in"))).is_some(), "a summary port instead");
    assert!(s.vcx.debug_bounds(leak(format!("summary:{m}:out"))).is_some());
    assert!(s.vcx.debug_bounds(leak(format!("form:{m}"))).is_some(), "the form stays");
    click(&mut s, format!("minimize:{m}"));
    assert_eq!(folded(&mut s), (true, true), "then it minimizes");
    assert!(s.vcx.debug_bounds(leak(format!("form:{m}"))).is_none(), "a minimized node shows no form");
    click(&mut s, format!("minimize:{m}"));
    assert_eq!(folded(&mut s), (false, false), "and comes back in full");
    std::thread::sleep(std::time::Duration::from_millis(80));
    refresh(&mut s);
    assert!(s.vcx.debug_bounds(leak(format!("port:{m}:in:A"))).is_some());

    // Shift: the ports alone fold and unfold.
    let at = center(&mut s, format!("minimize:{m}"));
    s.vcx.simulate_click(at, Modifiers::shift());
    s.vcx.run_until_parked();
    assert_eq!(folded(&mut s), (true, false));
    s.vcx.simulate_click(at, Modifiers::shift());
    s.vcx.run_until_parked();
    assert_eq!(folded(&mut s), (false, false));
    // The button keeps Qt's room from the edge (and its output ports).
    let (button, node) =
        (center(&mut s, format!("minimize:{m}")), s.vcx.debug_bounds(leak(format!("node:{m}"))).unwrap());
    assert!(node.right() - button.x >= gpui_kit::px(20.0), "{:?} vs {:?}", node.right(), button.x);
}

#[gpui_kit::test]
fn a_port_double_click_disconnects_and_ctrl_double_click_clones(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    let a = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({}));
    let b = add(&mut s, "weave.math.arithmetic", [360.0, 40.0], json!({}));
    let c = add(&mut s, "weave.math.arithmetic", [360.0, 260.0], json!({}));
    call(&mut s, "wire.connect", json!({"src": a, "output": "result", "dst": b, "input": "A"}));
    call(&mut s, "wire.connect", json!({"src": a, "output": "result", "dst": c, "input": "B"}));
    refresh(&mut s);
    let wires = |s: &mut Shell| call(s, "graph.describe", json!({}))["wires"].as_array().unwrap().len();
    // An input's double-click takes its one wire off.
    let at = center(&mut s, format!("port:{b}:in:A"));
    double_click(&mut s, at, Modifiers::none());
    assert_eq!(wires(&mut s), 1, "the input's wire went");
    // An output's, every wire it feeds.
    let at = center(&mut s, format!("port:{a}:out:result"));
    double_click(&mut s, at, Modifiers::none());
    assert_eq!(wires(&mut s), 0);

    // Ctrl + double-click on a node's body clones it beside itself.
    let node = s.vcx.debug_bounds(leak(format!("node:{b}"))).unwrap();
    let at = gpui_kit::point(node.center().x, node.bottom() - gpui_kit::px(6.0));
    double_click(&mut s, at, Modifiers::control());
    let nodes = call(&mut s, "graph.describe", json!({}))["nodes"].as_array().unwrap().len();
    assert_eq!(nodes, 4, "one clone");
}

#[gpui_kit::test]
fn ctrl_or_shift_clicks_add_nodes_to_the_selection(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    let a = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({}));
    let b = add(&mut s, "weave.math.arithmetic", [360.0, 40.0], json!({}));
    let c = add(&mut s, "weave.math.arithmetic", [40.0, 300.0], json!({}));
    let selected = |s: &mut Shell| s.view.read_with(&s.vcx, |w, _| w.canvas.selection.clone());
    click(&mut s, format!("header:{a}"));
    let at = center(&mut s, format!("header:{b}"));
    s.vcx.simulate_click(at, Modifiers::control());
    s.vcx.run_until_parked();
    let at = center(&mut s, format!("header:{c}"));
    s.vcx.simulate_click(at, Modifiers::shift());
    s.vcx.run_until_parked();
    assert_eq!(selected(&mut s).len(), 3, "{:?}", selected(&mut s));
    // Again: out of it.
    s.vcx.simulate_click(at, Modifiers::shift());
    s.vcx.run_until_parked();
    assert!(!selected(&mut s).contains(&c));
    // A press on a node's form selects it too, Ctrl adding it.
    let form = s.vcx.debug_bounds(leak(format!("form:{c}"))).expect("a form");
    s.vcx.simulate_mouse_down(
        gpui_kit::point(form.right() - gpui_kit::px(2.0), form.top() + gpui_kit::px(2.0)),
        MouseButton::Left,
        Modifiers::control(),
    );
    s.vcx.simulate_mouse_up(
        gpui_kit::point(form.right() - gpui_kit::px(2.0), form.top() + gpui_kit::px(2.0)),
        MouseButton::Left,
        Modifiers::control(),
    );
    s.vcx.run_until_parked();
    assert_eq!(selected(&mut s).len(), 3);
}

#[gpui_kit::test]
fn a_drag_snaps_to_the_grid_as_it_moves_and_shift_lets_it_go(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    let a = add(&mut s, "weave.core.constant", [40.0, 40.0], json!({}));
    s.view.update(&mut s.vcx, |w, _| w.canvas.snap = false);
    let from = center(&mut s, format!("header:{a}"));
    s.vcx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    let to = gpui_kit::point(from.x + gpui_kit::px(33.0), from.y + gpui_kit::px(7.0));
    s.vcx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    let pos = s.view.read_with(&s.vcx, |w, _| w.canvas.graph.nodes[&a].pos);
    let z = s.view.read_with(&s.vcx, |w, _| w.canvas.viewport.zoom);
    let grid = s.view.read_with(&s.vcx, |w, _| w.canvas.grid);
    assert_eq!((pos.0 % grid, pos.1 % grid), (0.0, 0.0), "on the grid mid-drag: {pos:?} (zoom {z})");
    // Shift held: it follows the pointer.
    let to2 = gpui_kit::point(from.x + gpui_kit::px(47.0), from.y + gpui_kit::px(13.0));
    s.vcx.simulate_mouse_move(to2, MouseButton::Left, Modifiers::shift());
    let off = s.view.read_with(&s.vcx, |w, _| w.canvas.graph.nodes[&a].pos);
    assert!((off.0 - 40.0 - 47.0 / z).abs() < 0.01, "{off:?}");
    s.vcx.simulate_mouse_up(to2, MouseButton::Left, Modifiers::shift());
    s.vcx.run_until_parked();
    let graph = call(&mut s, "graph.describe", json!({}));
    assert_eq!(graph["nodes"][0]["pos"][0].as_f64().unwrap(), off.0, "kept where it was let go");
}

#[gpui_kit::test]
fn a_minimized_node_shows_one_summary_port_a_side_which_takes_no_wire(cx: &mut TestAppContext) {
    // a -> m, m minimized (before the window opens: no fold to wait for).
    let mut c = Local::native();
    let uid = |r: J| r["uid"].as_str().unwrap().to_string();
    let a = uid(c.call("node.add", json!({"kind": "weave.math.arithmetic", "pos": [40.0, 40.0]})).unwrap());
    let m = uid(c.call("node.add", json!({"kind": "weave.math.arithmetic", "pos": [300.0, 40.0]})).unwrap());
    c.call(
        "wire.connect",
        json!({"src": a, "output": "result", "dst": m, "input": "A", "check_types": false}),
    )
    .unwrap();
    c.call("node.minimize", json!({"uid": m, "minimized": true})).unwrap();
    let mut s = open(cx, Box::new(c));
    refresh(&mut s);

    // One summary port a side, on the header's ends; no port of its own.
    let header = s.vcx.debug_bounds(leak(format!("node:{m}"))).expect("drawn");
    let (inp, out) = (format!("summary:{m}:in"), format!("summary:{m}:out"));
    let si = s.vcx.debug_bounds(leak(inp.clone())).expect("an input summary port");
    let so = s.vcx.debug_bounds(leak(out.clone())).expect("an output summary port");
    assert!(
        si.center().x <= header.left() + gpui_kit::px(1.0)
            && so.center().x >= header.right() - gpui_kit::px(1.0)
    );
    assert!(s.vcx.debug_bounds(leak(format!("port:{m}:in:A"))).is_none(), "its ports are folded into it");
    assert!(
        s.vcx.debug_bounds(leak(format!("port:{a}:out:result"))).is_some(),
        "an expanded node keeps its own"
    );

    // Dragging from it moves the node; it starts no wire.
    let wires = |s: &mut Shell| s.view.read_with(&s.vcx, |w, _| w.canvas.graph.wires.len());
    let before = s.view.read_with(&s.vcx, |w, _| w.canvas.graph.nodes[&m].pos);
    let from = so.center();
    drag(&mut s, from, gpui_kit::point(from.x + gpui_kit::px(60.0), from.y + gpui_kit::px(80.0)));
    assert_eq!(wires(&mut s), 1, "no wire started");
    let after = s.view.read_with(&s.vcx, |w, _| w.canvas.graph.nodes[&m].pos);
    assert_ne!(before, after, "the press was the node's");

    // Its tooltip lists the ports it stands for, the wired ones marked.
    let node = s.view.read_with(&s.vcx, |w, _| w.canvas.graph.nodes[&m].clone());
    let tip = weave_gpui::summary_tip(false, &node.inputs);
    assert!(tip.starts_with("Inputs\n") && tip.contains("● A") && tip.contains("○ B"), "{tip}");
}

#[gpui_kit::test]
fn a_theme_switches_palette_and_geometry(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({}));
    let name = |s: &mut Shell| s.view.read_with(&s.vcx, |w, _| w.style.theme.name.clone());
    assert_eq!(name(&mut s), "dark");
    let row = s.view.read_with(&s.vcx, |w, _| w.canvas.metrics.port_row);
    menu_command(&mut s, MenuCommand::Style(StyleCommand::Theme("dark_neo".into())));
    assert_eq!(name(&mut s), "dark_neo");
    assert!(s.view.read_with(&s.vcx, |w, _| w.canvas.metrics.port_row) > row, "neo's rows are roomier");
    menu_command(&mut s, MenuCommand::Style(StyleCommand::NextPalette));
    assert_eq!(name(&mut s), "mocha_neo", "the next palette, on the same geometry");
    let bg = s.view.read_with(&s.vcx, |w, _| w.style.theme.canvas_bg);
    assert_eq!(bg, lace_gpui::by_name("mocha").unwrap().base, "the canvas is the palette's base");
}

#[gpui_kit::test]
fn the_canvas_keys_select_duplicate_undo_and_delete(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    cx.update(weave_gpui::bind_keys);
    let a = add(&mut s, "weave.core.constant", [40.0, 40.0], json!({}));
    let b = add(&mut s, "weave.math.arithmetic", [340.0, 40.0], json!({}));
    let nodes = |s: &mut Shell| s.view.update(&mut s.vcx, |w, _| w.canvas.graph.order.len());
    // The canvas took the focus on the last frame; draw once with it.
    refresh(&mut s);
    s.vcx.simulate_keystrokes("secondary-a");
    let selected = s.view.update(&mut s.vcx, |w, _| w.canvas.selection.clone());
    assert_eq!(selected, [a, b].into_iter().collect(), "Ctrl+A selects every node");
    s.vcx.simulate_keystrokes("secondary-d");
    assert_eq!(nodes(&mut s), 4, "Ctrl+D duplicates the selection");
    s.vcx.simulate_keystrokes("secondary-z");
    assert_eq!(nodes(&mut s), 2, "Ctrl+Z undoes it in one step");
    s.vcx.simulate_keystrokes("secondary-a delete");
    assert_eq!(nodes(&mut s), 0, "Delete removes the selection");
    s.vcx.simulate_keystrokes("secondary-z");
    assert_eq!(nodes(&mut s), 2);
    s.vcx.simulate_keystrokes("secondary-shift-z");
    assert_eq!(nodes(&mut s), 0, "Ctrl+Shift+Z redoes");
    assert!(menu_command(&mut s, MenuCommand::Action(weave_view::actions::RESET_ZOOM)));
    assert!(!menu_command(&mut s, MenuCommand::Action("weave.canvas.no-such")));
}

fn right_click(s: &mut Shell, at: gpui_kit::Point<gpui_kit::Pixels>) {
    s.vcx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    s.vcx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    s.vcx.run_until_parked();
}

#[gpui_kit::test]
fn run_node_from_its_menu_runs_it_again_in_the_background(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    let a = add(&mut s, "weave.demo.slow", [40.0, 40.0], json!({"duration_s": 0.05}));
    poll_until_clean(&mut s, &[&a]);
    // Set without a poll between: the next run takes five seconds.
    call(&mut s, "param.set", json!({"uid": a, "name": "duration_s", "value": 5.0}));

    let at = center(&mut s, format!("header:{a}"));
    right_click(&mut s, at);
    let t = std::time::Instant::now();
    click(&mut s, "menu:weave.canvas.run-selection".into());
    assert!(t.elapsed().as_millis() < 2500, "the window does not wait for the run: {:?}", t.elapsed());
    let state = s.view.read_with(&s.vcx, |w, _| w.canvas.graph.nodes[&a].state.clone());
    assert_eq!(state, "COMPUTING", "it runs in the background");
    // An edit cancels the long run, and it runs again, short.
    call(&mut s, "param.set", json!({"uid": a, "name": "duration_s", "value": 0.05}));
    poll_until_clean(&mut s, &[&a]);
    assert!(t.elapsed().as_millis() < 4000, "the five-second run was cancelled: {:?}", t.elapsed());
    let label = weave_view::actions::label_for(weave_view::actions::RUN, 3);
    assert_eq!(label, "Run 3 Nodes");
}

/// Poll as the live window does until *done* holds for node *uid*.
fn poll_until(s: &mut Shell, uid: &str, done: impl Fn(&weave_view::graph::NodeView) -> bool) {
    for _ in 0..400 {
        s.view.update(&mut s.vcx, |w, cx| w.poll_canvas(cx));
        s.vcx.run_until_parked();
        if s.view.read_with(&s.vcx, |w, _| w.canvas.graph.nodes.get(uid).is_some_and(&done)) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!("{uid} never got there");
}

#[gpui_kit::test]
fn a_node_that_failed_in_the_background_says_it_waits_for_an_edit(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    let a = add(&mut s, "weave.demo.slow", [40.0, 40.0], json!({"duration_s": 0.02, "fail_at_end": true}));
    poll_until(&mut s, &a, |n| n.state == "ERROR" && n.waiting);
    refresh(&mut s);
    let error = s.view.read_with(&s.vcx, |w, _| w.canvas.graph.nodes[&a].error.clone());
    assert!(error.is_some_and(|e| e.contains("intentional failure")), "its error is read");
    assert!(s.vcx.debug_bounds(leak(format!("waiting:{a}"))).is_some(), "the note under the node");
    click(&mut s, format!("header:{a}"));
    assert!(s.vcx.debug_bounds("inspector:waiting").is_some(), "and in the inspector");

    // An edit lifts it; the node runs, succeeds, and the note goes.
    call(&mut s, "param.set", json!({"uid": a, "name": "fail_at_end", "value": false}));
    poll_until(&mut s, &a, |n| n.state == "NORMAL" && !n.dirty);
    refresh(&mut s);
    assert!(!s.view.read_with(&s.vcx, |w, _| w.canvas.graph.nodes[&a].waiting));
    assert!(s.vcx.debug_bounds(leak(format!("waiting:{a}"))).is_none());
}

#[gpui_kit::test]
fn a_nodes_dropped_stream_chunks_are_noted_in_its_inspector(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    let a = add(&mut s, "weave.demo.slow", [40.0, 40.0], json!({"duration_s": 0.02}));
    poll_until_clean(&mut s, &[&a]);
    click(&mut s, format!("header:{a}"));
    assert!(
        s.vcx.debug_bounds("inspector:stream-dropped").is_none(),
        "a stream nothing refused is not noted"
    );

    // The live mailbox's cap refused chunks for two ports (`node.live`'s
    // `"truncated"`): the stream drawn under the node is short, and the
    // inspector says so rather than drawing less as if it were all (`P7`).
    s.view.update(&mut s.vcx, |w, _| {
        let node = w.canvas.graph.nodes.get_mut(&a).expect("the node");
        node.stream_dropped.insert("frames".to_string(), 15);
        node.stream_dropped.insert("log".to_string(), 2);
    });
    refresh(&mut s);
    assert!(s.vcx.debug_bounds("inspector:stream-dropped").is_some(), "the inspector notes the loss");
}

/// A point on the caption end of form row *name* of node *uid*.
fn field_row(s: &mut Shell, uid: &str, name: &str) -> gpui_kit::Point<gpui_kit::Pixels> {
    let r = s
        .vcx
        .debug_bounds(leak(format!("node-field:{uid}:{name}")))
        .unwrap_or_else(|| panic!("no row {name}"));
    gpui_kit::point(r.left() + gpui_kit::px(4.0), r.center().y)
}

/// Pick the open menu's entry *selector* by the keyboard: Down until it is
/// current, then Enter (which opens a submenu at its first entry).
fn choose(s: &mut Shell, selector: &str) {
    for _ in 0..64 {
        let on = s.view.read_with(&s.vcx, |w, _| w.menus.current(&MenuSnapshot::of(w)));
        match on {
            Some(on) if on == selector => {
                s.vcx.simulate_keystrokes("enter");
                s.vcx.run_until_parked();
                return;
            }
            Some(_) => {
                s.vcx.simulate_keystrokes("down");
                s.vcx.run_until_parked();
            }
            None => panic!("no menu open for {selector}"),
        }
    }
    panic!("no entry {selector}");
}

/// Whether the open menu's entry *selector* can run (`None`: no such entry).
fn enabled(s: &mut Shell, selector: &str) -> Option<bool> {
    s.view.read_with(&s.vcx, |w, _| {
        let menu = w.menus.menu()?;
        MenuSnapshot::of(w).items(menu).into_iter().find(|e| e.3 == selector).map(|e| e.2.is_enabled())
    })
}

#[gpui_kit::test]
fn a_form_field_has_its_own_menu_to_step_reset_copy_and_paste(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(text_op_client()));
    cx.update(weave_gpui::bind_keys);
    let a = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({"B": 2.0}));
    let b = add(&mut s, "weave.math.arithmetic", [400.0, 40.0], json!({}));

    // A spin box: steps, and goes back to its kind's default.
    let at = field_row(&mut s, &a, "B");
    right_click(&mut s, at);
    assert!(s.vcx.debug_bounds("menu:field:step-up").is_some(), "the field's menu");
    assert!(s.vcx.debug_bounds("menu:weave.canvas.duplicate-selection").is_none(), "not the node's");
    click(&mut s, "menu:field:step-up".into());
    let up = param(&mut s, &a, "B").as_f64().unwrap();
    assert!(up > 2.0, "stepped up: {up}");
    assert!(s.view.read_with(&s.vcx, |w, _| w.menus.menu().is_none()), "the menu closes");
    right_click(&mut s, at);
    click(&mut s, "menu:field:reset".into());
    assert_eq!(param(&mut s, &a, "B"), json!(1.0), "the kind's default");

    // Copy value on one node, Paste value on another.
    call(&mut s, "param.set", json!({"uid": a, "name": "B", "value": 3.5}));
    refresh(&mut s);
    right_click(&mut s, at);
    click(&mut s, "menu:field:copy".into());
    let text = s.vcx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text()));
    assert_eq!(text.as_deref(), Some("3.5"));
    let at_b = field_row(&mut s, &b, "B");
    right_click(&mut s, at_b);
    click(&mut s, "menu:field:paste".into());
    assert_eq!(param(&mut s, &b, "B"), json!(3.5), "pasted");

    // A text field (redeclared from choice): Copy and Paste, no steps.
    let kind = s.view.read_with(&s.vcx, |w, _| w.canvas.graph.nodes[&a].kind.clone());
    s.view.update(&mut s.vcx, |w, _| {
        let decl = w.canvas.kinds.get_mut(&kind).expect("the kind is listed");
        let row = decl["controls"].as_array_mut().unwrap().iter_mut().find(|c| c["name"] == "op").unwrap();
        row["kind"] = json!("text");
    });
    call(&mut s, "param.set", json!({"uid": a, "name": "op", "value": "*"}));
    refresh(&mut s);
    let op = field_row(&mut s, &a, "op");
    right_click(&mut s, op);
    assert!(s.vcx.debug_bounds("menu:field:step-up").is_none());
    click(&mut s, "menu:field:copy".into());
    let op_b = field_row(&mut s, &b, "op");
    right_click(&mut s, op_b);
    click(&mut s, "menu:field:paste".into());
    assert_eq!(param(&mut s, &b, "op"), json!("*"));

    // Inside the text box: one menu, the field's, which starts with the
    // text box's own edits; Cut and Copy are greyed out with nothing
    // selected, and a greyed-out entry does nothing.
    let in_text = center(&mut s, format!("node-field:{a}:op:input"));
    right_click(&mut s, in_text);
    assert_eq!(enabled(&mut s, "menu:field:cut"), Some(false), "nothing selected");
    assert_eq!(enabled(&mut s, "menu:field:copy-text"), Some(false));
    assert_eq!(enabled(&mut s, "menu:field:select-all"), Some(true));
    assert_eq!(enabled(&mut s, "menu:field:copy"), Some(true), "then the field's entries");
    click(&mut s, "menu:field:cut".into());
    assert!(
        s.view.read_with(&s.vcx, |w, _| w.menus.menu().is_some()),
        "a greyed-out entry leaves the menu open"
    );
    click(&mut s, "menu:field:select-all".into());
    s.vcx.update(|_, cx| cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("x".into())));
    right_click(&mut s, in_text);
    assert_eq!(enabled(&mut s, "menu:field:copy-text"), Some(true), "Select All selected the text");
    click(&mut s, "menu:field:copy-text".into());
    let text = s.vcx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text()));
    assert_eq!(text.as_deref(), Some("*"), "the text box's own Copy");

    // A display: Copy value alone.
    let status = field_row(&mut s, &a, "status");
    right_click(&mut s, status);
    assert!(s.vcx.debug_bounds("menu:field:copy").is_some());
    assert!(s.vcx.debug_bounds("menu:field:paste").is_none(), "nothing to paste into");
}

#[gpui_kit::test]
fn configure_group_renames_it_gives_members_back_and_ungroups(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    let a = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({}));
    let b = add(&mut s, "weave.math.arithmetic", [40.0, 260.0], json!({}));
    let c = add(&mut s, "weave.math.arithmetic", [320.0, 40.0], json!({}));
    s.view.update(&mut s.vcx, |w, _| w.canvas.select_all());
    menu_command(&mut s, MenuCommand::Action(GROUP));
    refresh(&mut s);
    let group = |s: &mut Shell| s.view.read_with(&s.vcx, |w, _| w.canvas.graph.groups.first().cloned());
    let g = group(&mut s).expect("grouped")["uuid"].as_str().unwrap().to_string();

    let tab = |s: &mut Shell, i: usize| {
        s.view.update(&mut s.vcx, |w, cx| {
            w.group_dialog.clone().map(|d| d.update(cx, |d, cx| d.set_tab(i, cx)))
        });
        s.vcx.run_until_parked();
    };

    // The header's button opens it on Ports: hide one port, label another;
    // Layout: captions on (a group starts without). OK sends it as one step.
    assert_eq!(group(&mut s).unwrap()["captions"], json!(false), "no captions by default");
    assert!(s.vcx.debug_bounds(leak(format!("caption:{a}"))).is_none(), "no captions drawn");
    click(&mut s, format!("group-configure:{g}"));
    assert!(s.vcx.debug_bounds("group-tab:ports").is_some(), "it opens on Ports");
    let ports = s.view.read_with(&s.vcx, |w, cx| {
        w.group_dialog.as_ref().and_then(|d| d.read(cx).spec.as_ref().map(|p| p.ports.len()))
    });
    assert!(ports.unwrap_or(0) >= 2, "the members' open ports are exposed: {ports:?}");
    click(&mut s, "group-port:0:visible".into());
    type_into(&mut s, "group-port:1:label".into(), "Gain");
    tab(&mut s, 1);
    assert!(s.vcx.debug_bounds("group-tab:layout").is_some());
    click(&mut s, "group:captions".into());
    click(&mut s, "group:ok".into());
    let now = group(&mut s).unwrap();
    assert_eq!(now["ports"][0]["visible"], json!(false), "{now}");
    assert_eq!(now["ports"][1]["label"], json!("Gain"));
    assert_eq!(now["captions"], json!(true));
    assert!(s.vcx.debug_bounds(leak(format!("caption:{a}"))).is_some(), "captions drawn");
    menu_command(&mut s, MenuCommand::Action(weave_view::actions::UNDO));
    refresh(&mut s);
    assert_eq!(group(&mut s).unwrap()["captions"], json!(false), "one undo step");

    // From a member's menu: rename it and give one member back.
    // (its pane's corner, clear of its form)
    let pane = s.vcx.debug_bounds(leak(format!("pane:{a}"))).expect("a pane");
    right_click(
        &mut s,
        gpui_kit::point(pane.origin.x + gpui_kit::px(2.0), pane.origin.y + gpui_kit::px(2.0)),
    );
    click(&mut s, "menu:configure-group".into());
    assert!(s.vcx.debug_bounds("group-dialog").is_some());
    assert_eq!(
        s.view.read_with(&s.vcx, |w, cx| w.group_dialog.as_ref().map(|d| d.read(cx).members.len())),
        Some(3)
    );
    type_into(&mut s, "group:title".into(), "Pair");
    tab(&mut s, weave_gpui::group_dialog::MEMBERS_TAB);
    // The members are in the order the layout put them in.
    let at = s.view.read_with(&s.vcx, |w, cx| {
        w.group_dialog.as_ref().and_then(|d| d.read(cx).members.iter().position(|m| m.0 == c))
    });
    click(&mut s, format!("group-member:{}:toggle", at.expect("c is a member")));
    click(&mut s, "group:ok".into());
    assert!(s.vcx.debug_bounds("group-dialog").is_none(), "OK closes it");
    let now = group(&mut s).unwrap();
    assert_eq!(now["uuid"], json!(g));
    assert_eq!(now["title"], "Pair");
    assert_eq!(now["members"], json!([a, b]), "{c} went back to the canvas");
    assert!(
        now["layout"].to_string().contains(&a) && !now["layout"].to_string().contains(&c),
        "its pane went too"
    );
    assert_eq!(s.view.read_with(&s.vcx, |w, _| w.canvas.layout.group_boxes.len()), 1);
    assert!(s.vcx.debug_bounds(leak(format!("pane:{c}"))).is_none(), "{c} is a node again");
    assert!(s.vcx.debug_bounds(leak(format!("node:{c}"))).is_some());

    // One undo step brings the group back as it was.
    menu_command(&mut s, MenuCommand::Action(weave_view::actions::UNDO));
    refresh(&mut s);
    assert_eq!(group(&mut s).unwrap()["members"], json!([a, c, b]));

    // Fewer than two members is refused (the dialog stays); Ungroup dissolves.
    // (from the group's own header: the members' menu)
    s.view.update(&mut s.vcx, |w, _| w.canvas.selection.clear());
    let title = center(&mut s, format!("group-title:{g}"));
    right_click(&mut s, title);
    assert_eq!(
        s.view.read_with(&s.vcx, |w, _| w.canvas.selection.len()),
        3,
        "the header selects its members"
    );
    click(&mut s, "menu:configure-group".into());
    tab(&mut s, weave_gpui::group_dialog::MEMBERS_TAB);
    click(&mut s, "group-member:0:toggle".into());
    click(&mut s, "group-member:1:toggle".into());
    click(&mut s, "group:ok".into());
    assert!(s.vcx.debug_bounds("group-dialog").is_some(), "one member left: refused, still open");
    assert_eq!(group(&mut s).unwrap()["members"], json!([a, c, b]), "nothing sent");
    click(&mut s, "group:ungroup".into());
    assert!(s.vcx.debug_bounds("group-dialog").is_none());
    assert!(group(&mut s).is_none(), "dissolved");
    assert_eq!(s.view.read_with(&s.vcx, |w, _| w.canvas.graph.order.len()), 3, "its members stay");
}

/// AM-26: the Configure Group dialog is its own entity with its own focus.
/// While it is open it holds the keyboard (the canvas's keys do not act),
/// Escape closes it, and the canvas has the keyboard again.
#[gpui_kit::test]
fn escape_closes_the_group_dialog_and_gives_the_canvas_its_keys_back(cx: &mut TestAppContext) {
    use gpui_kit::Focusable as _;
    let mut s = open(cx, Box::new(Local::native()));
    cx.update(weave_gpui::bind_keys);
    add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({}));
    add(&mut s, "weave.math.arithmetic", [40.0, 260.0], json!({}));
    s.view.update(&mut s.vcx, |w, _| w.canvas.select_all());
    menu_command(&mut s, MenuCommand::Action(GROUP));
    s.view.update(&mut s.vcx, |w, _| w.canvas.selection.clear());
    refresh(&mut s);
    let g = s.view.read_with(&s.vcx, |w, _| w.canvas.graph.groups[0]["uuid"].as_str().unwrap().to_string());
    let selected = |s: &mut Shell| s.view.read_with(&s.vcx, |w, _| w.canvas.selection.len());

    click(&mut s, format!("group-configure:{g}"));
    assert!(s.vcx.debug_bounds("group-dialog").is_some(), "the dialog is open");
    let dialog = s.view.read_with(&s.vcx, |w, _| w.group_dialog.clone()).expect("the dialog's entity");
    assert!(
        s.vcx.update(|window, cx| dialog.focus_handle(cx).contains_focused(window, cx)),
        "the dialog holds the keyboard"
    );
    s.vcx.simulate_keystrokes("secondary-a");
    assert_eq!(selected(&mut s), 0, "the canvas's keys do not act under the dialog");

    s.vcx.simulate_keystrokes("escape");
    s.vcx.run_until_parked();
    assert!(s.vcx.debug_bounds("group-dialog").is_none(), "Escape closes it");
    assert!(s.view.read_with(&s.vcx, |w, _| w.group_dialog.is_none()));
    assert!(
        !s.vcx.update(|window, cx| dialog.focus_handle(cx).contains_focused(window, cx)),
        "the dialog let the keyboard go"
    );
    assert!(s.view.read_with(&s.vcx, |w, _| w.canvas.graph.groups.len()) == 1, "Escape sends nothing");
    s.vcx.simulate_keystrokes("secondary-a");
    assert!(selected(&mut s) >= 2, "the canvas has its keys back");
}

/// AM-26: the inspector is a component of its own, drawn from a view of the
/// window, and its text boxes keep their focus handles through that. A click
/// in a panel's text box gives it the keyboard (the canvas's keys do not act
/// there), Enter commits what was typed, the box keeps the
/// keyboard through the frames that follow, and a click on the canvas gives
/// the canvas its keys back.
#[gpui_kit::test]
fn an_inspector_text_box_holds_the_keyboard_and_commits_on_enter(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(text_op_client()));
    cx.update(weave_gpui::bind_keys);
    let m = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({}));
    // A text-kind op (the helper adds a second node to pick the kind up).
    redeclare_op(&mut s, &m, json!({"kind": "text"}), None);
    let selected = |s: &mut Shell| s.view.read_with(&s.vcx, |w, _| w.canvas.selection.len());
    click(&mut s, format!("header:{m}"));
    assert_eq!(selected(&mut s), 1);
    assert!(s.vcx.debug_bounds("field:op:input").is_some(), "the inspector shows the text box");

    click(&mut s, "field:op:input".into());
    s.vcx.simulate_keystrokes("secondary-a");
    assert_eq!(selected(&mut s), 1, "Ctrl+A selects the box's text, not every node");
    s.vcx.simulate_input("Multiply (A * B)");
    s.vcx.simulate_keystrokes("enter");
    s.vcx.run_until_parked();
    assert_eq!(param(&mut s, &m, "op"), json!("Multiply (A * B)"), "Enter commits it");

    // The panel has been drawn again since; the box still has the keyboard.
    s.vcx.simulate_input("!");
    s.vcx.simulate_keystrokes("enter");
    s.vcx.run_until_parked();
    assert_eq!(param(&mut s, &m, "op"), json!("Multiply (A * B)!"), "the box kept its focus");
    s.vcx.simulate_keystrokes("secondary-a");
    assert_eq!(selected(&mut s), 1, "the canvas's keys still do not act in the box");

    let canvas = s.vcx.debug_bounds("canvas").expect("the canvas");
    let empty = gpui_kit::point(canvas.right() - gpui_kit::px(20.0), canvas.bottom() - gpui_kit::px(20.0));
    s.vcx.simulate_click(empty, Modifiers::none());
    s.vcx.run_until_parked();
    s.vcx.simulate_keystrokes("secondary-a");
    assert_eq!(selected(&mut s), 2, "a click on the canvas gives it its keys back");
}

/// AM-26: the layout keys are the canvas's, run through the dock host. While
/// a docked panel's text box holds the keyboard, Ctrl+1 does not bring a
/// layout back; a click on the canvas gives it the keyboard, and then it does.
#[gpui_kit::test]
fn a_layout_key_acts_from_the_canvas_and_not_from_a_docked_text_box(cx: &mut TestAppContext) {
    use weave_gpui::dock::FIRST_INSPECTOR;
    let mut s = open(cx, Box::new(Local::native()));
    cx.update(weave_gpui::bind_keys);
    let m = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({"B": 2.0}));
    let mirror = s.view.update(&mut s.vcx, |w, cx| DockHost::mirror_node(&w.canvas, &mut w.panels, &m, cx));
    s.vcx.run_until_parked();
    let name = s.view.update(&mut s.vcx, |w, cx| w.docks.add_layout(&mut w.panels, &mut w.file, cx));
    assert_eq!(name.as_deref(), Some("Layout 1"));
    s.view.update(&mut s.vcx, |w, cx| DockHost::close_panel(&mut w.panels, FIRST_INSPECTOR, cx));
    s.vcx.run_until_parked();
    let inspector = |s: &mut Shell| s.view.read_with(&s.vcx, |w, _| w.panels.get(FIRST_INSPECTOR).is_some());
    assert!(!inspector(&mut s), "the inspector is closed");

    click(&mut s, format!("{mirror}/field:B:input"));
    s.vcx.simulate_keystrokes("secondary-1");
    s.vcx.run_until_parked();
    assert!(!inspector(&mut s), "Ctrl+1 is not the canvas's while the mirror's box has the keyboard");

    let canvas = s.vcx.debug_bounds("canvas").expect("the canvas");
    let empty = gpui_kit::point(canvas.right() - gpui_kit::px(20.0), canvas.bottom() - gpui_kit::px(20.0));
    s.vcx.simulate_click(empty, Modifiers::none());
    s.vcx.run_until_parked();
    s.vcx.simulate_keystrokes("secondary-1");
    s.vcx.run_until_parked();
    assert!(inspector(&mut s), "from the canvas, Ctrl+1 brings Layout 1 back");
    assert!(s.view.read_with(&s.vcx, |w, _| w.panels.has_mirror(&m)), "with the mirror in it");
}

/// AM-12 / AM-30 (`R13`): the canvas surface is pure placement. A window that
/// waits to centre its graph does not centre it while a frame draws: the
/// frame leaves the viewport and the window's state as they were, and the
/// step the canvas's prepaint scheduled centres it after the frame.
#[gpui_kit::test]
fn drawing_the_canvas_changes_no_window_state_and_centring_follows_the_frame(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    add(&mut s, "weave.math.arithmetic", [2000.0, 1500.0], json!({}));
    s.view.update(&mut s.vcx, |w, _| w.cards.center_on_open = true);
    let view = s.view.clone();
    let state = |w: &WeaveWindow| {
        let pan = w.canvas.viewport.pan;
        (pan.x, pan.y, w.canvas.viewport.zoom, w.cards.center_on_open, w.selected_uids(), w.status.clone())
    };
    let (before, during) = s.vcx.update(|window, cx| {
        let before = state(view.read(cx));
        // Two frames at one size: the second is the one a centring done in the
        // frame itself would have centred on.
        for _ in 0..2 {
            window.refresh();
            window.draw(cx).clear(cx);
        }
        (before, state(view.read(cx)))
    });
    assert_eq!(during, before, "frames centre nothing and change no window state");

    s.vcx.run_until_parked();
    let after = s.view.read_with(&s.vcx, |w, _| state(w));
    assert!(!after.3, "centred once the canvas kept its size for a frame");
    assert!((after.0, after.1) != (before.0, before.1), "the deferred step moved the view onto the graph");
}

/// N11: a canvas laid out at no size at all (a collapsed centre split) has
/// nothing to centre the graph on, and the step that centres it must not keep
/// asking for frames while it waits for one. It parks: no frame follows the
/// one that laid the canvas out at zero, the graph still waits to be centred,
/// and the next frame that gives the canvas a size centres it.
///
/// A regression does not fail on a missing frame here but on what the frames
/// it kept asking for settle on: the size the canvas had before the collapse,
/// which centres the graph on a size the canvas no longer has.
#[gpui_kit::test]
fn a_canvas_with_no_size_is_not_centred_and_asks_for_no_frames(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    add(&mut s, "weave.math.arithmetic", [2000.0, 1500.0], json!({}));
    s.view.update(&mut s.vcx, |w, _| w.cards.center_on_open = true);
    let waiting = |s: &mut Shell| {
        s.view.read_with(&s.vcx, |w, _| {
            let pan = w.canvas.viewport.pan;
            (pan.x, pan.y, w.cards.center_on_open, w.renders)
        })
    };
    let before = waiting(&mut s);

    // The centre split collapses: the canvas is laid out 98 by 0, and the step
    // its frame deferred parks instead of asking for another.
    s.vcx.simulate_resize(gpui_kit::size(gpui_kit::px(0.0), gpui_kit::px(0.0)));
    s.vcx.run_until_parked();
    let canvas = s.vcx.debug_bounds("canvas").expect("the canvas is still drawn");
    assert_eq!(canvas.size.height, gpui_kit::px(0.0), "the canvas has no size to centre on");
    let collapsed = waiting(&mut s);
    assert!(collapsed.3 > before.3, "that frame was drawn: {} -> {}", before.3, collapsed.3);
    s.vcx.run_until_parked();
    assert_eq!(waiting(&mut s), collapsed, "and no frame followed it");

    // Not centred on a size it does not have, and not given up on either:
    // with a size again, the graph is centred on it.
    assert!(collapsed.2, "the graph still waits to be centred");
    s.vcx.simulate_resize(gpui_kit::size(gpui_kit::px(1280.0), gpui_kit::px(800.0)));
    s.vcx.run_until_parked();
    let grown = waiting(&mut s);
    assert!(!grown.2, "centred once the canvas kept its size for a frame");
    assert!((grown.0, grown.1) != (before.0, before.1), "the view moved onto the graph");
}

#[gpui_kit::test]
fn a_groups_splitter_drags_and_restacks_when_cramped(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    let a = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({}));
    let b = add(&mut s, "weave.math.arithmetic", [360.0, 40.0], json!({}));
    s.view.update(&mut s.vcx, |w, _| w.canvas.select_all());
    menu_command(&mut s, MenuCommand::Action(GROUP));
    refresh(&mut s);
    let g = s.view.read_with(&s.vcx, |w, _| w.canvas.graph.groups[0]["uuid"].as_str().unwrap().to_string());
    let gutter = |s: &mut Shell| {
        s.view.read_with(&s.vcx, |w, _| {
            let gb = w.canvas.layout.group(&g).unwrap();
            (gb.gutters[0].horizontal, gb.gutters[0].restacked)
        })
    };
    assert_eq!(gutter(&mut s), (true, false), "side by side, as they stood");
    let narrow = |s: &mut Shell, size: (f64, f64)| {
        s.view.update(&mut s.vcx, |w, _| {
            let gb = w.canvas.layout.group(&g).unwrap();
            let mut spec = gb.spec.clone();
            spec.pos = (gb.rect.x, gb.rect.y);
            spec.size = size;
            w.canvas.replace_group(spec.to_json(), "Resize group").unwrap();
        });
        refresh(s);
    };
    // Wider than its panes need, so they have room to share.
    narrow(&mut s, (900.0, 0.0));
    let width = |s: &mut Shell, u: &str| s.vcx.debug_bounds(leak(format!("pane:{u}"))).unwrap().size.width;
    let (wa, wb) = (width(&mut s, &a), width(&mut s, &b));

    // Its handle drags: one pane grows by what the other gives, one step.
    let handle = center(&mut s, format!("gutter:{g}:0"));
    drag(&mut s, handle, gutpoint(handle, 40.0, 0.0));
    refresh(&mut s);
    let (na, nb) = (width(&mut s, &a), width(&mut s, &b));
    assert!(na > wa + gpui_kit::px(30.0), "{wa:?} -> {na:?}");
    assert!(((na + nb) - (wa + wb)).abs() < gpui_kit::px(1.5), "they share the same room");
    menu_command(&mut s, MenuCommand::Action(weave_view::actions::UNDO));
    refresh(&mut s);
    assert!((width(&mut s, &a) - wa).abs() < gpui_kit::px(1.5), "one undo step");

    // Made as narrow as it goes, the panes stack, and the group grows
    // taller for them; given the room back, they stand side by side again.
    narrow(&mut s, (0.0, 0.0));
    let tall = s.view.read_with(&s.vcx, |w, _| w.canvas.layout.group(&g).unwrap().rect.h);
    narrow(&mut s, (1.0, 1.0));
    assert_eq!(gutter(&mut s), (false, true), "cramped: restacked");
    let (pa, pb) = (
        s.vcx.debug_bounds(leak(format!("pane:{a}"))).unwrap(),
        s.vcx.debug_bounds(leak(format!("pane:{b}"))).unwrap(),
    );
    assert!(pb.top() >= pa.bottom(), "{b} under {a}");
    assert!(s.view.read_with(&s.vcx, |w, _| w.canvas.layout.group(&g).unwrap().rect.h) > tall);
    narrow(&mut s, (0.0, 0.0));
    assert_eq!(gutter(&mut s), (true, false));
}

fn gutpoint(p: gpui_kit::Point<gpui_kit::Pixels>, dx: f32, dy: f32) -> gpui_kit::Point<gpui_kit::Pixels> {
    gpui_kit::point(p.x + gpui_kit::px(dx), p.y + gpui_kit::px(dy))
}

#[gpui_kit::test]
fn right_click_menus_search_place_duplicate_and_disconnect(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    cx.update(weave_gpui::bind_keys);
    let a = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({}));
    let kind = s.view.update(&mut s.vcx, |w, _| w.canvas.graph.nodes[&a].kind.clone());
    let nodes = |s: &mut Shell| s.view.update(&mut s.vcx, |w, _| w.canvas.graph.order.len());

    // The empty canvas: its commands, Browse Nodes, and the search field
    // at the bottom; typing lists results under it in the menu's place, and
    // Enter places the best match where the menu opened.
    let node = center(&mut s, format!("node:{a}"));
    let empty = gpui_kit::point(node.x + gpui_kit::px(400.0), node.y + gpui_kit::px(200.0));
    right_click(&mut s, empty);
    assert!(s.vcx.debug_bounds("menu").is_some(), "a right-click opens the canvas menu");
    let menu_w = s.vcx.debug_bounds("menu").unwrap().size.width;
    let top = s.vcx.debug_bounds("menu").unwrap().top();
    assert!(
        (f32::from(top) - f32::from(empty.y)).abs() < 2.0,
        "it opens at the click: {top:?} vs {:?}",
        empty.y
    );
    assert!(s.vcx.debug_bounds("menu:weave.canvas.undo").is_some());
    assert!(s.vcx.debug_bounds("menu:browse").is_some(), "Browse Nodes");
    let search = s.vcx.debug_bounds("menu:search").expect("the search field");
    let undo = s.vcx.debug_bounds("menu:weave.canvas.undo").unwrap();
    assert!(search.top() > undo.bottom(), "the search sits under the commands");
    s.vcx.simulate_input("arith");
    s.vcx.run_until_parked();
    let result = s.vcx.debug_bounds(leak(format!("menu:place:{kind}"))).expect("the search lists the kind");
    assert!(s.vcx.debug_bounds("menu:weave.canvas.undo").is_none(), "the results alone");
    let field = s.vcx.debug_bounds("menu:search").expect("still there");
    assert!(result.top() >= field.bottom(), "under the search field");
    let now = s.vcx.debug_bounds("menu").unwrap().top();
    assert_eq!(now, top, "in the menu's place, the field on top");
    assert!((field.left() - search.left()).abs() < gpui_kit::px(2.0), "in its place: {field:?} {search:?}");
    assert_eq!(s.vcx.debug_bounds("menu").unwrap().size.width, menu_w, "one width, with results or without");
    let best = s.view.read_with(&s.vcx, |w, _| w.menus.current(&MenuSnapshot::of(w))).unwrap_or_default();
    assert!(best.starts_with("menu:place:"), "the best result is current, not a command: {best}");
    s.vcx.simulate_keystrokes("enter");
    assert_eq!(nodes(&mut s), 2, "Enter places it");
    assert!(s.vcx.debug_bounds("menu").is_none(), "and closes the menu");
    let placed = s.view.update(&mut s.vcx, |w, _| w.canvas.graph.order[1].clone());

    // A node: duplicate it from its menu.
    let at = center(&mut s, format!("header:{a}"));
    right_click(&mut s, at);
    assert!(s.vcx.debug_bounds("menu:weave.canvas.delete-selection").is_some());
    click(&mut s, "menu:weave.canvas.duplicate-selection".into());
    assert_eq!(nodes(&mut s), 3);

    // A port: wire it, then disconnect it from its menu; Esc closes a menu.
    // The copy lies over the port until its node comes to the front.
    click(&mut s, format!("header:{a}"));
    call(&mut s, "wire.connect", json!({"src": a, "output": "result", "dst": placed, "input": "A"}));
    refresh(&mut s);
    let at = center(&mut s, format!("port:{a}:out:result"));
    right_click(&mut s, at);
    assert!(s.vcx.debug_bounds("menu:disconnect").is_some());
    s.vcx.simulate_keystrokes("escape");
    assert!(s.vcx.debug_bounds("menu").is_none(), "Esc closes it");
    let at = center(&mut s, format!("port:{a}:out:result"));
    right_click(&mut s, at);
    click(&mut s, "menu:disconnect".into());
    let wires = call(&mut s, "graph.describe", json!({}))["wires"].as_array().unwrap().len();
    assert_eq!(wires, 0);
}

#[gpui_kit::test]
fn the_catalog_a_dropped_wire_opens_filters_as_it_is_typed_into(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    cx.update(weave_gpui::bind_keys);
    let a = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({}));
    let from = center(&mut s, format!("port:{a}:out:result"));
    let empty = gpui_kit::point(from.x + gpui_kit::px(260.0), from.y + gpui_kit::px(160.0));
    drag(&mut s, from, empty);
    let count = |s: &mut Shell| {
        s.view.update(&mut s.vcx, |w, _| {
            w.menus.menu().map(|m| MenuSnapshot::of(w).items(m).len()).unwrap_or(0)
        })
    };
    let all = count(&mut s);
    assert!(all > 1, "the catalog lists what takes the wire");
    s.vcx.simulate_input("zzzz");
    s.vcx.run_until_parked();
    assert_eq!(count(&mut s), 0, "a query nothing matches lists nothing");
    for _ in 0..4 {
        s.vcx.simulate_keystrokes("backspace");
    }
    s.vcx.simulate_input("arith");
    s.vcx.run_until_parked();
    assert!(count(&mut s) >= 1 && count(&mut s) < all);
    s.vcx.simulate_keystrokes("down up enter");
    let graph = call(&mut s, "graph.describe", json!({}));
    assert_eq!(graph["nodes"].as_array().unwrap().len(), 2);
    assert_eq!(graph["wires"].as_array().unwrap().len(), 1, "placed and connected in one step");
}

#[gpui_kit::test]
fn the_minimap_pans_hides_and_moves_to_another_corner(cx: &mut TestAppContext) {
    use std::time::Duration;
    use weave_view::minimap::Corner;
    let mut s = open(cx, Box::new(Local::native()));
    add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({}));
    add(&mut s, "weave.math.arithmetic", [900.0, 700.0], json!({}));
    let map = s.vcx.debug_bounds("minimap").expect("the minimap is drawn");
    assert!(s.vcx.debug_bounds("minimap:lens").is_some());
    assert!(s.vcx.debug_bounds("minimap:zoom").is_some());

    // A click on the map centres the canvas on that spot.
    let pan = s.view.read_with(&s.vcx, |w, _| w.canvas.viewport.pan);
    let spot = gpui_kit::point(map.origin.x + gpui_kit::px(60.0), map.origin.y + gpui_kit::px(110.0));
    s.vcx.simulate_click(spot, Modifiers::none());
    s.vcx.run_until_parked();
    assert_ne!(s.view.read_with(&s.vcx, |w, _| w.canvas.viewport.pan), pan, "the canvas panned");
    assert!(s.view.read_with(&s.vcx, |w, _| w.canvas.selection.is_empty() && w.canvas.band().is_none()));

    // Fit and reset from its buttons; snap toggles.
    click(&mut s, "minimap:fit".into());
    assert_ne!(s.view.read_with(&s.vcx, |w, _| w.canvas.viewport.zoom), 1.0);
    click(&mut s, "minimap:reset".into());
    assert_eq!(s.view.read_with(&s.vcx, |w, _| w.canvas.viewport.zoom), 1.0);
    click(&mut s, "minimap:snap".into());
    assert!(!s.view.read_with(&s.vcx, |w, _| w.canvas.grid_snap), "the snap button is grid snapping");
    assert!(s.view.read_with(&s.vcx, |w, _| w.canvas.snap), "and only that");
    click(&mut s, "minimap:align".into());
    assert!(!s.view.read_with(&s.vcx, |w, _| w.canvas.snap), "the align button is auto-align");
    click(&mut s, "minimap:snap".into());
    assert!(s.view.read_with(&s.vcx, |w, _| w.canvas.grid_snap && !w.canvas.snap), "each on its own");

    // Unpinned, it shrinks to an icon once the pointer has left, and a
    // click on the icon brings it back.
    click(&mut s, "minimap:pin".into());
    assert!(s.view.read_with(&s.vcx, |w, _| !w.minimap.state.pinned()));
    s.vcx.simulate_mouse_move(
        gpui_kit::point(gpui_kit::px(200.0), gpui_kit::px(500.0)),
        None,
        Modifiers::none(),
    );
    assert!(s.view.read_with(&s.vcx, |w, _| w.minimap.state.due().is_some()), "a shrink is due");
    std::thread::sleep(weave_view::minimap::LEAVE_DELAY + Duration::from_millis(20));
    refresh(&mut s);
    std::thread::sleep(Duration::from_millis(60));
    refresh(&mut s);
    assert!(s.vcx.debug_bounds("minimap:icon").is_some(), "an icon");
    // The pointer resting on it grows it.
    let icon = center(&mut s, "minimap:icon".into());
    s.vcx.simulate_mouse_move(icon, None, Modifiers::none());
    std::thread::sleep(Duration::from_millis(60));
    refresh(&mut s);
    std::thread::sleep(Duration::from_millis(60));
    refresh(&mut s);
    assert!(s.vcx.debug_bounds("minimap:lens").is_some(), "grown on hover");
    s.vcx.simulate_mouse_move(
        gpui_kit::point(gpui_kit::px(200.0), gpui_kit::px(500.0)),
        None,
        Modifiers::none(),
    );
    std::thread::sleep(weave_view::minimap::LEAVE_DELAY + Duration::from_millis(20));
    refresh(&mut s);
    std::thread::sleep(Duration::from_millis(60));
    refresh(&mut s);
    click(&mut s, "minimap:icon".into());
    std::thread::sleep(Duration::from_millis(60));
    refresh(&mut s);
    assert!(s.vcx.debug_bounds("minimap:lens").is_some(), "grown back");

    // A Ctrl-drag toward the bottom left lands it there.
    click(&mut s, "minimap:pin".into());
    let from = center(&mut s, "minimap:lens".into());
    let ctrl = Modifiers { control: true, ..Modifiers::none() };
    s.vcx.simulate_mouse_down(from, MouseButton::Left, ctrl);
    let to = gpui_kit::point(gpui_kit::px(150.0), gpui_kit::px(700.0));
    s.vcx.simulate_mouse_move(to, MouseButton::Left, ctrl);
    s.vcx.simulate_mouse_up(to, MouseButton::Left, ctrl);
    s.vcx.run_until_parked();
    assert_eq!(s.view.read_with(&s.vcx, |w, _| w.minimap.state.corner), Corner::BottomLeft);
}

#[gpui_kit::test]
fn node_rows_follow_the_font_size_and_a_table_takes_a_taller_node(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    let m = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({}));
    redeclare_op(
        &mut s,
        &m,
        json!({"kind": "number"}),
        Some(json!({"kind": "display", "name": "grid", "role": "DISPLAY", "format": "table",
                    "columns": ["a"], "default": []})),
    );
    let m = s.view.read_with(&s.vcx, |w, _| w.canvas.graph.order.last().cloned()).unwrap();
    let bounds = |s: &mut Shell, sel: String| s.vcx.debug_bounds(leak(sel)).expect("drawn");
    let row = bounds(&mut s, format!("node-field:{m}:op"));
    let table = bounds(&mut s, format!("node-field:{m}:grid:items"));

    // The central font size grows the node's rows (and its text) with it.
    s.view.update(&mut s.vcx, |w, cx| w.set_font_scale(1.5, cx));
    refresh(&mut s);
    let big = bounds(&mut s, format!("node-field:{m}:op"));
    assert!(
        (f32::from(big.size.height) - 1.5 * f32::from(row.size.height)).abs() < 1.0,
        "{big:?} vs {row:?}"
    );
    s.view.update(&mut s.vcx, |w, cx| w.set_font_scale(1.0, cx));
    refresh(&mut s);

    // Dragged taller by its grip, the node gives the room to its table.
    let grip = center(&mut s, format!("grip:{m}"));
    drag(&mut s, grip, gpui_kit::point(grip.x, grip.y + gpui_kit::px(120.0)));
    refresh(&mut s);
    let tall = bounds(&mut s, format!("node-field:{m}:grid:items"));
    let grown = f32::from(tall.size.height) - f32::from(table.size.height);
    assert!(grown > 100.0, "the table grew with the node: {table:?} -> {tall:?}");
    assert_eq!(tall.size.width, table.size.width, "as wide as before");
}

#[gpui_kit::test]
fn a_node_resizes_by_its_grip_and_renames_in_place(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    cx.update(weave_gpui::bind_keys);
    let a = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({}));
    let before = s.vcx.debug_bounds(leak(format!("node:{a}"))).unwrap();
    let grip = center(&mut s, format!("grip:{a}"));
    // The grip lights up under the pointer and while it is dragged (Qt's
    // `ResizeHandle` hover and active states), and goes dark after.
    assert!(!s.view.update(&mut s.vcx, |w, _| CanvasRenderer::new(w).grip_lit(&a)));
    s.vcx.simulate_mouse_move(grip, None, Modifiers::none());
    s.vcx.run_until_parked();
    assert!(s.view.update(&mut s.vcx, |w, _| CanvasRenderer::new(w).grip_lit(&a)), "lit on hover");
    s.vcx.simulate_mouse_down(grip, MouseButton::Left, Modifiers::none());
    let mid = gpui_kit::point(grip.x + gpui_kit::px(30.0), grip.y + gpui_kit::px(15.0));
    s.vcx.simulate_mouse_move(mid, MouseButton::Left, Modifiers::none());
    s.vcx.run_until_parked();
    assert!(s.view.update(&mut s.vcx, |w, _| CanvasRenderer::new(w).grip_lit(&a)), "lit while dragged");
    s.vcx.simulate_mouse_up(mid, MouseButton::Left, Modifiers::none());
    s.vcx.simulate_mouse_move(
        gpui_kit::point(gpui_kit::px(5.0), gpui_kit::px(400.0)),
        None,
        Modifiers::none(),
    );
    s.vcx.run_until_parked();
    assert!(!s.view.update(&mut s.vcx, |w, _| CanvasRenderer::new(w).grip_lit(&a)), "dark once left");
    call(&mut s, "history.undo", json!({}));
    refresh(&mut s);
    let grip = center(&mut s, format!("grip:{a}"));
    drag(&mut s, grip, gpui_kit::point(grip.x + gpui_kit::px(60.0), grip.y + gpui_kit::px(30.0)));
    let outcome = s.view.read_with(&s.vcx, |w, _| w.last_outcome.clone());
    assert!(matches!(outcome, Some(Outcome::Resized(_))), "{outcome:?}");
    refresh(&mut s);
    let after = s.vcx.debug_bounds(leak(format!("node:{a}"))).unwrap();
    // As far as the pointer went, to the nearest grid line (snapping is on).
    let (rect, grid) =
        s.view.read_with(&s.vcx, |w, _| (w.canvas.layout.node(&a).unwrap().rect, w.canvas.grid));
    assert_eq!(((rect.x + rect.w) % grid, (rect.y + rect.h) % grid), (0.0, 0.0), "{rect:?}");
    let half = gpui_kit::px(grid as f32 / 2.0 + 0.5);
    assert!(
        (after.size.width - before.size.width - gpui_kit::px(60.0)).abs() <= half,
        "{before:?} {after:?}"
    );
    assert!((after.size.height - before.size.height - gpui_kit::px(30.0)).abs() <= half);

    // A double-click on the title opens a field; Enter keeps what is typed.
    let title = center(&mut s, format!("title:{a}"));
    let down = |n| gpui_kit::MouseDownEvent {
        button: MouseButton::Left,
        position: title,
        modifiers: Modifiers::none(),
        click_count: n,
        first_mouse: false,
    };
    let up = |n| gpui_kit::MouseUpEvent {
        button: MouseButton::Left,
        position: title,
        modifiers: Modifiers::none(),
        click_count: n,
    };
    s.vcx.simulate_event(down(1));
    s.vcx.simulate_event(up(1));
    s.vcx.simulate_event(down(2));
    s.vcx.simulate_event(up(2));
    s.vcx.run_until_parked();
    assert!(s.view.read_with(&s.vcx, |w, _| w.cards.editing_title().is_some()), "the field is open");
    assert!(s.vcx.debug_bounds(leak(format!("title-edit:{a}"))).is_some());
    s.vcx.simulate_input("Adder");
    assert_eq!(s.view.read_with(&s.vcx, |w, cx| w.cards.title_value(cx)), Some("Adder".into()));
    s.vcx.simulate_keystrokes("enter");
    s.vcx.run_until_parked();
    let node = call(&mut s, "node.describe", json!({"uid": a}));
    assert_eq!(node["title"], json!("Adder"), "typed over the selected title");
    assert!(s.view.read_with(&s.vcx, |w, _| w.cards.editing_title().is_none()));

    // Esc drops an edit.
    refresh(&mut s);
    let title = center(&mut s, format!("title:{a}"));
    let down = |n| gpui_kit::MouseDownEvent {
        button: MouseButton::Left,
        position: title,
        modifiers: Modifiers::none(),
        click_count: n,
        first_mouse: false,
    };
    let up = |n| gpui_kit::MouseUpEvent {
        button: MouseButton::Left,
        position: title,
        modifiers: Modifiers::none(),
        click_count: n,
    };
    s.vcx.simulate_event(down(1));
    s.vcx.simulate_event(up(1));
    s.vcx.simulate_event(down(2));
    s.vcx.simulate_event(up(2));
    s.vcx.run_until_parked();
    s.vcx.simulate_input("Nope");
    s.vcx.simulate_keystrokes("escape");
    s.vcx.run_until_parked();
    assert!(s.view.read_with(&s.vcx, |w, _| w.cards.editing_title().is_none()));
    assert_eq!(call(&mut s, "node.describe", json!({"uid": a}))["title"], json!("Adder"));
}

#[gpui_kit::test]
fn a_computing_node_pulses_and_a_disabled_one_fades(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    let a = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({}));
    assert!(s.vcx.debug_bounds(leak(format!("pulse:{a}"))).is_none());
    s.view.update(&mut s.vcx, |w, cx| {
        w.canvas.graph.nodes.get_mut(&a).unwrap().busy = true;
        cx.notify();
    });
    s.vcx.run_until_parked();
    assert!(s.vcx.debug_bounds(leak(format!("pulse:{a}"))).is_some(), "computing: it pulses");
    s.view.update(&mut s.vcx, |w, cx| {
        w.canvas.graph.nodes.get_mut(&a).unwrap().busy = false;
        cx.notify();
    });
    s.vcx.run_until_parked();
    assert!(s.vcx.debug_bounds(leak(format!("pulse:{a}"))).is_none(), "done: it stops");
    assert_eq!(weave_gpui::theme::state_visual("DISABLED", false).1, 0.34);
    assert_eq!(weave_gpui::theme::blend([0, 0, 0, 255], [255, 0, 0, 128])[0], 128);
}

#[gpui_kit::test]
fn the_view_menu_switches_grid_and_wires_and_ctrl_right_double_click_frames(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    let a = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({}));
    let node = s.vcx.debug_bounds(leak(format!("node:{a}"))).unwrap();
    let empty = gpui_kit::point(node.origin.x + gpui_kit::px(400.0), node.origin.y + gpui_kit::px(300.0));
    right_click(&mut s, empty);
    // Styles ▸ Grid Style ▸, each submenu opened by a click on its item.
    click(&mut s, "menu:styles".into());
    // A submenu opens level with its item, as QMenu's does, not a row
    // lower.
    let (styles, themes) =
        (s.vcx.debug_bounds("menu:styles").unwrap(), s.vcx.debug_bounds("menu:themes").unwrap());
    assert!(themes.left() >= styles.right() - gpui_kit::px(2.0), "beside its item");
    assert!(
        (themes.top() - styles.top()).abs() < gpui_kit::px(4.0),
        "level with it: {themes:?} by {styles:?}"
    );
    click(&mut s, "menu:grid-style".into());
    assert!(s.vcx.debug_bounds("menu:grid:lines-accent").is_some(), "the grid styles are open");
    click(&mut s, "menu:grid:lines-accent".into());
    assert_eq!(s.view.read_with(&s.vcx, |w, _| w.canvas.grid_type), weave_view::grid::GridType::LinesAccent);
    right_click(&mut s, empty);
    click(&mut s, "menu:styles".into());
    click(&mut s, "menu:trace-style".into());
    click(&mut s, "menu:wires:angular".into());
    assert_eq!(s.view.read_with(&s.vcx, |w, _| w.canvas.wire_style), weave_view::WireStyle::Angular);
    assert!(s.view.read_with(&s.vcx, |w, _| w.canvas.grid_snap), "snapping is on, as in Qt");
    right_click(&mut s, empty);
    click(&mut s, "menu:view".into());
    click(&mut s, format!("menu:{}", weave_view::actions::GRID_SNAP));
    assert!(!s.view.read_with(&s.vcx, |w, _| w.canvas.grid_snap));
    right_click(&mut s, empty);
    click(&mut s, "menu:view".into());
    click(&mut s, format!("menu:{}", weave_view::actions::ALIGN));
    assert!(!s.view.read_with(&s.vcx, |w, _| w.canvas.snap));

    // Ctrl + right double-click on the node frames it; no menu opens.
    let at = center(&mut s, format!("header:{a}"));
    let ctrl = Modifiers { control: true, ..Modifiers::none() };
    for n in 1..=2 {
        s.vcx.simulate_event(gpui_kit::MouseDownEvent {
            button: MouseButton::Right,
            position: at,
            modifiers: ctrl,
            click_count: n,
            first_mouse: false,
        });
        s.vcx.simulate_event(gpui_kit::MouseUpEvent {
            button: MouseButton::Right,
            position: at,
            modifiers: ctrl,
            click_count: n,
        });
    }
    s.vcx.run_until_parked();
    assert!(s.view.read_with(&s.vcx, |w, _| w.menus.menu().is_none()));
    assert!(s.view.read_with(&s.vcx, |w, _| w.canvas.viewport.zoom) > 1.5, "zoomed onto the node");
}

#[gpui_kit::test]
fn the_font_size_scales_lace_and_the_kit_and_outlives_a_theme(cx: &mut TestAppContext) {
    use lace_widgets::ActiveStyle as _;
    let mut s = open(cx, Box::new(Local::native()));
    let a = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({}));
    let node = s.vcx.debug_bounds(leak(format!("node:{a}"))).unwrap();
    let empty = gpui_kit::point(node.origin.x + gpui_kit::px(400.0), node.origin.y + gpui_kit::px(300.0));
    right_click(&mut s, empty);
    click(&mut s, "menu:styles".into());
    assert!(s.vcx.debug_bounds("menu:font-size").is_some(), "Styles ends with the font size slider");

    let sizes = |s: &mut Shell| {
        s.view.read_with(&s.vcx, |w, cx| {
            (
                w.style.font_scale,
                cx.lace().font_size,
                cx.lace().control_height,
                f32::from(gpui_kit::component::Theme::global(cx).font_size),
            )
        })
    };
    let (_, font, height, rem) = sizes(&mut s);
    s.view.update(&mut s.vcx, |w, cx| w.set_font_scale(1.5, cx));
    assert_eq!(sizes(&mut s), (1.5, font * 1.5, height * 1.5, rem * 1.5));
    // A new theme installs a new style: drawn at the same scale.
    s.view.update(&mut s.vcx, |w, cx| assert!(w.set_theme("light", cx)));
    assert_eq!(sizes(&mut s), (1.5, font * 1.5, height * 1.5, rem * 1.5));
    // Out of range, it stops at Lace's ends.
    s.view.update(&mut s.vcx, |w, cx| w.set_font_scale(9.0, cx));
    assert_eq!(sizes(&mut s).0, lace_widgets::FONT_SCALE_RANGE.1);
    s.view.update(&mut s.vcx, |w, cx| w.set_font_scale(1.0, cx));
    assert_eq!(sizes(&mut s), (1.0, font, height, rem));
}

#[gpui_kit::test]
fn themes_and_header_colours_from_the_menus_and_a_theme_file(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    let a = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({}));
    let node = s.vcx.debug_bounds(leak(format!("node:{a}"))).unwrap();
    let empty = gpui_kit::point(node.origin.x + gpui_kit::px(400.0), node.origin.y + gpui_kit::px(300.0));
    right_click(&mut s, empty);
    click(&mut s, "menu:styles".into());
    click(&mut s, "menu:themes".into());
    assert!(s.vcx.debug_bounds("menu:theme:light_neo").is_some(), "the sixteen are listed");
    click(&mut s, "menu:theme:mocha_neo".into());
    assert_eq!(s.view.read_with(&s.vcx, |w, _| w.style.theme.name.clone()), "mocha_neo");

    // A node's header colour from its menu: one step.
    let header = center(&mut s, format!("header:{a}"));
    right_click(&mut s, header);
    click(&mut s, "menu:colors".into());
    click(&mut s, "menu:color:4".into());
    assert_eq!(call(&mut s, "node.describe", json!({"uid": a}))["color"], json!(4));

    // A theme file: listed after the sixteen and drawn in.
    let dir = std::env::temp_dir().join(format!("weave-gpui-theme-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("ocean.json");
    std::fs::write(&file, r##"{"__meta__": {"base_theme": "dark"}, "CANVAS": {"bg_color": "#102030"}}"##)
        .unwrap();
    assert!(menu_command(&mut s, MenuCommand::Style(StyleCommand::LoadThemeFile(file.clone()))));
    assert_eq!(s.view.read_with(&s.vcx, |w, _| w.style.theme.name.clone()), "ocean");
    assert_eq!(s.view.read_with(&s.vcx, |w, _| w.style.theme.canvas_bg), [0x10, 0x20, 0x30, 255]);
    assert_eq!(
        s.view.read_with(&s.vcx, |w, _| menu::theme_names(&w.style.file_themes).last().cloned()),
        Some("ocean".into())
    );
    let bad = dir.join("bad.json");
    std::fs::write(&bad, "[1, 2]").unwrap();
    assert!(!menu_command(&mut s, MenuCommand::Style(StyleCommand::LoadThemeFile(bad.clone()))));
    assert!(s.view.read_with(&s.vcx, |w, _| w.status.is_some()), "why, in the status line");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Icons, menus and tab bars grow with the text beside them.
#[gpui_kit::test]
fn icons_menus_and_tab_bars_follow_the_font_size(cx: &mut TestAppContext) {
    use lace_gpui::edge_tabs::TabEdgeStyle;
    use lace_gpui::sidebar::SidebarStyle;
    let mut s = open(cx, Box::new(Local::native()));
    let mut sizes = |scale: f32| {
        s.view.update(&mut s.vcx, |w, cx| w.set_font_scale(scale, cx));
        s.vcx.run_until_parked();
        let bars = s.vcx.update(|_, cx| {
            let rail = SidebarStyle::current(cx);
            [TabEdgeStyle::current(cx).height, rail.rail, rail.title_height]
        });
        open_canvas_menu(&mut s);
        let mut width = |id: &'static str| s.vcx.debug_bounds(id).expect(id).size.width;
        let all = [bars[0], bars[1], bars[2], width("pin"), width("menu:layouts")].map(f32::from);
        assert!(menu_command(&mut s, MenuCommand::Menu(MenuOp::Close)));
        all
    };
    let normal = sizes(1.0);
    for scale in [0.75, 1.5] {
        let now = sizes(scale);
        for (now, normal) in now.iter().zip(normal) {
            assert!((now / normal - scale).abs() < 0.04, "{scale}: {now} from {normal}");
        }
    }
}

/// Started from the desktop, a Windows program has no `HOME`: the settings
/// were neither read nor kept there.
#[test]
fn the_settings_file_is_found_without_a_home_variable() {
    use std::path::Path;
    use weave_gpui::map::settings_path_from;
    let var = |v: &str| Some(std::ffi::OsString::from(v));
    let under = |base: &str| Some(Path::new(base).join("weave").join("gpui.json"));
    let config = |base: &str| Path::new(base).join(".config").display().to_string();
    assert_eq!(settings_path_from(None, None, var("profile")), under(&config("profile")));
    assert_eq!(settings_path_from(None, var(""), var("profile")), under(&config("profile")));
    assert_eq!(settings_path_from(None, var("home"), var("profile")), under(&config("home")));
    assert_eq!(settings_path_from(var("config"), var("home"), var("profile")), under("config"));
    assert_eq!(settings_path_from(None, None, None), None);
}

#[gpui_kit::test]
fn the_next_window_looks_as_the_last_one_was_left(cx: &mut TestAppContext) {
    use weave_gpui::map::MapCommand;
    use weave_view::WireStyle;
    use weave_view::grid::GridType;
    use weave_view::minimap::{Corner, MapButton};
    let dir = std::env::temp_dir().join(format!("weave-gpui-settings-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let settings = dir.join("gpui.json");

    // Everything away from what a first window has, each by its own command.
    let mut s = open(cx, Box::new(Local::native()));
    let first = s.view.update(&mut s.vcx, |w, _| {
        w.minimap_command(MapCommand::UseSettings(settings.clone()));
        (w.canvas.grid_snap, w.canvas.snap, w.minimap.state.auto_hide)
    });
    for command in [
        StyleCommand::Theme("cream_neo".into()),
        StyleCommand::Grid(GridType::LinesAccent),
        StyleCommand::Wires(WireStyle::Orthogonal),
        StyleCommand::ModernLook,
        StyleCommand::PanelAccent,
        StyleCommand::FontScale(1.2),
    ] {
        assert!(menu_command(&mut s, MenuCommand::Style(command)));
    }
    s.view.update(&mut s.vcx, |w, _| {
        w.minimap.state.corner = Corner::BottomLeft;
        for button in [MapButton::Snap, MapButton::Align, MapButton::Pin] {
            let command = w.minimap.button(button);
            w.minimap_command(command);
        }
    });

    let mut s = open(cx, Box::new(Local::native()));
    s.view.update(&mut s.vcx, |w, _| {
        w.minimap_command(MapCommand::UseSettings(settings.clone()));
        assert_eq!(w.style.saved_theme.as_deref(), Some("cream_neo"));
        assert_eq!(w.canvas.grid_type, GridType::LinesAccent);
        assert_eq!(w.canvas.wire_style, WireStyle::Orthogonal);
        assert!(w.style.modern_look && w.style.panel_accent);
        assert_eq!(w.style.font_scale, 1.2);
        assert_eq!(w.minimap.state.corner, Corner::BottomLeft);
        let now = (w.canvas.grid_snap, w.canvas.snap, w.minimap.state.auto_hide);
        assert_eq!(now, (!first.0, !first.1, !first.2), "snapping, aligning and the pin");
    });
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui_kit::test]
fn panels_follow_the_selection_mirror_nodes_and_layouts_bring_them_back(cx: &mut TestAppContext) {
    use weave_gpui::dock::FIRST_INSPECTOR;
    use weave_view::panels::{PanelKind, mirror_key};
    let mut s = open(cx, Box::new(Local::native()));
    cx.update(weave_gpui::bind_keys);
    let dir = std::env::temp_dir().join(format!("weave-gpui-layouts-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let settings = dir.join("gpui.json");
    s.view.update(&mut s.vcx, |w, _| {
        w.minimap_command(weave_gpui::map::MapCommand::UseSettings(settings.clone()))
    });
    let m = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({"B": 2.0}));
    assert!(s.view.read_with(&s.vcx, |w, _| w.docks.dock().is_some()), "the canvas sits on the dock");
    assert!(s.vcx.debug_bounds("inspector").is_some(), "with an inspector beside it");

    // The inspector follows the selection; pinned, it keeps its node.
    click(&mut s, format!("header:{m}"));
    assert!(s.vcx.debug_bounds("field:B").is_some());
    click(&mut s, "pin".into());
    let pinned =
        |s: &mut Shell| s.view.read_with(&s.vcx, |w, _| w.panels.get(FIRST_INSPECTOR).unwrap().kind.clone());
    assert_eq!(pinned(&mut s), PanelKind::Inspector { pinned: Some(m.clone()) });
    let node = center(&mut s, format!("node:{m}"));
    let empty = gpui_kit::point(node.x + gpui_kit::px(400.0), node.y + gpui_kit::px(200.0));
    s.vcx.simulate_click(empty, Modifiers::none());
    s.vcx.run_until_parked();
    assert!(s.view.read_with(&s.vcx, |w, _| w.canvas.selection.is_empty()));
    assert!(s.vcx.debug_bounds("field:B").is_some(), "pinned: still the node's form");
    click(&mut s, "pin".into());
    assert_eq!(pinned(&mut s), PanelKind::Inspector { pinned: None });
    assert!(s.vcx.debug_bounds("field:B").is_none(), "unpinned: nothing selected");

    // A node's own panel, from its menu.
    let header = center(&mut s, format!("header:{m}"));
    right_click(&mut s, header);
    click(&mut s, "menu:mirror".into());
    let mirror = mirror_key(&m);
    assert!(s.view.read_with(&s.vcx, |w, _| w.panels.has_mirror(&m)));
    let field = format!("{mirror}/field:B");
    assert!(s.vcx.debug_bounds(leak(field.clone())).is_some(), "the mirror shows its node's form");
    step(&mut s, format!("{mirror}/field:B:input"), true);
    assert_eq!(param(&mut s, &m, "B"), json!(3.0), "and edits it");

    // A layout keeps both; closing every panel and Ctrl+1 brings them back.
    let name = s.view.update(&mut s.vcx, |w, cx| w.docks.add_layout(&mut w.panels, &mut w.file, cx)).unwrap();
    assert_eq!(name, "Layout 1");
    right_click(&mut s, empty);
    // By the keyboard: Enter on Layouts opens it at its first entry.
    choose(&mut s, "menu:layouts");
    choose(&mut s, "menu:close-panels");
    assert!(s.view.read_with(&s.vcx, |w, _| w.panels.panels.is_empty()));
    assert!(s.vcx.debug_bounds("inspector").is_none() && s.vcx.debug_bounds(leak(field.clone())).is_none());
    s.vcx.simulate_keystrokes("secondary-1");
    s.vcx.run_until_parked();
    let keys = |s: &mut Shell| {
        s.view.read_with(&s.vcx, |w, _| w.panels.panels.iter().map(|p| p.key.clone()).collect::<Vec<_>>())
    };
    assert_eq!(keys(&mut s), [FIRST_INSPECTOR.to_string(), mirror.clone()]);
    assert!(s.vcx.debug_bounds(leak(field.clone())).is_some(), "the mirror is back, its tab on top");

    // Hidden, a panel leaves the dock and is kept; shown, it is back.
    right_click(&mut s, empty);
    choose(&mut s, "menu:layouts");
    choose(&mut s, "menu:dock-panels");
    choose(&mut s, &format!("menu:panel:{mirror}"));
    assert!(s.vcx.debug_bounds(leak(field.clone())).is_none());
    assert!(s.view.read_with(&s.vcx, |w, _| w.panels.get(&mirror).unwrap().hidden));
    s.view.update(&mut s.vcx, |w, cx| {
        w.panels.show_all();
        cx.notify();
    });
    s.vcx.run_until_parked();
    assert!(s.vcx.debug_bounds(leak(field.clone())).is_some());

    // Out of the dock by its own close: closed.
    let view = s.view.read_with(&s.vcx, |w, _| w.docks.panel_entity(&mirror)).unwrap();
    let dock = s.view.read_with(&s.vcx, |w, _| w.docks.dock().cloned()).unwrap();
    s.vcx.update(|window, cx| dock.update(cx, |a, cx| a.remove_panel(view, window, cx)));
    s.vcx.run_until_parked();
    assert_eq!(keys(&mut s), [FIRST_INSPECTOR.to_string()]);

    // Manage Layouts: a copy, kept; the session has unsaved changes, and
    // the settings file no layouts (they live in the graph file).
    s.vcx.update(|window, cx| {
        s.view.update(cx, |w, cx| DockHost::manage_layouts(&w.panels, &mut w.inspector, window, cx))
    });
    s.vcx.run_until_parked();
    click(&mut s, "layout-row:0:copy".into());
    click(&mut s, "layouts:ok".into());
    assert!(!s.view.read_with(&s.vcx, |w, _| DockHost::managing_layouts(&w.inspector)));
    assert_eq!(s.view.read_with(&s.vcx, |w, _| w.panels.layout_names()), ["Layout 1", "Layout 1 copy"]);
    assert!(s.view.read_with(&s.vcx, |w, _| w.unsaved()));
    let saved: J = std::fs::read_to_string(&settings)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or(J::Null);
    assert!(saved.get("layouts").is_none());

    // A node that goes takes its mirror with it.
    s.view.update(&mut s.vcx, |w, cx| {
        apply_layout(w, "Layout 1", cx);
    });
    s.vcx.run_until_parked();
    assert!(s.view.read_with(&s.vcx, |w, _| w.panels.has_mirror(&m)));
    call(&mut s, "node.remove", json!({"uid": m}));
    refresh(&mut s);
    assert!(!s.view.read_with(&s.vcx, |w, _| w.panels.has_mirror(&m)));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The window's panel and dock state, as a frame with no event must leave it:
/// the open panels and whether they are hidden, and the dock's arrangement.
fn dock_state(s: &mut Shell) -> (Vec<(String, bool)>, J) {
    s.view.read_with(&s.vcx, |w, cx| {
        let panels = w.panels.panels.iter().map(|p| (p.key.clone(), p.hidden)).collect::<Vec<_>>();
        (panels, w.docks.dock_state(cx))
    })
}

#[gpui_kit::test]
fn a_frame_with_no_event_changes_no_panel_or_dock_state(cx: &mut TestAppContext) {
    use weave_view::panels::mirror_key;
    let mut s = open(cx, Box::new(Local::native()));
    let m = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({"B": 2.0}));
    let mirror = s.view.update(&mut s.vcx, |w, cx| DockHost::mirror_node(&w.canvas, &mut w.panels, &m, cx));
    assert_eq!(mirror, mirror_key(&m));
    s.vcx.run_until_parked();
    assert!(s.vcx.debug_bounds(leak(format!("{mirror}/field:B"))).is_some(), "the mirror is in the dock");
    // Frames settle the arrangement gpui-kit measures; what is settled here is
    // what the frames below must leave alone.
    frames(&mut s);
    let settled = dock_state(&mut s);

    // The node goes behind the window's back (another client's `node.remove`),
    // so no handler of this window has run: a frame is not one -- it places
    // what the handlers left, and the state stays as they left it (`W4.2`).
    call(&mut s, "node.remove", json!({"uid": m}));
    frames(&mut s);
    assert_eq!(dock_state(&mut s), settled, "a frame of no event changes no panel or dock state");
    assert!(
        s.view.read_with(&s.vcx, |w, _| w.panels.has_mirror(&m)),
        "its mirror waits for the handler, not for a frame"
    );

    // The handler is where the state changes: the mirror closes with its node,
    // and the next frames leave that alone too.
    s.view.update(&mut s.vcx, |w, cx| w.sync_canvas(cx));
    s.vcx.run_until_parked();
    assert!(!s.view.read_with(&s.vcx, |w, _| w.panels.has_mirror(&m)), "the handler closes it");
    frames(&mut s);
    let closed = dock_state(&mut s);
    frames(&mut s);
    assert_eq!(dock_state(&mut s), closed, "and the frames after it change nothing either");
}

/// Three frames with no event at all: no click, no call, no sync.
fn frames(s: &mut Shell) {
    for _ in 0..3 {
        s.vcx.update(|window, _| window.refresh());
        s.vcx.run_until_parked();
    }
}

/// `N6`: a layout that arrives before the window exists waits for the first
/// frame and starts no task. The old retry chain took the waiting layout and
/// spawned its own successor on every pass, so a view with no window never
/// parked: the foreground executor ran a hot loop of tasks that could not
/// make a window.
#[gpui_kit::test]
fn a_layout_applied_before_the_first_frame_waits_for_it_and_parks(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    // gpui-kit 1.0's init leaves one task pending; let it finish so the count
    // below measures only what applying the layout starts.
    cx.run_until_parked();
    // A view that has not drawn yet -- no window at all, which is the state
    // every handler that runs before `first_frame` is in.
    let view = cx.update(|cx| cx.new(|_cx| WeaveWindow::open(Box::new(Local::native())).expect("opens")));
    let name = view
        .update(cx, |w, cx| w.docks.add_layout(&mut w.panels, &mut w.file, cx))
        .expect("the layout is kept");
    assert!(view.update(cx, |w, cx| apply_layout(w, &name, cx)), "the layout is applied");

    // Nothing waits in a task: the frame that learns the window arranges the
    // layout itself, so there is no retry to spin on.
    assert!(
        !cx.dispatcher.scheduler().has_pending_tasks(),
        "a layout waiting for the first frame starts no retry task"
    );
    cx.run_until_parked();
}

/// `N6`: a layout applied from *inside* its own window's update -- what a
/// click on a layout is -- cannot be handed that window again, so one task
/// arranges it, and that attempt is final: a frame between the two places
/// nothing (the panel it names waits for the arrangement), and no successor
/// task is left behind.
#[gpui_kit::test]
fn a_layout_applied_inside_the_windows_own_update_is_arranged_by_one_task(cx: &mut TestAppContext) {
    use weave_view::panels::mirror_key;
    let mut s = open(cx, Box::new(Local::native()));
    let m = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({"B": 2.0}));
    let mirror = s.view.update(&mut s.vcx, |w, cx| DockHost::mirror_node(&w.canvas, &mut w.panels, &m, cx));
    assert_eq!(mirror, mirror_key(&m));
    frames(&mut s);
    let field = leak(format!("{mirror}/field:B"));
    let name = s
        .view
        .update(&mut s.vcx, |w, cx| w.docks.add_layout(&mut w.panels, &mut w.file, cx))
        .expect("the layout is kept");

    // The mirror hides; the layout puts it back.
    s.view.update(&mut s.vcx, |w, _| w.panels.set_hidden(&mirror, true));
    frames(&mut s);
    assert!(s.vcx.debug_bounds(field).is_none(), "the hidden panel is out of the dock");

    assert!(s.vcx.update(|_window, cx| s.view.update(cx, |w, cx| apply_layout(w, &name, cx))));
    // The arrangement waits in a task, since the window cannot be given again
    // while it is on its own update stack.
    assert!(
        s.vcx.dispatcher.scheduler().has_pending_tasks(),
        "the busy window's arrangement waits in one task"
    );
    s.vcx.run_until_parked();
    frames(&mut s);
    assert!(
        s.vcx.debug_bounds(field).is_some(),
        "the deferred arrangement placed the panel the layout names"
    );
}

fn scratch_dir(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("weave-gpui-file-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn dirty(s: &mut Shell) -> bool {
    refresh(s);
    s.view.read_with(&s.vcx, |w, _| w.canvas.graph.dirty)
}

fn title(s: &mut Shell) -> String {
    s.view.read_with(&s.vcx, |w, _| w.file.title_text(w.unsaved()))
}

fn node_count(s: &mut Shell) -> usize {
    s.view.read_with(&s.vcx, |w, _| w.canvas.graph.nodes.len())
}

#[gpui_kit::test]
fn a_session_is_saved_opened_and_started_anew_and_keeps_keys_it_does_not_own(cx: &mut TestAppContext) {
    let dir = scratch_dir("cycle");
    let mut s = open(cx, Box::new(Local::native()));
    assert_eq!(title(&mut s), "Untitled — Weave");
    let a = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({"B": 2.0}));
    assert!(dirty(&mut s));
    assert_eq!(title(&mut s), "Untitled * — Weave", "an edit marks the title");

    let first = dir.join("graph.json");
    s.view.update(&mut s.vcx, |w, cx| w.save_to(&first, cx)).unwrap();
    assert!(!dirty(&mut s), "a save is the clean mark");
    assert_eq!(title(&mut s), "graph.json — Weave");
    assert_eq!(s.view.read_with(&s.vcx, |w, _| w.file.recent.clone()), std::slice::from_ref(&first));

    // An undo back to the saved state is clean again.
    call(&mut s, "param.set", json!({"uid": a, "name": "B", "value": 5.0}));
    assert!(dirty(&mut s));
    menu_command(&mut s, MenuCommand::Action(UNDO));
    assert!(!dirty(&mut s), "undone back to the file");

    s.view.update(&mut s.vcx, |w, cx| w.new_session(cx)).unwrap();
    refresh(&mut s);
    assert_eq!(node_count(&mut s), 0, "New empties the graph");
    assert!(!dirty(&mut s) && title(&mut s) == "Untitled — Weave");
    assert!(s.vcx.debug_bounds(leak(format!("node:{a}"))).is_none(), "and its nodes are not drawn");

    s.view.update(&mut s.vcx, |w, cx| w.open_path(&first, cx)).unwrap();
    refresh(&mut s);
    assert_eq!(node_count(&mut s), 1);
    assert_eq!(param(&mut s, &a, "B"), json!(2.0), "as saved");
    assert!(!dirty(&mut s) && title(&mut s) == "graph.json — Weave");
    assert!(s.vcx.debug_bounds(leak(format!("node:{a}"))).is_some(), "drawn");

    // Keys of the file that Weave does not own go back on save.
    let mut text: J = serde_json::from_str(&std::fs::read_to_string(&first).unwrap()).unwrap();
    text["qt_view"] = json!({"zoom": 1.5});
    let foreign = dir.join("foreign.json");
    std::fs::write(&foreign, text.to_string()).unwrap();
    s.view.update(&mut s.vcx, |w, cx| w.open_path(&foreign, cx)).unwrap();
    let copy = dir.join("copy.json");
    s.view.update(&mut s.vcx, |w, cx| w.save_to(&copy, cx)).unwrap();
    let saved: J = serde_json::from_str(&std::fs::read_to_string(&copy).unwrap()).unwrap();
    assert_eq!(saved["qt_view"], json!({"zoom": 1.5}));
    assert_eq!(saved["nodes"], text["nodes"], "the nodes round-trip unchanged");
    assert_eq!(
        s.view.read_with(&s.vcx, |w, _| w.file.recent.clone()),
        [copy.clone(), foreign.clone(), first.clone()],
        "newest first"
    );
    // The File submenu: New, Open, Recent Files (a submenu), then Save and
    // Save As.
    open_canvas_menu(&mut s);
    click(&mut s, "menu:file".into());
    assert!(s.vcx.debug_bounds("menu:recent:0").is_none(), "Recent Files is closed");
    click(&mut s, "menu:recent".into());
    for entry in [
        "menu:file:new",
        "menu:file:save",
        "menu:file:save-as",
        "menu:recent:0",
        "menu:recent:2",
        "menu:file:open",
    ] {
        assert!(s.vcx.debug_bounds(leak(entry.to_string())).is_some(), "{entry} listed");
    }
    let mut top = |id: &'static str| s.vcx.debug_bounds(id).unwrap().origin.y;
    let order = ["menu:file:new", "menu:file:open", "menu:recent", "menu:file:save", "menu:file:save-as"]
        .map(&mut top);
    assert!(order.is_sorted(), "from top to bottom: {order:?}");
    click(&mut s, "menu:recent:2".into());
    assert_eq!(
        s.view.read_with(&s.vcx, |w, _| w.file.path.clone()),
        Some(first.clone()),
        "a recent file opens"
    );
    s.view.update(&mut s.vcx, |w, cx| w.open_path(&copy, cx)).unwrap();

    // A file that is not a session leaves this one as it is.
    let bad = dir.join("bad.json");
    std::fs::write(&bad, "{\"x\": 1}").unwrap();
    assert!(s.view.update(&mut s.vcx, |w, cx| w.open_path(&bad, cx)).is_err());
    assert_eq!(node_count(&mut s), 1);
    assert_eq!(s.view.read_with(&s.vcx, |w, _| w.file.path.clone()), Some(copy));
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui_kit::test]
fn v6_sessions_of_the_library_and_the_suites_open_drawn_and_round_trip(cx: &mut TestAppContext) {
    let dir = scratch_dir("v6");
    let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates");
    let mut s = open(cx, Box::new(Local::native()));
    for name in
        ["weave-stdlib/tests/fixtures/v6_library.weave", "weave-control/tests/fixtures/v6_suites.weave"]
    {
        let file = crates.join(name);
        let name = file.file_name().unwrap().to_str().unwrap();
        s.view.update(&mut s.vcx, |w, cx| w.open_path(&file, cx)).unwrap_or_else(|e| panic!("{name}: {e}"));
        refresh(&mut s);
        let uids: Vec<String> =
            s.view.read_with(&s.vcx, |w, _| w.canvas.graph.nodes.keys().cloned().collect());
        assert!(!uids.is_empty(), "{name}");
        for uid in &uids {
            assert!(!s.view.read_with(&s.vcx, |w, _| w.canvas.is_ghost(uid)), "{name}: {uid} is a ghost");
        }
        let copy = dir.join(name);
        s.view.update(&mut s.vcx, |w, cx| w.save_to(&copy, cx)).unwrap();
        let first = std::fs::read_to_string(&copy).unwrap();
        s.view.update(&mut s.vcx, |w, cx| w.open_path(&copy, cx)).unwrap();
        refresh(&mut s);
        assert_eq!(node_count(&mut s), uids.len(), "{name}");
        s.view.update(&mut s.vcx, |w, cx| w.save_to(&copy, cx)).unwrap();
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), first, "{name}: byte-stable");
    }
    // The Table and function nodes are placed and drawn with their forms.
    for kind in ["CsvReader", "CsvWriter", "ExcelReader", "ExcelWriter", "TableView", "WasmFunction"] {
        let uid = add(&mut s, kind, [40.0, 600.0], json!({}));
        assert!(!s.view.read_with(&s.vcx, |w, _| w.canvas.is_ghost(&uid)), "{kind}");
        assert!(s.vcx.debug_bounds(leak(format!("node:{uid}"))).is_some(), "{kind} drawn");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui_kit::test]
fn unsaved_changes_are_asked_about_before_new_and_before_the_window_closes(cx: &mut TestAppContext) {
    let dir = scratch_dir("ask");
    let mut s = open(cx, Box::new(Local::native()));
    let view = s.view.clone();
    s.vcx.update(|window, cx| WeaveWindow::guard_close(&view, window, cx));
    add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({}));
    assert!(dirty(&mut s));

    // New: Cancel keeps everything.
    s.vcx.update(|window, cx| s.view.update(cx, |w, cx| w.new_session_asking(window, cx)));
    s.vcx.run_until_parked();
    refresh(&mut s);
    let bar = s.vcx.debug_bounds("title-bar").expect("the window's own title bar");
    assert!(s.vcx.debug_bounds("title-bar:modified").is_some(), "with a dot: unsaved");
    assert!(s.vcx.debug_bounds("prompt").expect("asked").top() >= bar.bottom());
    click(&mut s, "dialog:close".into());
    assert_eq!(node_count(&mut s), 1);

    // New: Save asks where (no file yet), saves, then starts anew.
    s.vcx.update(|window, cx| s.view.update(cx, |w, cx| w.new_session_asking(window, cx)));
    s.vcx.run_until_parked();
    refresh(&mut s);
    click(&mut s, "prompt:Save".into());
    refresh(&mut s);
    // Its name field has the keyboard, with the suggested name selected.
    s.vcx.simulate_input(&dir.join("kept").display().to_string());
    s.vcx.simulate_keystrokes("enter");
    refresh(&mut s);
    let kept = dir.join("kept.json");
    assert!(kept.is_file(), "saved, with the .json extension");
    assert_eq!(node_count(&mut s), 0, "then started anew");

    // Closing: Don't Save closes; a clean window closes without asking.
    add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({}));
    assert!(dirty(&mut s));
    assert!(!s.vcx.simulate_close(), "not yet: it asks");
    refresh(&mut s);
    click(&mut s, "prompt:Cancel".into());
    refresh(&mut s);
    assert!(s.vcx.debug_bounds("prompt").is_none());
    s.view.update(&mut s.vcx, |w, cx| w.save_to(&kept, cx)).unwrap();
    assert!(!dirty(&mut s));
    assert!(s.vcx.simulate_close(), "nothing unsaved: it closes");
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui_kit::test]
fn the_lace_dock_pins_panels_to_sidebars_and_the_graph_file_keeps_the_layouts(cx: &mut TestAppContext) {
    use gpui_kit::component::dock::PanelId;
    use weave_gpui::dock::FIRST_INSPECTOR;
    use weave_view::panels::{DOCK_KEY, mirror_key};
    let dir = scratch_dir("layouts");
    let mut s = open(cx, Box::new(Local::native()));
    let m = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({"B": 2.0}));
    assert!(
        s.view.read_with(&s.vcx, |w, _| w.docks.sidebars().is_some() && w.docks.dock_skin().is_some()),
        "Lace's dock and sidebars"
    );

    let inspector = s.view.read_with(&s.vcx, |w, _| w.docks.panel_entity(FIRST_INSPECTOR)).unwrap();
    let id = PanelId::from(inspector.entity_id());

    // An inspector's tab carries an icon, a mirror's its node's, for as long
    // as there is a node.
    let mirrored = s.view.update(&mut s.vcx, |w, cx| DockHost::mirror_node(&w.canvas, &mut w.panels, &m, cx));
    s.vcx.run_until_parked();
    let mirror_view = s.view.read_with(&s.vcx, |w, _| w.docks.panel_entity(&mirrored)).unwrap();
    let mirror_id = PanelId::from(mirror_view.entity_id());
    let has_icon =
        |s: &mut Shell, id| s.vcx.update(|_, cx| lace_gpui::dock_icons::tab_icon(id, cx).is_some());
    assert!(has_icon(&mut s, id) && has_icon(&mut s, mirror_id));
    let eye = weave_gpui::icons::widget_icon("eye").unwrap();
    assert_eq!(inspector.read_with(&s.vcx, |p, _| p.icon().map(<[u8]>::to_vec)).as_deref(), Some(eye));
    let shown = mirror_view.read_with(&s.vcx, |p, _| p.icon().map(<[u8]>::to_vec));
    assert!(shown.is_some() && shown.as_deref() != Some(eye), "the node's own icon");
    drop(mirror_view);
    s.view.update(&mut s.vcx, |w, cx| DockHost::close_panel(&mut w.panels, &mirrored, cx));
    s.vcx.run_until_parked();

    // Pinned to a sidebar, a panel leaves the dock but stays open.
    let sidebars = s.view.read_with(&s.vcx, |w, _| w.docks.sidebars().cloned()).unwrap();
    s.vcx.update(|window, cx| sidebars.update(cx, |sb, cx| sb.pin(id, None, window, cx)));
    s.vcx.run_until_parked();
    assert!(sidebars.read_with(&s.vcx, |sb, _| sb.is_pinned(id)));
    assert!(s.view.read_with(&s.vcx, |w, _| w.panels.get(FIRST_INSPECTOR).is_some()), "pinned is not closed");
    // Closed while pinned, it leaves the sidebar too.
    s.view.update(&mut s.vcx, |w, cx| DockHost::close_panel(&mut w.panels, FIRST_INSPECTOR, cx));
    s.vcx.run_until_parked();
    assert!(!sidebars.read_with(&s.vcx, |sb, _| sb.is_pinned(id)));

    // Layouts and the open panels are saved in the file, with the Qt
    // app's own keys, and come back with it.
    s.view.update(&mut s.vcx, |w, cx| {
        DockHost::mirror_node(&w.canvas, &mut w.panels, &m, cx);
    });
    s.vcx.run_until_parked();
    let name = s.view.update(&mut s.vcx, |w, cx| w.docks.add_layout(&mut w.panels, &mut w.file, cx)).unwrap();
    assert!(s.view.read_with(&s.vcx, |w, _| w.unsaved()) && title(&mut s).contains('*'));
    let path = dir.join("layouts.json");
    s.view.update(&mut s.vcx, |w, cx| w.save_to(&path, cx)).unwrap();
    assert!(!s.view.read_with(&s.vcx, |w, _| w.unsaved()));
    let file: J = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let panels = &file["panels"];
    assert_eq!(panels["static"][0]["node_uuid"], json!(m));
    assert!(panels[DOCK_KEY].is_object(), "the dock's arrangement");
    assert_eq!(panels["layouts"][0]["name"], json!(name));
    assert_eq!(panels["active_layout"], json!(name));

    // A new session keeps the open panels but not the layouts.
    s.view.update(&mut s.vcx, |w, cx| w.new_session(cx)).unwrap();
    s.vcx.run_until_parked();
    assert!(s.view.read_with(&s.vcx, |w, _| w.panels.layouts.is_empty()));
    assert!(!s.view.read_with(&s.vcx, |w, _| w.panels.has_mirror(&m)), "its node went");

    // Opened again: the active layout's panels, the mirror among them.
    s.view.update(&mut s.vcx, |w, cx| w.open_path(&path, cx)).unwrap();
    s.vcx.run_until_parked();
    assert_eq!(s.view.read_with(&s.vcx, |w, _| w.panels.layout_names()), std::slice::from_ref(&name));
    assert!(s.view.read_with(&s.vcx, |w, _| w.panels.has_mirror(&m)));
    assert!(s.vcx.debug_bounds(leak(format!("{}/field:B", mirror_key(&m)))).is_some(), "in the dock");
    assert!(!s.view.read_with(&s.vcx, |w, _| w.unsaved()));

    // A Qt file's Lace layout survives a save here.
    let mut qt = file.clone();
    qt["panels"]["layouts"][0]["panels"]["layout"] = json!({"lace": "qt"});
    qt["panels"]["layouts"][0]["panels"].as_object_mut().unwrap().remove(DOCK_KEY);
    let qt_path = dir.join("qt.json");
    std::fs::write(&qt_path, serde_json::to_string(&qt).unwrap()).unwrap();
    s.view.update(&mut s.vcx, |w, cx| w.open_path(&qt_path, cx)).unwrap();
    s.vcx.run_until_parked();
    s.view.update(&mut s.vcx, |w, cx| w.save_to(&qt_path, cx)).unwrap();
    let back: J = serde_json::from_str(&std::fs::read_to_string(&qt_path).unwrap()).unwrap();
    assert_eq!(back["panels"]["layouts"][0]["panels"]["layout"], json!({"lace": "qt"}));
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui_kit::test]
fn extension_controls_fallback_and_action_press_work_end_to_end(cx: &mut TestAppContext) {
    use std::sync::Arc;
    use weave_control::{Control, native::NativeSession};
    use weave_core::declaration::Declaration;
    use weave_core::kernels::{Catalog, Entry};
    use weave_core::node::{Hooks, Kernel, KernelError, KernelOutput, Ui};
    use weave_core::value::{Value, ValueMap};
    use weave_gpui::weave_gpui_ext::{ControlRenderer, ExtensionRegistry, FieldCtx};
    use weave_view::Local;
    use weave_view::field_menu::FieldCommand;

    struct AcmeHooks;
    impl Hooks for AcmeHooks {
        fn on_action(&self, name: &str, ui: &mut Ui) -> Result<(), KernelError> {
            if name == "fire" {
                ui.display("fired", Value::str("clicked"));
            }
            Ok(())
        }
    }

    struct AcmeNode;
    impl Kernel for AcmeNode {
        fn compute(
            &mut self,
            _inputs: &ValueMap,
            _ctx: &mut weave_core::node::Context,
        ) -> Result<KernelOutput, KernelError> {
            Ok(KernelOutput::Nothing)
        }

        fn hooks(&self) -> Option<Arc<dyn Hooks>> {
            Some(Arc::new(AcmeHooks))
        }
    }

    let raw_decl = json!({
        "format": weave_core::declaration::FORMAT,
        "kind": "acme.ext_node",
        "execution": "native",
        "meta": {"name": "Acme Ext", "class": "AcmeExtNode", "description": "M5 ext test"},
        "controls": [
            {"kind": "x-acme.custom_slider", "name": "gain", "label": "Gain", "role": "INTERNAL", "datatype": "float", "default": 0.25},
            {"kind": "x-unknown.knob", "name": "knob", "label": "Knob", "role": "INTERNAL", "datatype": "any", "default": {"alpha": 1, "tags": ["x"]}},
            {"kind": "action", "name": "fire", "label": "Fire", "role": "ACTION"},
            {"kind": "display", "name": "fired", "label": "Fired", "role": "DISPLAY", "default": "idle"}
        ]
    });
    let decl: Declaration = serde_json::from_value(raw_decl).unwrap();
    let mut catalog = Catalog::builtin();
    catalog.add(Entry::new("acme.ext_node", decl, || Box::new(AcmeNode)));
    let declarations: Vec<Declaration> =
        catalog.kinds().into_iter().map(|k| catalog.get(k).unwrap().declaration.clone()).collect();
    let client = Local {
        control: Control::new().with_drafts(true),
        session: Box::new(NativeSession::new(Arc::new(catalog), declarations)),
    };

    struct SliderExt;
    impl ControlRenderer for SliderExt {
        fn kind(&self) -> &str {
            "x-acme.custom_slider"
        }

        fn build(
            &self,
            ctx: &FieldCtx,
            _window: &mut gpui_kit::Window,
            _cx: &mut gpui_kit::App,
        ) -> gpui_kit::AnyElement {
            use gpui_kit::{ElementId, MouseButton, div, prelude::*, px};
            let host = ctx.host();
            let uid = ctx.uid.clone();
            let name = ctx.field.name.clone().unwrap_or_default();
            let sel_id = format!("ext-slider:{}:{}", ctx.place(), name);
            div()
                .id(ElementId::Name(sel_id.clone().into()))
                .debug_selector(move || sel_id)
                .w(px(90.0))
                .h(px(22.0))
                .child(format!("v={}", ctx.value()))
                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                    host.set_param(&uid, &name, json!(0.85), cx);
                })
                .into_any_element()
        }
    }

    let mut reg = ExtensionRegistry::new();
    reg.register_control(SliderExt);

    cx.update(gpui_kit::init);
    let win: WindowHandle<WeaveWindow> = cx
        .add_window(move |_w, _cx| WeaveWindow::open(Box::new(client)).expect("opens").with_extensions(reg));
    let view = win.root(cx).unwrap();
    let vcx = VisualTestContext::from_window(win.into(), cx);
    vcx.run_until_parked();
    let mut s = Shell { view, vcx };

    let uid = add(&mut s, "acme.ext_node", [40.0, 40.0], json!({}));
    click(&mut s, format!("header:{uid}"));

    // Custom ControlRenderer renders on node and inspector, edits param, and supports undo + field menu.
    assert!(s.vcx.debug_bounds("ext-slider:node:gain").is_some());
    assert!(s.vcx.debug_bounds("ext-slider:inspector:Inspector:gain").is_some());
    click(&mut s, "ext-slider:node:gain".into());
    assert_eq!(param(&mut s, &uid, "gain"), json!(0.85));
    act(&mut s, actions::UNDO);
    assert_eq!(param(&mut s, &uid, "gain"), json!(0.25));

    // Field menu Reset & Copy/Paste on registered x-* control.
    s.view.update(&mut s.vcx, |w, cx| {
        let f = w.canvas.form(&uid).unwrap().get("gain").unwrap().clone();
        w.edit_field(&uid, &f, json!(0.6), cx);
    });
    s.vcx.run_until_parked();
    assert_eq!(param(&mut s, &uid, "gain"), json!(0.6));
    let command = MenuCommand::Field { uid: uid.clone(), name: "gain".into(), command: FieldCommand::Reset };
    menu_command(&mut s, command);
    s.vcx.run_until_parked();
    assert_eq!(param(&mut s, &uid, "gain"), json!(0.25));

    // Unregistered x-unknown.knob renders read-only opaque fallback in node & inspector, and is read-only in menu_field.
    assert!(s.vcx.debug_bounds(leak(format!("node-field:{uid}:knob:opaque"))).is_some());
    assert!(s.vcx.debug_bounds("field:knob:opaque").is_some());
    let knob_enabled = s
        .view
        .read_with(&s.vcx, |w, _| menu_field(&w.canvas, w.extensions(), &uid, "knob").unwrap().0.enabled);
    assert!(!knob_enabled, "unregistered opaque control must be read-only in field menu");

    // Action button sends `"action"` (not `"name"`) to `node.press`.
    click(&mut s, "field:fire:press".into());
    let desc = call(&mut s, "node.describe", json!({"uid": uid}));
    assert_eq!(desc["displays"]["fired"], json!("clicked"));

    // Save graph and reopen in a window with empty ExtensionRegistry: renders *:opaque safely and preserves values.
    let saved_text = call(&mut s, "session.save", json!({}))["text"].as_str().unwrap().to_string();
    let mut catalog2 = Catalog::builtin();
    let decl2: Declaration = serde_json::from_value(json!({
        "format": weave_core::declaration::FORMAT,
        "kind": "acme.ext_node",
        "execution": "native",
        "meta": {"name": "Acme Ext", "class": "AcmeExtNode", "description": "M5 ext test"},
        "controls": [
            {"kind": "x-acme.custom_slider", "name": "gain", "label": "Gain", "role": "INTERNAL", "datatype": "float", "default": 0.25},
            {"kind": "x-unknown.knob", "name": "knob", "label": "Knob", "role": "INTERNAL", "datatype": "any", "default": {"alpha": 1, "tags": ["x"]}}
        ]
    })).unwrap();
    catalog2.add(Entry::new("acme.ext_node", decl2, || Box::new(AcmeNode)));
    let decls2: Vec<Declaration> =
        catalog2.kinds().into_iter().map(|k| catalog2.get(k).unwrap().declaration.clone()).collect();
    let mut client2 = Local {
        control: Control::new().with_drafts(true),
        session: Box::new(NativeSession::new(Arc::new(catalog2), decls2)),
    };
    client2.call("session.load", json!({"text": saved_text})).unwrap();
    let mut s2 = open(cx, Box::new(client2));
    assert!(s2.vcx.debug_bounds(leak(format!("node-field:{uid}:gain:opaque"))).is_some());
    assert_eq!(param(&mut s2, &uid, "gain"), json!(0.25));
    assert_eq!(param(&mut s2, &uid, "knob"), json!({"alpha": 1, "tags": ["x"]}));
    let saved_again = call(&mut s2, "session.save", json!({}))["text"].as_str().unwrap().to_string();
    assert!(saved_again.contains("\"alpha\""));
}

#[gpui_kit::test]
fn extension_body_renderer_below_form_and_full_size_and_render_nodes(cx: &mut TestAppContext) {
    use weave_gpui::weave_gpui_ext::{BodyCtx, BodyPlacement, BodyRenderer, ExtensionRegistry};

    struct CustomBody {
        kind: String,
        placement: BodyPlacement,
        height: f64,
    }
    impl BodyRenderer for CustomBody {
        fn node_kind(&self) -> &str {
            &self.kind
        }

        fn placement(&self) -> BodyPlacement {
            self.placement
        }

        fn preferred_height(&self, _node: &weave_view::NodeView) -> f64 {
            self.height
        }

        fn build(
            &self,
            ctx: &BodyCtx,
            _window: &mut gpui_kit::Window,
            _cx: &mut gpui_kit::App,
        ) -> gpui_kit::AnyElement {
            use gpui_kit::{div, prelude::*, px};
            div()
                .debug_selector(|| format!("custom-body-inner:{}", ctx.node.uid))
                .h(px(self.height as f32))
                .child(format!("custom:{}", ctx.node.title))
                .into_any_element()
        }
    }

    // 1. BelowForm adds height below existing form fields.
    let mut s_plain = open(cx, Box::new(Local::native()));
    let c_plain = add(&mut s_plain, "weave.math.arithmetic", [40.0, 40.0], json!({}));
    let (plain_h, node_kind) = s_plain.view.read_with(&s_plain.vcx, |w, _| {
        (w.canvas.layout.node(&c_plain).unwrap().rect.h, w.canvas.graph.nodes[&c_plain].kind.clone())
    });

    let mut reg = ExtensionRegistry::new();
    reg.register_body(CustomBody {
        kind: node_kind.clone(),
        placement: BodyPlacement::BelowForm,
        height: 48.0,
    });
    let mut s = open(cx, Box::new(Local::native()));
    s.view.update(&mut s.vcx, |w, _| w.set_extensions(reg));
    let c = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({}));
    click(&mut s, format!("header:{c}"));
    let below_h = s.view.read_with(&s.vcx, |w, _| w.canvas.layout.node(&c).unwrap().rect.h);
    assert!((below_h - (plain_h + 48.0)).abs() < 1e-6, "BelowForm expands height: {plain_h} -> {below_h}");
    assert!(s.vcx.debug_bounds(leak(format!("node-field:{c}:B:input"))).is_some(), "form fields kept");
    assert!(s.vcx.debug_bounds(leak(format!("node-body:{c}"))).is_some());
    assert!(s.vcx.debug_bounds("node-body").is_some(), "inspector also renders BodyRenderer");

    // 2. Full replaces the node's form rows.
    let mut reg_full = ExtensionRegistry::new();
    reg_full.register_body(CustomBody { kind: node_kind, placement: BodyPlacement::Full, height: 72.0 });
    s.view.update(&mut s.vcx, |w, _| w.set_extensions(reg_full));
    refresh(&mut s);
    assert!(s.vcx.debug_bounds(leak(format!("node-body:{c}"))).is_some());
    assert!(s.vcx.debug_bounds(leak(format!("node-field:{c}:B:input"))).is_none(), "Full replaces form");
}

#[gpui_kit::test]
fn extension_dock_panels_open_toggle_in_menu_and_hide_on_close(cx: &mut TestAppContext) {
    use weave_gpui::weave_gpui_ext::{DockCtx, DockExtension, DockSide, ExtensionRegistry};

    struct TestDock {
        id: &'static str,
        title: &'static str,
        side: DockSide,
        open: bool,
    }
    impl DockExtension for TestDock {
        fn id(&self) -> &str {
            self.id
        }

        fn title(&self) -> &str {
            self.title
        }

        fn placement(&self) -> DockSide {
            self.side
        }

        fn default_open(&self) -> bool {
            self.open
        }

        fn build(
            &self,
            ctx: &DockCtx,
            _window: &mut gpui_kit::Window,
            _cx: &mut gpui_kit::App,
        ) -> gpui_kit::AnyElement {
            use gpui_kit::{div, prelude::*};
            div()
                .debug_selector(|| format!("ext-dock-body:{}", ctx.id))
                .child(format!("panel:{}", self.title))
                .into_any_element()
        }
    }

    let mut reg = ExtensionRegistry::new();
    reg.register_dock(TestDock { id: "acme.monitor", title: "Monitor", side: DockSide::Right, open: true })
        .register_dock(TestDock {
            id: "acme.bottom",
            title: "Bottom Log",
            side: DockSide::Bottom,
            open: false,
        });

    cx.update(gpui_kit::init);
    cx.update(weave_gpui::bind_keys);
    let win: WindowHandle<WeaveWindow> = cx.add_window(move |_w, _cx| {
        WeaveWindow::open(Box::new(Local::native())).expect("opens").with_extensions(reg)
    });
    let view = win.root(cx).unwrap();
    let vcx = VisualTestContext::from_window(win.into(), cx);
    vcx.run_until_parked();
    let mut s = Shell { view, vcx };

    assert!(s.vcx.debug_bounds("ext-panel:acme.monitor").is_some());
    assert!(s.vcx.debug_bounds("ext-dock-body:acme.monitor").is_some());
    assert!(s.vcx.debug_bounds("ext-panel:acme.bottom").is_none());

    // Toggle via Layouts -> Dock Panels menu.
    let canvas_b = s.vcx.debug_bounds("canvas").unwrap();
    let empty =
        gpui_kit::point(canvas_b.origin.x + gpui_kit::px(200.0), canvas_b.origin.y + gpui_kit::px(200.0));
    right_click(&mut s, empty);
    choose(&mut s, "menu:layouts");
    choose(&mut s, "menu:dock-panels");
    assert!(s.vcx.debug_bounds("menu:ext-panel:acme.monitor").is_some());
    assert!(s.vcx.debug_bounds("menu:ext-panel:acme.bottom").is_some());
    choose(&mut s, "menu:ext-panel:acme.bottom");
    assert!(s.vcx.debug_bounds("ext-panel:acme.bottom").is_some());

    // Closing an extension panel via dock close hides it without unregistering.
    let ext_ent = s.view.read_with(&s.vcx, |w, _| w.docks.ext_panel_entity("acme.monitor")).unwrap();
    let dock = s.view.read_with(&s.vcx, |w, _| w.docks.dock().cloned()).unwrap();
    s.vcx.update(|window, cx| dock.update(cx, |a, cx| a.remove_panel(ext_ent, window, cx)));
    s.vcx.run_until_parked();
    assert!(s.vcx.debug_bounds("ext-panel:acme.monitor").is_none());
    assert!(s.view.read_with(&s.vcx, |w, _| w.extensions().has_dock_extension("acme.monitor")));
}

/// Extension panels stand by their rank, whatever their ids say and whichever
/// was opened first.
#[gpui_kit::test]
fn extension_panels_stand_in_the_order_of_their_ranks(cx: &mut TestAppContext) {
    use weave_gpui::weave_gpui_ext::{DockCtx, DockExtension, ExtensionRegistry};

    struct Ranked(&'static str, u32, bool);
    impl DockExtension for Ranked {
        fn id(&self) -> &str {
            self.0
        }

        fn title(&self) -> &str {
            self.0
        }

        fn default_open(&self) -> bool {
            self.2
        }

        fn icon(&self) -> Option<&'static str> {
            Some("messages")
        }

        fn rank(&self) -> u32 {
            self.1
        }

        fn build(
            &self,
            _ctx: &DockCtx,
            _window: &mut gpui_kit::Window,
            _cx: &mut gpui_kit::App,
        ) -> gpui_kit::AnyElement {
            use gpui_kit::{div, prelude::*};
            div().into_any_element()
        }
    }

    let set = || {
        let mut reg = ExtensionRegistry::new();
        reg.register_dock(Ranked("x.a", 3, true))
            .register_dock(Ranked("x.b", 1, true))
            .register_dock(Ranked("x.c", 2, false));
        reg
    };
    let reg = set();
    cx.update(gpui_kit::init);
    let win: WindowHandle<WeaveWindow> = cx.add_window(move |_w, _cx| {
        WeaveWindow::open(Box::new(Local::native())).expect("opens").with_extensions(reg)
    });
    let view = win.root(cx).unwrap();
    let vcx = VisualTestContext::from_window(win.into(), cx);
    vcx.run_until_parked();
    let mut s = Shell { view, vcx };
    let order = |s: &Shell| {
        let dock = s.view.read_with(&s.vcx, |w, cx| w.docks.dock_state(cx)).to_string();
        let mut found: Vec<(usize, &str)> = ["x.a", "x.b", "x.c"]
            .iter()
            .filter_map(|id| Some((dock.find(&format!("ext:{id}"))?, *id)))
            .collect();
        found.sort();
        found.into_iter().map(|(_, id)| id).collect::<Vec<_>>()
    };
    assert_eq!(order(&s), ["x.b", "x.a"]);

    s.view.update(&mut s.vcx, |w, cx| w.docks.toggle_ext_panel(&set(), "x.c", cx));
    s.vcx.run_until_parked();
    assert_eq!(order(&s), ["x.b", "x.c", "x.a"], "the one opened last is between them");
    let c = s.view.read_with(&s.vcx, |w, _| w.docks.ext_panel_entity("x.c")).unwrap();
    let icon = s.vcx.update(|_, cx| lace_gpui::dock_icons::tab_icon(c.entity_id().into(), cx));
    assert!(icon.is_some(), "its own icon is on its tab");
}

#[gpui_kit::test]
fn live_slow_task_polling_updates_progress_and_status_mid_compute(cx: &mut TestAppContext) {
    use weave_view::form::PROGRESS_STEPS;
    let mut s = open(cx, Box::new(Local::native()));
    let uid = add(&mut s, "weave.demo.slow", [40.0, 40.0], json!({"duration_s": 0.45}));
    click(&mut s, format!("header:{uid}"));

    let mut saw_intermediate_progress = false;
    let mut saw_running_status = false;
    let mut intermediate_renders = 0usize;
    let initial_renders = s.view.read_with(&s.vcx, |w, _| w.renders);

    for _ in 0..80 {
        s.view.update(&mut s.vcx, |w, cx| w.poll_canvas(cx));
        s.vcx.run_until_parked();
        let (state, dirty, prog, form_prog, status_text, renders) = s.view.read_with(&s.vcx, |w, _| {
            let n = w.canvas.graph.nodes.get(&uid).unwrap();
            let f = w.canvas.form(&uid).unwrap();
            let fp = f.get("progress").unwrap().value.as_i64().unwrap_or(0);
            let st = f.get("status_text").unwrap().value.as_str().unwrap_or("").to_string();
            (n.state.clone(), n.dirty, n.progress, fp, st, w.renders)
        });
        if state == "COMPUTING" {
            if prog.is_some_and(|p| p > 0 && p < 100) && form_prog > 0 && form_prog < PROGRESS_STEPS {
                saw_intermediate_progress = true;
                intermediate_renders = renders;
            }
            if status_text.contains("Running") {
                saw_running_status = true;
            }
        } else if !dirty && state == "NORMAL" && saw_intermediate_progress {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }

    assert!(saw_intermediate_progress, "expected intermediate 1..99 progress while COMPUTING");
    assert!(saw_running_status, "expected 'Running' status_text readout while COMPUTING");
    assert!(intermediate_renders > initial_renders, "expected window renders to advance mid-compute");

    // Settle to completion.
    poll_until_clean(&mut s, &[&uid]);
    let (final_prog, final_form_prog, final_status) = s.view.read_with(&s.vcx, |w, _| {
        let n = w.canvas.graph.nodes.get(&uid).unwrap();
        let f = w.canvas.form(&uid).unwrap();
        (
            n.progress,
            f.get("progress").unwrap().value.as_i64().unwrap_or(0),
            f.get("status_text").unwrap().value.as_str().unwrap_or("").to_string(),
        )
    });
    assert_eq!(final_prog, Some(100));
    assert_eq!(final_form_prog, PROGRESS_STEPS);
    assert!(final_status.contains("Done in"), "got {final_status:?}");
    assert!(s.vcx.debug_bounds("field:progress:progress").is_some());
}

#[gpui_kit::test]
fn wired_extension_control_reports_disabled_in_both_node_and_inspector(cx: &mut TestAppContext) {
    use std::sync::Arc;
    use weave_control::{Control, native::NativeSession};
    use weave_core::declaration::Declaration;
    use weave_core::kernels::{Catalog, Entry};
    use weave_core::node::{Kernel, KernelError, KernelOutput};
    use weave_core::value::ValueMap;
    use weave_gpui::weave_gpui_ext::{ControlRenderer, ExtensionRegistry, FieldCtx};
    use weave_view::Local;

    struct BiNode;
    impl Kernel for BiNode {
        fn compute(
            &mut self,
            _inputs: &ValueMap,
            _ctx: &mut weave_core::node::Context,
        ) -> Result<KernelOutput, KernelError> {
            Ok(KernelOutput::Nothing)
        }
    }

    let raw_decl = json!({
        "format": weave_core::declaration::FORMAT,
        "kind": "acme.bi_node",
        "execution": "native",
        "meta": {"name": "Bi Node", "class": "BiNode", "description": "Wired control test"},
        "ports": {"inputs": [{"name": "x_bi", "type": "float"}]},
        "controls": [
            {"kind": "x-acme.bi_slider", "name": "x_bi", "label": "X Bi", "role": "BIDIRECTIONAL", "datatype": "float", "default": 1.0}
        ]
    });
    let decl: Declaration = serde_json::from_value(raw_decl).unwrap();
    let mut catalog = Catalog::builtin();
    catalog.add(Entry::new("acme.bi_node", decl, || Box::new(BiNode)));
    let decls: Vec<Declaration> =
        catalog.kinds().into_iter().map(|k| catalog.get(k).unwrap().declaration.clone()).collect();
    let client = Local {
        control: Control::new().with_drafts(true),
        session: Box::new(NativeSession::new(Arc::new(catalog), decls)),
    };

    struct BiSlider;
    impl ControlRenderer for BiSlider {
        fn kind(&self) -> &str {
            "x-acme.bi_slider"
        }

        fn build(
            &self,
            ctx: &FieldCtx,
            _window: &mut gpui_kit::Window,
            _cx: &mut gpui_kit::App,
        ) -> gpui_kit::AnyElement {
            use gpui_kit::{div, prelude::*, px};
            let sel_id = format!("bi:{}:enabled={}", ctx.place(), ctx.enabled());
            div()
                .debug_selector(move || sel_id)
                .w(px(60.0))
                .h(px(20.0))
                .child(format!("{}", ctx.enabled()))
                .into_any_element()
        }
    }

    let mut reg = ExtensionRegistry::new();
    reg.register_control(BiSlider);

    cx.update(gpui_kit::init);
    let win: WindowHandle<WeaveWindow> = cx
        .add_window(move |_w, _cx| WeaveWindow::open(Box::new(client)).expect("opens").with_extensions(reg));
    let view = win.root(cx).unwrap();
    let vcx = VisualTestContext::from_window(win.into(), cx);
    vcx.run_until_parked();
    let mut s = Shell { view, vcx };

    let src = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({}));
    let dst = add(&mut s, "acme.bi_node", [320.0, 40.0], json!({}));
    click(&mut s, format!("header:{dst}"));

    assert!(s.vcx.debug_bounds("bi:node:enabled=true").is_some());
    assert!(s.vcx.debug_bounds("bi:inspector:Inspector:enabled=true").is_some());

    call(&mut s, "wire.connect", json!({"src": src, "output": "result", "dst": dst, "input": "x_bi"}));
    refresh(&mut s);

    assert!(s.vcx.debug_bounds("bi:node:enabled=false").is_some(), "canvas node must disable wired x-*");
    assert!(
        s.vcx.debug_bounds("bi:inspector:Inspector:enabled=false").is_some(),
        "inspector must disable wired x-*"
    );
    assert!(s.vcx.debug_bounds("bi:node:enabled=true").is_none());
    assert!(s.vcx.debug_bounds("bi:inspector:Inspector:enabled=true").is_none());
}

#[gpui_kit::test]
fn extension_body_renderer_full_default_height_stays_inside_node_box(cx: &mut TestAppContext) {
    use weave_gpui::weave_gpui_ext::{BodyCtx, BodyPlacement, BodyRenderer, ExtensionRegistry};

    struct DefaultHeightBody;
    impl BodyRenderer for DefaultHeightBody {
        fn node_kind(&self) -> &str {
            "Constant"
        }

        fn placement(&self) -> BodyPlacement {
            BodyPlacement::Full
        }

        fn build(
            &self,
            ctx: &BodyCtx,
            _window: &mut gpui_kit::Window,
            _cx: &mut gpui_kit::App,
        ) -> gpui_kit::AnyElement {
            use gpui_kit::{div, prelude::*, px};
            div()
                .debug_selector(|| format!("default-body-inner:{}", ctx.node.uid))
                .h(px(40.0))
                .child("default height body")
                .into_any_element()
        }
    }

    let mut reg = ExtensionRegistry::new();
    reg.register_body(DefaultHeightBody);

    cx.update(gpui_kit::init);
    let win: WindowHandle<WeaveWindow> = cx.add_window(move |_w, _cx| {
        WeaveWindow::open(Box::new(Local::native())).expect("opens").with_extensions(reg)
    });
    let view = win.root(cx).unwrap();
    let vcx = VisualTestContext::from_window(win.into(), cx);
    vcx.run_until_parked();
    let mut s = Shell { view, vcx };

    let uid = add(&mut s, "weave.core.constant", [60.0, 80.0], json!({}));
    let node_b = s.vcx.debug_bounds(leak(format!("node:{uid}"))).expect("node bounds");
    let body_b = s.vcx.debug_bounds(leak(format!("node-body:{uid}"))).expect("body bounds");

    assert!(body_b.origin.x >= node_b.origin.x, "body left inside node: {body_b:?} vs {node_b:?}");
    assert!(body_b.origin.y >= node_b.origin.y, "body top inside node: {body_b:?} vs {node_b:?}");
    assert!(
        body_b.origin.x + body_b.size.width <= node_b.origin.x + node_b.size.width,
        "body right inside node: {body_b:?} vs {node_b:?}"
    );
    assert!(
        body_b.origin.y + body_b.size.height <= node_b.origin.y + node_b.size.height,
        "body bottom inside node: {body_b:?} vs {node_b:?}"
    );
}

#[gpui_kit::test]
fn extension_dock_panels_restore_after_close_via_apply_layout(cx: &mut TestAppContext) {
    use weave_gpui::weave_gpui_ext::{DockCtx, DockExtension, DockSide, ExtensionRegistry};

    struct LayoutDock;
    impl DockExtension for LayoutDock {
        fn id(&self) -> &str {
            "acme.monitor"
        }

        fn title(&self) -> &str {
            "Monitor"
        }

        fn placement(&self) -> DockSide {
            DockSide::Right
        }

        fn default_open(&self) -> bool {
            true
        }

        fn build(
            &self,
            ctx: &DockCtx,
            _window: &mut gpui_kit::Window,
            _cx: &mut gpui_kit::App,
        ) -> gpui_kit::AnyElement {
            use gpui_kit::{div, prelude::*};
            div().debug_selector(|| format!("ext-dock-body:{}", ctx.id)).child("monitor").into_any_element()
        }
    }

    let mut reg = ExtensionRegistry::new();
    reg.register_dock(LayoutDock);

    cx.update(gpui_kit::init);
    cx.update(weave_gpui::bind_keys);
    let win: WindowHandle<WeaveWindow> = cx.add_window(move |_w, _cx| {
        WeaveWindow::open(Box::new(Local::native())).expect("opens").with_extensions(reg)
    });
    let view = win.root(cx).unwrap();
    let vcx = VisualTestContext::from_window(win.into(), cx);
    vcx.run_until_parked();
    let mut s = Shell { view, vcx };

    assert!(s.vcx.debug_bounds("ext-panel:acme.monitor").is_some());
    let open_layout =
        s.view.update(&mut s.vcx, |w, cx| w.docks.add_layout(&mut w.panels, &mut w.file, cx)).unwrap();

    // Toggle closed and verify hidden from dock, then save a closed layout too.
    menu_command(&mut s, MenuCommand::Panel(menu::PanelCommand::ToggleExt("acme.monitor".into())));
    s.vcx.run_until_parked();
    assert!(s.vcx.debug_bounds("ext-panel:acme.monitor").is_none());
    let closed_layout =
        s.view.update(&mut s.vcx, |w, cx| w.docks.add_layout(&mut w.panels, &mut w.file, cx)).unwrap();

    // Applying the open layout restores the previously closed extension panel.
    assert!(s.view.update(&mut s.vcx, |w, cx| apply_layout(w, &open_layout, cx)));
    s.vcx.run_until_parked();
    assert!(
        s.vcx.debug_bounds("ext-panel:acme.monitor").is_some(),
        "apply_layout must restore closed DockExtension"
    );
    assert!(s.vcx.debug_bounds("ext-dock-body:acme.monitor").is_some());

    // Applying the closed layout hides the extension panel again.
    assert!(s.view.update(&mut s.vcx, |w, cx| apply_layout(w, &closed_layout, cx)));
    s.vcx.run_until_parked();
    assert!(
        s.vcx.debug_bounds("ext-panel:acme.monitor").is_none(),
        "apply_layout must close DockExtension absent from saved layout"
    );
}

#[gpui_kit::test]
fn mixed_display_and_progress_kernel_rerun_updates_form_in_window(cx: &mut TestAppContext) {
    use std::sync::Arc;
    use weave_control::{Control, native::NativeSession};
    use weave_core::declaration::Declaration;
    use weave_core::kernels::{Catalog, Entry};
    use weave_core::node::{Kernel, KernelError, KernelOutput};
    use weave_core::value::{Value, ValueMap};
    use weave_view::Local;
    use weave_view::form::PROGRESS_STEPS;

    struct MixedProgressNode;
    impl Kernel for MixedProgressNode {
        fn compute(
            &mut self,
            inputs: &ValueMap,
            ctx: &mut weave_core::node::Context,
        ) -> Result<KernelOutput, KernelError> {
            let mode = match inputs.get("mode") {
                Some(Value::Float(f)) => *f as i32,
                Some(Value::Int(i)) => *i as i32,
                _ => 1,
            };
            match mode {
                1 => {
                    ctx.display("progress", Value::Float(0.8));
                }
                2 => {
                    ctx.progress(25);
                    std::thread::sleep(std::time::Duration::from_millis(350));
                    ctx.progress(100);
                }
                3 => {
                    ctx.display("progress", Value::Float(0.0));
                }
                _ => {}
            }
            Ok(KernelOutput::Nothing)
        }
    }

    let decl: Declaration = serde_json::from_value(json!({
        "format": weave_core::declaration::FORMAT,
        "kind": "acme.mixed_progress",
        "execution": "native",
        "meta": {"name": "Mixed Progress", "class": "MixedProgressNode", "description": "Progress rerun test"},
        "controls": [
            {"kind": "float", "name": "mode", "label": "Mode", "role": "INTERNAL", "datatype": "float", "default": 1.0},
            {"kind": "progress", "name": "progress", "label": "Progress", "role": "DISPLAY", "default": 0.0}
        ]
    }))
    .unwrap();
    let mut catalog = Catalog::builtin();
    catalog.add(Entry::new("acme.mixed_progress", decl, || Box::new(MixedProgressNode)));
    let decls: Vec<Declaration> =
        catalog.kinds().into_iter().map(|k| catalog.get(k).unwrap().declaration.clone()).collect();
    let client = Local {
        control: Control::new().with_drafts(true),
        session: Box::new(NativeSession::new(Arc::new(catalog), decls)),
    };

    let mut s = open(cx, Box::new(client));
    let uid = add(&mut s, "acme.mixed_progress", [40.0, 40.0], json!({"mode": 1.0}));
    poll_until_clean(&mut s, &[&uid]);
    let run1_form = s.view.read_with(&s.vcx, |w, _| {
        w.canvas.form(&uid).unwrap().get("progress").unwrap().value.as_i64().unwrap()
    });
    assert_eq!(run1_form, 800, "Run 1 ctx.display(0.8) -> 800");

    call(&mut s, "param.set", json!({"uid": uid, "name": "mode", "value": 2.0}));
    refresh(&mut s);
    let mut saw_250 = false;
    for _ in 0..80 {
        s.view.update(&mut s.vcx, |w, cx| w.poll_canvas(cx));
        s.vcx.run_until_parked();
        let (dirty, state, prog, form_val) = s.view.read_with(&s.vcx, |w, _| {
            let n = &w.canvas.graph.nodes[&uid];
            let fv = w.canvas.form(&uid).unwrap().get("progress").unwrap().value.as_i64().unwrap();
            (n.dirty, n.state.clone(), n.progress, fv)
        });
        if prog == Some(25) && form_val == 250 {
            saw_250 = true;
        }
        if !dirty && state == "NORMAL" && form_val == PROGRESS_STEPS {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    assert!(saw_250, "Run 2 ctx.progress(25) must reach form_val=250 without Run 1 display shadowing");
    let run2_final = s.view.read_with(&s.vcx, |w, _| {
        w.canvas.form(&uid).unwrap().get("progress").unwrap().value.as_i64().unwrap()
    });
    assert_eq!(run2_final, PROGRESS_STEPS);

    call(&mut s, "param.set", json!({"uid": uid, "name": "mode", "value": 3.0}));
    refresh(&mut s);
    poll_until_clean(&mut s, &[&uid]);
    let run3_form = s.view.read_with(&s.vcx, |w, _| {
        w.canvas.form(&uid).unwrap().get("progress").unwrap().value.as_i64().unwrap()
    });
    assert_eq!(run3_form, 0, "Run 3 explicit ctx.display(0.0) must win over stale progress=100");
}

/// V6's group header and what goes with it: the state slider sets every
/// member, the minimize circle steps full, ports collapsed, minimized and
/// back; the menu offers Group only with more than the one group, set off
/// from Delete; the inspector shows the group, and it mirrors to a panel.
#[gpui_kit::test]
fn a_groups_header_menu_inspector_and_mirror(cx: &mut TestAppContext) {
    use weave_view::panels::mirror_key;
    let mut s = open(cx, Box::new(Local::native()));
    cx.update(weave_gpui::bind_keys);
    let a = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({}));
    let b = add(&mut s, "weave.math.arithmetic", [40.0, 260.0], json!({}));
    let loose = add(&mut s, "weave.math.arithmetic", [900.0, 600.0], json!({}));
    s.view.update(&mut s.vcx, |w, _| {
        w.canvas.selection.clear();
        w.canvas.selection.insert(a.clone());
        w.canvas.selection.insert(b.clone());
    });
    menu_command(&mut s, MenuCommand::Action(GROUP));
    refresh(&mut s);
    let spec =
        |s: &mut Shell| s.view.read_with(&s.vcx, |w, _| w.canvas.graph.groups.first().cloned().unwrap());
    let g = spec(&mut s)["uuid"].as_str().unwrap().to_string();
    let state =
        |s: &mut Shell, u: &str| s.view.read_with(&s.vcx, |w, _| w.canvas.graph.nodes[u].state.clone());

    // No captions, so no pane lines; the header has its three controls.
    assert!(s.vcx.debug_bounds(leak(format!("caption:{a}"))).is_none());
    for c in ["group-configure", "state", "minimize"] {
        assert!(s.vcx.debug_bounds(leak(format!("{c}:{g}"))).is_some(), "{c} in the header");
    }

    // The slider: every member on, one step.
    click(&mut s, format!("state:{g}"));
    assert_eq!((state(&mut s, &a), state(&mut s, &b)), ("PASSTHROUGH".into(), "PASSTHROUGH".into()));
    click(&mut s, format!("state:{g}"));
    assert_eq!(state(&mut s, &b), "DISABLED");
    menu_command(&mut s, MenuCommand::Action(weave_view::actions::UNDO));
    refresh(&mut s);
    assert_eq!(
        (state(&mut s, &a), state(&mut s, &b)),
        ("PASSTHROUGH".into(), "PASSTHROUGH".into()),
        "one undo step"
    );
    click(&mut s, format!("state:{g}"));
    click(&mut s, format!("state:{g}"));
    assert_eq!(state(&mut s, &a), "NORMAL", "and round again");

    // Minimize: ports collapsed (half filled), minimized, full.
    click(&mut s, format!("minimize:{g}"));
    assert_eq!(spec(&mut s)["ports_collapsed"], json!(true));
    assert_eq!(spec(&mut s)["minimized"], json!(false));
    assert!(s.vcx.debug_bounds(leak(format!("minimize-half:{g}"))).is_some(), "half in the minimized colour");
    assert!(s.vcx.debug_bounds(leak(format!("pane:{a}"))).is_some(), "the body still shows");
    click(&mut s, format!("minimize:{g}"));
    assert_eq!(spec(&mut s)["minimized"], json!(true));
    assert!(s.vcx.debug_bounds(leak(format!("pane:{a}"))).is_none(), "minimized: no panes");
    click(&mut s, format!("minimize:{g}"));
    let now = spec(&mut s);
    assert_eq!(
        (now["minimized"].clone(), now.get("ports_collapsed").cloned()),
        (json!(false), None),
        "full again: {now}"
    );

    // The group alone: no Group in its menu; Ungroup set off from Delete.
    s.view.update(&mut s.vcx, |w, _| w.canvas.selection.clear());
    let title = center(&mut s, format!("group-title:{g}"));
    right_click(&mut s, title);
    assert!(
        s.vcx.debug_bounds(leak(format!("menu:{}", weave_view::actions::GROUP))).is_none(),
        "nothing to group with"
    );
    let rows: Vec<String> = s.view.read_with(&s.vcx, |w, _| {
        MenuSnapshot::of(w)
            .rows(w.menus.menu().expect("a menu"))
            .iter()
            .map(|r| r.entry().map_or_else(|| "separator".to_string(), |e| e.selector.clone()))
            .collect()
    });
    let delete = rows.iter().position(|r| r == &format!("menu:{}", weave_view::actions::DELETE)).unwrap();
    assert_eq!(rows[delete + 1], "separator", "{rows:?}");
    assert!(s.vcx.debug_bounds(leak(format!("menu:{}", weave_view::actions::UNGROUP))).is_some());

    // ...and the inspector shows the group: its title, its members' forms.
    s.vcx.simulate_keystrokes("escape");
    s.vcx.run_until_parked();
    let title_text = s.view.read_with(&s.vcx, |w, _| {
        DockHost::panel_target(&w.canvas, &w.panels, weave_gpui::dock::FIRST_INSPECTOR)
    });
    assert_eq!(title_text.as_deref(), Some(g.as_str()));
    assert!(s.vcx.debug_bounds(leak(format!("group-pane:{a}"))).is_some(), "{a}'s form in the inspector");
    assert!(s.vcx.debug_bounds(leak(format!("{a}/field:B"))).is_some());
    // The lock keeps it on the group.
    click(&mut s, "pin".into());
    s.view.update(&mut s.vcx, |w, _| w.canvas.selection.clear());
    refresh(&mut s);
    assert!(s.vcx.debug_bounds(leak(format!("group-pane:{b}"))).is_some(), "locked: still the group");
    click(&mut s, "pin".into());

    // With a loose node too, Group is offered.
    s.view.update(&mut s.vcx, |w, _| {
        w.canvas.selection.extend([a.clone(), b.clone(), loose.clone()]);
    });
    let title = center(&mut s, format!("group-title:{g}"));
    right_click(&mut s, title);
    assert!(
        s.vcx.debug_bounds(leak(format!("menu:{}", weave_view::actions::GROUP))).is_some(),
        "a group and a node"
    );
    s.vcx.simulate_keystrokes("escape");
    s.vcx.run_until_parked();

    // Mirror Group in Panel.
    s.view.update(&mut s.vcx, |w, _| w.canvas.selection.clear());
    let title = center(&mut s, format!("group-title:{g}"));
    right_click(&mut s, title);
    click(&mut s, "menu:mirror".into());
    assert!(s.view.read_with(&s.vcx, |w, _| w.panels.has_mirror(&g)), "the group's own panel");
    let pane = format!("{}/group-pane:{a}", mirror_key(&g));
    assert!(s.vcx.debug_bounds(leak(pane)).is_some(), "the mirror shows the group");
}

/// A group takes the members' majority colour (the first's on a tie) and
/// its own Set Header Color without touching theirs; a failed member tints
/// it and puts the error under it while its slider still cycles; a double-
/// click on its title edits it, on the bare header does nothing; the
/// inspector shows a node's state.
#[gpui_kit::test]
fn a_groups_colour_error_title_and_panel_state(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    let a = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({}));
    let b = add(&mut s, "weave.math.arithmetic", [40.0, 260.0], json!({}));
    let c = add(&mut s, "weave.math.arithmetic", [320.0, 40.0], json!({}));
    let d = add(&mut s, "weave.math.arithmetic", [900.0, 600.0], json!({}));
    let paint = |s: &mut Shell, us: &[&String], color: i64| {
        s.view.update(&mut s.vcx, |w, _| {
            w.canvas.selection.clear();
            w.canvas.selection.extend(us.iter().map(|u| (*u).clone()));
            w.canvas.set_color(Some(color)).unwrap();
        });
    };
    let color = |s: &mut Shell, u: &str| s.view.read_with(&s.vcx, |w, _| w.canvas.graph.nodes[u].color);
    let group_of = |s: &mut Shell, us: &[&String]| {
        s.view.update(&mut s.vcx, |w, _| {
            w.canvas.selection.clear();
            w.canvas.selection.extend(us.iter().map(|u| (*u).clone()));
        });
        menu_command(s, MenuCommand::Action(GROUP));
        refresh(s);
    };
    let spec =
        |s: &mut Shell| s.view.read_with(&s.vcx, |w, _| w.canvas.graph.groups.first().cloned().unwrap());

    // Majority: two of 2 and one 5 make a group of 2.
    paint(&mut s, &[&a, &b], 2);
    paint(&mut s, &[&c], 5);
    group_of(&mut s, &[&a, &b, &c]);
    assert_eq!(spec(&mut s)["header_color_index"], json!(2), "the majority");
    menu_command(&mut s, MenuCommand::Action(weave_view::actions::UNDO));
    refresh(&mut s);
    // A tie: the first node's (graph order).
    paint(&mut s, &[&a], 7);
    group_of(&mut s, &[&a, &c]);
    assert_eq!(spec(&mut s)["header_color_index"], json!(7), "a tie takes the first");
    let g = spec(&mut s)["uuid"].as_str().unwrap().to_string();

    // Set Header Color on the group: its header, not its members'.
    paint(&mut s, &[&a, &c], 4);
    refresh(&mut s);
    assert_eq!(spec(&mut s)["header_color_index"], json!(4));
    assert_eq!((color(&mut s, &a), color(&mut s, &c)), (Some(7), Some(5)), "the members keep theirs");
    assert_eq!(spec(&mut s)["uuid"], json!(g), "the same group");

    // A failed member: the error under the group; the slider still cycles.
    assert!(s.vcx.debug_bounds(leak(format!("error:{g}"))).is_none());
    s.view.update(&mut s.vcx, |w, cx| {
        w.canvas.graph.nodes.get_mut(&a).unwrap().error = Some("boom".into());
        cx.notify();
    });
    s.vcx.run_until_parked();
    assert!(s.vcx.debug_bounds(leak(format!("error:{g}"))).is_some(), "the error under the group");
    let failure = s.view.read_with(&s.vcx, |w, _| w.canvas.group_error(&g)).unwrap();
    assert!(failure.0.ends_with(": boom"), "{failure:?}");
    assert!(!failure.2, "real member error is not upstream");
    assert_eq!(s.view.read_with(&s.vcx, |w, _| w.canvas.group_state(&g)), Some("NORMAL".into()));
    click(&mut s, format!("state:{g}"));
    assert_eq!(
        s.view.read_with(&s.vcx, |w, _| w.canvas.group_state(&g)),
        Some("PASSTHROUGH".into()),
        "it still cycles"
    );

    // The inspector shows the selected node's state under its title.
    s.view.update(&mut s.vcx, |w, _| {
        w.canvas.selection.clear();
        w.canvas.selection.insert(d.clone());
    });
    refresh(&mut s);
    assert!(s.vcx.debug_bounds("panel-state").is_some(), "the state under the title");

    // A double-click on the bare header does nothing...
    s.view.update(&mut s.vcx, |w, _| w.canvas.selection.clear());
    refresh(&mut s);
    let title = s.vcx.debug_bounds(leak(format!("group-title:{g}"))).unwrap();
    // (left of the diamond, past the short title's text)
    let diamond = s.vcx.debug_bounds(leak(format!("group-configure:{g}"))).unwrap();
    let bare =
        gpui_kit::point(diamond.origin.x - gpui_kit::px(8.0), title.origin.y + title.size.height / 2.0);
    assert!(bare.x > title.origin.x + gpui_kit::px(150.0), "clear of the title's text");
    double_click(&mut s, bare, Modifiers::none());
    s.vcx.run_until_parked();
    assert!(s.vcx.debug_bounds("group-dialog").is_none(), "no dialog");
    assert!(s.view.read_with(&s.vcx, |w, _| w.cards.editing_title().is_none()), "no field");
    // ...on its title, it edits it; Enter renames the group.
    let bounds = s.vcx.debug_bounds(leak(format!("group-title:{g}"))).unwrap();
    let title =
        gpui_kit::point(bounds.origin.x + gpui_kit::px(16.0), bounds.origin.y + bounds.size.height / 2.0);
    double_click(&mut s, title, Modifiers::none());
    s.vcx.run_until_parked();
    assert!(s.vcx.debug_bounds(leak(format!("title-edit:{g}"))).is_some(), "the field is open");
    assert!(s.vcx.debug_bounds("group-dialog").is_none());
    s.vcx.simulate_input("Pair");
    s.vcx.simulate_keystrokes("enter");
    s.vcx.run_until_parked();
    assert_eq!(spec(&mut s)["title"], json!("Pair"));
    assert_eq!(spec(&mut s)["header_color_index"], json!(4), "the rest kept");
}

/// A member's caption: its menu's Set Header Color colours the member
/// (without captions, the group); a double-click renames it there; the
/// dialog's Members tab renames members; panels take the header colour
/// as their accent only when the Themes menu's toggle is on.
#[gpui_kit::test]
fn a_groups_members_colour_rename_and_panel_accent(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    let a = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({}));
    let b = add(&mut s, "weave.math.arithmetic", [40.0, 260.0], json!({}));
    s.view.update(&mut s.vcx, |w, _| {
        w.canvas.selection.clear();
        w.canvas.selection.extend([a.clone(), b.clone()]);
    });
    menu_command(&mut s, MenuCommand::Action(GROUP));
    refresh(&mut s);
    let spec =
        |s: &mut Shell| s.view.read_with(&s.vcx, |w, _| w.canvas.graph.groups.first().cloned().unwrap());
    let g = spec(&mut s)["uuid"].as_str().unwrap().to_string();
    let color = |s: &mut Shell, u: &str| s.view.read_with(&s.vcx, |w, _| w.canvas.graph.nodes[u].color);
    let paint = |s: &mut Shell, at: gpui_kit::Point<gpui_kit::Pixels>, i: usize| {
        right_click(s, at);
        click(s, "menu:colors".into());
        click(s, format!("menu:color:{i}"));
        refresh(s);
    };
    let pane_corner = |s: &mut Shell, u: &str| {
        let pane = s.vcx.debug_bounds(leak(format!("pane:{u}"))).expect("a pane");
        gpui_kit::point(
            pane.origin.x + gpui_kit::px(2.0),
            pane.origin.y + pane.size.height - gpui_kit::px(2.0),
        )
    };

    // No captions: a member's menu colours the group.
    let at = pane_corner(&mut s, &a);
    paint(&mut s, at, 3);
    assert_eq!(spec(&mut s)["header_color_index"], json!(3));
    assert_eq!(color(&mut s, &a), None, "the member keeps its own");

    // Captions on: its caption, or its body, colours the member alone.
    s.view.update(&mut s.vcx, |w, _| {
        let mut sp = w.canvas.layout.group(&g).unwrap().spec.clone();
        sp.captions = true;
        w.canvas.replace_group(sp.to_json(), "Captions").unwrap();
    });
    refresh(&mut s);
    let cap = center(&mut s, format!("caption:{a}"));
    paint(&mut s, cap, 5);
    assert_eq!(color(&mut s, &a), Some(5), "the caption's member");
    assert_eq!(spec(&mut s)["header_color_index"], json!(3), "the group keeps its own");
    let at = pane_corner(&mut s, &b);
    paint(&mut s, at, 6);
    assert_eq!((color(&mut s, &a), color(&mut s, &b)), (Some(5), Some(6)), "the body's member, alone");
    // The group's own header still colours the group.
    s.view.update(&mut s.vcx, |w, _| w.canvas.selection.clear());
    let head = center(&mut s, format!("group-title:{g}"));
    paint(&mut s, head, 1);
    assert_eq!(spec(&mut s)["header_color_index"], json!(1));
    assert_eq!(color(&mut s, &a), Some(5));

    // A double-click on a member's caption renames that member.
    s.view.update(&mut s.vcx, |w, _| w.canvas.selection.clear());
    refresh(&mut s);
    let title = center(&mut s, format!("title:{a}"));
    double_click(&mut s, title, Modifiers::none());
    s.vcx.run_until_parked();
    assert!(s.vcx.debug_bounds(leak(format!("title-edit:{a}"))).is_some(), "the field in the caption");
    s.vcx.simulate_input("Left");
    s.vcx.simulate_keystrokes("enter");
    s.vcx.run_until_parked();
    assert_eq!(call(&mut s, "node.describe", json!({"uid": a}))["title"], json!("Left"));
    assert!(spec(&mut s)["captions"] == json!(true), "still a group with captions");

    // The dialog's Members tab renames members, with the group, one step.
    click(&mut s, format!("group-configure:{g}"));
    s.view.update(&mut s.vcx, |w, cx| {
        let d = w.group_dialog.clone().expect("the dialog is open");
        d.update(cx, |d, cx| d.set_tab(weave_gpui::group_dialog::MEMBERS_TAB, cx));
    });
    s.vcx.run_until_parked();
    assert!(s.vcx.debug_bounds("group-member:1:title").is_some(), "a title field per member");
    type_into(&mut s, "group-member:1:title".into(), "Right");
    type_into(&mut s, "group:title".into(), "Pair");
    click(&mut s, "group:ok".into());
    assert_eq!(call(&mut s, "node.describe", json!({"uid": b}))["title"], json!("Right"));
    assert_eq!(spec(&mut s)["title"], json!("Pair"));
    menu_command(&mut s, MenuCommand::Action(weave_view::actions::UNDO));
    refresh(&mut s);
    assert_ne!(call(&mut s, "node.describe", json!({"uid": b}))["title"], json!("Right"), "one undo step");
    assert_ne!(spec(&mut s)["title"], json!("Pair"));

    // Panel accents: off by default; the Themes menu turns them on.
    assert!(!s.view.read_with(&s.vcx, |w, _| w.style.panel_accent), "off by default");
    let node = s.vcx.debug_bounds(leak(format!("node:{a}"))).unwrap();
    let empty = gpui_kit::point(node.origin.x + gpui_kit::px(700.0), node.origin.y + gpui_kit::px(500.0));
    right_click(&mut s, empty);
    click(&mut s, "menu:styles".into());
    click(&mut s, "menu:themes".into());
    click(&mut s, "menu:panel-accent".into());
    assert!(s.view.read_with(&s.vcx, |w, _| w.style.panel_accent), "on");
    s.view.update(&mut s.vcx, |w, _| {
        w.canvas.selection.clear();
        w.canvas.selection.insert(a.clone());
    });
    refresh(&mut s);
    let drawn =
        s.vcx.debug_bounds("field:B").is_some() || s.vcx.debug_bounds(leak(format!("{a}/field:B"))).is_some();
    assert!(drawn, "the form still draws, accented");
}

/// A text box updates its node while it is typed in (Qt's `textChanged`),
/// not only on Enter or leaving it; one run of typing is one undo step.
#[gpui_kit::test]
fn a_text_box_updates_live_while_typed_in(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    let kind = s
        .view
        .read_with(&s.vcx, |w, _| w.canvas.kinds.keys().find(|k| k.ends_with("TextInput")).cloned())
        .expect("a string value kind");
    let a = add(&mut s, &kind, [40.0, 40.0], json!({}));
    s.view.update(&mut s.vcx, |w, _| {
        w.canvas.selection.clear();
        w.canvas.selection.insert(a.clone());
    });
    refresh(&mut s);
    let input = format!("node-field:{a}:internal_text:input");
    assert!(s.vcx.debug_bounds(leak(input.clone())).is_some(), "a text box on the node");
    click(&mut s, input);
    s.vcx.simulate_input("hel");
    s.vcx.run_until_parked();
    assert_eq!(param(&mut s, &a, "internal_text"), json!("hel"), "sent while typing");
    s.vcx.simulate_input("lo");
    s.vcx.run_until_parked();
    assert_eq!(param(&mut s, &a, "internal_text"), json!("hello"));
    menu_command(&mut s, MenuCommand::Action(weave_view::actions::UNDO));
    refresh(&mut s);
    assert_eq!(param(&mut s, &a, "internal_text"), json!(""), "one undo step");
}

// ── W4.2: pure frames, and every flush point (`09` §A5.2) ───────────────────
//
// A frame draws state the handlers already wrote: it never sends a
// `param.set`, closes a Markdown source or writes the window's title. What a
// person asked for -- leaving an editor, Escape, save, undo and redo,
// evaluate, a press on the canvas, closing the window, a session another
// client replaced -- commits first, so nothing typed is ever dropped.

/// A client over the document in this process that records what the shell
/// asked it, in order: a frame must send nothing at all.
struct Recorded {
    inner: Box<dyn Client>,
    calls: Calls,
}

type Calls = std::rc::Rc<std::cell::RefCell<Vec<(String, J)>>>;

impl Client for Recorded {
    fn call(&mut self, method: &str, params: J) -> Result<J, weave_view::ViewError> {
        self.calls.borrow_mut().push((method.to_string(), params.clone()));
        self.inner.call(method, params)
    }

    fn pushed(&mut self) -> Vec<J> {
        self.inner.pushed()
    }

    fn needs_resync(&mut self) -> bool {
        self.inner.needs_resync()
    }
}

/// A shell whose client records every call it makes.
fn open_recorded(cx: &mut TestAppContext) -> (Shell, Calls) {
    let calls: Calls = Default::default();
    let client: Box<dyn Client> =
        Box::new(Recorded { inner: Box::new(text_op_client()), calls: calls.clone() });
    (open(cx, client), calls)
}

/// Everything sent so far.
fn sent(calls: &Calls) -> usize {
    calls.borrow().len()
}

/// The calls sent since *from*.
fn since(calls: &Calls, from: usize) -> Vec<(String, J)> {
    calls.borrow()[from..].to_vec()
}

/// How many `param.set` calls went out for *name* since *from*.
fn sets_since(calls: &Calls, from: usize, name: &str) -> usize {
    since(calls, from).iter().filter(|(m, p)| m == "param.set" && p["name"] == json!(name)).count()
}

/// The value the last `param.set` for *name* carried.
fn last_set(calls: &Calls, name: &str) -> Option<J> {
    calls
        .borrow()
        .iter()
        .rev()
        .find(|(m, p)| m == "param.set" && p["name"] == json!(name))
        .map(|(_, p)| p["value"].clone())
}

/// The text of the code editor of (*uid*, `op`) on the node, and whether it
/// has the keyboard.
fn code_text(s: &mut Shell, uid: &str) -> Option<(String, bool)> {
    let (view, uid) = (s.view.clone(), uid.to_string());
    s.vcx.update(|window, cx| view.read(cx).edits.code_text(&uid, "op", "node", window, cx))
}

/// An arithmetic node whose `op` row is a code field, typed into: "kept text"
/// in its editor, "server text" on the server, and the keyboard in the editor.
/// The node's uid, and the index the calls are at (the typing included).
fn typing_over_a_server_copy(s: &mut Shell, calls: &Calls) -> (String, usize) {
    let uid = call(s, "node.add", json!({"kind": "weave.math.arithmetic", "pos": [40.0, 40.0]}))["uid"]
        .as_str()
        .unwrap()
        .to_string();
    refresh(s);
    // No bundled kind declares a code field: arithmetic's `op` becomes one.
    let kind = s.view.read_with(&s.vcx, |w, _| w.canvas.graph.nodes[&uid].kind.clone());
    s.view.update(&mut s.vcx, |w, _| {
        let decl = w.canvas.kinds.get_mut(&kind).expect("the kind is listed");
        let row = decl["controls"].as_array_mut().unwrap().iter_mut().find(|c| c["name"] == "op").unwrap();
        row["kind"] = json!("code");
        row["language"] = json!("rust");
    });
    // Another node lays the graph out again, with the new row.
    call(s, "node.add", json!({"kind": "weave.math.arithmetic", "pos": [400.0, 40.0]}));
    refresh(s);
    // Type into the editor: the text goes live, and the edit stays open.
    click(s, format!("node-field:{uid}:op:code"));
    s.vcx.simulate_keystrokes("secondary-a");
    s.vcx.simulate_input("kept text");
    s.vcx.run_until_parked();
    assert_eq!(code_text(s, &uid), Some(("kept text".to_string(), true)), "typed, with the keyboard");
    // The server's copy changes under the open editor (another client): what
    // is typed is no longer what the server holds, so only a commit can put
    // the editor's text back.
    call(s, "param.set", json!({"uid": uid, "name": "op", "value": "server text"}));
    // The poll reads the server's copy: the graph holds it, the editor (with
    // the keyboard) keeps what was typed.
    refresh(s);
    assert_eq!(param(s, &uid, "op"), json!("server text"), "the graph follows the server");
    assert_eq!(code_text(s, &uid), Some(("kept text".to_string(), true)), "the editor keeps its text");
    (uid, sent(calls))
}

#[gpui_kit::test]
fn a_frame_commits_nothing_and_one_blur_commits(cx: &mut TestAppContext) {
    let (mut s, calls) = open_recorded(cx);
    let (uid, from) = typing_over_a_server_copy(&mut s, &calls);
    // Two full frames mid-gesture, then a poll (the live window's `sync`): no
    // frame commits, and a poll leaves the keyboard's editor alone.
    s.vcx.update(|w, _| w.refresh());
    s.vcx.run_until_parked();
    assert_eq!(sets_since(&calls, from, "op"), 0, "a render committed an edit: {:?}", since(&calls, from));
    refresh(&mut s);
    s.vcx.update(|w, _| w.refresh());
    s.vcx.run_until_parked();
    assert_eq!(sets_since(&calls, from, "op"), 0, "a poll committed an edit: {:?}", since(&calls, from));
    assert_eq!(code_text(&mut s, &uid), Some(("kept text".to_string(), true)), "the edit is still open");
    assert_eq!(param(&mut s, &uid, "op"), json!("server text"), "nothing was pushed mid-gesture");
    // Leaving it is a flush point: one commit, and the edit is persisted.
    let before = sent(&calls);
    click(&mut s, format!("header:{uid}"));
    assert_eq!(sets_since(&calls, before, "op"), 1, "one commit on leaving it: {:?}", since(&calls, before));
    assert_eq!(param(&mut s, &uid, "op"), json!("kept text"), "the edit is persisted");
    assert_eq!(last_set(&calls, "op"), Some(json!("kept text")));
}

#[gpui_kit::test]
fn escape_closes_a_markdown_source_and_commits_it(cx: &mut TestAppContext) {
    let (mut s, calls) = open_recorded(cx);
    let uid = call(&mut s, "node.add", json!({"kind": "weave.math.arithmetic", "pos": [40.0, 40.0]}))["uid"]
        .as_str()
        .unwrap()
        .to_string();
    refresh(&mut s);
    let kind = s.view.read_with(&s.vcx, |w, _| w.canvas.graph.nodes[&uid].kind.clone());
    s.view.update(&mut s.vcx, |w, _| {
        let decl = w.canvas.kinds.get_mut(&kind).expect("the kind is listed");
        let row = decl["controls"].as_array_mut().unwrap().iter_mut().find(|c| c["name"] == "op").unwrap();
        row["kind"] = json!("markdown");
    });
    call(&mut s, "node.add", json!({"kind": "weave.math.arithmetic", "pos": [400.0, 40.0]}));
    refresh(&mut s);
    click(&mut s, format!("node-field:{uid}:op:markdown:view"));
    assert!(
        s.vcx.debug_bounds(leak(format!("node-field:{uid}:op:markdown:source"))).is_some(),
        "the source to edit"
    );
    s.vcx.simulate_keystrokes("secondary-a");
    s.vcx.simulate_input("Escape keeps this");
    s.vcx.run_until_parked();
    let source = {
        let (view, uid) = (s.view.clone(), uid.clone());
        s.vcx.update(|window, cx| view.read(cx).edits.markdown_source(&uid, "op", "node", window, cx))
    };
    assert_eq!(source, Some(("Escape keeps this".to_string(), true)), "typed, with the keyboard");
    // The server's copy changes under the open source: only a commit can put
    // what was typed back.
    call(&mut s, "param.set", json!({"uid": uid, "name": "op", "value": "server text"}));
    refresh(&mut s);
    // Escape closes the source and commits it: no blur, no frame.
    let before = sent(&calls);
    s.vcx.simulate_keystrokes("escape");
    s.vcx.run_until_parked();
    let source = {
        let (view, uid) = (s.view.clone(), uid.clone());
        s.vcx.update(|window, cx| view.read(cx).edits.markdown_source(&uid, "op", "node", window, cx))
    };
    assert_eq!(source, None, "the source is closed");
    assert_eq!(param(&mut s, &uid, "op"), json!("Escape keeps this"), "committed by Escape");
    assert_eq!(sets_since(&calls, before, "op"), 1, "the one commit: {:?}", since(&calls, before));
}

#[gpui_kit::test]
fn a_save_flushes_the_edit_before_it_writes_the_file(cx: &mut TestAppContext) {
    let (mut s, calls) = open_recorded(cx);
    let dir = std::env::temp_dir().join(format!("weave-gpui-flush-save-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("a temporary directory");
    let path = dir.join("session.json");
    s.view.update(&mut s.vcx, |w, _| w.file.path = Some(path.clone()));
    let (uid, _) = typing_over_a_server_copy(&mut s, &calls);
    // Save: the editor's text goes to the server first, then to the file.
    let before = sent(&calls);
    s.vcx.dispatch_action(weave_gpui::file::SaveSession);
    s.vcx.run_until_parked();
    assert_eq!(
        sets_since(&calls, before, "op"),
        1,
        "one commit before the save: {:?}",
        since(&calls, before)
    );
    assert_eq!(param(&mut s, &uid, "op"), json!("kept text"), "the edit is persisted");
    let saved = std::fs::read_to_string(&path).expect("the session file");
    assert!(saved.contains("kept text"), "the file holds what was typed: {saved}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui_kit::test]
fn evaluate_flushes_the_edit_before_it_starts_the_graph(cx: &mut TestAppContext) {
    let (mut s, calls) = open_recorded(cx);
    let _ = typing_over_a_server_copy(&mut s, &calls);
    let before = sent(&calls);
    menu_command(&mut s, MenuCommand::Action(EVALUATE));
    let out = since(&calls, before);
    let set = out.iter().position(|(m, _)| m == "param.set").expect("a commit");
    let start = out.iter().position(|(m, _)| m == "graph.evaluate").expect("the evaluation");
    assert!(set < start, "the edit goes before the evaluation: {out:?}");
    assert_eq!(out[set].1["value"], json!("kept text"), "the commit carries the text");
}

#[gpui_kit::test]
fn undo_flushes_the_edit_before_it_undoes(cx: &mut TestAppContext) {
    let (mut s, calls) = open_recorded(cx);
    let (uid, _) = typing_over_a_server_copy(&mut s, &calls);
    let before = sent(&calls);
    menu_command(&mut s, MenuCommand::Action(UNDO));
    let out = since(&calls, before);
    let set = out.iter().position(|(m, _)| m == "param.set").expect("the commit");
    let history = out.iter().position(|(m, _)| m == "history.undo").expect("the undo");
    assert!(set < history, "the edit goes before the undo: {out:?}");
    assert_eq!(out[set].1["value"], json!("kept text"));
    assert_ne!(param(&mut s, &uid, "op"), json!("kept text"), "the undo then took the graph back");
}

/// AM-24: every menu command is preceded by exactly one commit of what the
/// editors hold, made by the window's `dispatch_menu_command` and never by
/// the menus themselves.
#[gpui_kit::test]
fn every_menu_command_flushes_the_edit_once_and_only_the_window_flushes(cx: &mut TestAppContext) {
    let (mut s, calls) = open_recorded(cx);
    let _ = typing_over_a_server_copy(&mut s, &calls);
    // Fit sends nothing of its own: what goes out is the dispatch's flush,
    // and it commits the edit exactly once.
    let before = sent(&calls);
    assert!(menu_command(&mut s, MenuCommand::Action(weave_view::actions::FIT)));
    assert_eq!(sets_since(&calls, before, "op"), 1, "one commit: {:?}", since(&calls, before));
    assert_eq!(since(&calls, before)[0].0, "param.set", "the commit goes first: {:?}", since(&calls, before));
    // With nothing left pending, more commands commit nothing again.
    let before = sent(&calls);
    let open = MenuOp::Open { target: MenuTarget::Canvas, at: weave_view::Point::new(8.0, 8.0) };
    assert!(menu_command(&mut s, MenuCommand::Menu(open)));
    assert!(menu_command(&mut s, MenuCommand::Menu(MenuOp::Step(1))));
    assert!(menu_command(&mut s, MenuCommand::Menu(MenuOp::Close)));
    assert_eq!(sets_since(&calls, before, "op"), 0, "nothing more to commit: {:?}", since(&calls, before));
    // The menus build rows and send commands; the flush is the window's alone.
    for (file, src) in
        [("menu.rs", include_str!("../src/menu.rs")), ("menu_run.rs", include_str!("../src/menu_run.rs"))]
    {
        assert!(!src.contains(".flush_"), "{file} flushes on its own");
    }
    assert!(!include_str!("../src/menu.rs").contains("impl WeaveWindow"), "the menus are not the window's");
}

/// AM-26: the menu keys walk a menu that holds the keyboard (Down, Up, Right
/// into a submenu), Esc closes the submenu and then the menu, and the canvas
/// has the keyboard back: its own keys act again.
#[gpui_kit::test]
fn menu_keys_walk_the_menu_and_esc_gives_the_canvas_the_keyboard_back(cx: &mut TestAppContext) {
    cx.update(weave_gpui::bind_keys);
    let mut s = open(cx, Box::new(Local::native()));
    let uid = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({}));
    let current = |s: &mut Shell| s.view.read_with(&s.vcx, |w, _| w.menus.current(&MenuSnapshot::of(w)));
    let key = |s: &mut Shell, k: &str| {
        s.vcx.simulate_keystrokes(k);
        s.vcx.run_until_parked();
    };
    // A right-click on the node: its menu, which takes the keyboard.
    let at = center(&mut s, format!("header:{uid}"));
    right_click(&mut s, at);
    let first = current(&mut s).expect("an entry is current");
    key(&mut s, "down");
    assert_ne!(current(&mut s).as_ref(), Some(&first), "Down moves");
    key(&mut s, "up");
    assert_eq!(current(&mut s), Some(first), "Up moves back");
    for _ in 0..32 {
        if current(&mut s).as_deref() == Some("menu:colors") {
            break;
        }
        key(&mut s, "down");
    }
    assert_eq!(current(&mut s).as_deref(), Some("menu:colors"), "Down reaches Set Header Color");
    key(&mut s, "right");
    let inner = current(&mut s).unwrap_or_default();
    assert!(inner.starts_with("menu:color:"), "Right opens the submenu: {inner}");
    key(&mut s, "escape");
    assert_eq!(current(&mut s).as_deref(), Some("menu:colors"), "Esc closes the submenu first");
    key(&mut s, "escape");
    assert!(s.view.read_with(&s.vcx, |w, _| w.menus.menu().is_none()), "then the menu");
    // The canvas holds the keyboard again: Select All reaches it.
    s.view.update(&mut s.vcx, |w, _| w.canvas.selection.clear());
    key(&mut s, "secondary-a");
    assert!(!s.view.read_with(&s.vcx, |w, _| w.selected_uids()).is_empty(), "Select All reached the canvas");
}

#[gpui_kit::test]
fn closing_the_window_flushes_the_edit(cx: &mut TestAppContext) {
    let (mut s, calls) = open_recorded(cx);
    let _ = typing_over_a_server_copy(&mut s, &calls);
    let before = sent(&calls);
    s.vcx.update(|window, _| window.remove_window());
    s.vcx.run_until_parked();
    assert_eq!(
        sets_since(&calls, before, "op"),
        1,
        "the close committed the edit: {:?}",
        since(&calls, before)
    );
    assert_eq!(last_set(&calls, "op"), Some(json!("kept text")), "what was typed left with the window");
}

#[gpui_kit::test]
fn a_poll_flushes_the_edit_before_it_reads_the_graph(cx: &mut TestAppContext) {
    let (mut s, calls) = open_recorded(cx);
    let (uid, _) = typing_over_a_server_copy(&mut s, &calls);
    // The keyboard goes without a blur reaching the editor (the canvas takes
    // it, as a click on the canvas in a headless window does): the edit is
    // still pending, so only a flush can save it before the next read.
    let view = s.view.clone();
    s.vcx.update(|window, cx| {
        view.update(cx, |w, cx| w.focus_canvas(window, cx));
    });
    s.vcx.run_until_parked();
    assert_eq!(code_text(&mut s, &uid), Some(("kept text".to_string(), false)), "no keyboard, still pending");
    let before = sent(&calls);
    refresh(&mut s);
    assert_eq!(sets_since(&calls, before, "op"), 1, "the poll flushed the edit: {:?}", since(&calls, before));
    assert_eq!(param(&mut s, &uid, "op"), json!("kept text"), "the edit is persisted");
    // And the order: the commit went out before the graph was read back.
    let out = since(&calls, before);
    let set = out.iter().position(|(m, _)| m == "param.set").expect("the commit");
    let read = out.iter().position(|(m, _)| m == "graph.describe" || m == "events.take").expect("the read");
    assert!(set < read, "the edit goes before the graph is read: {out:?}");
}

/// Frame cost of the canvas grid while panning: each grid style at the
/// zoom that puts the most dots on screen. Prints timings only:
/// `cargo test -p weave-gpui --release --test shell grid_frame_cost -- --ignored --nocapture`
#[gpui_kit::test]
#[ignore = "benchmark: prints timings"]
fn grid_frame_cost(cx: &mut TestAppContext) {
    use weave_view::grid::GridType;
    let mut s = open(cx, Box::new(Local::native()));
    let screen = s.vcx.update(|w, _| w.viewport_size());
    let (sw, sh) = (f64::from(screen.width), f64::from(screen.height));
    // The densest zoom the dot cap still draws at full detail.
    let zoom =
        ((sw * sh) / (weave_view::grid::SPACING.powi(2) * weave_view::grid::MAX_DOTS as f64)).sqrt() * 1.02;
    for style in [GridType::None, GridType::Lines, GridType::Dots, GridType::DotsAccent] {
        s.view.update(&mut s.vcx, |w, _| {
            w.canvas.grid_type = style;
            w.canvas.viewport.zoom = zoom;
        });
        refresh(&mut s);
        let frames = 60;
        let started = std::time::Instant::now();
        for i in 0..frames {
            s.view.update(&mut s.vcx, |w, _| w.canvas.viewport.pan.x = i as f64 * 3.0);
            s.vcx.update(|w, _| w.refresh());
            s.vcx.run_until_parked();
        }
        let per = started.elapsed().as_secs_f64() * 1e3 / frames as f64;
        println!("{:<12} {sw}x{sh} zoom {zoom:.3}: {per:.2} ms/frame", style.name());
    }
}

/// A window's own plugin host, faked: `p/gain` wants a permission, `p/broken`
/// was refused, `p/store` is in the catalog. The document is a real one.
struct PluginHost {
    doc: Local,
    state: std::rc::Rc<std::cell::RefCell<PluginHostState>>,
}

#[derive(Default)]
struct PluginHostState {
    allowed: bool,
    running: bool,
    installed: bool,
    calls: Vec<String>,
}

impl Client for PluginHost {
    fn call(&mut self, method: &str, params: J) -> Result<J, weave_view::ViewError> {
        if method == "plugins.unload" {
            let mut state = self.state.borrow_mut();
            state.calls.push(format!("unload {}", params["set"].as_str().unwrap()));
            state.running = false;
            return Ok(json!({"set": params["set"], "kinds": [], "open": 0}));
        }
        self.doc.call(method, params)
    }

    fn needs_resync(&mut self) -> bool {
        false
    }

    fn plugins_overview(&mut self) -> Result<J, weave_view::ViewError> {
        let state = self.state.borrow();
        let mut sets = vec![
            json!({"id": "p/broken", "title": "Broken", "version": "0.1.0", "state": "refused",
                   "kinds": ["a", "b"], "waits": [], "requires": [], "changed": [], "findings": [
                {"rule": "WL124", "severity": "error", "about": "a kind names no module", "message": "a"},
                {"rule": "WL124", "severity": "error", "about": "a kind names no module", "message": "b"}]}),
            json!({"id": "p/gain", "title": "Gain", "version": "1.0.0", "description": "Makes it louder.",
                   "state": if state.running { "loaded" } else { "off" },
                   "waits": if state.allowed { json!([]) } else { json!(["use the GPU"]) },
                   "kinds": ["weave.math.arithmetic"], "requires": [], "changed": [], "findings": []}),
        ];
        if state.installed {
            sets.push(json!({"id": "p/store", "title": "Store", "version": "2.0.0", "state": "loaded",
                "kinds": [], "waits": [], "requires": [], "changed": [], "findings": []}));
        }
        let installed = if state.installed { json!("2.0.0") } else { J::Null };
        Ok(json!({"sets": sets, "catalog": [{"id": "p/store", "version": "2.0.0", "installed": installed,
            "newer": false, "available": true, "requires": []}]}))
    }

    fn plugins_load_set(&mut self, set: &str, allow: bool) -> Result<J, weave_view::ViewError> {
        let mut state = self.state.borrow_mut();
        state.calls.push(format!("load {set} {allow}"));
        if set == "p/gain" {
            state.allowed |= allow;
            state.running = state.allowed;
        }
        Ok(json!({"sets": [{"id": set, "outcome": "loaded", "findings": []}]}))
    }

    fn plugins_installer(&mut self, id: &str) -> Result<weave_view::InstallJob, weave_view::ViewError> {
        let mut state = self.state.borrow_mut();
        state.calls.push(format!("install {id}"));
        state.installed = true;
        Ok(Box::new(|| Ok(json!({"installed": ["there"]}))))
    }
}

/// Let the dialog's work run: it waits for a frame to say what it does.
fn plugin_work_done(s: &mut Shell) {
    s.vcx.executor().advance_clock(std::time::Duration::from_millis(100));
    s.vcx.run_until_parked();
}

/// The Plugins dialog, from the canvas's right-click menu: what is installed,
/// a person's OK, unloading, the catalog, and the keyboard back at the end.
#[gpui_kit::test]
fn the_plugins_dialog_opens_from_the_canvas_menu_and_manages_plugins(cx: &mut TestAppContext) {
    use weave_gpui::plugin_dialog::{CATALOG_TAB, PluginState};
    let state = std::rc::Rc::new(std::cell::RefCell::new(PluginHostState::default()));
    let mut s = open(cx, Box::new(PluginHost { doc: Local::native(), state: state.clone() }));
    cx.update(weave_gpui::bind_keys);
    let uid = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({}));
    s.view.update(&mut s.vcx, |w, _| w.canvas.select_all());

    // A note says a plugin waits, and opens the dialog too.
    assert!(s.vcx.debug_bounds("note:plugins").is_none());
    s.view.update(&mut s.vcx, |w, cx| {
        w.plugins_waiting = weave_gpui::plugin_dialog::PluginSnapshot::of(&mut w.canvas).waiting();
        cx.notify();
    });
    s.vcx.run_until_parked();
    click(&mut s, "note:plugins:open".into());
    assert!(s.vcx.debug_bounds("plugin-dialog").is_some(), "opened from the note");
    click(&mut s, "dialog:close".into());
    s.vcx.run_until_parked();
    assert!(s.vcx.debug_bounds("plugin-dialog").is_none());

    let at = center(&mut s, "canvas".into());
    let empty = gpui_kit::point(at.x, at.y + gpui_kit::px(120.0));
    right_click(&mut s, empty);
    click(&mut s, "menu:plugins".into());
    assert!(s.vcx.debug_bounds("plugin-dialog").is_some(), "the dialog is open");
    let states = |s: &mut Shell| -> Vec<PluginState> {
        let dialog = s.view.read_with(&s.vcx, |w, _| w.plugin_dialog.clone()).expect("open");
        dialog.read_with(&s.vcx, |d, _| d.snapshot.plugins.iter().map(|p| p.state.clone()).collect())
    };
    assert_eq!(states(&mut s), [PluginState::Refused, PluginState::NeedsOk]);
    let dialog = s.view.read_with(&s.vcx, |w, _| w.plugin_dialog.clone()).unwrap();
    let problems = dialog.read_with(&s.vcx, |d, _| d.snapshot.plugins[0].problems.clone());
    assert_eq!((problems.len(), problems[0].count), (1, 2), "one cause, twice");

    // A plugin Weave has no logo of keeps the place of one.
    let place = s.vcx.debug_bounds("plugin-mark:p/gain").expect("a logo's place");
    assert_eq!(place.size, gpui_kit::size(gpui_kit::px(36.0), gpui_kit::px(36.0)));

    // Which nodes it would add, by the palette's names.
    assert!(s.vcx.debug_bounds("plugin:p/gain:names").is_none());
    click(&mut s, "plugin:p/gain:nodes".into());
    assert!(s.vcx.debug_bounds("plugin:p/gain:names").is_some());

    // Nothing is loaded without the person's OK, given on this one button.
    assert!(state.borrow().calls.is_empty());
    assert!(s.vcx.debug_bounds("plugin:p/gain:load").is_none(), "it cannot be loaded past the question");
    click(&mut s, "plugin:p/gain:allow".into());
    plugin_work_done(&mut s);
    assert_eq!(state.borrow().calls, ["load p/gain true"]);
    assert_eq!(states(&mut s)[1], PluginState::Loaded);
    assert!(s.vcx.debug_bounds("note:plugins").is_none(), "none waits now");
    let kept = s.view.read_with(&s.vcx, |w, _| w.canvas.selection.contains(&uid));
    assert!(kept, "the canvas keeps its selection");

    click(&mut s, "plugin:p/gain:unload".into());
    plugin_work_done(&mut s);
    assert_eq!(states(&mut s)[1], PluginState::Off);
    click(&mut s, "plugin:p/gain:load".into());
    plugin_work_done(&mut s);
    assert_eq!(state.borrow().calls[1..], ["unload p/gain", "load p/gain false"]);

    // The catalog: install, then load what was installed.
    dialog.update(&mut s.vcx, |d, cx| d.set_tab(CATALOG_TAB, cx));
    s.vcx.run_until_parked();
    click(&mut s, "catalog:p/store:install".into());
    plugin_work_done(&mut s);
    assert_eq!(state.borrow().calls[3..], ["install p/store", "load p/store false"]);
    assert!(s.vcx.debug_bounds("catalog:p/store:install").is_none(), "installed");

    s.vcx.simulate_keystrokes("escape");
    s.vcx.run_until_parked();
    assert!(s.view.read_with(&s.vcx, |w, _| w.plugin_dialog.is_none()), "Escape closes it");
    s.view.update(&mut s.vcx, |w, _| w.canvas.selection.clear());
    s.vcx.simulate_keystrokes("secondary-a");
    assert_eq!(s.view.read_with(&s.vcx, |w, _| w.canvas.selection.len()), 1, "the canvas has its keys back");
}

/// A window with no plugin host of its own says so instead of failing.
#[gpui_kit::test]
fn the_plugins_dialog_without_a_plugin_host_says_why(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    menu_command(&mut s, MenuCommand::Plugins);
    s.vcx.run_until_parked();
    assert!(s.vcx.debug_bounds("plugin-dialog").is_some());
    let dialog = s.view.read_with(&s.vcx, |w, _| w.plugin_dialog.clone()).unwrap();
    assert!(dialog.read_with(&s.vcx, |d, _| d.snapshot.elsewhere.is_some()));
    click(&mut s, "plugins:close".into());
    assert!(s.view.read_with(&s.vcx, |w, _| w.plugin_dialog.is_none()));
}

#[gpui_kit::test]
fn a_node_in_front_keeps_clicks_from_the_one_under_it(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    let a = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({}));
    let op = center(&mut s, format!("node-field:{a}:op"));
    let node = s.vcx.debug_bounds(leak(format!("node:{a}"))).unwrap();
    // B's header, over A's choice field.
    let y = 40.0 + f64::from(f32::from(op.y - node.origin.y)) - 10.0;
    let b = add(&mut s, "weave.math.arithmetic", [70.0, y], json!({}));
    let head = s.vcx.debug_bounds(leak(format!("header:{b}"))).unwrap();
    assert!(head.contains(&op), "{head:?} covers {op:?}");
    s.vcx.simulate_click(op, Modifiers::none());
    s.vcx.run_until_parked();
    let selected = |s: &Shell| s.view.read_with(&s.vcx, |w, _| w.canvas.selection.clone());
    assert!(selected(&s).iter().eq([&b]), "the click is B's");
    let top = |s: &Shell| s.view.read_with(&s.vcx, |w, _| w.canvas.layout.boxes.last().unwrap().uid.clone());
    assert_eq!(top(&s), b);

    // Its gestures go on over it: B drags by its header, the wheel zooms.
    drag(&mut s, op, gpui_kit::point(op.x + gpui_kit::px(300.0), op.y));
    let pos = s.view.read_with(&s.vcx, |w, _| w.canvas.graph.nodes[&b].pos);
    assert!((pos.0 - 370.0).abs() < 12.0, "{pos:?}");
    // A form's click selects its node, and raises it.
    let field = center(&mut s, format!("node-field:{a}:op"));
    s.vcx.simulate_click(field, Modifiers::none());
    s.vcx.run_until_parked();
    assert_eq!(top(&s), a, "clicked last");
}

/// A list in a node scrolls itself: the canvas keeps its zoom. Its arrow
/// buttons are as large as the buttons beside them, whatever that zoom is.
#[gpui_kit::test]
fn a_list_in_a_node_keeps_the_wheel_and_its_buttons_scale_alike(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    let a = add(&mut s, "ArrayToTable", [40.0, 40.0], json!({}));
    let names: Vec<String> = (0..40).map(|i| format!("column {i}")).collect();
    s.view.update(&mut s.vcx, |w, _| w.canvas.set_param(&a, "names", json!(names)).expect("names"));
    for zoom in [0.5, 1.0, 1.5] {
        s.view.update(&mut s.vcx, |w, _| {
            w.canvas.viewport.zoom = zoom;
            w.canvas.viewport.pan = weave_view::Point::new(0.0, 0.0);
        });
        refresh(&mut s);
        let mut size = |name: &str| {
            let id = leak(format!("node-field:{a}:names:list:{name}"));
            s.vcx.debug_bounds(id).unwrap_or_else(|| panic!("{id}")).size
        };
        let (add, up, down) = (size("add"), size("up"), size("down"));
        for b in [up, down] {
            assert!((b.height - add.height).abs() < gpui_kit::px(1.0), "{zoom}: {b:?} beside {add:?}");
            assert!((b.width - add.width).abs() < gpui_kit::px(1.5), "{zoom}: {b:?} beside {add:?}");
        }
        let at = center(&mut s, format!("node-field:{a}:names"));
        let turn = |s: &mut Shell, position, lines| {
            s.vcx.simulate_event(gpui_kit::ScrollEvent {
                position,
                delta: gpui_kit::ScrollDelta::Lines(gpui_kit::point(0.0, lines)),
                ..Default::default()
            });
            s.vcx.run_until_parked();
            s.view.read_with(&s.vcx, |w, _| w.canvas.viewport.zoom)
        };
        assert_eq!((turn(&mut s, at, -1.0), turn(&mut s, at, 1.0)), (zoom, zoom), "over the list");
        let header = center(&mut s, format!("header:{a}"));
        assert!(turn(&mut s, header, 1.0) > zoom, "over the header it zooms");
    }
}

#[gpui_kit::test]
fn a_nodes_form_is_drawn_and_shrinks_at_every_zoom(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    let a = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({}));
    let mut last = f32::MAX;
    for zoom in [1.0, 0.5, 0.35, 0.2] {
        s.view.update(&mut s.vcx, |w, _| w.canvas.viewport.zoom = zoom);
        refresh(&mut s);
        let row = s.vcx.debug_bounds(leak(format!("node-field:{a}:op"))).expect("the form is drawn");
        let h = f32::from(row.size.height);
        assert!(h < last && (h - weave_gpui::FIELD_ROW as f32 * zoom as f32).abs() < 1.5, "{zoom}: {h}");
        last = h;
    }
}

#[gpui_kit::test]
fn the_modern_look_is_a_theme_menu_toggle_and_plugins_come_before_browse(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    let a = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({}));
    let modern = |s: &mut Shell| s.vcx.update(|_, cx| lace_gpui::skin::modern_look(cx));
    let node = center(&mut s, format!("node:{a}"));
    let empty = gpui_kit::point(node.x + gpui_kit::px(500.0), node.y + gpui_kit::px(150.0));
    assert!(!modern(&mut s), "off by default");
    for on in [true, false] {
        right_click(&mut s, empty);
        let (plugins, browse) =
            (s.vcx.debug_bounds("menu:plugins").unwrap(), s.vcx.debug_bounds("menu:browse").unwrap());
        assert!(plugins.top() < browse.top());
        click(&mut s, "menu:styles".into());
        click(&mut s, "menu:themes".into());
        click(&mut s, "menu:modern-look".into());
        assert_eq!(s.view.read_with(&s.vcx, |w, _| w.style.modern_look), on);
        assert_eq!(modern(&mut s), on);
    }
}

/// While a dialog is up, the canvas under it gets no wheel and no click.
#[gpui_kit::test]
fn an_open_dialog_keeps_the_wheel_and_the_mouse_from_the_canvas(cx: &mut TestAppContext) {
    use weave_gpui::dock::DockHost;
    let mut s = open(cx, Box::new(Local::native()));
    let a = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({}));
    let b = add(&mut s, "weave.math.arithmetic", [40.0, 260.0], json!({}));
    let over_node = center(&mut s, format!("header:{b}"));
    let wheel = |s: &mut Shell, at| {
        s.vcx.simulate_event(gpui_kit::ScrollEvent {
            position: at,
            delta: gpui_kit::ScrollDelta::Lines(gpui_kit::point(0.0, 3.0)),
            ..Default::default()
        });
        s.vcx.run_until_parked();
    };
    let view = |s: &Shell| s.view.read_with(&s.vcx, |w, _| w.canvas.viewport);
    let was = view(&s);
    wheel(&mut s, over_node);
    assert_ne!(view(&s), was, "with no dialog the wheel is the canvas's");

    s.view.update(&mut s.vcx, |w, _| w.canvas.selection.clear());
    let shielded = |s: &mut Shell, dialog: &str, boxed: Option<&'static str>| {
        let was = view(s);
        let mut spots = vec![over_node];
        spots.extend(boxed.map(|b| center(s, b.into())));
        for at in spots {
            wheel(s, at);
            assert_eq!(view(s), was, "the wheel over the {dialog} dialog, at {at:?}");
            right_click(s, at);
            assert!(s.vcx.debug_bounds("menu:browse").is_none(), "no canvas menu under the {dialog} dialog");
        }
        assert!(s.view.read_with(&s.vcx, |w, _| w.canvas.selection.is_empty()), "nothing selected");
    };

    menu_command(&mut s, MenuCommand::Plugins);
    s.vcx.run_until_parked();
    shielded(&mut s, "plugins", Some("plugin-dialog"));
    click(&mut s, "plugins:close".into());

    s.vcx.update(|window, cx| {
        s.view.update(cx, |w, cx| DockHost::manage_layouts(&w.panels, &mut w.inspector, window, cx))
    });
    s.vcx.run_until_parked();
    shielded(&mut s, "layouts", None);
    click(&mut s, "layouts:ok".into());

    s.view.update(&mut s.vcx, |w, _| w.canvas.selection = [a, b].into_iter().collect());
    menu_command(&mut s, MenuCommand::Action(GROUP));
    s.view.update(&mut s.vcx, |w, _| w.canvas.selection.clear());
    refresh(&mut s);
    let g = s.view.read_with(&s.vcx, |w, _| w.canvas.graph.groups[0]["uuid"].as_str().unwrap().to_string());
    click(&mut s, format!("group-configure:{g}"));
    s.view.update(&mut s.vcx, |w, _| w.canvas.selection.clear());
    shielded(&mut s, "group", Some("group-dialog"));
}

/// A panel's rows line up as a node's do: one caption column, controls to
/// the panel's edge, and long read-only text in more lines, not past it.
#[gpui_kit::test]
fn a_panels_rows_share_a_caption_column_and_long_status_wraps(cx: &mut TestAppContext) {
    use std::sync::Arc;
    use weave_control::{Control, native::NativeSession};
    use weave_core::declaration::Declaration;
    use weave_core::kernels::{Catalog, Entry};
    use weave_core::node::{Kernel, KernelError, KernelOutput};
    use weave_core::value::ValueMap;

    struct Quiet;
    impl Kernel for Quiet {
        fn compute(
            &mut self,
            _inputs: &ValueMap,
            _ctx: &mut weave_core::node::Context,
        ) -> Result<KernelOutput, KernelError> {
            Ok(KernelOutput::Nothing)
        }
    }

    let status = "No project: wire a Craie Project node into the project input. ".repeat(4);
    let decl: Declaration = serde_json::from_value(json!({
        "format": weave_core::declaration::FORMAT,
        "kind": "acme.rows",
        "execution": "native",
        "meta": {"name": "Rows", "class": "Rows", "description": "Panel rows"},
        "ports": {"inputs": []},
        "controls": [
            {"kind": "int", "name": "n", "label": "N", "role": "INTERNAL", "datatype": "int", "default": 1},
            {"kind": "text", "name": "base", "label": "Base revision", "role": "INTERNAL",
             "datatype": "string", "default": "main"},
            {"kind": "display", "name": "idle", "label": "Idle", "role": "DISPLAY",
             "datatype": "string", "default": "Idle"},
            {"kind": "display", "name": "status", "label": "Status", "role": "DISPLAY",
             "datatype": "string", "default": status},
            {"kind": "bool", "name": "all", "text": "Respect .gitignore & hidden files everywhere",
             "role": "INTERNAL", "datatype": "bool", "default": true}
        ]
    }))
    .unwrap();
    let mut catalog = Catalog::builtin();
    catalog.add(Entry::new("acme.rows", decl, || Box::new(Quiet)));
    let decls: Vec<Declaration> =
        catalog.kinds().into_iter().map(|k| catalog.get(k).unwrap().declaration.clone()).collect();
    let client = Local {
        control: Control::new().with_drafts(true),
        session: Box::new(NativeSession::new(Arc::new(catalog), decls)),
    };
    let mut s = open(cx, Box::new(client));
    let uid = add(&mut s, "acme.rows", [40.0, 40.0], json!({}));
    click(&mut s, format!("header:{uid}"));

    let mut at = |id: &str| s.vcx.debug_bounds(leak(id.to_string())).unwrap_or_else(|| panic!("{id}"));
    let (n, base) = (at("field:n:input"), at("field:base:input"));
    let (idle, status, row) = (at("field:idle:value"), at("field:status:value"), at("field:status"));
    for b in [base, idle, status] {
        assert_eq!((b.left(), b.right()), (n.left(), n.right()), "one column, all as wide");
    }
    assert_eq!(n.right(), row.right(), "to the row's edge");
    assert!(row.right() <= at("inspector").right());
    assert!(status.size.height > idle.size.height * 2.0, "wrapped: {status:?} against {idle:?}");
    assert_eq!(row.size.height, status.size.height, "the row holds every line");
    // In the node it stays one row of text high.
    let node = at(&format!("node-field:{uid}:status"));
    assert!((f32::from(node.size.height) - weave_gpui::TEXT_ROW as f32).abs() < 1.5);

    // In large text a node's caption column, and the node, grow with it; a
    // panel keeps its width, and what is too long for it takes more lines.
    let wide = |s: &mut Shell, id: String| s.vcx.debug_bounds(leak(id)).expect("drawn").size;
    let names = [
        format!("caption:node-field:{uid}:base"),
        format!("node:{uid}"),
        format!("caption:{uid}:field:base"),
        "field:all:toggle".to_string(),
    ];
    let before = names.clone().map(|id| wide(&mut s, id));
    s.view.update(&mut s.vcx, |w, cx| w.set_font_scale(1.5, cx));
    refresh(&mut s);
    let after = names.map(|id| wide(&mut s, id));
    let grown = |i: usize| after[i].width / before[i].width;
    assert!((grown(0) - 1.5).abs() < 0.05, "the caption: {before:?} {after:?}");
    assert!(grown(1) > 1.1, "the node: {before:?} {after:?}");
    assert!(after[2].height > before[2].height * 1.2, "the panel's caption: {before:?} {after:?}");
    assert!(after[3].height > before[3].height * 1.7, "the check box: {before:?} {after:?}");
    let mut at = |id: &str| s.vcx.debug_bounds(leak(id.to_string())).unwrap_or_else(|| panic!("{id}"));
    assert!(at("field:all:toggle").right() <= at("inspector").right());
}

/// A node whose two-line status goes from one line to two keeps its height,
/// and its number row and separator are 32 and 10 high at zoom 1.
#[gpui_kit::test]
fn a_two_line_status_keeps_its_height_when_its_text_wraps_one_line_to_two(cx: &mut TestAppContext) {
    use std::sync::Arc;
    use weave_control::{Control, native::NativeSession};
    use weave_core::declaration::Declaration;
    use weave_core::kernels::{Catalog, Entry};
    use weave_core::node::{Kernel, KernelError, KernelOutput};
    use weave_core::value::ValueMap;

    struct Quiet;
    impl Kernel for Quiet {
        fn compute(
            &mut self,
            _inputs: &ValueMap,
            _ctx: &mut weave_core::node::Context,
        ) -> Result<KernelOutput, KernelError> {
            Ok(KernelOutput::Nothing)
        }
    }

    let decl: Declaration = serde_json::from_value(json!({
        "format": weave_core::declaration::FORMAT,
        "kind": "acme.lines",
        "execution": "native",
        "meta": {"name": "Lines", "class": "Lines", "description": "Two-line status"},
        "ports": {"inputs": []},
        "controls": [
            {"kind": "int", "name": "n", "label": "N", "role": "INTERNAL", "datatype": "int", "default": 1},
            {"kind": "display", "name": "status", "label": "Status", "role": "DISPLAY",
             "datatype": "string", "lines": 2, "default": "one"}
        ]
    }))
    .unwrap();
    let mut catalog = Catalog::builtin();
    catalog.add(Entry::new("acme.lines", decl, || Box::new(Quiet)));
    let decls: Vec<Declaration> =
        catalog.kinds().into_iter().map(|k| catalog.get(k).unwrap().declaration.clone()).collect();
    let client = Local {
        control: Control::new().with_drafts(true),
        session: Box::new(NativeSession::new(Arc::new(catalog), decls)),
    };
    let mut s = open(cx, Box::new(client));
    let uid = add(&mut s, "acme.lines", [40.0, 40.0], json!({}));
    s.view.update(&mut s.vcx, |w, _| {
        w.canvas.viewport.zoom = 1.0;
        w.canvas.viewport.pan = weave_view::Point::new(0.0, 0.0);
    });
    refresh(&mut s);

    let bounds =
        |s: &mut Shell, id: String| s.vcx.debug_bounds(leak(id.clone())).unwrap_or_else(|| panic!("{id}"));
    let field = bounds(&mut s, format!("node-field:{uid}:n"));
    let separator = bounds(&mut s, format!("node-field:{uid}:status-line"));
    let status = bounds(&mut s, format!("node-field:{uid}:status"));
    assert!((f32::from(field.size.height) - 32.0).abs() < 0.5, "number row: {field:?}");
    assert!((f32::from(separator.size.height) - 10.0).abs() < 0.5, "separator row: {separator:?}");
    assert!(
        (f32::from(status.size.height) - (weave_gpui::TEXT_ROW as f32 + weave_gpui::TEXT_LINE as f32)).abs()
            < 0.5,
        "two-line status row: {status:?}"
    );
    let node = bounds(&mut s, format!("node:{uid}"));
    let form_h = s.view.read_with(&s.vcx, |w, _| w.canvas.graph.nodes[&uid].form_height);

    // The display now holds two lines instead of one.
    s.view.update(&mut s.vcx, |w, cx| {
        w.canvas.graph.nodes.get_mut(&uid).unwrap().displays.insert("status".into(), json!("one\ntwo"));
        let m = w.canvas.metrics;
        w.canvas.set_metrics(m);
        cx.notify();
    });
    refresh(&mut s);

    let status2 = bounds(&mut s, format!("node-field:{uid}:status"));
    let node2 = bounds(&mut s, format!("node:{uid}"));
    let form_h2 = s.view.read_with(&s.vcx, |w, _| w.canvas.graph.nodes[&uid].form_height);
    assert_eq!(node2.size.height, node.size.height, "the node keeps its height");
    assert_eq!(form_h2, form_h, "its form keeps its height");
    assert_eq!(status2.size.height, status.size.height, "the status row keeps its two lines");
}

/// A node whose kind describes itself, its ports and its controls.
fn described_client() -> Local {
    use std::sync::Arc;
    use weave_control::{Control, native::NativeSession};
    use weave_core::declaration::Declaration;
    use weave_core::kernels::{Catalog, Entry};
    use weave_core::node::{Kernel, KernelError, KernelOutput};
    use weave_core::value::ValueMap;

    struct Idle;
    impl Kernel for Idle {
        fn compute(
            &mut self,
            _inputs: &ValueMap,
            _ctx: &mut weave_core::node::Context,
        ) -> Result<KernelOutput, KernelError> {
            Ok(KernelOutput::Nothing)
        }
    }

    let long = "A long description that has to wrap. ".repeat(8);
    let decl: Declaration = serde_json::from_value(json!({
        "format": weave_core::declaration::FORMAT,
        "kind": "acme.described",
        "execution": "native",
        "meta": {"name": "Described", "class": "Test", "summary": "What the node does",
                 "description": "The long account"},
        "ports": {
            "inputs": [{"name": "x", "type": "float", "description": "What goes in"}],
            "outputs": [{"name": "y", "type": "float", "description": "What comes out"}]
        },
        "controls": [
            {"kind": "float", "name": "gain", "label": "Gain", "description": long, "default": 1.0},
            {"kind": "bool", "name": "on", "label": "On", "text": "Enabled",
             "description": "Turns it on"},
            {"kind": "float", "name": "bare", "description": "A field with no caption",
             "default": 2.0},
            {"kind": "action", "name": "go", "label": "Go", "description": "Runs it"}
        ]
    }))
    .unwrap();
    let mut catalog = Catalog::builtin();
    catalog.add(Entry::new("acme.described", decl, || Box::new(Idle)));
    let decls: Vec<Declaration> =
        catalog.kinds().into_iter().map(|k| catalog.get(k).unwrap().declaration.clone()).collect();
    Local {
        control: Control::new().with_drafts(true),
        session: Box::new(NativeSession::new(Arc::new(catalog), decls)),
    }
}

/// Rest the pointer at *at* until a hint would show.
fn rest_at(s: &mut Shell, at: gpui_kit::Point<gpui_kit::Pixels>) {
    s.vcx.simulate_mouse_move(at, None, Modifiers::none());
    s.vcx.executor().advance_clock(std::time::Duration::from_millis(700));
    s.vcx.run_until_parked();
    s.vcx.update(|w, _| w.refresh());
    s.vcx.run_until_parked();
}

fn hint_over(s: &mut Shell, over: String, says: &str) -> gpui_kit::Bounds<gpui_kit::Pixels> {
    // Away first, so the last hint is gone.
    rest_at(s, gpui_kit::point(gpui_kit::px(2.0), gpui_kit::px(2.0)));
    let at = center(s, over.clone());
    rest_at(s, at);
    s.vcx.debug_bounds(leak(format!("hint:{says}"))).unwrap_or_else(|| panic!("no hint {says:?} over {over}"))
}

#[gpui_kit::test]
fn descriptions_show_on_hover(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(described_client()));
    let n = add(&mut s, "acme.described", [60.0, 60.0], json!({}));
    let long = "A long description that has to wrap. ".repeat(8);

    hint_over(&mut s, format!("title:{n}"), "What the node does");
    hint_over(&mut s, format!("port:{n}:in:x"), "x (Float)\nWhat goes in");
    hint_over(&mut s, format!("label:{n}:out:y"), "y (Float)\nWhat comes out");

    let short = hint_over(&mut s, format!("node-field:{n}:on:toggle"), "Turns it on");
    let wide = hint_over(&mut s, format!("caption:node-field:{n}:gain"), &long);
    assert!(wide.size.width <= gpui_kit::px(320.0), "{wide:?}");
    assert!(wide.size.height > short.size.height * 2.0, "wrapped: {wide:?} against {short:?}");
    hint_over(&mut s, format!("node-field:{n}:bare"), "A field with no caption");
    hint_over(&mut s, format!("node-field:{n}:go:press"), "Runs it");

    // The inspector, once the node is selected.
    click(&mut s, format!("header:{n}"));
    hint_over(&mut s, format!("caption:{n}:field:gain"), &long);
    hint_over(&mut s, "field:on:toggle".into(), "Turns it on");
    hint_over(&mut s, "field:bare".into(), "A field with no caption");
    hint_over(&mut s, "field:go:press".into(), "Runs it");
}

#[gpui_kit::test]
fn a_hovered_port_still_drags_a_wire_and_shows_no_hint_while_wiring(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(described_client()));
    let a = add(&mut s, "acme.described", [40.0, 40.0], json!({}));
    let b = add(&mut s, "acme.described", [400.0, 40.0], json!({}));
    let from = center(&mut s, format!("port:{a}:out:y"));
    let to = center(&mut s, format!("port:{b}:in:x"));
    hint_over(&mut s, format!("port:{a}:out:y"), "y (Float)\nWhat comes out");
    s.vcx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    s.vcx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    s.vcx.executor().advance_clock(std::time::Duration::from_millis(700));
    s.vcx.run_until_parked();
    s.vcx.update(|w, _| w.refresh());
    s.vcx.run_until_parked();
    assert!(s.vcx.debug_bounds(leak("hint:x (Float)\nWhat goes in".to_string())).is_none());
    s.vcx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    s.vcx.run_until_parked();
    assert_eq!(call(&mut s, "graph.describe", json!({}))["wires"], json!([[a, "y", b, "x"]]));
}

/// A server that serves [`described_client`]'s graph, its kind naming an icon
/// only a plugin has; with no `kind.icons` it is a server from before them.
struct WithIcons {
    inner: Local,
    serves_icons: bool,
}

impl Client for WithIcons {
    fn needs_resync(&mut self) -> bool {
        self.inner.needs_resync()
    }

    fn call(&mut self, method: &str, params: J) -> Result<J, weave_view::ViewError> {
        if method == "kind.icons" {
            if !self.serves_icons {
                return self.inner.call("kind.no_such_method", params);
            }
            let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"></svg>"#;
            return Ok(json!({"sets": [
                {"set": "acme/a", "kinds": ["acme.described"], "icons": {"acme-only": svg}}
            ]}));
        }
        let mut reply = self.inner.call(method, params)?;
        if method == "graph.kinds" {
            for kind in reply["kinds"].as_array_mut().into_iter().flatten() {
                if kind["kind"] == "acme.described" {
                    kind["meta"]["icon"] = json!("acme-only");
                }
            }
        }
        Ok(reply)
    }
}

#[gpui_kit::test]
fn a_header_draws_its_plugins_icon(cx: &mut TestAppContext) {
    let client = WithIcons { inner: described_client(), serves_icons: true };
    let mut s = open(cx, Box::new(client));
    let n = add(&mut s, "acme.described", [60.0, 60.0], json!({}));
    assert!(s.vcx.debug_bounds(leak(format!("icon:{n}"))).is_some(), "no icon on the header");
}

#[gpui_kit::test]
fn a_server_without_plugin_icons_opens_as_before(cx: &mut TestAppContext) {
    let client = WithIcons { inner: described_client(), serves_icons: false };
    let mut s = open(cx, Box::new(client));
    let n = add(&mut s, "acme.described", [60.0, 60.0], json!({}));
    assert!(s.vcx.debug_bounds(leak(format!("title:{n}"))).is_some());
    assert!(s.vcx.debug_bounds(leak(format!("icon:{n}"))).is_none());
}

/// The add-node menu's rows say what their kind does: under Browse Nodes, in
/// the search results and in a dropped wire's list; other rows say nothing.
#[gpui_kit::test]
fn the_add_node_menu_tells_what_a_node_does(cx: &mut TestAppContext) {
    fn tips<'a>(rows: &'a [menu::Row], out: &mut Vec<(&'a str, Option<&'a str>)>) {
        for row in rows {
            if let Some(e) = row.entry() {
                out.push((&e.selector, e.tooltip.as_deref()));
            }
            if let menu::Row::Sub(_, rows) = row {
                tips(rows, out);
            }
        }
    }
    let mut s = open(cx, Box::new(described_client()));
    cx.update(weave_gpui::bind_keys);
    let n = add(&mut s, "acme.described", [40.0, 40.0], json!({}));
    let node = center(&mut s, format!("node:{n}"));
    let empty = gpui_kit::point(node.x + gpui_kit::px(400.0), node.y + gpui_kit::px(100.0));
    right_click(&mut s, empty);

    // A kind's summary, not its description; no other row has a tooltip.
    let rows = s.view.read_with(&s.vcx, |w, _| {
        let menu = w.menus.menu().expect("the canvas menu");
        MenuSnapshot::of(w).rows(menu)
    });
    let mut all = Vec::new();
    tips(&rows, &mut all);
    let told = |selector: &str| all.iter().find(|(s, _)| *s == selector).expect("a row").1;
    assert_eq!(told("menu:browse:place:acme.described"), Some("What the node does"));
    assert_eq!(told("menu:browse:Test"), None, "a class");
    assert_eq!(told("menu:weave.canvas.select-all"), None, "a command");

    // Shown on a search result, beside the menu.
    s.vcx.simulate_input("Described");
    s.vcx.run_until_parked();
    rest_at(&mut s, gpui_kit::point(gpui_kit::px(2.0), gpui_kit::px(2.0)));
    let result = s.vcx.debug_bounds("menu:place:acme.described").expect("the search lists it");
    rest_at(&mut s, result.center());
    let tip = s.vcx.debug_bounds("menu-tip:What the node does").expect("its summary");
    assert!(tip.left() >= result.right() || tip.right() <= result.left(), "{tip:?} {result:?}");

    // And on the row placing it under Browse Nodes, two submenus in: the
    // menu is back once the search is empty.
    for _ in "Described".chars() {
        s.vcx.simulate_keystrokes("backspace");
    }
    s.vcx.run_until_parked();
    for row in ["menu:browse", "menu:browse:Test"] {
        let at = center(&mut s, row.into());
        rest_at(&mut s, at);
    }
    assert!(s.vcx.debug_bounds("menu-tip:What the node does").is_none(), "gone with the pointer");
    let at = center(&mut s, "menu:browse:place:acme.described".into());
    rest_at(&mut s, at);
    assert!(s.vcx.debug_bounds("menu-tip:What the node does").is_some());
    s.vcx.simulate_keystrokes("escape escape escape");
    s.vcx.run_until_parked();
    assert!(s.vcx.debug_bounds("menu").is_none(), "Esc closes the menus");
    assert!(s.vcx.debug_bounds("menu-tip:What the node does").is_none(), "and the tooltip");

    // The list a dropped wire opens.
    let c = add(&mut s, "acme.described", [40.0, 300.0], json!({}));
    let from = center(&mut s, format!("port:{c}:out:y"));
    let drop = gpui_kit::point(from.x + gpui_kit::px(300.0), from.y);
    drag(&mut s, from, drop);
    let at = center(&mut s, "catalog:acme.described".into());
    rest_at(&mut s, at);
    assert!(s.vcx.debug_bounds("menu-tip:What the node does").is_some());
}

/// Move the pointer to *at*, then let *ms* pass.
fn move_then_wait(s: &mut Shell, at: gpui_kit::Point<gpui_kit::Pixels>, ms: u64) {
    s.vcx.simulate_mouse_move(at, None, Modifiers::none());
    s.vcx.run_until_parked();
    s.vcx.executor().advance_clock(std::time::Duration::from_millis(ms));
    s.vcx.run_until_parked();
}

#[gpui_kit::test]
fn a_submenu_waits_for_the_pointer_on_its_way_into_it(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    let a = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({}));
    let node = center(&mut s, format!("node:{a}"));
    right_click(&mut s, gpui_kit::point(node.x + gpui_kit::px(400.0), node.y + gpui_kit::px(100.0)));
    let styles = center(&mut s, "menu:styles".into());
    move_then_wait(&mut s, styles, 100);
    assert!(s.vcx.debug_bounds("menu:themes").is_none(), "not at once");
    move_then_wait(&mut s, styles, 60);
    assert!(s.vcx.debug_bounds("menu:themes").is_some(), "rested on");

    // Over the next item on the way in: it stays, however long after.
    let plugins = center(&mut s, "menu:plugins".into());
    move_then_wait(&mut s, plugins, 100);
    assert!(s.vcx.debug_bounds("menu:themes").is_some(), "not the instant the item is left");
    let themes = center(&mut s, "menu:themes".into());
    move_then_wait(&mut s, themes, 100);
    assert!(s.vcx.debug_bounds("menu:themes").is_some());
    let grid = center(&mut s, "menu:grid-style".into());
    move_then_wait(&mut s, grid, 1000);
    assert!(s.vcx.debug_bounds("menu:grid:dots").is_some(), "in the submenu, which works");

    // Sideways over that item is on the way too, for as long as it takes.
    let to = |dx: f32| gpui_kit::point(plugins.x + gpui_kit::px(dx), plugins.y);
    move_then_wait(&mut s, to(0.0), 100);
    for dx in [10.0, 20.0, 30.0, 40.0] {
        move_then_wait(&mut s, to(dx), 50);
        assert!(s.vcx.debug_bounds("menu:themes").is_some(), "still moving");
    }
    move_then_wait(&mut s, to(40.0), 50);
    assert!(s.vcx.debug_bounds("menu:themes").is_none(), "paused on another item");

    // Straight onto another item: no longer than a submenu takes to open.
    move_then_wait(&mut s, styles, 150);
    assert!(s.vcx.debug_bounds("menu:themes").is_some());
    move_then_wait(&mut s, plugins, 100);
    move_then_wait(&mut s, plugins, 50);
    assert!(s.vcx.debug_bounds("menu:themes").is_none(), "at rest on another item");
}

/// The entries of the open menu, submenus included, but not those that
/// belong to the place it opened in.
fn listed(s: &mut Shell) -> Vec<(String, bool)> {
    s.view.read_with(&s.vcx, |w, _| {
        let items = MenuSnapshot::of(w).items(w.menus.menu().expect("a menu is open"));
        items.into_iter().map(|(label, _, item, _)| (label, item.is_enabled())).collect()
    })
}

#[gpui_kit::test]
fn a_panel_has_the_menus_of_its_node_and_of_its_fields(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(text_op_client()));
    cx.update(weave_gpui::bind_keys);
    let a = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({"B": 2.0, "op": "*"}));
    let b = add(&mut s, "weave.math.arithmetic", [400.0, 40.0], json!({}));
    let mirror = s.view.update(&mut s.vcx, |w, cx| DockHost::mirror_node(&w.canvas, &mut w.panels, &a, cx));
    s.vcx.run_until_parked();
    click(&mut s, format!("header:{b}"));

    // A field's row: the menu it has on the node, over the panel.
    let on_node = field_row(&mut s, &a, "B");
    right_click(&mut s, on_node);
    let same = listed(&mut s);
    s.vcx.simulate_keystrokes("escape");
    let row = s.vcx.debug_bounds(leak(format!("{mirror}/field:B"))).expect("the mirror's row");
    let at = gpui_kit::point(row.left() + gpui_kit::px(4.0), row.center().y);
    right_click(&mut s, at);
    assert_eq!(listed(&mut s), same);
    let menu = s.vcx.debug_bounds("menu").expect("drawn");
    assert!((menu.top() - at.y).abs() < gpui_kit::px(2.0), "at the pointer: {menu:?} {at:?}");
    let window = s.vcx.update(|w, _| w.viewport_size());
    assert!(menu.right() <= window.width && menu.bottom() <= window.height, "{menu:?} in {window:?}");
    click(&mut s, "menu:field:step-up".into());
    assert_eq!(param(&mut s, &a, "B"), json!(3.0));
    assert!(s.vcx.debug_bounds("menu").is_none());

    // In a text box: its edits, on the box in the panel.
    let input = center(&mut s, format!("{mirror}/field:op:input"));
    right_click(&mut s, input);
    assert_eq!(enabled(&mut s, "menu:field:copy-text"), Some(false), "nothing selected");
    click(&mut s, "menu:field:select-all".into());
    right_click(&mut s, input);
    click(&mut s, "menu:field:copy-text".into());
    let text = s.vcx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text()));
    assert_eq!(text.as_deref(), Some("*"));
    s.vcx.update(|_, cx| cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("-".into())));
    right_click(&mut s, input);
    click(&mut s, "menu:field:paste-text".into());
    s.vcx.simulate_keystrokes("enter");
    s.vcx.run_until_parked();
    assert_eq!(param(&mut s, &a, "op"), json!("-"));

    // Its title: the node's menu, the node selected as on the canvas.
    assert!(s.view.read_with(&s.vcx, |w, _| w.canvas.selection.contains(&b)));
    let title = center(&mut s, format!("{mirror}/panel-title"));
    right_click(&mut s, title);
    let from_panel = listed(&mut s);
    assert!(s.view.read_with(&s.vcx, |w, _| w.canvas.selection.iter().eq([&a])));
    // A right press beside it closes it and opens the menu of what is there.
    let header = center(&mut s, format!("header:{a}"));
    right_click(&mut s, header);
    assert_eq!(listed(&mut s), from_panel, "one menu wherever the node is");
    s.vcx.simulate_keystrokes("escape");
    s.vcx.run_until_parked();
    right_click(&mut s, title);
    click(&mut s, "menu:weave.canvas.duplicate-selection".into());
    let graph = call(&mut s, "graph.describe", json!({}));
    assert_eq!(graph["nodes"].as_array().unwrap().len(), 3);

    // Dragged off, or let go elsewhere: no menu.
    s.vcx.simulate_mouse_down(title, MouseButton::Right, Modifiers::none());
    s.vcx.simulate_mouse_up(input, MouseButton::Right, Modifiers::none());
    s.vcx.run_until_parked();
    assert!(s.vcx.debug_bounds("menu").is_none());
}

#[gpui_kit::test]
fn a_groups_panel_has_its_members_menus(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    cx.update(weave_gpui::bind_keys);
    let a = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({}));
    let b = add(&mut s, "weave.math.arithmetic", [40.0, 260.0], json!({}));
    s.view.update(&mut s.vcx, |w, _| w.canvas.selection = [a.clone(), b.clone()].into_iter().collect());
    assert!(menu_command(&mut s, MenuCommand::Action(GROUP)));
    refresh(&mut s);
    let title = center(&mut s, "panel-title".into());
    right_click(&mut s, title);
    assert!(s.vcx.debug_bounds("menu:configure-group").is_some(), "the group's");
    s.vcx.simulate_keystrokes("escape");
    s.vcx.run_until_parked();
    let row = s.vcx.debug_bounds(leak(format!("{b}/field:B"))).expect("a member's row");
    right_click(&mut s, gpui_kit::point(row.left() + gpui_kit::px(4.0), row.center().y));
    click(&mut s, "menu:field:step-up".into());
    assert_ne!(param(&mut s, &b, "B"), param(&mut s, &a, "B"), "that member's");
}

#[gpui_kit::test]
fn every_menu_entry_that_names_an_icon_has_one(cx: &mut TestAppContext) {
    fn check(rows: &[menu::Row], cx: &gpui_kit::App) {
        for row in rows {
            if let Some(e) = row.entry() {
                if let Some(stem) = e.icon {
                    assert!(lace_widgets::icons::named(stem, cx).is_some(), "{}: no icon {stem}", e.label);
                }
                let pictured = e.icon.is_some() || e.dots.is_some();
                assert!(e.checked.is_none() || pictured, "{} has a check and no icon", e.label);
            }
            if let menu::Row::Sub(_, rows) = row {
                check(rows, cx);
            }
        }
    }
    let mut s = open(cx, Box::new(Local::native()));
    let a = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({}));
    s.view.update(&mut s.vcx, |w, cx| DockHost::mirror_node(&w.canvas, &mut w.panels, &a, cx));
    s.vcx.run_until_parked();
    let at = weave_view::Point::new(0.0, 0.0);
    for target in [MenuTarget::Canvas, MenuTarget::Node(a)] {
        let menu = menu::CanvasMenu::new(target, at);
        let rows = s.view.read_with(&s.vcx, |w, _| MenuSnapshot::of(w).rows(&menu));
        s.vcx.update(|_, cx| check(&rows, cx));
        let label = |selector: &str| {
            let items = s.view.read_with(&s.vcx, |w, _| MenuSnapshot::of(w).items(&menu));
            items.into_iter().find(|i| i.3 == selector).map(|i| i.0)
        };
        assert_eq!(label("menu:panel-accent").as_deref(), Some("Accent Colour in Panel"));
    }
}

#[gpui_kit::test]
fn ports_without_a_description_and_the_minimap_say_what_they_are(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    let a = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({}));
    s.view.update(&mut s.vcx, |w, _| {
        let kind = w.canvas.graph.nodes[&a].kind.clone();
        let decl = w.canvas.kinds.get_mut(&kind).expect("listed");
        for side in ["inputs", "outputs"] {
            for port in decl["ports"][side].as_array_mut().into_iter().flatten() {
                port.as_object_mut().unwrap().remove("description");
            }
        }
    });
    let type_label = s.view.read_with(&s.vcx, |w, _| w.canvas.graph.nodes[&a].inputs[0].type_label.clone());
    let says = weave_view::geometry::port_label("A", &type_label);
    hint_over(&mut s, format!("port:{a}:in:A"), &says);
    hint_over(&mut s, "minimap:fit".into(), "Fit View");
    hint_over(&mut s, "minimap:snap".into(), "Disable Grid Snapping");
}

#[gpui_kit::test]
fn a_generic_port_reads_any_on_the_canvas(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    let n = add(&mut s, "GenericDisplay", [40.0, 40.0], json!({}));
    let (datatype, type_label) = s.view.read_with(&s.vcx, |w, _| {
        let p = &w.canvas.graph.nodes[&n].inputs[0];
        (p.datatype.clone(), p.type_label.clone())
    });
    assert_eq!(datatype, "Generic", "wire identifier stays Generic");
    assert_eq!(type_label, "Any", "shown name is Any");
    let shown = weave_view::geometry::port_label("data", &type_label);
    assert_eq!(shown, "data (Any)");
    s.view.update(&mut s.vcx, |w, _| {
        let kind = w.canvas.graph.nodes[&n].kind.clone();
        let decl = w.canvas.kinds.get_mut(&kind).expect("listed");
        for port in decl["ports"]["inputs"].as_array_mut().into_iter().flatten() {
            port.as_object_mut().unwrap().remove("description");
        }
    });
    hint_over(&mut s, format!("port:{n}:in:data"), "data (Any)");
    hint_over(&mut s, format!("label:{n}:in:data"), "data (Any)");
}

/// The Edit submenu: what needs a selection is greyed out without one.
#[gpui_kit::test]
fn the_edit_submenu_copies_pastes_and_inverts_the_selection(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    let a = add(&mut s, "weave.core.constant", [40.0, 40.0], json!({}));
    let b = add(&mut s, "weave.math.arithmetic", [340.0, 40.0], json!({}));
    let pick = |s: &mut Shell, entry: &'static str| {
        open_canvas_menu(s);
        click(s, "menu:edit".into());
        click(s, entry.into());
    };
    let selected = |s: &mut Shell| s.view.read_with(&s.vcx, |w, _| w.canvas.selection.clone());
    let enabled = |s: &mut Shell, id: &str| {
        let menu = menu::CanvasMenu::new(MenuTarget::Canvas, weave_view::Point::new(0.0, 0.0));
        let items = s.view.read_with(&s.vcx, |w, _| MenuSnapshot::of(w).items(&menu));
        items.iter().find(|i| i.3 == format!("menu:{id}")).expect("listed").2.is_enabled()
    };
    s.view.update(&mut s.vcx, |w, _| w.canvas.selection.clear());
    for id in [actions::COPY, actions::PASTE, actions::DUPLICATE, actions::DELETE] {
        assert!(!enabled(&mut s, id), "{id} with nothing selected or copied");
    }

    pick(&mut s, "menu:weave.canvas.invert-selection");
    assert_eq!(selected(&mut s), [a.clone(), b.clone()].into_iter().collect(), "none becomes all");
    s.view.update(&mut s.vcx, |w, _| w.canvas.selection = [a.clone()].into_iter().collect());
    pick(&mut s, "menu:weave.canvas.invert-selection");
    assert_eq!(selected(&mut s), [b].into_iter().collect(), "the others");

    pick(&mut s, "menu:weave.canvas.copy");
    pick(&mut s, "menu:weave.canvas.paste");
    assert_eq!(call(&mut s, "graph.describe", json!({}))["nodes"].as_array().unwrap().len(), 3);
}

/// Weave has no toolbar: a refusal is a note in the corner, over the panels,
/// until a command works or a person puts it away.
#[gpui_kit::test]
fn a_refusal_is_a_note_that_can_be_put_away(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    refresh(&mut s);
    let canvas = s.vcx.debug_bounds("canvas").expect("drawn");
    let bar = s.vcx.debug_bounds("title-bar").expect("drawn");
    assert!(canvas.top() - bar.bottom() < gpui_kit::px(10.0), "nothing between them: {canvas:?}");
    assert!(s.vcx.debug_bounds("status").is_none(), "nothing to say");
    s.view.update(&mut s.vcx, |w, cx| {
        w.status = Some("no such file".into());
        cx.notify();
    });
    s.vcx.run_until_parked();
    assert!(s.vcx.debug_bounds("status").is_some());
    assert_eq!(s.vcx.debug_bounds("canvas").unwrap(), canvas, "it moves nothing");
    click(&mut s, "status:close".into());
    assert!(s.vcx.debug_bounds("status").is_none(), "put away");
}

/// The gaps between the minimap's buttons are even in device pixels.
#[gpui_kit::test]
fn the_minimaps_buttons_are_evenly_spaced(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    refresh(&mut s);
    let ids = ["pin", "snap", "align", "reset", "fit"];
    let at: Vec<_> = ids
        .map(|b| s.vcx.debug_bounds(leak(format!("minimap:{b}"))).expect("a button"))
        .into_iter()
        .collect();
    let steps: Vec<f32> = at.windows(2).map(|w| f32::from(w[1].left() - w[0].left())).collect();
    assert!(steps.iter().all(|d| (d - steps[0]).abs() < 0.01), "{steps:?}");
}

/// A menu opened anywhere is whole within the window, its submenus too.
#[gpui_kit::test]
fn a_menu_at_the_canvas_edge_stays_whole(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    refresh(&mut s);
    let canvas = s.vcx.debug_bounds("canvas").expect("drawn");
    let window = s.vcx.update(|w, _| w.viewport_size());
    let edge = gpui_kit::px(6.0);
    for at in [
        gpui_kit::point(canvas.left() + edge, canvas.bottom() - edge),
        gpui_kit::point(canvas.center().x, canvas.bottom() - edge),
        gpui_kit::point(canvas.center().x, canvas.center().y),
        gpui_kit::point(canvas.right() - edge, canvas.bottom() - edge),
    ] {
        right_click(&mut s, at);
        let whole = |s: &mut Shell, what: &str| {
            let b = s.vcx.debug_bounds(leak(what.to_string())).unwrap_or_else(|| panic!("{what} at {at:?}"));
            assert!(b.top() >= gpui_kit::px(0.0) && b.left() >= gpui_kit::px(0.0), "{what} at {at:?}: {b:?}");
            assert!(b.bottom() <= window.height && b.right() <= window.width, "{what} at {at:?}: {b:?}");
            b
        };
        let menu = whole(&mut s, "menu");
        whole(&mut s, "menu:file");
        whole(&mut s, "menu:search");
        // The click is at the menu's edge, not in it, where one side has room.
        if menu.size.height < at.y {
            assert!(
                menu.bottom() <= at.y + gpui_kit::px(1.0) || menu.top() >= at.y - gpui_kit::px(1.0),
                "{menu:?} {at:?}"
            );
        }
        s.vcx.simulate_input("a");
        s.vcx.run_until_parked();
        let found = whole(&mut s, "menu");
        let field = whole(&mut s, "menu:search");
        // Fewer results: the field stays where it is.
        s.vcx.simulate_input("rith");
        s.vcx.run_until_parked();
        assert_eq!(s.vcx.debug_bounds("menu:search").unwrap(), field);
        assert!(s.vcx.debug_bounds("menu").unwrap().size.height < found.size.height, "fewer results");
        s.vcx.simulate_keystrokes("escape");
        s.vcx.run_until_parked();
        if s.view.read_with(&s.vcx, |w, _| w.menus.menu().is_some()) {
            menu_command(&mut s, MenuCommand::Menu(MenuOp::Close));
            s.vcx.run_until_parked();
        }
    }
}

/// A search shows twelve nodes at once and scrolls to the rest.
#[gpui_kit::test]
fn a_search_shows_twelve_nodes_and_scrolls_to_the_others(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    cx.update(weave_gpui::bind_keys);
    refresh(&mut s);
    open_canvas_menu(&mut s);
    let was = s.vcx.debug_bounds("menu").unwrap();
    s.vcx.simulate_input("a");
    s.vcx.run_until_parked();
    let rows: Vec<String> = s.view.read_with(&s.vcx, |w, _| {
        let menu = w.menus.menu().expect("open");
        MenuSnapshot::of(w).items(menu).into_iter().map(|i| i.3).collect()
    });
    assert!(rows.len() > 14, "{} found", rows.len());
    let field = s.vcx.debug_bounds("menu:search").expect("on top");
    let menu = s.vcx.debug_bounds("menu").unwrap();
    assert_eq!(menu.origin, was.origin, "in the menu's place, the field on top");
    let row = |s: &mut Shell, i: usize| s.vcx.debug_bounds(leak(rows[i].clone())).expect("a row");
    assert!(row(&mut s, 0).top() >= field.bottom());
    let tall = row(&mut s, 0).size.height;
    assert!(row(&mut s, 11).bottom() <= menu.bottom(), "twelve are in view");
    assert!((menu.bottom() - row(&mut s, 11).bottom()) < tall, "and no more: {menu:?}");

    // The wheel and the keys move the list, not the field.
    let over = row(&mut s, 5).center();
    s.vcx.simulate_event(gpui_kit::ScrollEvent {
        position: over,
        delta: gpui_kit::ScrollDelta::Pixels(gpui_kit::point(gpui_kit::px(0.0), gpui_kit::px(-60.0))),
        ..Default::default()
    });
    s.vcx.run_until_parked();
    assert!(row(&mut s, 13).bottom() <= menu.bottom() + tall, "scrolled");
    assert_eq!(s.vcx.debug_bounds("menu:search").unwrap(), field, "the field stays");
    s.vcx.simulate_keystrokes("up");
    s.vcx.run_until_parked();
    refresh(&mut s);
    assert!(
        row(&mut s, rows.len() - 1).bottom() <= menu.bottom() + gpui_kit::px(1.0),
        "Up from the first: the last"
    );
}

/// A menu takes the keyboard without putting out the canvas's frame: what it
/// focuses was on the canvas when that was last drawn.
#[gpui_kit::test]
fn a_menu_opened_on_the_canvas_keeps_its_frame_lit(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    let a = add(&mut s, "weave.math.arithmetic", [40.0, 40.0], json!({}));
    refresh(&mut s);
    let at = weave_view::Point::new(8.0, 8.0);
    for target in [MenuTarget::Canvas, MenuTarget::Node(a), MenuTarget::Canvas] {
        let view = s.view.clone();
        // Before another frame is drawn.
        s.vcx.update(|window, cx| {
            let open = MenuCommand::Menu(MenuOp::Open { target: target.clone(), at });
            assert!(view.read(cx).canvas_focused(window, cx), "to begin with");
            view.update(cx, |w, cx| w.dispatch_menu_command(open, window, cx));
            assert!(view.read(cx).canvas_focused(window, cx), "{target:?}: at once");
        });
        s.vcx.run_until_parked();
        assert!(s.vcx.debug_bounds("menu").is_some());
        let view = s.view.clone();
        assert!(s.vcx.update(|window, cx| view.read(cx).canvas_focused(window, cx)), "and after");
        menu_command(&mut s, MenuCommand::Menu(MenuOp::Close));
        s.vcx.run_until_parked();
    }
}

/// Demo nodes are hidden from Browse Nodes, remain searchable with "Demo"
/// beside the name, and saved graphs with removed node kinds still open as
/// unknown placeholder nodes.
#[gpui_kit::test]
fn demo_nodes_leave_browse_menu_but_stay_searchable(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    let at = weave_view::Point::new(100.0, 100.0);
    menu_command(&mut s, MenuCommand::Menu(MenuOp::Open { target: MenuTarget::Canvas, at }));
    s.vcx.run_until_parked();
    let browse = s.view.read_with(&s.vcx, |w, _| {
        let menu = w.menus.menu().expect("the canvas menu");
        MenuSnapshot::of(w).rows(menu)
    });
    let browse_sub = browse
        .iter()
        .find_map(|r| match r {
            weave_gpui::menu::Row::Sub(e, items) if e.selector == "menu:browse" => Some(items),
            _ => None,
        })
        .expect("Browse Nodes submenu");
    assert!(
        browse_sub.iter().all(|r| !matches!(r, weave_gpui::menu::Row::Sub(e, _) if e.label == "Demo")),
        "Demo class must not appear in Browse Nodes"
    );

    // Search still finds Demo nodes with "Demo" in the hint beside the name.
    s.vcx.simulate_input("countdown");
    s.vcx.run_until_parked();
    let results = s.view.read_with(&s.vcx, |w, _| {
        let menu = w.menus.menu().expect("the canvas menu");
        MenuSnapshot::of(w).rows(menu)
    });
    let found = results
        .iter()
        .find_map(|r| match r {
            weave_gpui::menu::Row::Item(e) if e.selector == "menu:place:CountdownTimer" => Some(e),
            _ => None,
        })
        .expect("CountdownTimer found by node search");
    assert!(found.hint.contains("Demo"), "expected Demo beside the name, got {:?}", found.hint);
    assert!(s.vcx.debug_bounds("menu:place:CountdownTimer").is_some());

    // Loading a saved graph with removed node kinds keeps them as unknown nodes.
    let session = json!({
        "format": "weave-document-1",
        "meta": {},
        "canvas": {},
        "panels": [],
        "groups": [],
        "connections": [],
        "nodes": [
            {"id": "old-table", "class": "ArrayTable", "document": {"position": [0, 0]}},
            {"id": "old-reader", "class": "SimpleTextReader", "document": {"position": [300, 0]}}
        ]
    });
    let loaded = call(&mut s, "session.load", json!({"text": session.to_string()}));
    assert_eq!(loaded["dropped_wires"], json!([]));
    refresh(&mut s);
    let nodes = call(&mut s, "graph.describe", json!({}))["nodes"].as_array().unwrap().clone();
    assert_eq!(nodes.len(), 2);
}

#[gpui_kit::test]
fn followup_failure_is_quiet_omits_waiting_note_and_links_to_first_real_cause(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    let a = add(&mut s, "IntegerInput", [0.0, 0.0], json!({}));
    let b = add(&mut s, "IntegerInput", [0.0, 140.0], json!({}));
    let div = add(&mut s, "weave.math.arithmetic", [260.0, 40.0], json!({}));
    let add_n = add(&mut s, "weave.math.arithmetic", [560.0, 40.0], json!({}));
    let sqrt = add(&mut s, "weave.math.unary", [860.0, 40.0], json!({}));

    call(&mut s, "node.rename", json!({"uid": div, "title": "Divide"}));
    call(&mut s, "node.rename", json!({"uid": add_n, "title": "Add"}));
    call(&mut s, "node.rename", json!({"uid": sqrt, "title": "Sqrt"}));
    call(&mut s, "param.set", json!({"uid": a, "name": "internal_value", "value": 10}));
    call(&mut s, "param.set", json!({"uid": b, "name": "internal_value", "value": 0}));
    call(&mut s, "param.set", json!({"uid": div, "name": "op", "value": "true_divide"}));
    call(&mut s, "param.set", json!({"uid": sqrt, "name": "op", "value": "sqrt"}));
    call(&mut s, "wire.connect", json!({"src": a, "output": "value", "dst": div, "input": "A"}));
    call(&mut s, "wire.connect", json!({"src": b, "output": "value", "dst": div, "input": "B"}));
    call(&mut s, "wire.connect", json!({"src": div, "output": "result", "dst": add_n, "input": "B"}));
    call(&mut s, "wire.connect", json!({"src": add_n, "output": "result", "dst": sqrt, "input": "val"}));

    call(&mut s, "graph.evaluate", json!({}));
    refresh(&mut s);

    // Confirm upstream flags and port-label wording on Sqrt.
    let (div_node, add_node, sqrt_node) = s.view.read_with(&s.vcx, |w, _| {
        (
            w.canvas.graph.nodes[&div].clone(),
            w.canvas.graph.nodes[&add_n].clone(),
            w.canvas.graph.nodes[&sqrt].clone(),
        )
    });
    assert!(!div_node.error_upstream);
    assert_eq!(div_node.error.as_deref(), Some("Cannot divide by zero"));
    assert!(add_node.error_upstream);
    assert!(sqrt_node.error_upstream);
    assert_eq!(sqrt_node.error.as_deref(), Some("No value for val (Number): \"Add\" failed"));

    // Mark all three waiting: only the real failure shows the waiting note.
    s.view.update(&mut s.vcx, |w, cx| {
        for u in [&div, &add_n, &sqrt] {
            w.canvas.graph.nodes.get_mut(u).unwrap().waiting = true;
        }
        w.canvas.selection.clear();
        w.canvas.selection.insert(sqrt.clone());
        cx.notify();
    });
    s.vcx.run_until_parked();

    assert!(s.vcx.debug_bounds(leak(format!("error:{div}"))).is_some());
    assert!(s.vcx.debug_bounds(leak(format!("waiting:{div}"))).is_some(), "real failure shows waiting note");
    assert!(s.vcx.debug_bounds(leak(format!("error:{add_n}"))).is_some());
    assert!(
        s.vcx.debug_bounds(leak(format!("waiting:{add_n}"))).is_none(),
        "follow-up must not show waiting note"
    );
    assert!(s.vcx.debug_bounds(leak(format!("error:{sqrt}"))).is_some());
    assert!(
        s.vcx.debug_bounds(leak(format!("waiting:{sqrt}"))).is_none(),
        "follow-up must not show waiting note"
    );
    assert!(
        s.vcx.debug_bounds("inspector:waiting").is_none(),
        "inspector must not show waiting note for follow-up failure"
    );
    assert!(
        s.vcx.debug_bounds(leak(format!("inspector:cause:{sqrt}"))).is_some(),
        "inspector shows link to first real cause"
    );

    // Move viewport far away, then click the cause link: selects Divide (not Add) and centres it.
    s.view.update(&mut s.vcx, |w, cx| {
        w.canvas.viewport.pan = weave_view::Point::new(-5000.0, -5000.0);
        w.canvas.generation += 1;
        cx.notify();
    });
    s.vcx.run_until_parked();
    click(&mut s, format!("inspector:cause:{sqrt}"));
    let (sel, pan, div_rect) = s.view.read_with(&s.vcx, |w, _| {
        (w.canvas.selection.clone(), w.canvas.viewport.pan, w.canvas.layout.node(&div).unwrap().rect)
    });
    assert!(sel.contains(&div), "expected Divide selected, got {sel:?}");
    assert!(!sel.contains(&add_n), "must jump to first real cause, not direct neighbour");
    assert!(pan.x > -4000.0 && pan.y > -4000.0, "expected viewport moved to Divide, got {pan:?}");
    let div_bounds = s.vcx.debug_bounds(leak(format!("node:{div}"))).expect("Divide node drawn in view");
    assert!(div_bounds.size.width > gpui_kit::px(0.0) && div_rect.w > 0.0);

    // Real failure gets red tint; follow-up gets none.
    assert!(weave_gpui::theme::state_visual(&div_node.state, !div_node.error_upstream).0[3] > 0);
    assert_eq!(weave_gpui::theme::state_visual(&sqrt_node.state, !sqrt_node.error_upstream).0[3], 0);

    // Muted text colour stays readable against canvas_bg in dark, light and dark_neo.
    let rel_lum = |rgb: [f32; 3]| {
        let lin = |c: f32| if c <= 0.03928 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) };
        0.2126 * lin(rgb[0]) + 0.7152 * lin(rgb[1]) + 0.0722 * lin(rgb[2])
    };
    for theme in ["dark", "light", "dark_neo"] {
        let ratio = s.view.update(&mut s.vcx, |w, cx| {
            use gpui_kit::component::ActiveTheme as _;
            assert!(w.set_theme(theme, cx), "theme {theme}");
            let m = cx.theme().muted_foreground.to_rgb();
            let bg = w.style.theme.canvas_bg;
            let l1 = rel_lum([m.r, m.g, m.b]);
            let l2 = rel_lum([bg[0] as f32 / 255.0, bg[1] as f32 / 255.0, bg[2] as f32 / 255.0]);
            (l1.max(l2) + 0.05) / (l1.min(l2) + 0.05)
        });
        assert!(ratio >= 3.0, "muted error contrast too low in {theme}: {ratio:.2}");
    }
}

#[gpui_kit::test]
fn chart_displays_draw_all_six_types_at_multiple_zooms_and_handle_bad_values(cx: &mut TestAppContext) {
    let samples: Vec<(&str, J)> = vec![
        (
            "line",
            json!({
                "type": "line",
                "title": "Wave",
                "x_label": "t",
                "y_label": "v",
                "series": [{"name": "s1", "y": [1.0, null, 3.0, 2.0]}]
            }),
        ),
        (
            "scatter",
            json!({
                "type": "scatter",
                "title": "Cloud",
                "x": [1.0, 2.0, 3.0],
                "y": [2.0, 1.0, 3.0],
                "color": [0.0, 0.5, 1.0],
                "color_scale": "plasma"
            }),
        ),
        (
            "bar",
            json!({
                "type": "bar",
                "title": "Totals",
                "labels": ["A", "B", "C"],
                "series": [{"name": "S", "values": [2.0, 5.0, 3.0]}]
            }),
        ),
        (
            "histogram",
            json!({
                "type": "histogram",
                "title": "Dist",
                "edges": [0.0, 1.0, 2.0, 3.0],
                "counts": [2.0, 5.0, 1.0]
            }),
        ),
        (
            "heatmap",
            json!({
                "type": "heatmap",
                "title": "Grid",
                "values": [[0.0, 1.0], [null, 3.0]]
            }),
        ),
        (
            "box",
            json!({
                "type": "box",
                "title": "Summary",
                "groups": [{"name": "G1", "min": 1.0, "q1": 2.0, "median": 3.0, "q3": 4.0, "max": 5.0, "outliers": [8.0]}]
            }),
        ),
    ];

    let mut s = open(cx, Box::new(Local::native()));
    // Replace the session's chart field in place on one node so tall rows never stack.
    let set_chart = |s: &mut Shell, uid: &str, value: J| {
        s.view.update(&mut s.vcx, |w, cx| {
            let node = w.canvas.graph.nodes.get_mut(uid).expect("node");
            node.displays.insert("chart_view".into(), value);
            w.canvas.generation += 1;
            cx.notify();
        });
        s.vcx.run_until_parked();
    };

    // Real chart nodes place cleanly in the window with their display control visible.
    for (i, kind) in ["LineChart", "ScatterChart", "BarChart", "HistogramChart", "HeatmapChart", "BoxChart"]
        .iter()
        .enumerate()
    {
        let uid = add(&mut s, kind, [60.0 + i as f64 * 40.0, 40.0], json!({}));
        let node_sel = format!("node-field:{uid}:chart_view:chart");
        assert!(s.vcx.debug_bounds(leak(node_sel)).is_some(), "{kind} chart display on node");
    }

    let line = add(&mut s, "LineChart", [80.0, 80.0], json!({}));
    click(&mut s, format!("header:{line}"));
    let node_sel = format!("node-field:{line}:chart_view:chart");
    let insp_sel = "field:chart_view:chart".to_string();

    for (label, value) in &samples {
        set_chart(&mut s, &line, value.clone());
        for zoom in [0.5_f64, 1.0, 2.0] {
            s.view.update(&mut s.vcx, |w, cx| {
                w.canvas.viewport.zoom = zoom;
                w.canvas.generation += 1;
                cx.notify();
            });
            s.vcx.run_until_parked();
            let nb = s.vcx.debug_bounds(leak(node_sel.clone())).expect(label);
            assert!(f32::from(nb.size.height) > 20.0, "{label} at zoom {zoom}");
            let ib = s.vcx.debug_bounds(leak(insp_sel.clone())).expect(label);
            assert!(f32::from(ib.size.height) > 50.0, "{label} inspector at zoom {zoom}");
        }
    }

    // No value, wrong value, and a new value update cleanly without panicking.
    set_chart(&mut s, &line, json!(null));
    assert!(s.vcx.debug_bounds(leak(node_sel.clone())).is_some());
    set_chart(&mut s, &line, json!({"type": "bogus"}));
    assert!(s.vcx.debug_bounds(leak(node_sel.clone())).is_some());
    set_chart(&mut s, &line, samples[0].1.clone());

    // Wheel over the chart inside the node zooms the canvas instead of being swallowed.
    s.view.update(&mut s.vcx, |w, cx| {
        w.canvas.viewport.pan = weave_view::Point::new(0.0, 0.0);
        w.canvas.viewport.zoom = 1.0;
        w.canvas.generation += 1;
        cx.notify();
    });
    s.vcx.run_until_parked();
    let chart_bounds = s.vcx.debug_bounds(leak(node_sel.clone())).unwrap();
    let header_bounds = s.vcx.debug_bounds(leak(format!("header:{line}"))).unwrap();
    let zoom_before = s.view.read_with(&s.vcx, |w, _| w.canvas.viewport.zoom);
    s.vcx.simulate_event(gpui_kit::ScrollEvent {
        position: chart_bounds.center(),
        delta: gpui_kit::ScrollDelta::Lines(gpui_kit::point(0.0, 2.0)),
        ..Default::default()
    });
    s.vcx.run_until_parked();
    let zoom_after = s.view.read_with(&s.vcx, |w, _| w.canvas.viewport.zoom);
    assert!(
        zoom_after > zoom_before,
        "wheel over chart must zoom canvas ({zoom_before} -> {zoom_after}); chart={chart_bounds:?} header={header_bounds:?}"
    );

    // Dragging the node by its header still moves it.
    let before_pos = s.view.read_with(&s.vcx, |w, _| w.canvas.graph.nodes[&line].pos);
    let h_from = center(&mut s, format!("header:{line}"));
    drag(&mut s, h_from, gpui_kit::point(h_from.x + gpui_kit::px(60.0), h_from.y + gpui_kit::px(40.0)));
    let after_pos = s.view.read_with(&s.vcx, |w, _| w.canvas.graph.nodes[&line].pos);
    assert!(after_pos != before_pos, "dragging header must move node");

    // Dark and light theme switches repaint cleanly.
    for theme in ["dark", "light", "dark"] {
        s.view.update(&mut s.vcx, |w, cx| {
            assert!(w.set_theme(theme, cx), "theme {theme}");
        });
        s.vcx.run_until_parked();
        assert!(s.vcx.debug_bounds(leak(node_sel.clone())).is_some());
    }
}

#[gpui_kit::test]
fn measure_chart_frame_times(cx: &mut TestAppContext) {
    use std::time::Instant;
    let mut s = open(cx, Box::new(Local::native()));
    let line = add(&mut s, "LineChart", [80.0, 80.0], json!({}));
    click(&mut s, format!("header:{line}"));
    let set_chart = |s: &mut Shell, uid: &str, value: J| {
        s.view.update(&mut s.vcx, |w, cx| {
            let node = w.canvas.graph.nodes.get_mut(uid).expect("node");
            node.displays.insert("chart_view".into(), value);
            w.canvas.generation += 1;
            cx.notify();
        });
        s.vcx.run_until_parked();
    };
    let line_pts: Vec<f64> = (0..4_000).map(|i| (i as f64 * 0.01).sin()).collect();
    let line_val = json!({"type": "line", "series": [{"name": "s1", "y": line_pts}]});
    set_chart(&mut s, &line, line_val);
    let frames = 20;
    let t0 = Instant::now();
    for _ in 0..frames {
        s.view.update(&mut s.vcx, |w, cx| {
            w.canvas.generation = w.canvas.generation.wrapping_add(1);
            cx.notify();
        });
        s.vcx.run_until_parked();
    }
    let line_ms = t0.elapsed().as_secs_f64() * 1000.0 / frames as f64;
    let nb = s.vcx.debug_bounds(leak(format!("node-field:{line}:chart_view:chart"))).expect("line bounds");
    let t_move = Instant::now();
    for i in 0..frames {
        let p = gpui_kit::point(
            nb.origin.x + gpui_kit::px(20.0 + (i as f32) * 3.0),
            nb.origin.y + gpui_kit::px(20.0 + (i as f32) * 2.0),
        );
        s.vcx.simulate_mouse_move(p, None, gpui_kit::Modifiers::default());
        s.vcx.run_until_parked();
    }
    let line_move_ms = t_move.elapsed().as_secs_f64() * 1000.0 / frames as f64;

    let heat_vals: Vec<Vec<f64>> =
        (0..100).map(|r| (0..100).map(|c| (r * 100 + c) as f64).collect()).collect();
    let heat_val = json!({"type": "heatmap", "values": heat_vals});
    set_chart(&mut s, &line, heat_val);
    let t1 = Instant::now();
    for _ in 0..frames {
        s.view.update(&mut s.vcx, |w, cx| {
            w.canvas.generation = w.canvas.generation.wrapping_add(1);
            cx.notify();
        });
        s.vcx.run_until_parked();
    }
    let heat_ms = t1.elapsed().as_secs_f64() * 1000.0 / frames as f64;
    let hb = s.vcx.debug_bounds(leak(format!("node-field:{line}:chart_view:chart"))).expect("heat bounds");
    let t_hm = Instant::now();
    for i in 0..frames {
        let p = gpui_kit::point(
            hb.origin.x + gpui_kit::px(20.0 + (i as f32) * 3.0),
            hb.origin.y + gpui_kit::px(20.0 + (i as f32) * 2.0),
        );
        s.vcx.simulate_mouse_move(p, None, gpui_kit::Modifiers::default());
        s.vcx.run_until_parked();
    }
    let heat_move_ms = t_hm.elapsed().as_secs_f64() * 1000.0 / frames as f64;
    eprintln!(
        "CHART_PERF line_frame={line_ms:.2}ms line_move={line_move_ms:.2}ms heat_frame={heat_ms:.2}ms heat_move={heat_move_ms:.2}ms"
    );
}

#[gpui_kit::test]
fn chart_slots_are_pruned_when_node_is_removed(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    let uid = add(&mut s, "LineChart", [80.0, 80.0], json!({}));
    s.view.update(&mut s.vcx, |w, cx| {
        w.canvas
            .graph
            .nodes
            .get_mut(&uid)
            .expect("node")
            .displays
            .insert("chart_view".into(), json!({"type": "line", "series": [{"y": [1.0, 2.0, 3.0]}]}));
        w.canvas.generation += 1;
        cx.notify();
    });
    s.vcx.run_until_parked();
    let before = s.view.read_with(&s.vcx, |w, _| w.edits.chart_count_for(&uid));
    assert!(before > 0, "chart slot should be created when node is shown");
    s.view.update(&mut s.vcx, |w, cx| {
        w.canvas.graph.nodes.remove(&uid);
        w.canvas.generation += 1;
        cx.notify();
    });
    s.vcx.run_until_parked();
    let after = s.view.read_with(&s.vcx, |w, _| w.edits.chart_count_for(&uid));
    assert_eq!(after, 0, "prune_cards must drop chart slots for removed nodes");
}

#[gpui_kit::test]
fn chart_settings_section_folds_syncs_and_updates_chart(cx: &mut TestAppContext) {
    use weave_view::panels::mirror_key;
    let mut s = open(cx, Box::new(Local::native()));
    cx.update(weave_gpui::bind_keys);

    // Every chart node opens with "Chart settings" closed, hiding its settings controls.
    for (i, kind) in ["LineChart", "ScatterChart", "BarChart", "HistogramChart", "HeatmapChart", "BoxChart"]
        .iter()
        .enumerate()
    {
        let uid = add(&mut s, kind, [60.0 + i as f64 * 40.0, 40.0], json!({}));
        let head = format!("node-field:{uid}:settings/settings:section");
        assert!(s.vcx.debug_bounds(leak(head)).is_some(), "{kind} settings header missing");
        assert!(
            s.vcx.debug_bounds(leak(format!("node-field:{uid}:title"))).is_none(),
            "{kind} title should be hidden while Chart settings is closed"
        );
    }

    // Wire a list source into LineChart so we also confirm wires follow geometry changes.
    let src = add(&mut s, "FloatRange", [40.0, 260.0], json!({}));
    let line = add(&mut s, "LineChart", [360.0, 240.0], json!({}));
    call(&mut s, "wire.connect", json!({"src": src, "output": "list", "dst": line, "input": "y"}));
    refresh(&mut s);

    let node_rect = |s: &mut Shell, uid: &str| {
        s.view.read_with(&s.vcx, |w, _| {
            w.canvas.layout.boxes.iter().find(|b| b.uid == uid).expect("node box").rect
        })
    };
    let chart_h = |s: &mut Shell, uid: &str| {
        let b = s.vcx.debug_bounds(leak(format!("node-field:{uid}:chart_view:chart"))).expect("chart bounds");
        f32::from(b.size.height)
    };
    let wire_target_y = |s: &mut Shell, uid: &str| {
        s.view.read_with(&s.vcx, |w, _| {
            let curve = w
                .canvas
                .layout
                .wires
                .iter()
                .find(|c| c.wire.dst == uid && c.wire.input == "y")
                .expect("wire");
            curve.points[3].y
        })
    };
    let port_y = |s: &mut Shell, uid: &str, port: &str| {
        s.view.read_with(&s.vcx, |w, _| {
            w.canvas
                .layout
                .boxes
                .iter()
                .find(|b| b.uid == uid)
                .expect("node box")
                .ports
                .iter()
                .find(|p| !p.output && p.name == port)
                .unwrap()
                .at
                .y
        })
    };

    let closed_rect = node_rect(&mut s, &line);
    let closed_chart_h = chart_h(&mut s, &line);
    assert_eq!(wire_target_y(&mut s, &line), port_y(&mut s, &line, "y"));

    // Open LineChart's mirror panel and open "Chart settings" from the mirror.
    let header = center(&mut s, format!("header:{line}"));
    right_click(&mut s, header);
    click(&mut s, "menu:mirror".into());
    let mirror = mirror_key(&line);
    let mirror_head = format!("{mirror}/field:settings/settings:section");
    assert!(s.vcx.debug_bounds(leak(mirror_head.clone())).is_some(), "mirror shows Chart settings");

    click(&mut s, mirror_head.clone());
    assert!(
        s.vcx.debug_bounds(leak(format!("node-field:{line}:title"))).is_some(),
        "opening Chart settings in mirror must open it in the node"
    );
    assert!(
        s.vcx.debug_bounds(leak(format!("node-field:{line}:series_count"))).is_some(),
        "Extra series lives inside Chart settings"
    );
    // Sibling labels inside the section share one aligned caption width.
    let cap_title = s.vcx.debug_bounds(leak(format!("caption:node-field:{line}:title"))).expect("title cap");
    let cap_x = s.vcx.debug_bounds(leak(format!("caption:node-field:{line}:x_label"))).expect("x_label cap");
    assert!(
        (f32::from(cap_title.size.width) - f32::from(cap_x.size.width)).abs() < 0.5,
        "section field captions must share one column width: {} vs {}",
        f32::from(cap_title.size.width),
        f32::from(cap_x.size.width)
    );
    let open_rect = node_rect(&mut s, &line);
    let open_chart_h = chart_h(&mut s, &line);
    assert!(open_rect.h > closed_rect.h, "node must grow when Chart settings opens");
    assert!(
        (open_chart_h - closed_chart_h).abs() < 1.5,
        "chart must keep its size when section opens: {closed_chart_h} -> {open_chart_h}"
    );
    assert_eq!(wire_target_y(&mut s, &line), port_y(&mut s, &line, "y"), "wire follows node port");

    // Changing Title in the section updates the chart display.
    s.view.update(&mut s.vcx, |w, cx| {
        w.canvas.set_param(&line, "title", json!("My Title")).expect("set title");
        w.canvas.generation += 1;
        cx.notify();
    });
    s.vcx.run_until_parked();
    call(&mut s, "graph.evaluate", json!({}));
    refresh(&mut s);
    let title = s.view.read_with(&s.vcx, |w, _| {
        w.canvas.graph.nodes[&line].displays.get("chart_view").and_then(|v| v.get("title")).cloned()
    });
    assert_eq!(title, Some(json!("My Title")), "title set in section must update chart");

    // Closing the section in the mirror closes it in the node and shrinks back.
    click(&mut s, mirror_head.clone());
    assert!(
        s.vcx.debug_bounds(leak(format!("node-field:{line}:title"))).is_none(),
        "closing Chart settings in mirror must close it in the node"
    );
    let reclosed_rect = node_rect(&mut s, &line);
    assert!(
        (reclosed_rect.h - closed_rect.h).abs() < 0.5,
        "node must shrink back to closed height: {} vs {}",
        reclosed_rect.h,
        closed_rect.h
    );

    // A node a person made larger stays as large when the section opens and closes.
    let big_h = open_rect.h + 120.0;
    s.view.update(&mut s.vcx, |w, cx| {
        let node = w.canvas.graph.nodes.get_mut(&line).expect("node");
        node.size = Some((open_rect.w.max(300.0), big_h));
        w.canvas.layout = weave_view::Layout::styled(&w.canvas.graph, &w.canvas.metrics, w.canvas.wire_style);
        w.canvas.generation += 1;
        cx.notify();
    });
    s.vcx.run_until_parked();
    click(&mut s, mirror_head.clone());
    let big_open = node_rect(&mut s, &line);
    assert!((big_open.h - big_h).abs() < 0.5, "resized node stays tall when opened");
    click(&mut s, mirror_head);
    let big_closed = node_rect(&mut s, &line);
    assert!((big_closed.h - big_h).abs() < 0.5, "resized node stays tall when closed");

    // HistogramChart's conditional controls still show/hide inside the section.
    let hist = add(&mut s, "HistogramChart", [720.0, 240.0], json!({}));
    click(&mut s, format!("node-field:{hist}:settings/settings:section"));
    assert!(s.vcx.debug_bounds(leak(format!("node-field:{hist}:bin_rule"))).is_some());
    assert!(s.vcx.debug_bounds(leak(format!("node-field:{hist}:bin_count"))).is_none());
    s.view.update(&mut s.vcx, |w, cx| {
        w.canvas.set_param(&hist, "bin_mode", json!("fixed_count")).expect("set bin_mode");
        w.canvas.generation += 1;
        cx.notify();
    });
    s.vcx.run_until_parked();
    assert!(s.vcx.debug_bounds(leak(format!("node-field:{hist}:bin_rule"))).is_none());
    assert!(s.vcx.debug_bounds(leak(format!("node-field:{hist}:bin_count"))).is_some());
}

#[gpui_kit::test]
fn chart_mouse_activation_syncs_mirror_menu_icons_clipboard_and_legend(cx: &mut TestAppContext) {
    use weave_gpui::menu::{MenuSnapshot, Row};
    use weave_view::panels::mirror_key;

    let mut s = open(cx, Box::new(Local::native()));
    cx.update(weave_gpui::bind_keys);

    let uid = add(&mut s, "LineChart", [120.0, 100.0], json!({}));
    let data = json!({
        "type": "line",
        "title": "Demo",
        "x_label": "t",
        "series": [
            {"name": "Alpha", "x": [0.0, 1.0, 2.0, 3.0], "y": [1.0, 2.0, 3.0, 4.0]},
            {"name": "Beta", "x": [0.0, 1.0, 2.0, 3.0], "y": [4.0, 3.0, 2.0, 1.0]}
        ]
    });
    s.view.update(&mut s.vcx, |w, cx| {
        w.canvas.graph.nodes.get_mut(&uid).expect("node").displays.insert("chart_view".into(), data.clone());
        w.canvas.viewport.pan = weave_view::Point::new(0.0, 0.0);
        w.canvas.viewport.zoom = 1.0;
        w.canvas.generation += 1;
        cx.notify();
    });
    s.vcx.run_until_parked();

    let node_sel = format!("node-field:{uid}:chart_view:chart");
    let insp_sel = "field:chart_view:chart".to_string();

    // 1. Inactive chart in a node lets wheel zoom the canvas and drag move the node.
    let cb = s.vcx.debug_bounds(leak(node_sel.clone())).expect("node chart bounds");
    let zoom_before = s.view.read_with(&s.vcx, |w, _| w.canvas.viewport.zoom);
    s.vcx.simulate_event(gpui_kit::ScrollEvent {
        position: cb.center(),
        delta: gpui_kit::ScrollDelta::Lines(gpui_kit::point(0.0, 2.0)),
        ..Default::default()
    });
    s.vcx.run_until_parked();
    let zoom_after = s.view.read_with(&s.vcx, |w, _| w.canvas.viewport.zoom);
    assert!(zoom_after > zoom_before, "inactive chart must let wheel zoom canvas");

    let pos_before = s.view.read_with(&s.vcx, |w, _| w.canvas.graph.nodes[&uid].pos);
    let cb = s.vcx.debug_bounds(leak(node_sel.clone())).unwrap();
    drag(
        &mut s,
        cb.center(),
        gpui_kit::point(cb.center().x + gpui_kit::px(50.0), cb.center().y + gpui_kit::px(30.0)),
    );
    let pos_after = s.view.read_with(&s.vcx, |w, _| w.canvas.graph.nodes[&uid].pos);
    assert_ne!(pos_after, pos_before, "dragging inactive chart must move the node");
    assert!(
        !s.view.read_with(&s.vcx, |w, _| w.edits.is_chart_active(&uid, "chart_view")),
        "drag must not activate chart"
    );

    // 2. A click (<4px) selects the node and activates the chart; wheel and drag now stay in the chart.
    click(&mut s, node_sel.clone());
    assert!(s.view.read_with(&s.vcx, |w, _| w.edits.is_chart_active(&uid, "chart_view")));
    assert!(s.view.read_with(&s.vcx, |w, _| w.canvas.selection.contains(&uid)));

    let cb = s.vcx.debug_bounds(leak(node_sel.clone())).unwrap();
    let zoom_before = s.view.read_with(&s.vcx, |w, _| w.canvas.viewport.zoom);
    s.vcx.simulate_event(gpui_kit::ScrollEvent {
        position: cb.center(),
        delta: gpui_kit::ScrollDelta::Lines(gpui_kit::point(0.0, 2.0)),
        ..Default::default()
    });
    s.vcx.run_until_parked();
    let zoom_after = s.view.read_with(&s.vcx, |w, _| w.canvas.viewport.zoom);
    assert_eq!(zoom_after, zoom_before, "active chart must consume wheel instead of zooming canvas");
    let st = s.view.read_with(&s.vcx, |w, _| w.edits.chart_view_state(&uid, "chart_view")).unwrap();
    assert!(st.x_range.is_some() && st.y_range.is_some(), "wheel zoomed chart");

    let pos_before = s.view.read_with(&s.vcx, |w, _| w.canvas.graph.nodes[&uid].pos);
    drag(
        &mut s,
        gpui_kit::point(cb.origin.x + gpui_kit::px(60.0), cb.origin.y + gpui_kit::px(60.0)),
        gpui_kit::point(cb.origin.x + gpui_kit::px(140.0), cb.origin.y + gpui_kit::px(120.0)),
    );
    let pos_after = s.view.read_with(&s.vcx, |w, _| w.canvas.graph.nodes[&uid].pos);
    assert_eq!(pos_after, pos_before, "box-zoom drag on active chart must not move node");

    // 3. Clicking elsewhere deactivates the chart and gives the canvas its wheel back.
    s.vcx.simulate_click(
        gpui_kit::point(gpui_kit::px(10.0), gpui_kit::px(500.0)),
        gpui_kit::Modifiers::default(),
    );
    s.vcx.run_until_parked();
    assert!(!s.view.read_with(&s.vcx, |w, _| w.edits.is_chart_active(&uid, "chart_view")));
    let cb = s.vcx.debug_bounds(leak(node_sel.clone())).unwrap();
    let z0 = s.view.read_with(&s.vcx, |w, _| w.canvas.viewport.zoom);
    s.vcx.simulate_event(gpui_kit::ScrollEvent {
        position: cb.center(),
        delta: gpui_kit::ScrollDelta::Lines(gpui_kit::point(0.0, 1.0)),
        ..Default::default()
    });
    s.vcx.run_until_parked();
    assert!(s.view.read_with(&s.vcx, |w, _| w.canvas.viewport.zoom) > z0);

    // 4. Right-click menu opens in inspector first (while its tab is in front), then open mirror.
    let assert_chart_menu = |s: &mut Shell, sel_name: String| {
        let b = s.vcx.debug_bounds(leak(sel_name.clone())).expect(&sel_name);
        right_click(s, b.center());
        let (rows, missing_icons, dup_icons) = s.view.read_with(&s.vcx, |w, cx| {
            let menu = w.menus.menu().unwrap_or_else(|| panic!("menu open for {sel_name}"));
            let rows = MenuSnapshot::of(w).rows(menu);
            let mut missing = Vec::new();
            let mut dups = Vec::new();
            let mut group = std::collections::BTreeSet::new();
            for row in &rows {
                match row {
                    Row::Separator => group.clear(),
                    Row::Item(e) | Row::Sub(e, _) => match e.icon {
                        None => missing.push(e.label.clone()),
                        Some(stem) => {
                            if lace_widgets::icons::named(stem, cx).is_none() {
                                missing.push(format!("{} (no icon {stem})", e.label));
                            }
                            if !group.insert(stem) {
                                dups.push(format!("{}: {stem}", e.label));
                            }
                        }
                    },
                    _ => {}
                }
            }
            (rows.len(), missing, dups)
        });
        assert!(rows > 5, "{sel_name}: menu has rows");
        assert!(missing_icons.is_empty(), "{sel_name}: missing icons {missing_icons:?}");
        assert!(dup_icons.is_empty(), "{sel_name}: duplicate icons in group {dup_icons:?}");
        s.vcx.simulate_keystrokes("escape");
        s.vcx.run_until_parked();
    };
    click(&mut s, format!("header:{uid}"));
    assert_chart_menu(&mut s, insp_sel.clone());

    // Open mirror; zoom in mirror shows in node's shared view state.
    let header = center(&mut s, format!("header:{uid}"));
    right_click(&mut s, header);
    click(&mut s, "menu:mirror".into());
    let mirror = mirror_key(&uid);
    let mirror_sel = format!("{mirror}/field:chart_view:chart");
    let mb = s.vcx.debug_bounds(leak(mirror_sel.clone())).expect("mirror chart bounds");
    let before_x =
        s.view.read_with(&s.vcx, |w, _| w.edits.chart_view_state(&uid, "chart_view")).unwrap().x_range;
    s.vcx.simulate_event(gpui_kit::ScrollEvent {
        position: mb.center(),
        delta: gpui_kit::ScrollDelta::Lines(gpui_kit::point(0.0, 2.0)),
        ..Default::default()
    });
    s.vcx.run_until_parked();
    let after_x =
        s.view.read_with(&s.vcx, |w, _| w.edits.chart_view_state(&uid, "chart_view")).unwrap().x_range;
    assert_ne!(after_x, before_x, "wheel in mirror zooms shared view state");

    // 5. Right-click menu also opens in node and mirror; every entry has a valid distinct icon per group.
    assert_chart_menu(&mut s, node_sel.clone());
    assert_chart_menu(&mut s, mirror_sel.clone());

    // 6. Copy data puts TSV on clipboard; Reset view restores auto range.
    let mb = s.vcx.debug_bounds(leak(mirror_sel.clone())).unwrap();
    right_click(&mut s, mb.center());
    click(&mut s, "menu:chart:copy-data".into());
    let copied = s.vcx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text())).unwrap_or_default();
    assert_eq!(copied, "t\tAlpha\tBeta\n0\t1\t4\n1\t2\t3\n2\t3\t2\n3\t4\t1");

    // The chart itself, as a picture.
    right_click(&mut s, mb.center());
    assert!(s.vcx.debug_bounds("menu:chart:save-picture").is_some());
    click(&mut s, "menu:chart:copy-png".into());
    s.vcx.run_until_parked();
    let status = s.view.read_with(&s.vcx, |w, _| w.status.clone()).unwrap_or_default();
    if status.contains("No font") {
        eprintln!("no fonts on this machine: {status}");
    } else {
        assert_eq!(status, "Copied the chart as PNG.");
        let item = s.vcx.update(|_, cx| cx.read_from_clipboard()).expect("something copied");
        let png = item.entries().iter().find_map(|e| match e {
            gpui_kit::ClipboardEntry::Image(image) => Some(image.bytes.clone()),
            _ => None,
        });
        assert_eq!(&png.expect("an image")[..4], b"\x89PNG");
    }

    right_click(&mut s, mb.center());
    click(&mut s, "menu:chart:reset-view".into());
    let reset_st = s.view.read_with(&s.vcx, |w, _| w.edits.chart_view_state(&uid, "chart_view")).unwrap();
    assert_eq!(reset_st.x_range, None);
    assert_eq!(reset_st.y_range, None);

    // 7. Clicking a legend entry hides that series (and updates Copy data to visible series only).
    let leg_pt = gpui_kit::point(mb.origin.x + gpui_kit::px(28.0), mb.origin.y + gpui_kit::px(34.0));
    s.vcx.simulate_click(leg_pt, gpui_kit::Modifiers::default());
    s.vcx.run_until_parked();
    let hidden =
        s.view.read_with(&s.vcx, |w, _| w.edits.chart_view_state(&uid, "chart_view")).unwrap().hidden_series;
    assert_eq!(hidden.len(), 1, "clicking legend entry hides one series: {hidden:?}");

    // 8. Dark and light themes both paint chart and menu cleanly.
    for theme in ["dark", "light", "dark"] {
        s.view.update(&mut s.vcx, |w, cx| {
            assert!(w.set_theme(theme, cx));
        });
        s.vcx.run_until_parked();
        right_click(&mut s, mb.center());
        assert!(s.vcx.debug_bounds("menu").is_some());
        s.vcx.simulate_keystrokes("escape");
        s.vcx.run_until_parked();
    }
}

#[gpui_kit::test]
fn chart_pointer_hits_same_point_at_50_100_200_zoom_and_panel_scroll_works(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    let uid = add(&mut s, "LineChart", [80.0, 80.0], json!({}));
    let data = json!({
        "type": "line",
        "series": [{"name": "S", "x": [0.0, 1.0, 2.0, 3.0, 4.0], "y": [0.0, 5.0, 10.0, 5.0, 0.0]}]
    });
    s.view.update(&mut s.vcx, |w, cx| {
        w.canvas.graph.nodes.get_mut(&uid).expect("node").displays.insert("chart_view".into(), data);
        w.canvas.generation += 1;
        cx.notify();
    });
    s.vcx.run_until_parked();

    let node_sel = format!("node-field:{uid}:chart_view:chart");
    let mut tips = Vec::new();
    for zoom in [0.5_f64, 1.0, 2.0] {
        s.view.update(&mut s.vcx, |w, cx| {
            w.canvas.viewport.pan = weave_view::Point::new(0.0, 0.0);
            w.canvas.viewport.zoom = zoom;
            w.canvas.generation += 1;
            cx.notify();
        });
        s.vcx.run_until_parked();
        let b = s.vcx.debug_bounds(leak(node_sel.clone())).expect("bounds");
        // Aim at the peak (x=2, y=10) using relative fractions inside the chart box.
        let fx = 0.545_f32;
        let fy = 0.12_f32;
        let p = gpui_kit::point(b.origin.x + b.size.width * fx, b.origin.y + b.size.height * fy);
        s.vcx.simulate_mouse_move(p, None, gpui_kit::Modifiers::default());
        s.vcx.run_until_parked();
        let tip = s.view.read_with(&s.vcx, |w, _| w.edits.chart_last_tip(&uid, "chart_view", "node"));
        tips.push((zoom, tip));
    }
    let first = tips[0].1.clone();
    assert!(first.is_some(), "expected tooltip at peak: {tips:?}");
    for (z, tip) in &tips {
        assert_eq!(tip, &first, "tooltip mismatch at zoom {z}: {tips:?}");
    }

    // Panel scrolling: wheel beside a chart does not get swallowed by the chart.
    click(&mut s, format!("header:{uid}"));
    let insp = s.vcx.debug_bounds("field:chart_view:chart").expect("inspector chart");
    let beside = gpui_kit::point(insp.origin.x + gpui_kit::px(20.0), insp.origin.y - gpui_kit::px(18.0));
    let before = s.view.read_with(&s.vcx, |w, _| w.edits.chart_view_state(&uid, "chart_view"));
    s.vcx.simulate_event(gpui_kit::ScrollEvent {
        position: beside,
        delta: gpui_kit::ScrollDelta::Lines(gpui_kit::point(0.0, -3.0)),
        ..Default::default()
    });
    s.vcx.run_until_parked();
    let after = s.view.read_with(&s.vcx, |w, _| w.edits.chart_view_state(&uid, "chart_view"));
    assert_eq!(
        before.as_ref().map(|v| v.x_range),
        after.as_ref().map(|v| v.x_range),
        "wheel beside chart must not zoom the chart"
    );
}

#[gpui_kit::test]
fn chart_no_hint_menu_blocks_copy_json_active_clear_and_drag_end(cx: &mut TestAppContext) {
    use weave_gpui::menu::{MenuSnapshot, Row};
    use weave_view::panels::mirror_key;

    let mut s = open(cx, Box::new(Local::native()));
    cx.update(weave_gpui::bind_keys);

    let bar = add(&mut s, "BarChart", [100.0, 80.0], json!({}));
    let other = add(&mut s, "weave.math.arithmetic", [520.0, 80.0], json!({"B": 2.0}));
    let bar_data = json!({
        "type": "bar",
        "labels": ["A", "B", "C", "D"],
        "series": [{"name": "Sales", "values": [2.0, 5.0, 3.0, 8.0]}]
    });
    s.view.update(&mut s.vcx, |w, cx| {
        w.canvas.graph.nodes.get_mut(&bar).expect("bar").displays.insert("chart_view".into(), bar_data);
        w.canvas.viewport.pan = weave_view::Point::new(0.0, 0.0);
        w.canvas.viewport.zoom = 1.0;
        w.canvas.generation += 1;
        cx.notify();
    });
    s.vcx.run_until_parked();

    let node_sel = format!("node-field:{bar}:chart_view:chart");
    let insp_sel = "field:chart_view:chart".to_string();

    // 1. Field help bubble does not open over the chart area in node, inspector, or mirror.
    let tip_text = s.view.read_with(&s.vcx, |w, _| {
        w.canvas
            .form(&bar)
            .and_then(|form| form.fields.into_iter().find(|f| f.name.as_deref() == Some("chart_view")))
            .map(|f| f.tooltip)
    });
    let check_no_hint = |s: &mut Shell, sel: &str| {
        let at = center(s, sel.to_string());
        rest_at(s, at);
        if let Some(tip) = tip_text.as_deref().filter(|t| !t.is_empty()) {
            assert!(
                s.vcx.debug_bounds(leak(format!("hint:{tip}"))).is_none(),
                "field help bubble {tip:?} must not open over chart {sel}"
            );
        }
    };
    check_no_hint(&mut s, &node_sel);
    click(&mut s, format!("header:{bar}"));
    check_no_hint(&mut s, &insp_sel);

    // Open mirror for BarChart.
    let header = center(&mut s, format!("header:{bar}"));
    right_click(&mut s, header);
    click(&mut s, "menu:mirror".into());
    let mirror = mirror_key(&bar);
    let mirror_sel = format!("{mirror}/field:chart_view:chart");
    check_no_hint(&mut s, &mirror_sel);

    // 5. Chart menu names the JSON entry "Copy as JSON" in the same group as Copy values/data.
    let mb = s.vcx.debug_bounds(leak(mirror_sel.clone())).expect("mirror bounds");
    right_click(&mut s, mb.center());
    let copy_group: Vec<(String, String)> = s.view.read_with(&s.vcx, |w, _| {
        let menu = w.menus.menu().expect("chart menu open");
        let rows = MenuSnapshot::of(w).rows(menu);
        let mut groups: Vec<Vec<(String, String)>> = vec![Vec::new()];
        for row in rows {
            match row {
                Row::Separator => groups.push(Vec::new()),
                Row::Item(e) | Row::Sub(e, _) => {
                    groups.last_mut().unwrap().push((e.selector, e.label));
                }
                _ => {}
            }
        }
        groups
            .into_iter()
            .find(|g| g.iter().any(|(sel, _)| sel == "menu:chart:copy-data"))
            .unwrap_or_default()
    });
    assert!(
        copy_group.iter().any(|(sel, lbl)| sel == "menu:chart:copy-json" && lbl == "Copy as JSON"),
        "expected Copy as JSON in copy group: {copy_group:?}"
    );
    assert!(
        copy_group.iter().all(|(_, lbl)| lbl != "Copy value"),
        "chart menu must not say Copy value: {copy_group:?}"
    );

    // 3. While the panel menu is open, hover, wheel, and drag do nothing; first press only closes it.
    let before_range =
        s.view.read_with(&s.vcx, |w, _| w.edits.chart_view_state(&bar, "chart_view")).unwrap().x_range;
    let before_tip = s.view.read_with(&s.vcx, |w, _| w.edits.chart_last_tip(&bar, "chart_view", &mirror));
    let other_pt = gpui_kit::point(mb.origin.x + gpui_kit::px(40.0), mb.origin.y + gpui_kit::px(60.0));
    s.vcx.simulate_mouse_move(other_pt, None, Modifiers::none());
    s.vcx.simulate_event(gpui_kit::ScrollEvent {
        position: mb.center(),
        delta: gpui_kit::ScrollDelta::Lines(gpui_kit::point(0.0, 2.0)),
        ..Default::default()
    });
    s.vcx.run_until_parked();
    assert!(s.view.read_with(&s.vcx, |w, _| w.menus.menu().is_some()), "menu stays open on wheel/move");
    assert_eq!(
        s.view.read_with(&s.vcx, |w, _| w.edits.chart_last_tip(&bar, "chart_view", &mirror)),
        before_tip,
        "hover tooltip must not update while menu is open"
    );
    assert_eq!(
        s.view.read_with(&s.vcx, |w, _| w.edits.chart_view_state(&bar, "chart_view")).unwrap().x_range,
        before_range,
        "wheel must not zoom chart while menu is open"
    );
    drag(
        &mut s,
        gpui_kit::point(mb.origin.x + gpui_kit::px(50.0), mb.origin.y + gpui_kit::px(40.0)),
        gpui_kit::point(mb.origin.x + gpui_kit::px(150.0), mb.origin.y + gpui_kit::px(100.0)),
    );
    assert!(s.view.read_with(&s.vcx, |w, _| w.menus.menu().is_none()), "first press closes menu");
    assert_eq!(
        s.view.read_with(&s.vcx, |w, _| w.edits.chart_view_state(&bar, "chart_view")).unwrap().x_range,
        before_range,
        "press/drag that closes menu must not zoom chart"
    );

    // Other controls' field menus still say "Copy value".
    let spin_at = field_row(&mut s, &other, "B");
    right_click(&mut s, spin_at);
    let field_copy = s.view.read_with(&s.vcx, |w, _| {
        let menu = w.menus.menu().expect("field menu open");
        MenuSnapshot::of(w).rows(menu).into_iter().find_map(|r| match r {
            Row::Item(e) if e.selector == "menu:field:copy" => Some(e.label),
            _ => None,
        })
    });
    assert_eq!(field_copy.as_deref(), Some("Copy value"));
    s.vcx.simulate_keystrokes("escape");
    s.vcx.run_until_parked();

    // Also verify canvas menu open on active node chart blocks wheel and first drag only closes it.
    click(&mut s, node_sel.clone());
    assert!(s.view.read_with(&s.vcx, |w, _| w.edits.is_chart_active(&bar, "chart_view")));
    let nb = s.vcx.debug_bounds(leak(node_sel.clone())).expect("node chart bounds");
    right_click(&mut s, nb.center());
    assert!(s.view.read_with(&s.vcx, |w, _| w.menus.menu().is_some()), "node chart menu open");
    s.vcx.simulate_event(gpui_kit::ScrollEvent {
        position: nb.center(),
        delta: gpui_kit::ScrollDelta::Lines(gpui_kit::point(0.0, 2.0)),
        ..Default::default()
    });
    s.vcx.run_until_parked();
    assert_eq!(
        s.view.read_with(&s.vcx, |w, _| w.edits.chart_view_state(&bar, "chart_view")).unwrap().x_range,
        before_range,
        "wheel must not zoom node chart while menu is open"
    );
    drag(
        &mut s,
        gpui_kit::point(nb.origin.x + gpui_kit::px(50.0), nb.origin.y + gpui_kit::px(40.0)),
        gpui_kit::point(nb.origin.x + gpui_kit::px(150.0), nb.origin.y + gpui_kit::px(100.0)),
    );
    assert!(s.view.read_with(&s.vcx, |w, _| w.menus.menu().is_none()), "first press closes node menu");
    assert_eq!(
        s.view.read_with(&s.vcx, |w, _| w.edits.chart_view_state(&bar, "chart_view")).unwrap().x_range,
        before_range,
        "drag that closes node menu must not zoom node chart"
    );

    // 7. Losing selection clears active_chart immediately; Escape is not swallowed and re-selecting keeps it inactive.
    assert!(s.view.read_with(&s.vcx, |w, _| w.edits.is_chart_active(&bar, "chart_view")));
    click(&mut s, format!("header:{other}"));
    assert!(!s.view.read_with(&s.vcx, |w, _| w.edits.is_chart_active(&bar, "chart_view")));
    click(&mut s, format!("header:{bar}"));
    assert!(
        !s.view.read_with(&s.vcx, |w, _| w.edits.is_chart_active(&bar, "chart_view")),
        "re-selecting node must not reactivate chart without a click"
    );
    // Even if selection is cleared without clicking the chart, Escape is not swallowed.
    click(&mut s, node_sel.clone());
    assert!(s.view.read_with(&s.vcx, |w, _| w.edits.is_chart_active(&bar, "chart_view")));
    let swallowed = s.view.update(&mut s.vcx, |w, cx| {
        w.canvas.selection.clear();
        let res = w.edits.chart_escape(&w.canvas.selection);
        cx.notify();
        res
    });
    s.vcx.run_until_parked();
    assert!(!swallowed, "Escape must not be swallowed once node lost selection");
    assert!(!s.view.read_with(&s.vcx, |w, _| w.edits.is_chart_active(&bar, "chart_view")));

    // 8. pending_activate is cleared by root capture_any_mouse_down before another press is handled.
    let nb = s.vcx.debug_bounds(leak(node_sel.clone())).expect("node chart bounds");
    s.vcx.simulate_mouse_down(nb.center(), MouseButton::Left, Modifiers::none());
    s.vcx.run_until_parked();
    assert!(s.view.read_with(&s.vcx, |w, _| w.edits.has_pending_chart_activate()));
    let empty = gpui_kit::point(gpui_kit::px(12.0), gpui_kit::px(520.0));
    s.vcx.simulate_mouse_down(empty, MouseButton::Left, Modifiers::none());
    s.vcx.run_until_parked();
    assert!(
        !s.view.read_with(&s.vcx, |w, _| w.edits.has_pending_chart_activate()),
        "root capture must clear stale pending_activate on next press"
    );
    s.vcx.simulate_mouse_up(empty, MouseButton::Left, Modifiers::none());
    s.vcx.run_until_parked();

    // 9. Mouse move without a pressed button finishes a running drag.
    click(&mut s, node_sel.clone());
    let nb = s.vcx.debug_bounds(leak(node_sel)).expect("node chart bounds");
    let start = gpui_kit::point(nb.origin.x + gpui_kit::px(60.0), nb.origin.y + gpui_kit::px(50.0));
    let mid = gpui_kit::point(nb.origin.x + gpui_kit::px(120.0), nb.origin.y + gpui_kit::px(80.0));
    s.vcx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
    s.vcx.simulate_mouse_move(mid, MouseButton::Left, Modifiers::none());
    s.vcx.run_until_parked();
    assert!(s.view.read_with(&s.vcx, |w, _| w.edits.has_active_chart_drag()), "drag started");
    s.vcx.simulate_mouse_move(mid, None, Modifiers::none());
    s.vcx.run_until_parked();
    assert!(
        !s.view.read_with(&s.vcx, |w, _| w.edits.has_active_chart_drag()),
        "move without pressed button must finish drag"
    );
}

/// A native kind with single (`col`) and list (`cols`) column choosers.
mod colchooser {
    use weave_core::declaration::Declaration;
    use weave_core::document::NodeFactory;
    use weave_core::node::{Context, FnKernel, Kernel, KernelOutput, NodeSpec, Role};
    use weave_core::table::{Column, Table, publish_columns};
    use weave_core::value::{Value, ValueMap};

    pub const KIND: &str = "ColChooser";

    fn spec() -> NodeSpec {
        NodeSpec::new(KIND)
            .input("table", "dataframe")
            .output("out", "int")
            .param("send_table", Role::Internal, Value::Bool(false))
            .param("col", Role::Internal, Value::str("price"))
            .param("cols", Role::Internal, Value::list(vec![Value::str("id"), Value::str("price")]))
    }

    struct Factory;

    impl NodeFactory for Factory {
        fn make(&self, class_name: &str) -> Option<(NodeSpec, Box<dyn Kernel>)> {
            let kernel = FnKernel(|i: &ValueMap, ctx: &mut Context| {
                let send = matches!(i.get("send_table"), Some(Value::Bool(true)));
                if send {
                    let t = Table::new(
                        vec!["id".into(), "name".into(), "total".into()],
                        vec![
                            Column::Int(vec![Some(1)]),
                            Column::Str(vec![Some("a".into())]),
                            Column::Float(vec![Some(9.5)]),
                        ],
                    )
                    .expect("valid table");
                    publish_columns(ctx, &["col", "cols"], Some(&t));
                } else {
                    publish_columns(ctx, &["col", "cols"], None);
                }
                Ok(KernelOutput::Scalar(Value::Int(1)))
            });
            (class_name == KIND).then(|| (spec(), Box::new(kernel) as Box<dyn Kernel>))
        }
    }

    pub fn local() -> weave_view::Local {
        let mut d = Declaration::from_spec(KIND, &spec());
        for c in &mut d.controls {
            match c.name.as_deref() {
                Some("col") => {
                    c.kind = "text".into();
                    c.columns_of = Some("table".into());
                }
                Some("cols") => {
                    c.kind = "list".into();
                    c.columns_of = Some("table".into());
                }
                _ => {}
            }
        }
        weave_view::Local {
            control: weave_control::Control::new().with_drafts(true),
            session: Box::new(weave_control::native::NativeSession::new(
                std::sync::Arc::new(Factory),
                vec![d],
            )),
        }
    }
}

#[gpui_kit::test]
fn column_chooser_shows_columns_marks_missing_and_syncs_from_mirror(cx: &mut TestAppContext) {
    use weave_view::panels::mirror_key;
    let mut s = open(cx, Box::new(colchooser::local()));
    let n = add(&mut s, colchooser::KIND, [40.0, 40.0], json!({}));

    // Before a table runs: saved name stays saved with no error mark.
    assert_eq!(param(&mut s, &n, "col"), json!("price"));
    let form_before = s.view.read_with(&s.vcx, |w, _| w.canvas.form(&n).expect("form"));
    assert_eq!(form_before.get("col").unwrap().column_choices, None);
    assert_eq!(form_before.get("col").unwrap().missing_column_message("price"), None);

    // Opening the dropdown before any table runs shows the calm empty message,
    // and clicking the trigger again closes it cleanly (does not reopen).
    let trigger = format!("node-field:{n}:col:combo");
    click(&mut s, trigger.clone());
    assert!(
        s.vcx.debug_bounds(leak(format!("node-field:{n}:col:combo:empty"))).is_some(),
        "empty message when no table has run yet"
    );
    click(&mut s, trigger.clone());
    assert!(
        s.vcx.debug_bounds(leak(format!("node-field:{n}:col:combo:popup"))).is_none(),
        "clicking an open column chooser must close it, not reopen it"
    );

    // Simulate the table arriving.
    s.view.update(&mut s.vcx, |w, cx| {
        w.canvas.set_param(&n, "send_table", json!(true)).expect("send_table");
        cx.notify();
    });
    call(&mut s, "graph.evaluate", json!({}));
    refresh(&mut s);

    // Saved name stays saved and is now marked missing.
    assert_eq!(param(&mut s, &n, "col"), json!("price"));
    let form_after = s.view.read_with(&s.vcx, |w, _| w.canvas.form(&n).expect("form"));
    assert_eq!(
        form_after.get("col").unwrap().missing_column_message("price").as_deref(),
        Some("\"price\" is not in \"table\".")
    );
    assert_eq!(form_after.get("col").unwrap().column_choices.as_ref().map(|c| c.len()), Some(3));

    // Clicking "Add all" on the list chooser appends remaining unchosen columns in order.
    click(&mut s, format!("node-field:{n}:cols:list:add-all"));
    assert_eq!(param(&mut s, &n, "cols"), json!(["id", "price", "name", "total"]));

    // Open a mirror panel for the node and click near the right edge of row 2 ("total").
    let header = center(&mut s, format!("header:{n}"));
    right_click(&mut s, header);
    click(&mut s, "menu:mirror".into());
    let mirror = mirror_key(&n);
    let mirror_trigger = format!("{mirror}/field:col:combo");
    click(&mut s, mirror_trigger.clone());
    assert!(s.vcx.debug_bounds(leak(format!("{mirror_trigger}:popup"))).is_some(), "mirror dropdown opens");
    let row_bounds = s.vcx.debug_bounds(leak(format!("{mirror_trigger}:row:2"))).expect("row 2 bounds");
    let popup_bounds = s.vcx.debug_bounds(leak(format!("{mirror_trigger}:popup"))).expect("popup bounds");
    assert!(
        f32::from(row_bounds.size.width) >= f32::from(popup_bounds.size.width) - 16.0,
        "dropdown row must span the full popup width (row={row_bounds:?}, popup={popup_bounds:?})"
    );
    let right_edge = gpui_kit::point(
        row_bounds.origin.x + row_bounds.size.width - gpui_kit::px(4.0),
        row_bounds.center().y,
    );
    s.vcx.simulate_click(right_edge, Modifiers::none());
    s.vcx.run_until_parked();

    // The node reflects the choice made in the mirror and the missing mark clears.
    assert_eq!(param(&mut s, &n, "col"), json!("total"));
    let form_fixed = s.view.read_with(&s.vcx, |w, _| w.canvas.form(&n).expect("form"));
    assert_eq!(form_fixed.get("col").unwrap().missing_column_message("total"), None);
}

#[gpui_kit::test]
fn column_chooser_handles_2000_columns_with_virtualized_list_and_component_view(cx: &mut TestAppContext) {
    use weave_core::declaration::Declaration;
    use weave_core::document::NodeFactory;
    use weave_core::node::{Context, FnKernel, Kernel, KernelOutput, NodeSpec, Role};
    use weave_core::table::{Column, Table, publish_columns};
    use weave_core::value::{Value, ValueMap};

    const KIND: &str = "WideColChooser";
    fn spec() -> NodeSpec {
        NodeSpec::new(KIND)
            .input("table", "dataframe")
            .output("out", "int")
            .param("col", Role::Internal, Value::str(""))
            .param("cols", Role::Internal, Value::list(Vec::new()))
    }
    struct Factory;
    impl NodeFactory for Factory {
        fn make(&self, class_name: &str) -> Option<(NodeSpec, Box<dyn Kernel>)> {
            let kernel = FnKernel(|_: &ValueMap, ctx: &mut Context| {
                let names: Vec<String> = (0..2000).map(|i| format!("c_{i:04}")).collect();
                let cols: Vec<Column> = (0..2000).map(|_| Column::Int(vec![Some(1)])).collect();
                let t = Table::new(names, cols).expect("valid wide table");
                publish_columns(ctx, &["col", "cols"], Some(&t));
                Ok(KernelOutput::Scalar(Value::Int(1)))
            });
            (class_name == KIND).then(|| (spec(), Box::new(kernel) as Box<dyn Kernel>))
        }
    }
    let mut d = Declaration::from_spec(KIND, &spec());
    for c in &mut d.controls {
        match c.name.as_deref() {
            Some("col") => {
                c.kind = "text".into();
                c.columns_of = Some("table".into());
            }
            Some("cols") => {
                c.kind = "list".into();
                c.columns_of = Some("table".into());
            }
            _ => {}
        }
    }
    // Put `col` inside an `x-weave.section` view as a `text` edit part so
    // component_pane::component_edit must draw the column chooser.
    d.controls.push(weave_core::declaration::ControlDecl {
        kind: "x-weave.section".into(),
        name: Some("col_section".into()),
        role: Some("DISPLAY".into()),
        datatype: Some("any".into()),
        persisted: Some(false),
        owns: Some(vec!["col".into()]),
        view: Some(json!({
            "format": "weave-control-view-1",
            "ui": {"open": true},
            "root": {
                "section": {
                    "title": "Column pick",
                    "open": "ui:open",
                    "children": [{"text": {"bind": "col"}}]
                }
            }
        })),
        ..Default::default()
    });
    let local = weave_view::Local {
        control: weave_control::Control::new().with_drafts(true),
        session: Box::new(weave_control::native::NativeSession::new(std::sync::Arc::new(Factory), vec![d])),
    };

    let mut s = open(cx, Box::new(local));
    let n = add(&mut s, KIND, [40.0, 40.0], json!({}));
    call(&mut s, "graph.evaluate", json!({}));
    refresh(&mut s);

    // Inside the component view, `col` draws the column chooser (not a plain LineEdit).
    assert!(
        s.vcx.debug_bounds(leak(format!("node-field:{n}:col_section/col:input:widget:combo"))).is_some(),
        "component view edit part must draw the column chooser"
    );

    // Add all 2,000 columns and confirm uniform_list only draws the visible slice.
    click(&mut s, format!("node-field:{n}:cols:list:add-all"));
    let chosen_len = param(&mut s, &n, "cols").as_array().map(Vec::len).unwrap_or(0);
    assert_eq!(chosen_len, 2000);
    assert!(
        s.vcx.debug_bounds(leak(format!("node-field:{n}:cols:list:item:0"))).is_some(),
        "first visible row is drawn"
    );
    assert!(
        s.vcx.debug_bounds(leak(format!("node-field:{n}:cols:list:item:1500"))).is_none(),
        "offscreen rows in a 2,000-column list must not be drawn"
    );
}

#[gpui_kit::test]
fn real_csv_filter_table_view_window_updates_and_marks_missing_column(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join(format!("weave-b1b-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let file_a = dir.join("with_price.csv");
    let file_b = dir.join("without_price.csv");
    std::fs::write(&file_a, "name,price\nApple,2\nBanana,5\nCherry,1\n").expect("write file_a");
    std::fs::write(&file_b, "name,cost\nApple,2\nBanana,5\n").expect("write file_b");

    let mut s = open(cx, Box::new(Local::native()));
    let csv = add(&mut s, "CsvReader", [40.0, 40.0], json!({"path": file_a.to_string_lossy()}));
    let flt = add(&mut s, "FilterRows", [380.0, 40.0], json!({"count": 1}));
    let tv = add(&mut s, "TableView", [720.0, 40.0], json!({}));
    call(&mut s, "wire.connect", json!({"src": csv, "output": "table", "dst": flt, "input": "table"}));
    call(&mut s, "wire.connect", json!({"src": flt, "output": "matched", "dst": tv, "input": "table"}));
    call(&mut s, "graph.evaluate", json!({}));
    refresh(&mut s);

    // Choose column "price" (row 1) from FilterRows' dropdown in the window.
    let col_trigger = format!("node-field:{flt}:col_0:combo");
    click(&mut s, col_trigger.clone());
    assert!(s.vcx.debug_bounds(leak(format!("{col_trigger}:popup"))).is_some(), "filter dropdown opens");
    click(&mut s, format!("{col_trigger}:row:1"));
    assert_eq!(param(&mut s, &flt, "col_0"), json!("price"));

    // Filter price > 1 and verify TableView shows 2 rows (Apple and Banana).
    s.view.update(&mut s.vcx, |w, cx| {
        w.canvas.set_param(&flt, "op_0", json!("gt")).expect("op_0");
        w.canvas.set_param(&flt, "val_0", json!("1")).expect("val_0");
        cx.notify();
    });
    call(&mut s, "graph.evaluate", json!({}));
    refresh(&mut s);
    let shape = s.view.read_with(&s.vcx, |w, _| {
        w.canvas.graph.nodes[&tv].displays.get("shape").and_then(|v| v.as_str()).map(str::to_string)
    });
    assert_eq!(shape.as_deref(), Some("2 rows × 2 cols"));

    // Point CsvReader at a file without "price": FilterRows errors, yet columns arrive
    // and the chooser keeps "price" saved and marks it missing.
    s.view.update(&mut s.vcx, |w, cx| {
        w.canvas.set_param(&csv, "path", json!(file_b.to_string_lossy())).expect("switch file");
        cx.notify();
    });
    call(&mut s, "graph.evaluate", json!({}));
    refresh(&mut s);
    assert_eq!(param(&mut s, &flt, "col_0"), json!("price"));
    let form = s.view.read_with(&s.vcx, |w, _| w.canvas.form(&flt).expect("form"));
    assert_eq!(
        form.get("col_0").unwrap().missing_column_message("price").as_deref(),
        Some("\"price\" is not in \"table\".")
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui_kit::test]
fn real_csv_pivot_table_view_and_missing_values_visibility(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join(format!("weave-b1f-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let csv_file = dir.join("sales.csv");
    std::fs::write(&csv_file, "item,kind,qty\napple,a,2\napple,b,3\npear,a,5\n").expect("write csv");

    let mut s = open(cx, Box::new(Local::native()));
    let csv = add(&mut s, "CsvReader", [40.0, 40.0], json!({"path": csv_file.to_string_lossy()}));
    let piv = add(&mut s, "Pivot", [380.0, 40.0], json!({}));
    let tv = add(&mut s, "TableView", [720.0, 40.0], json!({}));
    call(&mut s, "wire.connect", json!({"src": csv, "output": "table", "dst": piv, "input": "table"}));
    call(&mut s, "wire.connect", json!({"src": piv, "output": "table", "dst": tv, "input": "table"}));
    call(&mut s, "graph.evaluate", json!({}));
    refresh(&mut s);

    // Limits folding section starts closed.
    assert!(
        s.vcx.debug_bounds(leak(format!("node-field:{piv}:limits/limits:section"))).is_some(),
        "Pivot Limits section header missing"
    );
    assert!(
        s.vcx.debug_bounds(leak(format!("node-field:{piv}:max_new_cols"))).is_none(),
        "Pivot max_new_cols should start hidden inside closed Limits section"
    );

    // Configure Pivot and verify TableView displays 2 rows x 3 cols (item, a, b).
    s.view.update(&mut s.vcx, |w, cx| {
        w.canvas.set_param(&piv, "stay_columns", json!(["item"])).expect("stay_columns");
        w.canvas.set_param(&piv, "column_names", json!("kind")).expect("column_names");
        w.canvas.set_param(&piv, "values", json!("qty")).expect("values");
        w.canvas.set_param(&piv, "calculation", json!("sum")).expect("calculation");
        cx.notify();
    });
    call(&mut s, "graph.evaluate", json!({}));
    refresh(&mut s);
    let shape = s.view.read_with(&s.vcx, |w, _| {
        w.canvas.graph.nodes[&tv].displays.get("shape").and_then(|v| v.as_str()).map(str::to_string)
    });
    assert_eq!(shape.as_deref(), Some("2 rows × 3 cols"));

    // MissingValues shows value/decimal for fill_value and hides them for fill_above.
    let mv = add(&mut s, "MissingValues", [380.0, 420.0], json!({}));
    refresh(&mut s);
    assert!(
        s.vcx.debug_bounds(leak(format!("node-field:{mv}:value"))).is_some(),
        "MissingValues value field should show for fill_value"
    );
    s.view.update(&mut s.vcx, |w, cx| {
        w.canvas.set_param(&mv, "action", json!("fill_above")).expect("action fill_above");
        cx.notify();
    });
    refresh(&mut s);
    assert!(
        s.vcx.debug_bounds(leak(format!("node-field:{mv}:value"))).is_none(),
        "MissingValues value field should hide for fill_above"
    );
    assert!(
        s.vcx.debug_bounds(leak(format!("node-field:{mv}:decimal"))).is_none(),
        "MissingValues decimal field should hide for fill_above"
    );
    s.view.update(&mut s.vcx, |w, cx| {
        w.canvas.set_param(&mv, "action", json!("fill_value")).expect("action fill_value");
        cx.notify();
    });
    refresh(&mut s);
    assert!(
        s.vcx.debug_bounds(leak(format!("node-field:{mv}:value"))).is_some(),
        "MissingValues value field should return for fill_value"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui_kit::test]
fn real_csv_calculate_column_live_error_and_table_view(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join(format!("weave-b15-calc-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let csv_file = dir.join("orders.csv");
    std::fs::write(&csv_file, "price,amount\n10.0,2\n20.0,3\n").expect("write csv");

    let mut s = open(cx, Box::new(Local::native()));
    let csv = add(&mut s, "CsvReader", [40.0, 40.0], json!({"path": csv_file.to_string_lossy()}));
    let calc = add(&mut s, "CalculateColumn", [380.0, 40.0], json!({}));
    let tv = add(&mut s, "TableView", [720.0, 40.0], json!({}));
    call(&mut s, "wire.connect", json!({"src": csv, "output": "table", "dst": calc, "input": "table"}));
    call(&mut s, "wire.connect", json!({"src": calc, "output": "table", "dst": tv, "input": "table"}));
    call(&mut s, "graph.evaluate", json!({}));
    refresh(&mut s);

    // Unknown column is marked BEFORE a run.
    s.view.update(&mut s.vcx, |w, cx| {
        w.canvas.set_param(&calc, "name", json!("total")).expect("name");
        w.canvas.set_param(&calc, "formula", json!("pric * amount")).expect("formula");
        cx.notify();
    });
    refresh(&mut s);
    assert!(
        s.vcx.debug_bounds(leak(format!("node-field:{calc}:formula:error"))).is_some(),
        "CalculateColumn should mark unknown column before a run"
    );

    // Correcting the formula clears the mark immediately (before a run).
    s.view.update(&mut s.vcx, |w, cx| {
        w.canvas.set_param(&calc, "formula", json!("price * amount")).expect("formula");
        cx.notify();
    });
    refresh(&mut s);
    assert!(
        s.vcx.debug_bounds(leak(format!("node-field:{calc}:formula:error"))).is_none(),
        "CalculateColumn error mark should clear after correction"
    );

    // Typed with the keyboard: the mark comes and goes without taking the
    // keyboard or the cursor away, and the field keeps its height.
    let field = format!("node-field:{calc}:formula:input");
    let error = format!("node-field:{calc}:formula:error");
    let whole = s.vcx.debug_bounds(leak(field.clone())).expect("the text box").size.height;
    click(&mut s, field.clone());
    s.vcx.simulate_keystrokes("secondary-a");
    s.vcx.simulate_input("pric * amount");
    refresh(&mut s);
    let message = s.vcx.debug_bounds(leak(error.clone())).expect("marked while typing");
    let marked = s.vcx.debug_bounds(leak(field)).expect("the text box");
    let status = s.vcx.debug_bounds(leak(format!("node-field:{calc}:status"))).expect("the status row");
    assert!(
        (marked.size.height + message.size.height - whole).abs() < gpui_kit::px(0.5),
        "the field keeps its height"
    );
    assert!(message.top() >= marked.bottom() && message.bottom() <= status.top(), "above the status line");
    s.vcx.simulate_keystrokes("home right right right right");
    s.vcx.simulate_input("e");
    refresh(&mut s);
    assert!(s.vcx.debug_bounds(leak(error)).is_none(), "corrected while typing");
    s.vcx.simulate_keystrokes("end");
    s.vcx.simulate_input(" + 1");
    s.vcx.run_until_parked();
    assert_eq!(param(&mut s, &calc, "formula"), json!("price * amount + 1"), "the keyboard stayed");
    s.vcx.simulate_keystrokes("backspace backspace backspace backspace");
    click(&mut s, format!("header:{calc}"));
    refresh(&mut s);

    // Running adds the calculated column and updates Table View.
    call(&mut s, "graph.evaluate", json!({}));
    refresh(&mut s);
    let (status, shape) = s.view.read_with(&s.vcx, |w, _| {
        (
            w.canvas.graph.nodes[&calc].displays.get("status").and_then(|v| v.as_str()).map(str::to_string),
            w.canvas.graph.nodes[&tv].displays.get("shape").and_then(|v| v.as_str()).map(str::to_string),
        )
    });
    assert_eq!(status.as_deref(), Some("Added total (Float)"));
    assert_eq!(shape.as_deref(), Some("2 rows × 3 cols"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui_kit::test]
fn real_csv_group_window_chooses_columns_adds_second_result_and_shows_table_view(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join(format!("weave-b1e-group-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let file = dir.join("sales.csv");
    std::fs::write(&file, "city,price\nParis,10\nParis,15\nBerlin,20\n").expect("write sales.csv");

    let mut s = open(cx, Box::new(Local::native()));
    let csv = add(&mut s, "CsvReader", [40.0, 40.0], json!({"path": file.to_string_lossy()}));
    let grp = add(&mut s, "Group", [380.0, 40.0], json!({"count": 1}));
    let tv = add(&mut s, "TableView", [720.0, 40.0], json!({}));
    call(&mut s, "wire.connect", json!({"src": csv, "output": "table", "dst": grp, "input": "table"}));
    call(&mut s, "wire.connect", json!({"src": grp, "output": "table", "dst": tv, "input": "table"}));
    call(&mut s, "graph.evaluate", json!({}));
    refresh(&mut s);

    // Choose "city" in Group by (list chooser add-combo).
    let add_combo = format!("node-field:{grp}:group_by:list:add-combo");
    click(&mut s, add_combo.clone());
    assert!(s.vcx.debug_bounds(leak(format!("{add_combo}:popup"))).is_some(), "group_by dropdown opens");
    click(&mut s, format!("{add_combo}:row:0"));
    assert_eq!(param(&mut s, &grp, "group_by"), json!(["city"]));

    // Set result 1 to sum of "price" via the column chooser dropdown.
    s.view.update(&mut s.vcx, |w, cx| {
        w.canvas.set_param(&grp, "agg_0", json!("sum")).expect("agg_0");
        cx.notify();
    });
    refresh(&mut s);
    let col_0 = format!("node-field:{grp}:col_0:combo");
    click(&mut s, col_0.clone());
    assert!(s.vcx.debug_bounds(leak(format!("{col_0}:popup"))).is_some(), "col_0 dropdown opens");
    click(&mut s, format!("{col_0}:row:1"));
    assert_eq!(param(&mut s, &grp, "col_0"), json!("price"));

    // Add a second result (count of rows, blank column) and verify TableView shape.
    s.view.update(&mut s.vcx, |w, cx| {
        w.canvas.set_param(&grp, "count", json!(2)).expect("count = 2");
        cx.notify();
    });
    call(&mut s, "graph.evaluate", json!({}));
    refresh(&mut s);
    let shape = s.view.read_with(&s.vcx, |w, _| {
        w.canvas.graph.nodes[&tv].displays.get("shape").and_then(|v| v.as_str()).map(str::to_string)
    });
    assert_eq!(shape.as_deref(), Some("2 rows × 3 cols"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui_kit::test]
fn real_csv_join_window_lists_both_sides_adds_second_pair_and_shows_table_view(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join(format!("weave-b1e-join-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let left_file = dir.join("left.csv");
    let right_file = dir.join("right.csv");
    std::fs::write(&left_file, "id,dept,name\n1,a,Alice\n2,b,Bob\n").expect("write left.csv");
    std::fs::write(&right_file, "user_id,team,score\n1,a,10\n2,x,20\n").expect("write right.csv");

    let mut s = open(cx, Box::new(Local::native()));
    let csv_l = add(&mut s, "CsvReader", [40.0, 40.0], json!({"path": left_file.to_string_lossy()}));
    let csv_r = add(&mut s, "CsvReader", [40.0, 380.0], json!({"path": right_file.to_string_lossy()}));
    let jn = add(&mut s, "JoinTables", [420.0, 120.0], json!({"count": 1}));
    let tv = add(&mut s, "TableView", [820.0, 120.0], json!({}));
    call(&mut s, "wire.connect", json!({"src": csv_l, "output": "table", "dst": jn, "input": "left"}));
    call(&mut s, "wire.connect", json!({"src": csv_r, "output": "table", "dst": jn, "input": "right"}));
    call(&mut s, "wire.connect", json!({"src": jn, "output": "table", "dst": tv, "input": "table"}));
    call(&mut s, "graph.evaluate", json!({}));
    refresh(&mut s);

    // Verify left_0 lists left table columns and right_0 lists right table columns.
    let form = s.view.read_with(&s.vcx, |w, _| w.canvas.form(&jn).expect("join form"));
    let left_names: Vec<String> = form
        .get("left_0")
        .unwrap()
        .column_choices
        .as_deref()
        .expect("left choices")
        .iter()
        .map(|c| c.name.clone())
        .collect();
    let right_names: Vec<String> = form
        .get("right_0")
        .unwrap()
        .column_choices
        .as_deref()
        .expect("right choices")
        .iter()
        .map(|c| c.name.clone())
        .collect();
    assert_eq!(left_names, ["id", "dept", "name"]);
    assert_eq!(right_names, ["user_id", "team", "score"]);

    // Pick pair 1: id == user_id in the window.
    let l0 = format!("node-field:{jn}:left_0:combo");
    click(&mut s, l0.clone());
    click(&mut s, format!("{l0}:row:0"));
    let r0 = format!("node-field:{jn}:right_0:combo");
    click(&mut s, r0.clone());
    click(&mut s, format!("{r0}:row:0"));
    assert_eq!(param(&mut s, &jn, "left_0"), json!("id"));
    assert_eq!(param(&mut s, &jn, "right_0"), json!("user_id"));

    // Add a second pair: dept == team, then evaluate and check TableView shows 1 row x 4 cols.
    s.view.update(&mut s.vcx, |w, cx| {
        w.canvas.set_param(&jn, "count", json!(2)).expect("count = 2");
        cx.notify();
    });
    call(&mut s, "graph.evaluate", json!({}));
    refresh(&mut s);
    let l1 = format!("node-field:{jn}:left_1:combo");
    click(&mut s, l1.clone());
    click(&mut s, format!("{l1}:row:1"));
    let r1 = format!("node-field:{jn}:right_1:combo");
    click(&mut s, r1.clone());
    click(&mut s, format!("{r1}:row:1"));
    call(&mut s, "graph.evaluate", json!({}));
    refresh(&mut s);
    let shape = s.view.read_with(&s.vcx, |w, _| {
        w.canvas.graph.nodes[&tv].displays.get("shape").and_then(|v| v.as_str()).map(str::to_string)
    });
    assert_eq!(shape.as_deref(), Some("1 row × 4 cols"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui_kit::test]
fn column_combo_placeholder_list_placeholder_and_caption_width_use_panel_font(cx: &mut TestAppContext) {
    let mut s = open(cx, Box::new(Local::native()));
    let jn = add(&mut s, "JoinTables", [40.0, 40.0], json!({"count": 1}));
    let mv = add(&mut s, "MissingValues", [400.0, 40.0], json!({}));
    refresh(&mut s);

    // A.4: JoinTables right_0 keeps its own placeholder ("Same as left").
    let right_field = s
        .view
        .read_with(&s.vcx, |w, _| w.canvas.form(&jn).expect("form").get("right_0").expect("right_0").clone());
    assert!(
        matches!(&right_field.widget, weave_view::form::Widget::Text { placeholder, .. } if placeholder == "Same as left"),
        "expected JoinTables right_0 placeholder, got {:?}",
        right_field.widget
    );

    // A.15: MissingValues columns list carries "All columns" placeholder.
    let cols_field = s
        .view
        .read_with(&s.vcx, |w, _| w.canvas.form(&mv).expect("form").get("columns").expect("columns").clone());
    assert!(
        matches!(&cols_field.widget, weave_view::form::Widget::List { placeholder, .. } if placeholder == "All columns"),
        "expected MissingValues columns placeholder, got {:?}",
        cols_field.widget
    );

    // A.8: the rendered caption box is at least as wide as its text drawn in style.font.
    let cap_bounds = s
        .vcx
        .debug_bounds(leak(format!("caption:node-field:{jn}:right_0")))
        .expect("JoinTables right_0 caption bounds");
    let panel_font = s.view.read_with(&s.vcx, |w, _| w.style.font.clone());
    let z = s.view.read_with(&s.vcx, |w, _| w.canvas.viewport.zoom as f32);
    let text = "Right column 1:";
    let expected_w = s.vcx.update(|win, _| {
        let mut f = win.text_style().font();
        if let Some(fam) = panel_font {
            f.family = fam;
        }
        let run = gpui_kit::TextRun {
            len: text.len(),
            font: f,
            color: gpui_kit::black(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        f32::from(win.text_system().layout_line(text, gpui_kit::px(12.0 * z), &[run], None).width)
    });
    assert!(
        f32::from(cap_bounds.size.width) + 0.01 >= expected_w,
        "caption width {} < drawn text width {}",
        f32::from(cap_bounds.size.width),
        expected_w
    );
}
