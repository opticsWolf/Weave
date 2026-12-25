// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The P9 gate's GPUI half, against a Weave served by Python
//! (`tests/test_gpui_gate.py` starts the server, then runs these with its
//! address). Without `WEAVE_GPUI_REMOTE` they do nothing.
//!
//! * `a_saved_veil_graph_opens_evaluates_and_is_edited`: a headless Python
//!   Weave with Qt blocked; the window loads a saved session (a Veil graph),
//!   evaluates it, and edits a value in the inspector.
//! * `the_window_edits_a_qt_canvas_on_one_engine`: the server is a Qt
//!   canvas; the window moves a node and sets a value, which the canvas
//!   shows and can undo (checked by the Python side afterwards).

use gpui_kit::{Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext, WindowHandle};
use serde_json::{Value as J, json};
use weave_gpui::WeaveWindow;
use weave_view::{Client, LineClient};

fn leak(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}

fn remote() -> Option<String> {
    std::env::var("WEAVE_GPUI_REMOTE").ok().filter(|s| !s.is_empty())
}

struct Shell {
    view: Entity<WeaveWindow>,
    vcx: VisualTestContext,
}

fn open(cx: &mut TestAppContext, addr: &str, session: Option<String>) -> Shell {
    cx.update(gpui_kit::init);
    let mut client = LineClient::connect(addr).expect("connects");
    if let Some(path) = session {
        let text = std::fs::read_to_string(&path).expect("the session file");
        client.call("session.load", json!({"text": text})).expect("loads");
    }
    let client: Box<dyn Client> = Box::new(client);
    let win: WindowHandle<WeaveWindow> =
        cx.add_window(move |_w, _cx| WeaveWindow::open(client).expect("opens"));
    let view = win.root(cx).unwrap();
    let vcx = VisualTestContext::from_window(win.into(), cx);
    vcx.run_until_parked();
    Shell { view, vcx }
}

fn call(s: &mut Shell, method: &str, params: J) -> J {
    s.view.update(&mut s.vcx, |w, _| w.canvas.client.call(method, params)).expect(method)
}

fn refresh(s: &mut Shell) {
    s.view.update(&mut s.vcx, |w, cx| w.sync_canvas(cx));
    s.vcx.update(|w, _| w.refresh());
    s.vcx.run_until_parked();
}

fn click(s: &mut Shell, selector: String) {
    let at = s
        .vcx
        .debug_bounds(leak(selector.clone()))
        .unwrap_or_else(|| panic!("nothing drawn as {selector}"))
        .center();
    s.vcx.simulate_click(at, Modifiers::none());
    s.vcx.run_until_parked();
}

fn type_into(s: &mut Shell, selector: String, text: &str) {
    click(s, selector);
    s.vcx.simulate_keystrokes("secondary-a");
    s.vcx.simulate_input(text);
    s.vcx.simulate_keystrokes("enter");
    s.vcx.run_until_parked();
}

fn uid_of(s: &mut Shell, kind: &str) -> String {
    s.view.read_with(&s.vcx, |w, _| {
        w.canvas
            .graph
            .ordered()
            .find(|n| n.kind == kind)
            .map(|n| n.uid.clone())
            .unwrap_or_else(|| panic!("no {kind} node"))
    })
}

/// Run the canvas command *id*, as its menu entry does.
fn run(s: &mut Shell, id: &'static str) {
    let view = s.view.clone();
    let command = weave_gpui::MenuCommand::Action(id);
    s.vcx.update(|window, cx| view.update(cx, |w, cx| w.dispatch_menu_command(command, window, cx)));
    s.vcx.run_until_parked();
}

#[gpui_kit::test]
fn a_saved_veil_graph_opens_evaluates_and_is_edited(cx: &mut TestAppContext) {
    let Some(addr) = remote() else { return };
    let session = std::env::var("WEAVE_GPUI_SESSION").ok();
    let expect: f64 = std::env::var("WEAVE_GPUI_EXPECT").expect("the expected reflectance").parse().unwrap();
    let mut s = open(cx, &addr, session);
    run(&mut s, weave_view::actions::FIT);
    refresh(&mut s);
    let veil = uid_of(&mut s, "VeilSolve");
    assert!(s.vcx.debug_bounds(leak(format!("node:{veil}"))).is_some(), "the saved graph is drawn");
    run(&mut s, weave_view::actions::EVALUATE);
    let spectra = call(&mut s, "node.cached", json!({"uid": veil, "port": "spectra"}))["value"].clone();
    let r = &spectra["channels"]["R_avg"];
    let r = if r.is_object() { r["data"].clone() } else { r.clone() };
    assert!((r[1].as_f64().unwrap() - expect).abs() < 1e-12, "{r}");
    // Edit through the inspector: the angle, typed into its kit input.
    click(&mut s, format!("header:{veil}"));
    let depth = call(&mut s, "history.state", json!({}))["undo_depth"].as_u64().unwrap();
    type_into(&mut s, "field:angle:input".into(), "30");
    let angle = call(&mut s, "node.describe", json!({"uid": veil}))["params"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "angle")
        .unwrap()["value"]
        .clone();
    assert_eq!(angle, json!(30.0));
    assert_eq!(
        call(&mut s, "history.state", json!({}))["undo_depth"].as_u64().unwrap(),
        depth + 1,
        "one step on the server"
    );
    run(&mut s, weave_view::actions::EVALUATE);
    let tilted =
        call(&mut s, "node.cached", json!({"uid": veil, "port": "spectra"}))["value"]["channels"]["R_avg"]
            .clone();
    let tilted = if tilted.is_object() { tilted["data"].clone() } else { tilted };
    assert!((tilted[1].as_f64().unwrap() - expect).abs() > 1e-6, "30 degrees reflects differently");
    println!("WEAVE_GPUI_OK veil {veil}");
}

#[gpui_kit::test]
fn the_window_edits_a_qt_canvas_on_one_engine(cx: &mut TestAppContext) {
    let Some(addr) = remote() else { return };
    if std::env::var("WEAVE_GPUI_CANVAS").is_err() {
        return;
    }
    let mut s = open(cx, &addr, None);
    refresh(&mut s);
    let m = uid_of(&mut s, "PythonArithmeticNode");
    assert!(s.vcx.debug_bounds(leak(format!("node:{m}"))).is_some(), "the canvas's node is drawn here");
    click(&mut s, format!("header:{m}"));
    type_into(&mut s, "field:B:input".into(), "7");
    let b = call(&mut s, "node.describe", json!({"uid": m}))["params"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "B")
        .unwrap()["value"]
        .clone();
    assert_eq!(b, json!(7.0));
    // Drag it by its header: one node.move on the canvas.
    let from = s.vcx.debug_bounds(leak(format!("header:{m}"))).unwrap().center();
    let to = gpui_kit::point(from.x + gpui_kit::px(80.0), from.y + gpui_kit::px(40.0));
    s.vcx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    s.vcx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    s.vcx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    s.vcx.run_until_parked();
    println!("WEAVE_GPUI_OK canvas {m}");
}
