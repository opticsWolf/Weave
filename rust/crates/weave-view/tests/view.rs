//! The toolkit-free front end on a native document: what a GPUI shell
//! does, without GPUI.

use serde_json::{json, Value as J};
use weave_view::{
    form::Widget, Button, CanvasView, Client, Form, Hit, LineClient, Local, Modifiers, Outcome, Point, Rect,
    Viewport,
};

fn view() -> CanvasView<Local> {
    CanvasView::open(Local::native()).expect("opens")
}

fn add(v: &mut CanvasView<Local>, kind: &str, pos: (f64, f64), params: J) -> String {
    let uid =
        v.client.call("node.add", json!({"kind": kind, "pos": [pos.0, pos.1], "params": params})).unwrap()
            ["uid"]
            .as_str()
            .unwrap()
            .to_string();
    v.sync().unwrap();
    uid
}

/// A screen point over a world point, through the view's viewport.
fn at(v: &CanvasView<Local>, x: f64, y: f64) -> Point {
    v.viewport.to_screen(Point::new(x, y))
}

#[test]
fn the_view_follows_the_server_from_its_events() {
    let mut v = view();
    assert!(v.graph.nodes.is_empty());
    let a = add(&mut v, "weave.core.constant", (0.0, 0.0), json!({"value": 21.0}));
    let m = add(&mut v, "weave.math.arithmetic", (300.0, 0.0), json!({"op": "Multiply (A * B)", "B": 2.0}));
    assert_eq!(v.graph.order, vec![a.clone(), m.clone()]);
    assert_eq!(v.graph.nodes[&m].param("B").unwrap().value, json!(2.0), "a new node is described");

    // Another client's edit: only that node is read back.
    let reads = v.graph.reads;
    v.client.call("param.set", json!({"uid": m, "name": "B", "value": 3.0})).unwrap();
    let stale = v.sync().unwrap();
    assert!(stale.nodes.contains(&m) && !stale.graph, "{stale:?}");
    assert_eq!(v.graph.reads, (reads.0, reads.1 + 1));
    assert_eq!(v.graph.nodes[&m].param("B").unwrap().value, json!(3.0));

    v.client
        .call(
            "wire.connect",
            json!({"src": a, "output": "out", "dst": m, "input": "A", "check_types": false}),
        )
        .unwrap();
    assert!(v.sync().unwrap().graph, "a wire is structure");
    assert_eq!(v.layout.wires.len(), 1);
    assert!(v.graph.nodes[&m].inputs[0].connected);

    v.client.call("node.remove", json!({"uids": [a]})).unwrap();
    v.sync().unwrap();
    assert_eq!(v.graph.order, vec![m.clone()]);
    assert!(v.layout.wires.is_empty());
    assert!(v.undo().unwrap());
    assert_eq!(v.graph.order.len(), 2, "undo brings it back, wire and all");
    assert_eq!(v.layout.wires.len(), 1);
}

#[test]
fn a_drag_is_one_move_and_one_undo_step() {
    let mut v = view();
    let a = add(&mut v, "weave.core.constant", (0.0, 0.0), json!({}));
    let b = add(&mut v, "weave.core.constant", (0.0, 200.0), json!({}));
    v.viewport = Viewport { pan: Point::new(50.0, 20.0), zoom: 2.0 };
    let depth = v.client.call("history.state", json!({})).unwrap()["undo_depth"].as_u64().unwrap();

    // Select both with a band, then drag one: both move.
    v.pointer_down(at(&v, -10.0, -10.0), Button::Left, Modifiers::default());
    v.pointer_move(at(&v, 400.0, 400.0));
    assert!(v.band().is_some());
    assert_eq!(v.pointer_up(at(&v, 400.0, 400.0)), Outcome::Selected(vec![a.clone(), b.clone()]));
    v.pointer_down(at(&v, 20.0, 10.0), Button::Left, Modifiers::default());
    v.pointer_move(at(&v, 120.0, 60.0));
    assert_eq!(v.graph.nodes[&a].pos, (100.0, 50.0), "the scene follows the pointer");
    assert!(matches!(v.pointer_up(at(&v, 120.0, 60.0)), Outcome::Moved(ref m) if m.len() == 2));

    let graph = v.client.call("graph.describe", json!({})).unwrap();
    assert_eq!(graph["nodes"][1]["pos"], json!([100.0, 250.0]), "the server has it");
    let state = v.client.call("history.state", json!({})).unwrap();
    assert_eq!(state["undo_depth"].as_u64().unwrap(), depth + 1, "one step");
    v.undo().unwrap();
    assert_eq!(v.graph.nodes[&b].pos, (0.0, 200.0), "a layout-only undo is read back too");
}

#[test]
fn a_wire_is_drawn_port_to_port() {
    let mut v = view();
    // float -> float (a constant's "any" output does not feed a float input).
    let a = add(&mut v, "weave.math.arithmetic", (0.0, 0.0), json!({"B": 2.0}));
    let m = add(&mut v, "weave.math.arithmetic", (300.0, 0.0), json!({"B": 5.0}));
    let out = v.layout.node(&a).unwrap().ports.iter().find(|p| p.output).unwrap().at;
    let input = v.layout.node(&m).unwrap().ports.iter().find(|p| p.name == "A").unwrap().at;
    assert_eq!(
        v.hit(v.viewport.to_screen(out)),
        Hit::Port { node: a.clone(), name: "result".into(), output: true }
    );
    v.pointer_down(v.viewport.to_screen(out), Button::Left, Modifiers::default());
    v.pointer_move(Point::new(150.0, 40.0));
    assert!(v.pending_wire().is_some());
    let outcome = v.pointer_up(v.viewport.to_screen(input));
    assert!(
        matches!(outcome, Outcome::Connected { ref dst, ref input, .. } if *dst == m && input == "A"),
        "{outcome:?}"
    );
    assert_eq!(v.graph.wire_into(&m, "A").map(|w| w.src.clone()), Some(a.clone()));
    v.evaluate().unwrap();
    let first = v.client.call("node.request", json!({"uid": a, "port": "result"})).unwrap()["value"]
        .as_f64()
        .unwrap();
    let value = v.client.call("node.request", json!({"uid": m, "port": "result"})).unwrap();
    assert_eq!(value["value"].as_f64().unwrap(), first + 5.0);

    // A wire's curve is hit near its middle.
    let curve = v.layout.wires[0].clone();
    let mid = curve.at(0.5);
    assert!(matches!(v.layout.hit(mid, 1.0, &v.metrics), Hit::Wire(_)));
}

#[test]
fn the_viewport_zooms_about_the_pointer_and_fits() {
    let mut vp = Viewport::default();
    let anchor = Point::new(200.0, 100.0);
    let under = vp.to_world(anchor);
    vp.zoom_at(anchor, 2.5);
    let back = vp.to_screen(under);
    assert!((back.x - anchor.x).abs() < 1e-9 && (back.y - anchor.y).abs() < 1e-9);
    vp.zoom_at(anchor, 1e6);
    assert_eq!(vp.zoom, Viewport::MAX_ZOOM);
    vp.fit(Rect::new(0.0, 0.0, 1000.0, 500.0), Rect::new(0.0, 0.0, 540.0, 290.0), 20.0);
    assert!((vp.zoom - 0.5).abs() < 1e-9);
    let c = vp.to_screen(Point::new(500.0, 250.0));
    assert!((c.x - 270.0).abs() < 1e-9 && (c.y - 145.0).abs() < 1e-9, "centred");
}

#[test]
fn a_form_comes_from_the_declaration_with_the_nodes_values() {
    let mut v = view();
    let m = add(&mut v, "weave.math.arithmetic", (0.0, 0.0), json!({"B": 2.5, "op": "Multiply (A * B)"}));
    let form = v.form(&m).expect("a declared kind");
    let b = form.get("B").unwrap();
    assert!(matches!(b.widget, Widget::Float { .. }));
    assert_eq!(b.value, json!(2.5));
    // The native kernel declares its op as text (a Python definition, a choice).
    let op = form.get("op").unwrap();
    assert!(matches!(op.widget, Widget::Text { .. }));
    assert_eq!(op.param_value(&op.value), json!("Multiply (A * B)"));
    v.set_param(&m, "B", form.get("B").unwrap().param_value(&json!(4.0))).unwrap();
    assert_eq!(v.form(&m).unwrap().get("B").unwrap().value, json!(4.0));
}

#[test]
fn show_when_rules_hide_and_show_rows() {
    let rows = vec![
        json!({"kind": "choice", "name": "mode", "label": "Mode", "role": "INTERNAL", "default": "a",
               "options": [{"label": "a", "value": "a"}, {"label": "b", "value": "b"}],
               "option_pairs": [false, false]}),
        json!({"kind": "float", "name": "x", "label": "X", "default": 1.0,
               "show_when": {"control": "mode", "values": ["a"]}}),
        json!({"kind": "int", "name": "n", "label": "N", "default": 3,
               "show_when": {"control": "mode", "values": ["b"]}}),
        json!({"kind": "separator"}),
        json!({"kind": "action", "name": "go", "label": "", "enabled": false}),
    ];
    let mut form = Form::from_rows(&rows);
    assert!(form.get("x").unwrap().visible && !form.get("n").unwrap().visible);
    assert_eq!(form.edit("mode", json!(1)), Some(json!("b")));
    assert!(!form.get("x").unwrap().visible && form.get("n").unwrap().visible);
    assert_eq!(form.get("x").unwrap().caption.as_deref(), Some("X:"));
    let go = form.get("go").unwrap();
    assert_eq!((go.caption.clone(), go.caption_text(), go.enabled), (None, "go".to_string(), false));
    assert_eq!(form.fields[3].widget, Widget::Separator);
}

#[test]
fn python_values_are_written_as_python_writes_them() {
    use weave_view::form::{py_float, py_str};
    let cases = [
        (1.0, "1.0"),
        (0.1, "0.1"),
        (1e-5, "1e-05"),
        (1e16, "1e+16"),
        (123456.789, "123456.789"),
        (-2.5e-7, "-2.5e-07"),
        (1e15, "1000000000000000.0"),
        (0.0001, "0.0001"),
    ];
    for (x, want) in cases {
        assert_eq!(py_float(x), want, "{x}");
    }
    assert_eq!(py_str(&json!([1, "a", null, true])), "[1, 'a', None, True]");
}

#[test]
fn a_line_client_reaches_a_server_over_tcp_and_is_pushed_events() {
    use weave_control::{native::NativeSession, server::Protocol, server::Server, Control};
    let mut server = Server::new();
    let addr = server.listen_tcp("127.0.0.1:0", Protocol::Control).unwrap();
    let serving = std::thread::spawn(move || {
        let (mut control, mut session) = (Control::new(), NativeSession::with_catalog());
        server.serve(&mut control, &mut session, Some(std::time::Duration::from_secs(10)));
    });
    let mut client = LineClient::connect(&addr.to_string()).unwrap();
    client.call("events.subscribe", json!({"since": 0})).unwrap();
    let mut v = CanvasView::open(client).unwrap();
    v.client.call("node.add", json!({"kind": "weave.core.constant"})).unwrap();
    v.client.call("node.add", json!({"kind": "weave.core.constant"})).unwrap();
    // The first add's events were pushed after its reply: read with the second.
    let pushed = v.client.pushed();
    assert!(pushed.iter().any(|e| e["kind"] == "node_added"), "the server pushes what changed: {pushed:?}");
    v.sync().unwrap();
    assert_eq!(v.graph.order.len(), 2);
    drop(v);
    serving.join().unwrap();
}
