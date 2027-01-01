// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The toolkit-free front end on a native document: what a GPUI shell
//! does, without GPUI.

use serde_json::{Value as J, json};
use weave_view::{
    Button, CanvasView, Client, Form, Hit, LineClient, Local, Modifiers, Outcome, Point, Rect, Viewport,
    form::{DisplayFormat, Widget},
};

fn view() -> CanvasView<Local> {
    CanvasView::open(Local::native()).expect("opens")
}

fn add(v: &mut CanvasView<Local>, kind: &str, pos: (f64, f64), params: J) -> String {
    let uid = v
        .client
        .call("node.add", json!({"kind": kind, "pos": [pos.0, pos.1], "params": params}))
        .unwrap()["uid"]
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
    let m = add(&mut v, "weave.math.arithmetic", (300.0, 0.0), json!({"op": "multiply", "B": 2.0}));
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
    // Neither node has a value for A, so both wait for input with null.
    let first = v.client.call("node.request", json!({"uid": a, "port": "result"})).unwrap();
    assert!(first["value"].is_null(), "{first}");
    let value = v.client.call("node.request", json!({"uid": m, "port": "result"})).unwrap();
    assert!(value["value"].is_null(), "{value}");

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
fn the_wheel_zooms_in_qt_steps_within_qt_limits() {
    let mut v = view();
    let at = Point::new(300.0, 200.0);
    let under = v.viewport.to_world(at);
    v.scroll(at, 1);
    assert!((v.viewport.zoom - 1.15).abs() < 1e-12, "a notch up zooms in by 1.15");
    let back = v.viewport.to_screen(under);
    assert!((back.x - at.x).abs() < 1e-9 && (back.y - at.y).abs() < 1e-9, "about the pointer");
    v.scroll(at, -1);
    assert!((v.viewport.zoom - 1.0).abs() < 1e-12);
    // Up to the last step under 3.0, and no clamp past it: 1.15^7 ~ 2.66.
    v.scroll(at, 50);
    assert!((v.viewport.zoom - 1.15f64.powi(7)).abs() < 1e-9, "{}", v.viewport.zoom);
    v.scroll(at, -100);
    assert!((v.viewport.zoom - 1.15f64.powi(-11)).abs() < 1e-9, "{}", v.viewport.zoom);
    assert!(v.viewport.zoom >= Viewport::MIN_ZOOM);
}

#[test]
fn a_form_comes_from_the_declaration_with_the_nodes_values() {
    let mut v = view();
    let m = add(&mut v, "weave.math.arithmetic", (0.0, 0.0), json!({"B": 2.5, "op": "multiply"}));
    let form = v.form(&m).expect("a declared kind");
    let b = form.get("B").unwrap();
    assert!(matches!(b.widget, Widget::Float { .. }));
    assert_eq!(b.value, json!(2.5));
    // The native kernel declares its op as choice.
    let op = form.get("op").unwrap();
    assert!(matches!(op.widget, Widget::Choice { .. }));
    assert_eq!(op.param_value(&op.value), json!("multiply"));
    v.set_param(&m, "B", form.get("B").unwrap().param_value(&json!(4.0))).unwrap();
    assert_eq!(v.form(&m).unwrap().get("B").unwrap().value, json!(4.0));
}

#[test]
fn a_nodes_own_controls_replace_its_kinds_rows() {
    let mut v = view();
    let m = add(&mut v, "weave.math.arithmetic", (0.0, 0.0), json!({"B": 2.5}));
    assert!(v.form(&m).unwrap().get("B").is_some());
    // A dynamic node's describe carries the rows of its current shape.
    v.graph.nodes.get_mut(&m).unwrap().controls = Some(vec![json!({
        "kind": "float", "name": "start_0", "label": "Start 1", "role": "BIDIRECTIONAL", "default": 0.0
    })]);
    let form = v.form(&m).unwrap();
    assert!(form.get("B").is_none(), "the kind's rows are replaced");
    assert!(matches!(form.get("start_0").unwrap().widget, Widget::Float { .. }));
    // Without rows of its own, the node draws its kind's again.
    v.graph.nodes.get_mut(&m).unwrap().controls = None;
    assert!(v.form(&m).unwrap().get("B").is_some());
}

#[test]
fn a_path_row_is_a_text_value_with_a_dialog() {
    let rows = vec![json!({"kind": "path", "name": "src", "label": "Source", "role": "INTERNAL",
                           "datatype": "string", "default": "a.csv", "mode": "save_file",
                           "filters": ["CSV (*.csv)"], "placeholder": "where", "debounce_ms": 300})];
    let mut form = Form::from_rows(&rows);
    let f = form.get("src").unwrap();
    assert_eq!(
        f.widget,
        Widget::Path {
            mode: "save_file".into(),
            filters: vec!["CSV (*.csv)".into()],
            placeholder: "where".into(),
            history: 0,
            recent: Vec::new(),
        }
    );
    assert!(f.is_value() && f.debounce_ms == 300);
    assert_eq!((f.caption.as_deref(), &f.value), (Some("Source:"), &json!("a.csv")));
    assert_eq!(form.edit("src", json!("C:/data/b.csv")), Some(json!("C:/data/b.csv")));
    let record = form.render_json();
    assert_eq!(
        (&record[0]["mode"], &record[0]["filters"], &record[0]["placeholder"], &record[0]["value"]),
        (&json!("save_file"), &json!(["CSV (*.csv)"]), &json!("where"), &json!("C:/data/b.csv"))
    );
    // No mode: an existing file.
    let bare = Form::from_rows(&[json!({"kind": "path", "name": "p"})]);
    assert!(matches!(&bare.get("p").unwrap().widget, Widget::Path { mode, .. } if mode == "file"));
    assert_eq!(bare.get("p").unwrap().value, json!(""));
    assert!(bare.render_json()[0].get("history").is_none(), "no history: not written");
}

#[test]
fn a_path_row_with_a_history_takes_its_recent_paths_from_the_node() {
    use weave_view::graph::ParamView;
    let rows =
        vec![json!({"kind": "path", "name": "src", "role": "INTERNAL", "datatype": "string", "history": 3})];
    let param = |recent: Option<Vec<String>>| ParamView {
        name: "src".into(),
        role: "INTERNAL".into(),
        value: json!("b.xlsx"),
        enabled: true,
        backs_input: false,
        recent,
    };
    let form = Form::from_rows(&rows).with_params(&[param(Some(vec!["b.xlsx".into(), "a.xlsx".into()]))]);
    let f = form.get("src").unwrap();
    assert!(matches!(&f.widget, Widget::Path { history: 3, recent, .. } if recent == &["b.xlsx", "a.xlsx"]));
    let record = form.render_json();
    assert_eq!((&record[0]["history"], &record[0]["recent"]), (&json!(3), &json!(["b.xlsx", "a.xlsx"])));
    let unknown = Form::from_rows(&rows).with_params(&[param(None)]);
    assert!(matches!(&unknown.get("src").unwrap().widget, Widget::Path { recent, .. } if recent.is_empty()));
}

#[test]
fn a_multiline_text_row_is_a_tall_box_and_a_one_line_row_is_not() {
    use weave_view::geometry::RowSize;
    let rows = vec![
        json!({"kind": "text", "name": "notes", "role": "INTERNAL", "datatype": "string",
               "default": "a\nb", "placeholder": "one per line", "multiline": true}),
        json!({"kind": "text", "name": "t", "role": "INTERNAL", "datatype": "string", "default": ""}),
    ];
    let mut form = Form::from_rows(&rows);
    let notes = form.get("notes").unwrap();
    assert_eq!(notes.widget, Widget::Text { placeholder: "one per line".into(), multiline: true });
    assert_eq!((notes.row_size(), &notes.value), (RowSize::Tall, &json!("a\nb")));
    let t = form.get("t").unwrap();
    assert_eq!(t.widget, Widget::Text { placeholder: String::new(), multiline: false });
    assert_eq!(t.row_size(), RowSize::Typed);
    assert_eq!(form.edit("notes", json!("x\ny\nz")), Some(json!("x\ny\nz")));
    let record = form.render_json();
    assert_eq!((&record[0]["multiline"], &record[0]["value"]), (&json!(true), &json!("x\ny\nz")));
    assert!(record[1].get("multiline").is_none(), "a one-line field says nothing");
}

#[test]
fn a_node_is_never_narrower_than_its_form_nor_shorter_than_ports_and_form() {
    use weave_view::geometry::{Metrics, node_box};
    use weave_view::graph::{NodeView, PortView};
    let long = "A rather long option, longer than a node";
    let rows = vec![json!({"kind": "choice", "name": "op", "label": "Operation", "role": "INTERNAL",
                           "options": [{"label": "Add", "value": 0}, {"label": long, "value": 1}]})];
    let form = Form::from_rows(&rows);
    let op = form.get("op").unwrap();
    let w = op.least_width(6.5);
    assert!(
        w > ("Operation:".len() as f64 + long.len() as f64) * 6.5,
        "caption beside the longest item: {w}"
    );

    let m = Metrics {
        field_row: 30.0,
        form_gap: 24.0,
        form_char: 6.5,
        form_inset: 14.0,
        spread_ports: false,
        ..Default::default()
    };
    let port = |n: &str| PortView {
        name: n.into(),
        datatype: "any".into(),
        type_label: "Any".into(),
        connected: false,
    };
    let mut n = NodeView::from_json(&json!({"uid": "n", "kind": "K", "title": "n", "pos": [0, 0]}));
    n.inputs = vec![port("a"), port("b")];
    n.form_height = m.form_height([op.row_size()]);
    n.form_width = w + 2.0 * m.form_inset;
    assert_eq!(node_box(&n, &m).rect.w, n.form_width, "unsized: widened to its form");
    // A saved size smaller than the form (Qt's, say) neither squeezes the
    // form nor lets it run past the bottom: the port rows count too.
    n.size = Some((120.0, 40.0));
    let b = node_box(&n, &m);
    assert_eq!(b.rect.w, n.form_width);
    assert_eq!(b.rect.h, m.header + 2.0 * m.port_row + 2.0 * m.body_padding + n.form_height);
}

#[test]
fn a_node_keeps_room_for_its_port_labels_and_its_title() {
    use weave_view::geometry::{
        HEADER_ACTIONS_ROOM, PORT_LABEL_MAX_WIDTH, RowSize, labels_least_width, port_label,
    };
    use weave_view::graph::{NodeView, PortView};
    let port = |n: &str, t: &str| PortView {
        name: n.into(),
        datatype: t.into(),
        type_label: t.into(),
        connected: false,
    };
    assert_eq!(port_label("result", "Any"), "result (Any)");
    assert_eq!(port_label("result", ""), "result");
    assert_eq!(port_label("result", "float"), "result (float)");

    let mut n = NodeView::from_json(&json!({"uid": "n", "kind": "K", "title": "Op", "pos": [0, 0]}));
    assert_eq!(labels_least_width(&n, 0.0), 0.0, "no character width: no least width");
    assert_eq!(
        labels_least_width(&n, 6.5),
        2.0 * 6.5 + HEADER_ACTIONS_ROOM,
        "the title, and its header's buttons"
    );

    // The widest label a side, the gap and the insets between them.
    n.inputs = vec![port("system_prompt", "string")];
    n.outputs = vec![port("response", "string")];
    let gap = weave_view::geometry::PORT_LABEL_GAP;
    let room = 22.0 * 6.5 + gap + 17.0 * 6.5 + 2.0 * weave_view::geometry::PORT_LABEL_INSET;
    assert!((labels_least_width(&n, 6.5) - room).abs() < 1e-6, "{}", labels_least_width(&n, 6.5));
    // ... but never more than a readable node, however long the names.
    let long = "a_port_name_far_longer_than_any_node_can_be";
    n.inputs = vec![port(long, "some_very_long_datatype")];
    n.outputs = vec![port(long, "some_very_long_datatype")];
    assert_eq!(labels_least_width(&n, 6.5), PORT_LABEL_MAX_WIDTH);
    // Folded ports keep their room: folding does not make a node narrower.
    n.ports_collapsed = true;
    assert_eq!(labels_least_width(&n, 6.5), PORT_LABEL_MAX_WIDTH);
    // Nor does minimizing it, sized by hand or not.
    n.form_width = 340.0;
    for size in [None, Some((200.0, 300.0)), Some((500.0, 300.0))] {
        n.size = size;
        let widths = [(false, false), (true, false), (true, true), (false, true)].map(|(ports, mini)| {
            (n.ports_collapsed, n.minimized) = (ports, mini);
            weave_view::geometry::node_box(&n, &view().metrics).rect.w
        });
        assert_eq!(widths, [size.map_or(340.0, |s| s.0.max(340.0)); 4], "{size:?}");
    }
    (n.ports_collapsed, n.minimized) = (false, false);

    // Laid out with a character width, a node keeps it: its box is never
    // narrower than its labels.
    let mut v = view();
    let mut m = v.metrics;
    m.field_row = 30.0;
    m.text_row = 22.0;
    m.form_char = 6.5;
    v.set_metrics(m);
    for uid in v.graph.order.clone() {
        let node = v.graph.nodes[&uid].clone();
        let least = labels_least_width(&node, m.form_char);
        assert!(node.form_width >= least - 1e-6, "{uid}: {} < {least}", node.form_width);
        assert!(v.layout.node(&uid).unwrap().rect.w >= least - 1e-6, "{uid}: its box");
        // And its form's rows still measure as they did.
        let fields = v.form(&uid).unwrap().fields;
        let rows: Vec<RowSize> = fields.iter().filter(|f| f.visible).map(|f| f.row_size()).collect();
        assert!((node.form_height - m.form_height(rows)).abs() < 1e-6);
    }
}

#[test]
fn markdown_rows_are_a_text_value_and_a_rendered_readout() {
    use weave_view::geometry::{Metrics, RowSize};
    let rows = vec![
        json!({"kind": "markdown", "name": "notes", "label": "Notes", "role": "INTERNAL",
               "datatype": "string", "default": "# Title", "debounce_ms": 300}),
        json!({"kind": "display", "name": "report", "role": "DISPLAY", "format": "markdown",
               "muted": true, "default": null}),
        json!({"kind": "display", "name": "status", "role": "DISPLAY", "default": "ok"}),
    ];
    let mut form = Form::from_rows(&rows);
    let notes = form.get("notes").unwrap();
    assert_eq!(notes.widget, Widget::Markdown);
    assert!(notes.is_value() && notes.debounce_ms == 300);
    assert_eq!((notes.caption.as_deref(), &notes.value), (Some("Notes:"), &json!("# Title")));
    // A Markdown readout is never greyed out; a plain one still is.
    let report = form.get("report").unwrap();
    assert_eq!(report.widget, Widget::Display { muted: false, format: DisplayFormat::Markdown, lines: 1 });
    assert!(report.enabled && !report.is_value());
    assert_eq!(report.value, json!(""), "no text: empty, as Qt's str(value or \"\")");
    assert!(!form.get("status").unwrap().enabled);
    let sizes: Vec<RowSize> = form.fields.iter().map(|f| f.row_size()).collect();
    let m = Metrics {
        field_row: 34.0,
        text_row: 22.0,
        separator_row: 10.0,
        tall_row: 156.0,
        form_gap: 24.0,
        ..Default::default()
    };
    // A plain status gets the line above it from the renderer.
    assert_eq!(sizes, [RowSize::Tall, RowSize::Tall, RowSize::Separator, RowSize::Text]);
    assert_eq!(m.form_height(sizes), 156.0 * 2.0 + 10.0 + 22.0 + 24.0);

    assert_eq!(form.edit("notes", json!("*new*")), Some(json!("*new*")));
    let record = form.render_json();
    assert_eq!(record[0]["value"], json!("*new*"));
    assert_eq!((&record[1]["format"], &record[1]["enabled"]), (&json!("markdown"), &json!(true)));
    assert!(record[2].get("format").is_none(), "a plain display has no format");
}

#[test]
fn code_rows_are_a_text_value_and_code_or_diff_readouts() {
    use weave_view::geometry::RowSize;
    let rows = vec![
        json!({"kind": "code", "name": "src", "label": "Source", "role": "INTERNAL",
               "datatype": "string", "default": "x = 1", "language": "rust", "debounce_ms": 300}),
        json!({"kind": "code", "name": "bare", "default": null}),
        json!({"kind": "display", "name": "listing", "role": "DISPLAY", "format": "code",
               "language": "json", "muted": true, "default": "{}"}),
        json!({"kind": "display", "name": "changes", "role": "DISPLAY", "format": "diff", "default": null}),
    ];
    let mut form = Form::from_rows(&rows);
    let src = form.get("src").unwrap();
    assert_eq!(src.widget, Widget::Code { language: "rust".into() });
    assert!(src.is_value() && src.debounce_ms == 300);
    let bare = form.get("bare").unwrap();
    assert_eq!((&bare.widget, &bare.value), (&Widget::Code { language: "python".into() }, &json!("")));
    let listing = form.get("listing").unwrap();
    assert_eq!(
        listing.widget,
        Widget::Display { muted: false, format: DisplayFormat::Code { language: "json".into() }, lines: 1 }
    );
    assert!(listing.enabled, "a listing is never greyed out");
    let changes = form.get("changes").unwrap();
    assert_eq!(
        (&changes.widget, &changes.value),
        (&Widget::Display { muted: false, format: DisplayFormat::Diff, lines: 1 }, &json!(""))
    );
    assert!(form.fields.iter().all(|f| f.row_size() == RowSize::Tall));

    assert_eq!(form.edit("src", json!("fn main() {}")), Some(json!("fn main() {}")));
    let record = form.render_json();
    assert_eq!((&record[0]["language"], &record[0]["value"]), (&json!("rust"), &json!("fn main() {}")));
    assert_eq!((&record[2]["format"], &record[2]["language"]), (&json!("code"), &json!("json")));
    assert_eq!(&record[3]["format"], &json!("diff"));
    assert!(record[3].get("language").is_none(), "a diff names no language");
}

#[test]
fn tree_rows_pick_or_tick_and_table_rows_hold_padded_rows() {
    let options = json!([{"label": "read", "value": "read"},
                         {"label": "Write", "value": "write",
                          "children": [{"label": "edit", "value": "edit"}, {"label": "Delete", "value": "rm"}]}]);
    let rows = vec![
        json!({"kind": "tree", "name": "pick", "options": options, "default": "rm"}),
        json!({"kind": "tree", "name": "lost", "options": options, "default": "nowhere"}),
        json!({"kind": "tree", "name": "ticks", "options": options, "checkable": true, "default": ["write"]}),
        json!({"kind": "tree", "name": "leaves", "options": options, "checkable": true, "default": ["edit", "rm"]}),
        json!({"kind": "table", "name": "bands", "columns": ["name", "lo"], "default": [["a", 1.5], ["b"]]}),
        json!({"kind": "display", "name": "data", "role": "DISPLAY", "format": "table", "columns": ["x"],
               "default": {"columns": ["a", "b"], "rows": [[1, 2, 3]]}}),
        json!({"kind": "display", "name": "none", "role": "DISPLAY", "format": "table", "columns": ["x"]}),
    ];
    let mut form = Form::from_rows(&rows);
    assert_eq!(form.get("pick").unwrap().value, json!("rm"));
    assert_eq!(form.get("lost").unwrap().value, json!(null), "not in the tree: nothing picked");
    assert_eq!(
        form.get("ticks").unwrap().value,
        json!(["write", "edit", "rm"]),
        "a parent ticks its children"
    );
    assert_eq!(
        form.get("leaves").unwrap().value,
        json!(["write", "edit", "rm"]),
        "all children tick the parent"
    );
    let bands = form.get("bands").unwrap();
    assert!(bands.is_value() && matches!(&bands.widget, Widget::Table { editable: true, .. }));
    assert_eq!(bands.value, json!([["a", 1.5], ["b", null]]), "padded to the widest");
    let data = form.get("data").unwrap();
    assert!(data.enabled && !data.is_value());
    assert_eq!(data.value, json!({"columns": ["a", "b", ""], "rows": [[1, 2, 3]]}), "its own columns win");
    assert_eq!(form.get("none").unwrap().value, json!({"columns": ["x"], "rows": []}));
    assert!(form.fields.iter().all(|f| f.row_size() == weave_view::geometry::RowSize::Tall));

    assert_eq!(form.edit("ticks", json!(["read"])), Some(json!(["read"])));
    let record = form.render_json();
    assert_eq!((&record[2]["value"], &record[2]["checkable"]), (&json!(["read"]), &json!(true)));
    assert_eq!(record[0]["options"], options, "the items as declared");
    assert_eq!((&record[4]["columns"], &record[4]["editable"]), (&json!(["name", "lo"]), &json!(true)));
    assert_eq!((&record[5]["columns"], &record[5]["value"]), (&json!(["a", "b", ""]), &json!([[1, 2, 3]])));
}

#[test]
fn a_tree_option_has_settings_and_what_keeps_them_has_no_row() {
    let options = json!([{"label": "Budget", "value": "budget", "doc": "Stops at a number.",
                          "settings": [{"kind": "int", "name": "max", "default": 25}]},
                         {"label": "Log", "value": "log"}]);
    let rows = vec![
        json!({"kind": "tree", "name": "hooks", "checkable": true, "options": options, "default": ["log"],
               "settings_in": "hook_settings"}),
        json!({"kind": "x-weave.settings", "name": "hook_settings", "role": "INTERNAL", "persisted": true,
               "datatype": "dict", "default": {}}),
    ];
    let mut form = Form::from_rows(&rows);
    let Widget::Tree { items, .. } = &form.get("hooks").unwrap().widget else { panic!("a tree") };
    assert_eq!((items[0].settings.len(), items[1].settings.len()), (1, 0));
    assert_eq!(items[0].doc, "Stops at a number.");
    let kept = form.get("hook_settings").unwrap();
    assert!(kept.is_value() && !kept.has_row(), "saved, but not a row");
    assert!(form.get("hooks").unwrap().has_row());
    let value = json!({"budget": {"max": 3}});
    assert_eq!(form.edit("hook_settings", value.clone()), Some(value), "kept as it is");
}

#[test]
fn plot_rows_draw_each_series_against_x_or_its_index() {
    use weave_view::form::plot_series;
    let rows = vec![
        json!({"kind": "display", "name": "curves", "role": "DISPLAY", "format": "plot",
               "default": {"x": [0, 1, 2], "ys": [[1, 4, 9], [2, 3], []]}}),
        json!({"kind": "display", "name": "bare", "role": "DISPLAY", "format": "plot", "default": [5, 6.5]}),
        json!({"kind": "display", "name": "none", "role": "DISPLAY", "format": "plot"}),
    ];
    let form = Form::from_rows(&rows);
    let curves = form.get("curves").unwrap();
    assert!(curves.enabled && !curves.is_value());
    assert_eq!(curves.row_size(), weave_view::geometry::RowSize::Tall);
    assert_eq!(
        plot_series(&curves.value),
        vec![(vec![0.0, 1.0, 2.0], vec![1.0, 4.0, 9.0]), (vec![0.0, 1.0], vec![2.0, 3.0]), (vec![], vec![]),],
        "a shorter series against its index"
    );
    assert_eq!(plot_series(&form.get("bare").unwrap().value), vec![(vec![0.0, 1.0], vec![5.0, 6.5])]);
    assert_eq!(form.get("none").unwrap().value, json!(null));
    assert!(plot_series(&json!({"x": [1]})).is_empty(), "no `ys`: nothing to draw");
    let record = form.render_json();
    assert_eq!(record[0]["format"], json!("plot"));
    assert_eq!(record[1]["series"], json!([[[0.0, 1.0], [5.0, 6.5]]]));
    assert_eq!(record[2]["series"], json!([]));
}

#[test]
fn chart_rows_keep_their_value_and_format() {
    let rows = vec![json!({"kind": "display", "name": "c", "role": "DISPLAY", "format": "chart",
                           "default": {"type": "line", "series": [{"y": [1, 2, null]}]}})];
    let form = Form::from_rows(&rows);
    let field = form.get("c").unwrap();
    assert_eq!(field.widget, Widget::Display { muted: false, format: DisplayFormat::Chart, lines: 1 });
    assert_eq!(field.row_size(), weave_view::geometry::RowSize::Tall);
    let record = form.render_json();
    assert_eq!(record[0]["format"], json!("chart"));
    assert_eq!(record[0]["value"]["type"], json!("line"));
}

#[test]
fn a_form_shows_what_its_displays_show_now() {
    let rows = vec![
        json!({"kind": "display", "name": "grid", "role": "DISPLAY", "format": "table", "columns": ["a"], "default": []}),
        json!({"kind": "display", "name": "small", "role": "DISPLAY", "format": "table", "default": []}),
        json!({"kind": "display", "name": "note", "role": "DISPLAY", "default": "idle"}),
        json!({"kind": "text", "name": "edit", "default": "kept"}),
    ];
    let summary = json!({"$table": {"rows": 1000, "cols": 6, "shape": [1000, 2, 3], "dtype": "float64",
                                    "columns": []}});
    let displays = std::collections::BTreeMap::from([
        ("grid".to_string(), summary.clone()),
        ("small".to_string(), json!([[1, true], [null, "x"]])),
        ("note".to_string(), json!(3)),
        ("edit".to_string(), json!("not a display")),
    ]);
    let form = Form::from_rows(&rows).with_displays(&displays, 7);
    let grid = &form.get("grid").unwrap().value;
    assert_eq!(grid["$table"]["rows"], json!(1000), "an array stays its size: no cells here");
    assert_eq!(grid["$table"]["read"], json!(7), "marked with the describe that read it");
    assert_ne!(
        Form::from_rows(&rows).with_displays(&displays, 8).get("grid").unwrap().value,
        *grid,
        "a new array the same size is a new value"
    );
    assert_eq!(
        form.get("small").unwrap().value,
        json!({"columns": ["", ""], "rows": [[1, true], [null, "x"]]})
    );
    assert_eq!(form.get("note").unwrap().value, json!("3"));
    assert_eq!(form.get("edit").unwrap().value, json!("kept"), "only displays take a display value");
    let record = form.render_json();
    assert_eq!(record[0]["columns"], json!([]));
    assert_eq!(record[0]["value"]["$table"]["shape"], json!([1000, 2, 3]));
}

#[test]
fn a_permission_tree_holds_its_rules_and_takes_its_scope_from_its_display() {
    use weave_view::geometry::RowSize;
    use weave_view::permissions::Scope;
    let rows = vec![json!({"kind": "permission_tree", "name": "modes", "label": "Access",
                           "default": [{"path": "D:\\w\\b", "mode": "read"}, {"path": "D:/w/a", "mode": "?"}]})];
    let form = Form::from_rows(&rows);
    let f = form.get("modes").unwrap();
    assert!(f.is_value() && f.row_size() == RowSize::Tall);
    assert_eq!(f.value, json!([{"path": "D:/w/b", "mode": "read"}]), "cleaned, slashes forward");
    let displays = std::collections::BTreeMap::from([(
        "modes".to_string(),
        json!({"roots": ["D:/w"], "ceiling": [{"path": "D:/w", "mode": "read"}]}),
    )]);
    let mut form = form.with_displays(&displays, 1);
    let Widget::PermissionTree { scope } = &form.get("modes").unwrap().widget else {
        panic!("a permission tree")
    };
    assert_eq!(scope.roots, ["D:/w"]);
    assert!(scope.ceiling.is_some());
    assert_eq!(
        form.get("modes").unwrap().value,
        json!([{"path": "D:/w/b", "mode": "read"}]),
        "the value stays"
    );
    let sent = form.edit("modes", json!([{"path": "D:/w", "mode": "blocked"}])).unwrap();
    assert_eq!(sent, json!([{"path": "D:/w", "mode": "blocked"}]));
    assert_eq!(form.render_json()[0]["scope"], Scope::parse(&displays["modes"]).to_json());
}

#[test]
fn list_rows_hold_their_items_as_text() {
    let rows = vec![
        json!({"kind": "list", "name": "dirs", "label": "Dirs", "placeholder": "a folder",
               "default": ["src", "include"]}),
        json!({"kind": "list", "name": "mixed", "editable": false, "default": [1, 2.5, true, null]}),
        json!({"kind": "list", "name": "one", "default": "solo"}),
        json!({"kind": "list", "name": "none"}),
    ];
    let mut form = Form::from_rows(&rows);
    let dirs = form.get("dirs").unwrap();
    assert!(dirs.is_value() && matches!(&dirs.widget, Widget::List { editable: true, .. }));
    assert_eq!(dirs.value, json!(["src", "include"]));
    assert_eq!(dirs.row_size(), weave_view::geometry::RowSize::Tall);
    assert_eq!(form.get("mixed").unwrap().value, json!(["1", "2.5", "True", ""]), "as Python's str");
    assert_eq!(form.get("one").unwrap().value, json!(["solo"]));
    assert_eq!(form.get("none").unwrap().value, json!([]));
    assert_eq!(form.edit("dirs", json!(["lib"])), Some(json!(["lib"])));
    let record = form.render_json();
    assert_eq!((&record[0]["placeholder"], &record[0]["editable"]), (&json!("a folder"), &json!(true)));
    assert_eq!((&record[1]["editable"], &record[0]["value"]), (&json!(false), &json!(["lib"])));
    assert!(record[0].get("mode").is_none(), "typed only");
}

#[test]
fn column_chooser_fields_read_columns_from_display_and_flag_missing_names() {
    use weave_view::form::ColumnChoice;
    let rows = vec![
        json!({"kind": "text", "name": "col", "label": "Column", "columns_of": "table", "default": "price"}),
        json!({"kind": "list", "name": "cols", "label": "Columns", "columns_of": "table", "default": ["id", "price"]}),
    ];
    let form = Form::from_rows(&rows);
    // No table yet: saved names are kept without any error mark.
    assert!(form.get("col").unwrap().is_column_chooser());
    assert!(form.get("cols").unwrap().is_column_chooser());
    assert_eq!(form.get("col").unwrap().missing_column_message("price"), None);
    assert_eq!(form.get("col").unwrap().column_choices, None);

    // Table arrives: valid column clears, missing column reports a message while keeping saved value.
    let displays = std::collections::BTreeMap::from([
        ("col".to_string(), json!([{"name": "id", "type": "Integer"}, {"name": "total", "type": "Float"}])),
        ("cols".to_string(), json!([{"name": "id", "type": "Integer"}, {"name": "total", "type": "Float"}])),
    ]);
    let form = form.with_displays(&displays, 1);
    let col = form.get("col").unwrap();
    assert_eq!(col.value, json!("price"));
    assert_eq!(col.missing_column_message("id"), None);
    assert_eq!(col.missing_column_message("price").as_deref(), Some("\"price\" is not in \"table\"."));
    assert_eq!(
        col.column_choices.as_deref().map(Vec::as_slice),
        Some(
            &[
                ColumnChoice { name: "id".into(), dtype: "Integer".into() },
                ColumnChoice { name: "total".into(), dtype: "Float".into() },
            ][..],
        )
    );

    // Clearing the display (null) restores the no-table state.
    let cleared = std::collections::BTreeMap::from([("col".to_string(), json!(null))]);
    let form = form.with_displays(&cleared, 2);
    assert_eq!(form.get("col").unwrap().column_choices, None);
    assert_eq!(form.get("col").unwrap().missing_column_message("price"), None);

    // Empty array means a table ran with zero columns: saved name IS missing.
    let empty = std::collections::BTreeMap::from([("col".to_string(), json!([]))]);
    let form = form.with_displays(&empty, 3);
    assert_eq!(form.get("col").unwrap().column_choices.as_deref().map(Vec::as_slice), Some(&[][..]));
    assert_eq!(
        form.get("col").unwrap().missing_column_message("price").as_deref(),
        Some("\"price\" is not in \"table\".")
    );
}

#[test]
fn a_list_with_a_mode_adds_through_that_dialog() {
    let rows = vec![json!({"kind": "list", "name": "roots", "mode": "folder", "default": []})];
    let form = Form::from_rows(&rows);
    let roots = form.get("roots").unwrap();
    assert!(matches!(&roots.widget, Widget::List { browse, .. } if browse == "folder"));
    assert_eq!(form.render_json()[0]["mode"], json!("folder"));
}

#[test]
fn separators_separate_only_between_two_shown_rows() {
    let rows = vec![
        json!({"kind": "separator"}),
        json!({"kind": "float", "name": "a", "default": 1.0}),
        json!({"kind": "separator"}),
        json!({"kind": "separator"}),
        json!({"kind": "float", "name": "b", "default": 2.0}),
        json!({"kind": "separator"}),
        json!({"kind": "heading", "text": "C"}),
        json!({"kind": "float", "name": "c", "default": 3.0}),
        json!({"kind": "separator"}),
    ];
    let form = Form::from_rows(&rows);
    let shown: Vec<(String, bool)> = form
        .fields
        .iter()
        .enumerate()
        .filter(|(_, f)| matches!(f.widget, Widget::Separator | Widget::Heading { .. }))
        .map(|(i, f)| (format!("{i}"), f.visible))
        .collect();
    assert_eq!(
        shown,
        [
            ("0".into(), false),
            ("2".into(), true),
            ("3".into(), false),
            ("5".into(), false),
            ("6".into(), true),
            ("8".into(), false),
        ],
        "first, last, the second of two and the one above a heading are hidden"
    );
    assert!(form.fields[6].has_row(), "the heading has a shown row under it");
}

#[test]
fn a_heading_with_nothing_below_it_is_not_drawn() {
    let rows = vec![
        json!({"kind": "float", "name": "a", "default": 1.0}),
        json!({"kind": "heading", "text": "Empty"}),
    ];
    let form = Form::from_rows(&rows);
    assert!(!form.fields[1].visible && !form.fields[1].has_row());

    let rows = vec![
        json!({"kind": "heading", "text": "First"}),
        json!({"kind": "heading", "text": "Second"}),
        json!({"kind": "float", "name": "a", "default": 1.0}),
    ];
    let form = Form::from_rows(&rows);
    assert!(!form.fields[0].visible, "the next heading comes before any row");
    assert!(form.fields[1].visible && form.fields[1].has_row());
}

#[test]
fn a_group_hidden_by_show_when_takes_its_separator_and_gives_it_back() {
    let rows = vec![
        json!({"kind": "float", "name": "x", "default": 1.0,
               "show_when": {"control": "mode", "values": ["a"]}}),
        json!({"kind": "separator"}),
        json!({"kind": "float", "name": "z", "default": 2.0}),
        json!({"kind": "choice", "name": "mode", "role": "INTERNAL", "default": "a",
               "options": [{"label": "A", "value": "a"}, {"label": "B", "value": "b"}],
               "option_pairs": [true, true]}),
    ];
    let mut form = Form::from_rows(&rows);
    assert!(form.fields[0].visible && form.fields[1].visible, "x shown, its line separates x from z");
    assert_eq!(form.edit("mode", json!(1)), Some(json!("b")));
    assert!(!form.fields[0].visible && !form.fields[1].visible, "x hidden: the line is first");
    assert_eq!(form.edit("mode", json!(0)), Some(json!("a")));
    assert!(form.fields[0].visible && form.fields[1].visible, "the line comes back with x");
}

#[test]
fn a_plain_status_gets_a_separator_above_it_that_is_not_in_the_record() {
    use weave_view::form::STATUS_LINE;

    let rows = vec![
        json!({"kind": "float", "name": "a", "default": 1.0}),
        json!({"kind": "display", "name": "status", "role": "DISPLAY", "default": "ok"}),
    ];
    let form = Form::from_rows(&rows);
    let at = form.fields.iter().position(|f| f.name.as_deref() == Some("status")).unwrap();
    assert!(
        form.fields[at - 1].kind == STATUS_LINE && matches!(form.fields[at - 1].widget, Widget::Separator)
    );
    assert!(form.fields[at - 1].has_row());
    let record = form.render_json();
    assert_eq!(record.as_array().unwrap().len(), 2, "the added line is not recorded");
    assert_eq!((&record[0]["name"], &record[1]["name"]), (&json!("a"), &json!("status")));

    // A status alone has no room to be separated from anything.
    let only = Form::from_rows(&[json!({"kind": "display", "name": "status", "role": "DISPLAY"})]);
    assert_eq!(only.fields.len(), 2);
    let sep = only.fields.iter().find(|f| f.kind == STATUS_LINE).unwrap();
    assert!(!sep.visible && !sep.has_row(), "hidden when the status is the only row");
    assert_eq!(only.render_json().as_array().unwrap().len(), 1);

    // A declared separator is the one the status gets.
    let declared = Form::from_rows(&[
        json!({"kind": "float", "name": "a", "default": 1.0}),
        json!({"kind": "separator"}),
        json!({"kind": "display", "name": "status", "role": "DISPLAY"}),
    ]);
    assert_eq!(declared.fields.len(), 3);
    assert!(declared.fields.iter().all(|f| f.kind != STATUS_LINE));
    assert!(declared.fields[1].visible);

    // The added line goes when its status is hidden by a rule.
    let mut hidden = Form::from_rows(&[
        json!({"kind": "float", "name": "a", "default": 1.0}),
        json!({"kind": "display", "name": "status", "role": "DISPLAY",
               "show_when": {"control": "mode", "values": ["a"]}}),
        json!({"kind": "float", "name": "b", "default": 2.0}),
        json!({"kind": "choice", "name": "mode", "role": "INTERNAL", "default": "b",
               "options": [{"label": "A", "value": "a"}, {"label": "B", "value": "b"}],
               "option_pairs": [true, true]}),
    ]);
    assert!(!hidden.get("status").unwrap().visible);
    assert!(
        !hidden.fields.iter().find(|f| f.kind == STATUS_LINE).unwrap().visible,
        "no line for a hidden status"
    );
    assert_eq!(hidden.edit("mode", json!(0)), Some(json!("a")));
    assert!(hidden.fields.iter().find(|f| f.kind == STATUS_LINE).unwrap().visible, "back with its status");

    // A dynamic node's rows, which arrive later than the declaration's.
    let mut v = view();
    let m = add(&mut v, "weave.math.arithmetic", (0.0, 0.0), json!({}));
    v.graph.nodes.get_mut(&m).unwrap().controls = Some(vec![
        json!({"kind": "int", "name": "count", "role": "INTERNAL", "default": 2}),
        json!({"kind": "separator"}),
        json!({"kind": "text", "name": "col_0", "role": "INTERNAL", "default": ""}),
        json!({"kind": "text", "name": "col_1", "role": "INTERNAL", "default": ""}),
        json!({"kind": "display", "name": "status", "role": "DISPLAY", "default": "waiting"}),
    ]);
    let form = v.form(&m).unwrap();
    let at = form.fields.iter().position(|f| f.name.as_deref() == Some("status")).unwrap();
    assert!(form.fields[at - 1].kind == STATUS_LINE, "the dynamic form gets the line too");
    assert!(form.fields[at - 1].has_row());
    let record = form.render_json();
    assert_eq!(record.as_array().unwrap().len(), 5, "rows without the added line");
}

#[test]
fn a_plain_display_keeps_the_room_its_lines_declare() {
    use weave_view::geometry::{Metrics, RowSize};

    let m = Metrics {
        field_row: 34.0,
        text_row: 22.0,
        text_line: 16.0,
        heading_row: 26.0,
        separator_row: 10.0,
        form_gap: 12.0,
        ..Default::default()
    };
    let height = |lines: J| {
        let form = Form::from_rows(&[
            json!({"kind": "display", "name": "status", "role": "DISPLAY", "default": "", "lines": lines}),
        ]);
        let sizes: Vec<RowSize> = form.fields.iter().filter(|f| f.has_row()).map(|f| f.row_size()).collect();
        (form.get("status").unwrap().widget.clone(), m.form_height(sizes))
    };
    assert_eq!(height(json!(1)).1, 22.0 + 12.0);
    assert_eq!(height(json!(2)).1, 22.0 + 16.0 + 12.0);
    assert_eq!(height(json!(3)).1, 22.0 + 32.0 + 12.0);
    // Out of range: held to the declared 1 to 4 lines.
    assert_eq!(height(json!(0)).1, 22.0 + 12.0);
    assert_eq!(height(json!(9)).1, 22.0 + 3.0 * 16.0 + 12.0);
    assert_eq!(height(json!(5)).0, Widget::Display { muted: true, format: DisplayFormat::Plain, lines: 4 });
    assert_eq!(
        Form::from_rows(&[json!({"kind": "display", "name": "status", "role": "DISPLAY", "lines": 2})])
            .get("status")
            .unwrap()
            .row_size(),
        RowSize::Lines(2)
    );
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
    use weave_control::server::{Protocol, Server, TcpConfig};
    use weave_control::{Control, native::NativeSession};
    let mut server = Server::new();
    let addr = server.listen_tcp(TcpConfig::loopback("127.0.0.1:0"), Protocol::Control).unwrap();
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

#[test]
fn a_note_that_says_it_dropped_events_makes_the_view_read_the_graph_again() {
    use weave_view::graph::GraphModel;
    // A pushed note says the server's log no longer reaches back to this
    // client (P4): what it left out cannot be fetched, so the model reads the
    // whole graph rather than applying a catch-up with a hole in it. The
    // events before the note's own are already lost; replaying them over a
    // stale graph would be the silent failure this test rules out.
    let note = json!({"jsonrpc": "2.0", "method": "weave.events",
                      "params": {"events": [{"seq": 9, "kind": "node_added", "uid": "n2"}],
                                 "last": 9, "dropped": true}});
    let taken = json!({"jsonrpc": "2.0", "id": 1,
                       "result": {"events": [], "last": 9, "dropped": false}});
    let described = json!({"jsonrpc": "2.0", "id": 2,
                           "result": {"nodes": [{"uid": "n1", "kind": "Constant", "title": "One",
                                                 "pos": [0, 0]}],
                                      "wires": []}});
    let script = format!(
        "{note}
{taken}
{described}
"
    );
    let reader = std::io::BufReader::new(std::io::Cursor::new(script.into_bytes()));
    let mut client = LineClient::new(reader, Vec::new());
    let mut model = GraphModel::new();

    let stale = model.sync(&mut client).expect("a resync");
    assert!(stale.graph, "an incomplete note forces the whole graph: {stale:?}");
    assert_eq!(model.reads.0, 1, "the graph was read, not the events replayed over a stale one");
    assert_eq!(model.seq, 9, "the model is at the log head its reply named");
    assert!(model.nodes.contains_key("n1"), "the graph it read is the one it shows: {:?}", model.order);
    assert!(
        !model.nodes.contains_key("n2"),
        "the incomplete note's own event is not applied on top of the read: {:?}",
        model.order
    );
}

#[test]
fn a_line_client_presents_the_token_a_server_asks_for() {
    use weave_control::server::{Protocol, Server, TcpConfig};
    use weave_control::{Control, native::NativeSession};
    let mut server = Server::new();
    let config = TcpConfig { token: Some("v13w-s3cret".to_string()), ..TcpConfig::loopback("127.0.0.1:0") };
    let addr = server.listen_tcp(config, Protocol::Control).unwrap();
    let serving = std::thread::spawn(move || {
        let (mut control, mut session) = (Control::new(), NativeSession::with_catalog());
        server.serve(&mut control, &mut session, Some(std::time::Duration::from_secs(10)));
    });

    // A client without the token is refused, with the code the transport
    // uses for it, and the server closes the connection.
    let mut plain = LineClient::connect(&addr.to_string()).unwrap();
    assert_eq!(plain.call("graph.describe", json!({})).unwrap_err().code, -32005);

    // With it, the hello is done at connect, and the client serves on.
    let mut client = LineClient::connect_with_token(&addr.to_string(), Some("v13w-s3cret")).unwrap();
    assert_eq!(client.call("graph.describe", json!({})).unwrap()["nodes"], json!([]));
    drop(client);
    serving.join().unwrap();
}

// ── P9: snapping, arranging, compatible ports, the wire catalog, copy and
// paste, culling, orthogonal wires ──────────────────────────────────────

#[test]
fn a_drag_snaps_to_another_nodes_edge_and_shows_the_guide() {
    let mut v = view();
    let a = add(&mut v, "weave.core.constant", (0.0, 0.0), json!({}));
    let b = add(&mut v, "weave.core.constant", (300.0, 200.0), json!({}));
    // Grab b's header and bring its left edge within 3 px of a's.
    let hb = v.layout.node(&b).unwrap().header;
    let grab = Point::new(hb.x + 10.0, hb.y + 5.0);
    v.pointer_down(at(&v, grab.x, grab.y), Button::Left, Modifiers::default());
    v.pointer_move(at(&v, grab.x - 297.0, grab.y));
    assert_eq!(v.graph.nodes[&b].pos.0, 0.0, "snapped to x = 0");
    assert!(v.guides.iter().any(|g| g.vertical && g.at == 0.0), "{:?}", v.guides);
    v.pointer_up(at(&v, grab.x - 297.0, grab.y));
    assert!(v.guides.is_empty());
    assert_eq!(v.graph.nodes[&b].pos.0, 0.0, "the server has it");
    // Without snapping it lands where it is let go.
    v.snap = false;
    let hb = v.layout.node(&b).unwrap().header;
    let grab = Point::new(hb.x + 10.0, hb.y + 5.0);
    v.pointer_down(at(&v, grab.x, grab.y), Button::Left, Modifiers::default());
    v.pointer_move(at(&v, grab.x + 3.0, grab.y));
    v.pointer_up(at(&v, grab.x + 3.0, grab.y));
    assert_eq!(v.graph.nodes[&b].pos.0, 3.0);
    let _ = a;
}

#[test]
fn a_resize_holds_to_the_grid_and_to_other_nodes_each_on_its_own() {
    let mut v = view();
    let a = add(&mut v, "weave.math.arithmetic", (10.0, 0.0), json!({}));
    // Its left edge is off the grid, right of and below a.
    let b = add(&mut v, "weave.math.arithmetic", (507.0, 613.0), json!({}));
    let r = v.layout.node(&a).unwrap().rect;
    let grip = Point::new(r.x + r.w - 3.0, r.y + r.h - 3.0);
    // Pull a's right edge to world *x* and its bottom by *dy*; the rect then.
    let pull = |v: &mut CanvasView<Local>, x: f64, dy: f64, mods: Modifiers| {
        v.pointer_down(at(v, grip.x, grip.y), Button::Left, mods);
        let to = at(v, grip.x + x - (r.x + r.w), grip.y + dy);
        v.pointer_move(to);
        let (rect, guides) = (v.layout.node(&a).unwrap().rect, v.guides.clone());
        v.pointer_up(to);
        assert!(v.guides.is_empty());
        assert_eq!(v.layout.node(&a).unwrap().rect, rect, "the server keeps what was drawn");
        if rect != r {
            v.undo().unwrap();
        }
        (rect, guides)
    };
    let (plain, shift) = (Modifiers::default(), Modifiers { shift: true, ..Modifiers::default() });

    // Both on: the grid holds an edge no node is near, a near one wins.
    v.grid_snap = true;
    let (rect, guides) = pull(&mut v, 448.0, 71.0, plain);
    assert_eq!((rect.x + rect.w, (rect.y + rect.h) % v.grid), (440.0, 0.0), "edges on the grid");
    assert!(guides.is_empty(), "{guides:?}");
    let (rect, guides) = pull(&mut v, 504.0, 0.0, plain);
    assert_eq!((rect.x + rect.w, rect.h), (507.0, r.h), "b's left edge; the height as it was");
    assert_eq!(guides, [weave_view::canvas::Guide { vertical: true, at: 507.0 }]);
    // Widening with an unsteady hand leaves the height alone.
    assert_eq!(pull(&mut v, 448.0, 2.0, plain).0.h, r.h);
    // Shift lets the grid go, not the nodes.
    assert_eq!(pull(&mut v, 448.0, 0.0, shift).0.w, 438.0);
    assert_eq!(pull(&mut v, 504.0, 0.0, shift).0.w, 497.0);

    // The grid alone, then neither.
    v.snap = false;
    assert_eq!(pull(&mut v, 504.0, 0.0, plain).0.w, 490.0);
    v.grid_snap = false;
    assert_eq!(pull(&mut v, 504.0, 0.0, plain).0.w, 494.0);

    // Squeezed under its least size it stops there, off the grid, no guide.
    (v.snap, v.grid_snap) = (true, true);
    let (rect, guides) = pull(&mut v, 20.0, -400.0, plain);
    assert_eq!(rect.w, weave_view::canvas::MIN_NODE_WIDTH);
    assert!(guides.is_empty(), "{guides:?}");
    let _ = b;
}

#[test]
fn arrange_lays_a_chain_out_left_to_right_in_one_undo_step() {
    let mut v = view();
    let c = add(&mut v, "weave.core.constant", (500.0, 500.0), json!({"value": 2.0}));
    let m = add(&mut v, "weave.math.arithmetic", (0.0, 0.0), json!({}));
    v.client
        .call(
            "wire.connect",
            json!({"src": c, "output": "out", "dst": m, "input": "A", "check_types": false}),
        )
        .unwrap();
    v.sync().unwrap();
    let depth = v.client.call("history.state", json!({})).unwrap()["undo_depth"].as_u64().unwrap();
    assert_eq!(v.arrange().unwrap(), 2);
    assert!(v.graph.nodes[&c].pos.0 < v.graph.nodes[&m].pos.0, "the source comes first");
    assert_eq!(v.client.call("history.state", json!({})).unwrap()["undo_depth"].as_u64().unwrap(), depth + 1);
    assert_eq!(v.arrange().unwrap(), 0, "already arranged");
    v.undo().unwrap();
    assert_eq!(v.graph.nodes[&c].pos, (500.0, 500.0));
}

#[test]
fn a_wire_being_drawn_reaches_only_ports_its_type_connects_to() {
    let mut v = view();
    assert!(v.connects.is_some(), "the native session serves types.connects (1.1-draft)");
    assert!(
        v.types_connect("int", "float")
            && v.types_connect("float", "any")
            && !v.types_connect("float", "int")
    );
    let c = add(&mut v, "weave.core.constant", (0.0, 0.0), json!({}));
    let m1 = add(&mut v, "weave.math.arithmetic", (300.0, 0.0), json!({}));
    let m2 = add(&mut v, "weave.math.arithmetic", (600.0, 0.0), json!({}));
    let spot = |v: &CanvasView<Local>, uid: &str| {
        v.layout.node(uid).unwrap().ports.iter().find(|p| p.output).unwrap().at
    };
    // A float output reaches the other node's float inputs, not its own.
    let out = spot(&v, &m1);
    v.pointer_down(at(&v, out.x, out.y), Button::Left, Modifiers::default());
    let targets = v.wire_targets();
    let expect: std::collections::BTreeSet<_> =
        [(m2.clone(), "A".to_string(), false), (m2.clone(), "B".to_string(), false)].into_iter().collect();
    assert_eq!(targets, expect);
    // Let go over nothing: the shell is told, and offers kinds that take it.
    let dropped = v.pointer_up(at(&v, 900.0, 900.0));
    let Outcome::Dropped { node, port, output, at: where_ } = dropped else { panic!("{dropped:?}") };
    assert_eq!((node.as_str(), port.as_str(), output), (m1.as_str(), "result", true));
    let kinds = v.kinds_for(&node, &port, output);
    assert!(kinds.iter().any(|(k, p)| k == "ScalarMath" && p == "A"), "{kinds:?}");
    assert!(!kinds.iter().any(|(k, _)| k == "Constant"), "a constant has no input");
    let depth = v.client.call("history.state", json!({})).unwrap()["undo_depth"].as_u64().unwrap();
    let new = v.place_connected("ScalarMath", where_, (&node, &port, output), "A").unwrap();
    assert!(v.graph.wires.iter().any(|w| w.src == m1 && w.dst == new && w.input == "A"));
    assert_eq!(
        v.client.call("history.state", json!({})).unwrap()["undo_depth"].as_u64().unwrap(),
        depth + 1,
        "one step"
    );
    assert!(v.selection.contains(&new));
    // A generic (any) output reaches every non-Exec, non-Dummy input.
    let out = spot(&v, &c);
    v.pointer_down(at(&v, out.x, out.y), Button::Left, Modifiers::default());
    let expected_generic: std::collections::BTreeSet<_> = [
        (m1.clone(), "A".to_string(), false),
        (m1.clone(), "B".to_string(), false),
        (m2.clone(), "A".to_string(), false),
        (m2.clone(), "B".to_string(), false),
        (new.clone(), "A".to_string(), false),
        (new.clone(), "B".to_string(), false),
    ]
    .into_iter()
    .collect();
    assert_eq!(v.wire_targets(), expected_generic, "any connects to typed inputs and checks at run time");
    v.pointer_up(at(&v, out.x, out.y));
}

#[test]
fn a_copied_selection_pastes_as_new_nodes_with_their_wires_and_values() {
    let mut v = view();
    let c = add(&mut v, "weave.core.constant", (0.0, 0.0), json!({"value": 21.0}));
    let m = add(&mut v, "weave.math.arithmetic", (300.0, 0.0), json!({"op": "multiply", "B": 2.0}));
    v.client
        .call(
            "wire.connect",
            json!({"src": c, "output": "out", "dst": m, "input": "A", "check_types": false}),
        )
        .unwrap();
    v.sync().unwrap();
    v.selection = [c.clone(), m.clone()].into_iter().collect();
    assert_eq!(v.copy().unwrap(), 2);
    let new = v.paste(Point::new(0.0, 400.0)).unwrap();
    assert_eq!(new.len(), 2);
    assert!(new.iter().all(|u| !u.is_empty() && *u != c && *u != m));
    assert_eq!(v.graph.nodes[&new[0]].pos, (0.0, 400.0));
    assert_eq!(v.graph.nodes[&new[1]].pos, (300.0, 400.0));
    assert!(v.graph.wires.iter().any(|w| w.src == new[0] && w.dst == new[1]), "the wire among them");
    assert_eq!(v.graph.nodes[&new[1]].param("B").unwrap().value, json!(2.0), "and their values");
    let out = v.client.call("node.request", json!({"uid": new[1], "port": "result"})).unwrap();
    assert_eq!(out["value"], json!(42.0));
    assert!(v.undo().unwrap());
    assert_eq!(v.graph.order.len(), 2, "a paste is one undo step");
}

#[test]
fn only_what_is_on_screen_is_painted_and_wires_can_route_around_nodes() {
    let mut v = view();
    let c = add(&mut v, "weave.core.constant", (0.0, 0.0), json!({}));
    let m = add(&mut v, "weave.math.arithmetic", (600.0, 0.0), json!({}));
    let _far = add(&mut v, "weave.core.constant", (5000.0, 5000.0), json!({}));
    // An obstacle between them.
    add(&mut v, "weave.core.constant", (300.0, -20.0), json!({}));
    v.client
        .call(
            "wire.connect",
            json!({"src": c, "output": "out", "dst": m, "input": "A", "check_types": false}),
        )
        .unwrap();
    v.sync().unwrap();
    let shown = v.visible(Rect::new(0.0, 0.0, 1000.0, 600.0), 50.0);
    assert_eq!(shown.boxes.len(), 3, "the far node is culled");
    assert_eq!(shown.wires, vec![0]);
    v.set_wire_style(weave_view::WireStyle::Orthogonal);
    let route = v.layout.wires[0].polyline(16);
    assert!(route.len() >= 2);
    assert!(
        route.windows(2).all(|s| (s[0].x - s[1].x).abs() < 0.6 || (s[0].y - s[1].y).abs() < 0.6),
        "axis-aligned"
    );
    let obstacle = v.layout.boxes[3].rect;
    let inside = |p: &Point| {
        p.x > obstacle.x + 1.0
            && p.x < obstacle.x + obstacle.w - 1.0
            && p.y > obstacle.y + 1.0
            && p.y < obstacle.y + obstacle.h - 1.0
    };
    assert!(!route.iter().any(inside), "around the node between, not through it");
}

#[test]
fn a_wire_whose_port_has_gone_is_drawn_dangling_to_the_nodes_edge() {
    let mut v = view();
    let a = add(&mut v, "weave.math.arithmetic", (0.0, 0.0), json!({}));
    let m = add(&mut v, "weave.math.arithmetic", (300.0, 0.0), json!({}));
    v.client.call("wire.connect", json!({"src": a, "output": "result", "dst": m, "input": "A"})).unwrap();
    v.sync().unwrap();
    assert_eq!(v.layout.wires.len(), 1);
    assert!(!v.layout.wires[0].dangling);
    // The document keeps a wire whose input went (a reshape, a ghost that
    // does not list it); the view has the wire and not the port.
    v.graph.nodes.get_mut(&m).unwrap().inputs.retain(|p| p.name != "A");
    let layout = weave_view::Layout::of(&v.graph, &v.metrics);
    let (w, b) = (&layout.wires[0], layout.node(&m).unwrap());
    assert!(w.dangling, "kept, and marked");
    let end = w.points[3];
    assert_eq!(
        (end.x, end.y),
        (b.rect.x, b.header.y + b.header.h / 2.0),
        "at the node's left edge, by its header"
    );
    assert!(
        matches!(layout.hit(w.at(0.5), 1.0, &v.metrics), weave_view::Hit::Wire(_)),
        "it can be picked to remove"
    );
}

#[test]
fn duplicate_group_ungroup_and_select_all_are_one_step_each() {
    let mut v = view();
    let c = add(&mut v, "weave.core.constant", (0.0, 0.0), json!({"value": 1.0}));
    let m = add(&mut v, "weave.math.arithmetic", (300.0, 0.0), json!({}));
    v.client
        .call(
            "wire.connect",
            json!({"src": c, "output": "out", "dst": m, "input": "A", "check_types": false}),
        )
        .unwrap();
    v.sync().unwrap();
    v.selection = [c.clone()].into_iter().collect();
    v.invert_selection();
    assert_eq!(v.selection, [m.clone()].into_iter().collect(), "the one that was not");
    v.select_all();
    assert_eq!(v.selection.len(), 2);

    // Duplicate: beside the originals, wired among themselves, the
    // clipboard untouched, one undo step.
    assert!(v.copied.is_none());
    let new = v.duplicate().unwrap();
    assert_eq!(new.len(), 2);
    assert!(v.copied.is_none(), "duplicating keeps the clipboard");
    let d = weave_view::canvas::DUPLICATE_OFFSET;
    assert_eq!(v.graph.nodes[&new[0]].pos, (d, d));
    assert!(v.graph.wires.iter().any(|w| w.src == new[0] && w.dst == new[1]));
    assert!(v.undo().unwrap());
    assert_eq!(v.graph.order.len(), 2);

    // Group and ungroup.
    v.selection = [c.clone(), m.clone()].into_iter().collect();
    assert!(v.group_selected().unwrap().is_some());
    assert_eq!(v.graph.groups.len(), 1);
    v.selection = [c.clone()].into_iter().collect();
    assert_eq!(v.ungroup_selected().unwrap(), 1);
    assert!(v.graph.groups.is_empty());
    assert!(v.undo().unwrap());
    assert_eq!(v.graph.groups.len(), 1, "ungrouping is one undo step");
    v.selection = [c].into_iter().collect();
    assert!(v.group_selected().unwrap().is_none(), "one node is not a group");
}

#[test]
fn a_group_is_one_node_over_its_members_panes() {
    let mut v = view();
    let c = add(&mut v, "weave.core.constant", (0.0, 0.0), json!({"value": 1.0}));
    let m = add(&mut v, "weave.math.arithmetic", (300.0, 0.0), json!({}));
    let e = add(&mut v, "weave.core.constant", (0.0, 400.0), json!({"value": 2.0}));
    for (src, dst, input) in [(&c, &m, "A"), (&e, &m, "B")] {
        v.client
            .call(
                "wire.connect",
                json!({"src": src, "output": "out", "dst": dst, "input": input, "check_types": false}),
            )
            .unwrap();
    }
    v.sync().unwrap();
    v.selection = [c.clone(), m.clone()].into_iter().collect();
    let g = v.group_selected().unwrap().expect("grouped");

    // One group box, its members' panes on it and no boxes of their own.
    let gb = v.layout.group(&g).expect("drawn as a node").clone();
    assert_eq!(gb.panes.len(), 2);
    assert!(gb.panes.iter().all(|(_, r)| r.x >= gb.rect.x && r.x + r.w <= gb.rect.x + gb.rect.w + 1e-9));
    assert!(
        v.layout
            .boxes
            .iter()
            .filter(|b| b.uid == c || b.uid == m)
            .all(|b| b.pane.as_deref() == Some(g.as_str()))
    );
    // The wire inside is hidden; the one from outside ends on the
    // group's alias port for m.B, labelled "member · port".
    assert_eq!(v.layout.wires.len(), 1);
    let w = &v.layout.wires[0];
    assert_eq!((w.wire.src.as_str(), w.wire.input.as_str()), (e.as_str(), "B"));
    assert_eq!(w.points[3].x, gb.rect.x, "it ends on the group's edge");
    let gbox = v.layout.boxes.iter().find(|b| b.group.is_some()).unwrap();
    let i = gbox.ports.iter().position(|p| p.node == m && p.name == "B" && !p.output).expect("an alias port");
    assert!(gb.labels[i].ends_with(" · B"), "{:?}", gb.labels);
    assert!(!gbox.ports.iter().any(|p| p.node == m && p.name == "A"), "a port wired inside is not exposed");

    // Pressing the group selects all of it, and a drag moves it whole:
    // one step, the spec's place with it.
    v.selection.clear();
    let (x0, y0) = (gb.rect.x + 30.0, gb.rect.y + 10.0);
    let (pc, pm) = (v.graph.nodes[&c].pos, v.graph.nodes[&m].pos);
    let depth = v.client.call("history.state", json!({})).unwrap()["undo_depth"].as_u64().unwrap();
    v.pointer_down(at(&v, x0, y0), Button::Left, Modifiers::default());
    assert_eq!(v.selection.len(), 2, "{:?}", v.selection);
    v.pointer_move(at(&v, x0 + 100.0, y0 + 60.0));
    assert!(matches!(v.pointer_up(at(&v, x0 + 100.0, y0 + 60.0)), Outcome::Moved(_)));
    assert_eq!(v.graph.nodes[&c].pos, (pc.0 + 100.0, pc.1 + 60.0));
    assert_eq!(v.graph.nodes[&m].pos, (pm.0 + 100.0, pm.1 + 60.0));
    assert_eq!(v.layout.group(&g).unwrap().rect.x, gb.rect.x + 100.0);
    assert_eq!(v.graph.groups[0]["pos"][0].as_f64(), Some(gb.rect.x + 100.0));
    let state = v.client.call("history.state", json!({})).unwrap();
    assert_eq!(state["undo_depth"].as_u64().unwrap(), depth + 1, "one step");

    // Minimized: its header alone, the outside wire at its header.
    assert!(v.toggle_group_minimized(&g).unwrap());
    let small = v.layout.group(&g).unwrap();
    assert!(small.minimized && small.panes.is_empty());
    assert_eq!(small.rect.h, v.metrics.header);
    assert!(!v.layout.wires[0].dangling);
    assert!(v.toggle_group_minimized(&g).unwrap());

    // A duplicate is a second group over the copies.
    let new = v.duplicate().unwrap();
    assert_eq!(new.len(), 2);
    assert_eq!(v.graph.groups.len(), 2);
    assert_eq!(v.layout.group_boxes.len(), 2);
    assert!(v.layout.group_boxes.iter().any(|b| b.members.iter().all(|u| new.contains(u))));
}

#[test]
fn reset_zoom_centres_the_content_and_focus_frames_the_selection() {
    let mut v = view();
    v.viewport = Viewport { pan: Point::new(30.0, -10.0), zoom: 2.5 };
    let screen = Rect::new(0.0, 0.0, 800.0, 600.0);
    let mid = Point::new(400.0, 300.0);
    // Nothing on the canvas: the middle of the screen stays put.
    let before = v.viewport.to_world(mid);
    v.reset_zoom(screen);
    assert_eq!(v.viewport.zoom, 1.0);
    let after = v.viewport.to_world(mid);
    assert!((before.x - after.x).abs() < 1e-9 && (before.y - after.y).abs() < 1e-9);
    // With content: its middle comes to the screen's.
    let a = add(&mut v, "weave.math.arithmetic", (1000.0, 1000.0), json!({}));
    v.reset_zoom(screen);
    let b = v.layout.bounds().unwrap();
    let at = v.viewport.to_world(mid);
    assert!((at.x - (b.x + b.w / 2.0)).abs() < 1e-9 && (at.y - (b.y + b.h / 2.0)).abs() < 1e-9);
    // Focus: the selected node fills the screen, 5 % round it.
    add(&mut v, "weave.math.arithmetic", (0.0, 0.0), json!({}));
    v.selection = [a.clone()].into_iter().collect();
    v.focus_selection(screen);
    let r = v.viewport.rect_to_screen(v.layout.node(&a).unwrap().rect);
    assert!(r.x >= 0.0 && r.y >= 0.0 && r.x + r.w <= 800.0 + 1e-6 && r.y + r.h <= 600.0 + 1e-6, "{r:?}");
    assert!(r.w > 600.0 || r.h > 500.0 || v.viewport.zoom == Viewport::MAX_ZOOM, "{r:?}");
}

#[test]
fn a_port_disconnects_all_its_wires_in_one_step_and_search_finds_kinds() {
    let mut v = view();
    let c = add(&mut v, "weave.core.constant", (0.0, 0.0), json!({}));
    let a = add(&mut v, "weave.math.arithmetic", (300.0, 0.0), json!({}));
    for input in ["A", "B"] {
        v.client
            .call(
                "wire.connect",
                json!({"src": c, "output": "out", "dst": a, "input": input, "check_types": false}),
            )
            .unwrap();
    }
    v.sync().unwrap();
    assert_eq!(v.disconnect_port(&c, "out", true).unwrap(), 2);
    assert!(v.graph.wires.is_empty());
    assert!(v.undo().unwrap());
    assert_eq!(v.graph.wires.len(), 2, "one undo step brings both back");
    let w = v.graph.wires[0].clone();
    v.remove_wire(&w).unwrap();
    assert_eq!(v.graph.wires.len(), 1);

    let all = v.search_kinds("");
    assert_eq!(all.len(), v.kinds.len());
    let found = v.search_kinds("arith");
    assert!(!found.is_empty() && found.iter().all(|k| all.contains(k)));
    assert!(found.contains(&v.graph.nodes[&a].kind));
    assert!(v.search_kinds("zzzz-nothing").is_empty());
    let takes = v.search_kinds_for(&a, "result", true, "arith");
    assert!(takes.iter().any(|(k, _)| *k == v.graph.nodes[&a].kind));
}

#[test]
fn a_wired_input_picks_its_wire_up_and_a_wire_snaps_to_a_near_port() {
    let mut v = view();
    let a = add(&mut v, "weave.math.arithmetic", (0.0, 0.0), json!({}));
    let m = add(&mut v, "weave.math.arithmetic", (300.0, 0.0), json!({}));
    let spot = |v: &CanvasView<Local>, uid: &str, name: &str| {
        v.viewport.to_screen(v.layout.node(uid).unwrap().ports.iter().find(|p| p.name == name).unwrap().at)
    };
    let none = Modifiers::default();

    // Snapping: let go 12 px off input A, which it reaches, and it connects.
    v.pointer_down(spot(&v, &a, "result"), Button::Left, none);
    let near = Point::new(spot(&v, &m, "A").x + 12.0, spot(&v, &m, "A").y);
    v.pointer_move(near);
    assert_eq!(v.snap_target(near).map(|t| t.1), Some("A".to_string()));
    assert_eq!(
        *v.pending_wire().unwrap().last().unwrap(),
        v.layout.node(&m).unwrap().ports.iter().find(|p| p.name == "A").unwrap().at
    );
    assert!(matches!(v.pointer_up(near), Outcome::Connected { ref input, .. } if input == "A"));
    assert!(v.graph.wire_into(&m, "A").is_some());

    // Picked up by its input and put back: nothing changes.
    v.pointer_down(spot(&v, &m, "A"), Button::Left, none);
    assert!(v.detached_wire().is_some(), "the wire is picked up");
    assert!(matches!(v.pointer_up(spot(&v, &m, "A")), Outcome::None));
    assert!(v.graph.wire_into(&m, "A").is_some());

    // Moved to input B: one step.
    v.pointer_down(spot(&v, &m, "A"), Button::Left, none);
    let outcome = v.pointer_up(spot(&v, &m, "B"));
    assert!(matches!(outcome, Outcome::Connected { ref input, .. } if input == "B"), "{outcome:?}");
    assert!(v.graph.wire_into(&m, "A").is_none() && v.graph.wire_into(&m, "B").is_some());
    assert!(v.undo().unwrap());
    assert!(v.graph.wire_into(&m, "A").is_some() && v.graph.wire_into(&m, "B").is_none(), "one undo step");

    // Let go over nothing: removed, and the catalog is offered for its source.
    v.pointer_down(spot(&v, &m, "A"), Button::Left, none);
    let far = Point::new(spot(&v, &m, "A").x + 200.0, spot(&v, &m, "A").y + 300.0);
    v.pointer_move(far);
    let outcome = v.pointer_up(far);
    assert!(matches!(outcome, Outcome::Dropped { ref node, output: true, .. } if *node == a), "{outcome:?}");
    assert!(v.graph.wires.is_empty());
}

#[test]
fn shaking_a_node_disconnects_it_in_one_step() {
    let mut v = view();
    v.snap = false;
    let a = add(&mut v, "weave.math.arithmetic", (0.0, 0.0), json!({}));
    let m = add(&mut v, "weave.math.arithmetic", (300.0, 0.0), json!({}));
    let c = add(&mut v, "weave.math.arithmetic", (600.0, 0.0), json!({}));
    let spot = |v: &CanvasView<Local>, uid: &str, name: &str| {
        v.viewport.to_screen(v.layout.node(uid).unwrap().ports.iter().find(|p| p.name == name).unwrap().at)
    };
    let none = Modifiers::default();
    for (src, dst) in [(&a, &m), (&m, &c)] {
        v.pointer_down(spot(&v, src, "result"), Button::Left, none);
        v.pointer_up(spot(&v, dst, "A"));
    }
    assert_eq!(v.graph.wires.len(), 2);

    // A slow drag back and forth is a move, not a shake.
    let hm = v.layout.node(&m).unwrap().header;
    let grab = at(&v, hm.x + 10.0, hm.y + 5.0);
    v.pointer_down(grab, Button::Left, none);
    v.pointer_move(Point::new(grab.x + 10.0, grab.y));
    v.pointer_move(Point::new(grab.x, grab.y));
    v.pointer_up(Point::new(grab.x, grab.y));
    assert_eq!(v.graph.wires.len(), 2, "short strokes are not a shake");

    // Four reversals of 60-unit strokes: both wires go, the node stays put.
    v.shake_to_disconnect = true;
    v.pointer_down(grab, Button::Left, none);
    for i in 0..6 {
        let x = if i % 2 == 0 { grab.x + 60.0 } else { grab.x };
        v.pointer_move(Point::new(x, grab.y));
    }
    assert!(v.graph.wires.is_empty(), "shaken off");
    v.pointer_up(Point::new(grab.x, grab.y));
    assert!(v.graph.wires.is_empty());
    // One undo for the move, one for the shake.
    assert!(v.undo().unwrap());
    assert!(v.undo().unwrap());
    assert_eq!(v.graph.wires.len(), 2, "the shake was one step");

    // Turned off, the same shake only moves the node.
    v.shake_to_disconnect = false;
    let hm = v.layout.node(&m).unwrap().header;
    let grab = at(&v, hm.x + 10.0, hm.y + 5.0);
    v.pointer_down(grab, Button::Left, none);
    for i in 0..6 {
        let x = if i % 2 == 0 { grab.x + 60.0 } else { grab.x };
        v.pointer_move(Point::new(x, grab.y));
    }
    v.pointer_up(Point::new(grab.x, grab.y));
    assert_eq!(v.graph.wires.len(), 2);
}

/// An empty canvas's lens is as large on the map as one with a small node in
/// the middle of it.
#[test]
fn an_empty_canvas_has_its_size_on_the_minimap() {
    use weave_view::minimap::extent;
    let visible = Rect::new(100.0, 50.0, 1000.0, 800.0);
    let empty = extent(None, visible);
    assert_eq!(empty, Rect::new(-900.0, -550.0, 3000.0, 2000.0));
    assert_eq!(empty, extent(Some(Rect::new(590.0, 440.0, 20.0, 20.0)), visible));
    // Zoomed out past that, the map shows all the canvas does.
    let wide = Rect::new(0.0, 0.0, 9000.0, 7000.0);
    assert_eq!(extent(None, wide), wide);
}

#[test]
fn the_minimap_snaps_to_corners_hides_and_pans_the_canvas() {
    use std::time::{Duration, Instant};
    use weave_view::minimap::*;
    let screen = Rect::new(0.0, 0.0, 1000.0, 700.0);
    let t0 = Instant::now();
    let mut m = Minimap::default();
    assert_eq!(m.corner, Corner::TopRight);
    assert!(m.pinned() && !m.minimized());
    let f = m.frame(screen, t0);
    assert_eq!((f.x, f.y, f.w, f.h), (780.0, 20.0, 200.0, 150.0));
    let b = buttons(f, &m.size);
    assert_eq!(b.iter().map(|x| x.0).collect::<Vec<_>>(), MapButton::ALL);
    assert_eq!(b[4].1.x + b[4].1.w, f.x + f.w - 6.0, "fit is rightmost");
    // Whatever the display's scaling, a step is whole device pixels.
    for scale in [1.0, 1.25, 1.5, 1.75, 2.0] {
        let b = buttons(f, &m.size.on_pixels(scale));
        let step = (b[1].1.x - b[0].1.x) * scale;
        assert!((step - step.round()).abs() < 1e-6, "{scale}: {step}");
    }

    // Ctrl-drag toward the bottom left and let go: it lands in that corner.
    let grab = Point::new(f.x + 50.0, f.y + 100.0);
    assert_eq!(m.press(grab, f, true), Some(MapPress::Move));
    m.drag(Point::new(150.0, 560.0));
    assert_eq!(m.snap_frames(screen).len(), 4);
    assert_eq!(m.frame(screen, t0).x, 100.0, "follows the pointer");
    assert!(m.release(screen, t0));
    assert_eq!(m.corner, Corner::BottomLeft);
    let f = m.frame(screen, t0);
    assert_eq!((f.x, f.y), (20.0, 530.0));
    assert_eq!(Corner::from_name("BOTTOM_LEFT"), Some(Corner::BottomLeft));

    // Unpinned, it shrinks a while after the pointer leaves and grows back.
    m.hover(true, t0);
    m.toggle_pin(t0);
    assert!(!m.pinned() && m.due().is_none(), "the pointer is on it");
    m.hover(false, t0);
    assert!(!m.tick(t0 + Duration::from_millis(100)));
    assert!(m.tick(t0 + LEAVE_DELAY));
    assert!(m.minimized());
    let t1 = t0 + LEAVE_DELAY;
    assert!(m.animating(t1 + Duration::from_millis(10)));
    assert_eq!(m.frame(screen, t1 + ANIMATION).w, 40.0, "the icon");
    m.hover(true, t1 + ANIMATION);
    assert!(m.tick(t1 + ANIMATION + ENTER_DELAY));
    assert!(!m.minimized());
    // A click on the icon grows it at once.
    m.hover(false, t1);
    m.tick(t1 + Duration::from_secs(1));
    let icon = m.frame(screen, t1 + Duration::from_secs(2));
    assert_eq!(m.press(Point::new(icon.x + 5.0, icon.y + 5.0), icon, false), Some(MapPress::Expand));

    // A click on the map centres the canvas there.
    let mut v = view();
    add(&mut v, "weave.math.arithmetic", (0.0, 0.0), json!({}));
    add(&mut v, "weave.math.arithmetic", (900.0, 600.0), json!({}));
    let frame = Rect::new(780.0, 20.0, 200.0, 150.0);
    let map = v.map_transform(screen, frame);
    let target = map.to_map(Point::new(900.0, 600.0));
    let w = map.to_world(target);
    v.center_on(w, screen);
    let mid = v.viewport.to_world(Point::new(500.0, 350.0));
    assert!((mid.x - 900.0).abs() < 1e-6 && (mid.y - 600.0).abs() < 1e-6);
    // The lens is the canvas's view, inside the frame.
    let l = lens(&v.map_transform(screen, frame), &v.viewport, screen);
    assert!(l.x >= frame.x && l.x + l.w <= frame.x + frame.w + 1e-9, "{l:?}");
    assert_eq!(zoom_label(v.viewport.zoom), "100%");
}

#[test]
fn a_node_resizes_by_its_grip_in_one_step_and_not_below_its_content() {
    let mut v = view();
    let a = add(&mut v, "weave.math.arithmetic", (0.0, 0.0), json!({}));
    let r = v.layout.node(&a).unwrap().rect;
    let grip = v.viewport.to_screen(Point::new(r.x + r.w - 3.0, r.y + r.h - 3.0));
    assert_eq!(v.grip_at(grip), Some(a.clone()));
    assert_eq!(
        v.grip_at(v.viewport.to_screen(Point::new(r.x + 10.0, r.y + r.h - 3.0))),
        None,
        "only the corner"
    );
    // The whole grip takes a press, legs too (a theme with long legs, as
    // the sharp basic one), and a little past the outline.
    let mut m = v.metrics;
    m.grip =
        weave_view::Grip { radius: 4.0, offset: -4.0 * std::f64::consts::SQRT_2, extend: 30.0, pad: 2.5 };
    v.set_metrics(m);
    let at = |v: &CanvasView<Local>, dx: f64, dy: f64| {
        v.grip_at(v.viewport.to_screen(Point::new(r.x + r.w + dx, r.y + r.h + dy)))
    };
    assert_eq!(at(&v, 0.0, -30.0), Some(a.clone()), "up the right leg");
    assert_eq!(at(&v, -30.0, 0.0), Some(a.clone()), "along the bottom leg");
    assert_eq!(at(&v, 2.0, -20.0), Some(a.clone()), "just past the outline");
    assert_eq!(at(&v, 0.0, -45.0), None, "past the leg's end");
    assert_eq!(at(&v, -20.0, -20.0), None, "inside, off the grip");
    let none = Modifiers::default();
    v.pointer_down(grip, Button::Left, none);
    assert!(matches!(v.gesture, weave_view::Gesture::Resize { .. }));
    let to = Point::new(grip.x + 80.0, grip.y + 40.0);
    v.pointer_move(to);
    assert_eq!(v.layout.node(&a).unwrap().rect.w, r.w + 80.0, "drawn as it goes");
    assert!(matches!(v.pointer_up(to), Outcome::Resized(ref u) if *u == a));
    assert_eq!(v.graph.nodes[&a].size, Some((r.w + 80.0, r.h + 40.0)), "the server has it");
    assert!(v.undo().unwrap());
    assert_eq!(v.layout.node(&a).unwrap().rect.w, r.w, "one undo step");

    // Squeezed: no narrower than the least width, no shorter than its content.
    let grip = v.viewport.to_screen(Point::new(r.x + r.w - 3.0, r.y + r.h - 3.0));
    v.pointer_down(grip, Button::Left, none);
    let to = Point::new(grip.x - 500.0, grip.y - 500.0);
    v.pointer_move(to);
    v.pointer_up(to);
    let (w, h) = v.graph.nodes[&a].size.unwrap();
    assert_eq!(w, weave_view::canvas::MIN_NODE_WIDTH);
    assert_eq!(h, v.least_size(&a).1);
    assert!(h >= r.h - 1.0, "the content still fits: {h} vs {}", r.h);
}

#[test]
fn a_drag_lands_on_the_grid_and_wire_styles_have_qts_shapes() {
    let mut v = view();
    v.snap = false;
    v.grid_snap = true;
    let a = add(&mut v, "weave.math.arithmetic", (0.0, 0.0), json!({}));
    let hb = v.layout.node(&a).unwrap().header;
    let grab = at(&v, hb.x + 10.0, hb.y + 5.0);
    v.pointer_down(grab, Button::Left, Modifiers::default());
    let to = Point::new(grab.x + 33.0, grab.y + 7.0);
    v.pointer_move(to);
    v.pointer_up(to);
    assert_eq!(v.graph.nodes[&a].pos, (40.0, 0.0), "rounded to the 20 grid");

    let b = add(&mut v, "weave.math.arithmetic", (400.0, 200.0), json!({}));
    v.client.call("wire.connect", json!({"src": a, "output": "result", "dst": b, "input": "A"})).unwrap();
    v.sync().unwrap();
    v.set_wire_style(weave_view::WireStyle::Straight);
    let w = v.layout.wires[0].polyline(8);
    assert_eq!(w.len(), 4);
    assert_eq!((w[1].x - w[0].x, w[1].y - w[0].y), (20.0, 0.0), "a 20 unit stub out");
    v.set_wire_style(weave_view::WireStyle::Angular);
    let w = v.layout.wires[0].polyline(8);
    assert_eq!(w.len(), 6);
    assert_eq!(w[2].x, w[3].x, "the turn is vertical");
    assert_eq!(w[2].x, (w[1].x + w[4].x) / 2.0, "half way across");
    assert_eq!(weave_view::WireStyle::Angular.next(), weave_view::WireStyle::Orthogonal);
}

#[test]
fn the_selection_takes_a_header_colour_in_one_step() {
    let mut v = view();
    let a = add(&mut v, "weave.math.arithmetic", (0.0, 0.0), json!({}));
    let b = add(&mut v, "weave.math.arithmetic", (300.0, 0.0), json!({}));
    v.selection = [a.clone(), b.clone()].into_iter().collect();
    v.set_color(Some(3)).unwrap();
    assert_eq!((v.graph.nodes[&a].color, v.graph.nodes[&b].color), (Some(3), Some(3)));
    assert!(v.undo().unwrap());
    assert_eq!((v.graph.nodes[&a].color, v.graph.nodes[&b].color), (None, None), "one undo step");
}

#[test]
fn collapsed_ports_meet_at_the_header_and_give_up_their_rows() {
    let mut v = view();
    let a = add(&mut v, "weave.math.arithmetic", (0.0, 0.0), json!({}));
    let full = v.layout.node(&a).unwrap().clone();
    v.client.call("node.collapse_ports", json!({"uid": a, "collapsed": true})).unwrap();
    v.sync().unwrap();
    assert!(v.graph.nodes[&a].ports_collapsed && !v.graph.nodes[&a].minimized);
    let b = v.layout.node(&a).unwrap().clone();
    assert!(b.summary && !b.minimized);
    let rows = 2.0 * v.metrics.port_row;
    assert!((full.rect.h - b.rect.h - rows).abs() < 1e-9, "{} -> {}", full.rect.h, b.rect.h);
    let mid = b.header.y + b.header.h / 2.0;
    assert!(b.ports.iter().all(|p| p.at.y == mid), "every port at the header's middle");
    // A summary port takes no wire: a press there is on the node.
    let spot = v.viewport.to_screen(b.ports.iter().find(|p| p.output).unwrap().at);
    assert!(matches!(v.hit(spot), Hit::Node { .. }), "{:?}", v.hit(spot));
    // One step back; minimizing and expanding with it is one step too.
    assert_eq!(v.client.call("history.state", json!({})).unwrap()["undo_label"], json!("Collapse ports"));
    v.client.call("node.collapse_ports", json!({"uid": a, "collapsed": false, "minimized": false})).unwrap();
    v.sync().unwrap();
    assert_eq!(v.layout.node(&a).unwrap().rect.h, full.rect.h);
}

#[test]
fn the_wire_being_drawn_takes_the_wire_style_and_routes_follow_a_drag() {
    use weave_view::WireStyle;
    let mut v = view();
    v.snap = false;
    let a = add(&mut v, "weave.math.arithmetic", (0.0, 0.0), json!({}));
    let b = add(&mut v, "weave.math.arithmetic", (400.0, 0.0), json!({}));
    let out = v.layout.node(&a).unwrap().ports.iter().find(|p| p.output).unwrap().at;
    let press = |v: &mut CanvasView<Local>| {
        v.pointer_down(v.viewport.to_screen(out), Button::Left, Modifiers::default());
        v.pointer_move(v.viewport.to_screen(Point::new(out.x + 150.0, out.y + 120.0)));
    };
    for (style, corners) in [(WireStyle::Straight, 4), (WireStyle::Angular, 6)] {
        v.set_wire_style(style);
        press(&mut v);
        let line = v.pending_wire().unwrap();
        assert_eq!(line.len(), corners, "{style:?}: {line:?}");
        assert_eq!(line[0], out);
        v.cancel();
    }
    v.set_wire_style(WireStyle::Curve);
    press(&mut v);
    assert_eq!(
        v.pending_wire().unwrap().len(),
        weave_view::geometry::CURVE_STEPS + 1,
        "a curve, in segments"
    );
    v.cancel();
    v.set_wire_style(WireStyle::Orthogonal);
    press(&mut v);
    let line = v.pending_wire().unwrap();
    assert!(line.windows(2).all(|s| s[0].x == s[1].x || s[0].y == s[1].y), "axis-aligned: {line:?}");
    v.cancel();

    // A routed wire stays routed while its node is dragged.
    v.client.call("wire.connect", json!({"src": a, "output": "result", "dst": b, "input": "A"})).unwrap();
    v.sync().unwrap();
    let hb = v.layout.node(&b).unwrap().header;
    let grab = at(&v, hb.x + 10.0, hb.y + 5.0);
    v.pointer_down(grab, Button::Left, Modifiers::default());
    v.pointer_move(Point::new(grab.x + 10.0, grab.y + 140.0));
    assert!(!v.layout.wires[0].route.is_empty(), "routed mid-drag");
    v.pointer_up(Point::new(grab.x + 10.0, grab.y + 140.0));
}

#[test]
fn extension_controls_preserve_schema_values_roles_displays_and_menus() {
    use std::collections::BTreeMap;
    use weave_view::field_menu::{self, FieldCommand};
    use weave_view::form::is_extension_control_kind;
    use weave_view::geometry::RowSize;
    use weave_view::graph::ParamView;

    assert!(is_extension_control_kind("x-acme.custom_slider"));
    assert!(!is_extension_control_kind("widget"));
    assert!(!is_extension_control_kind("float"));

    let rows = vec![
        json!({
            "kind": "x-acme.custom_slider",
            "name": "gain",
            "label": "Gain",
            "role": "BIDIRECTIONAL",
            "default": 0.4,
            "tall": true,
            "step": 0.05,
        }),
        json!({
            "kind": "x-acme.spectrum",
            "name": "spec",
            "label": "Spectrum",
            "role": "DISPLAY",
            "default": {"bins": []},
        }),
        json!({
            "kind": "x-acme.trigger",
            "name": "fire",
            "label": "Fire",
            "role": "ACTION",
            "enabled": false,
        }),
        json!({
            "kind": "widget",
            "name": "legacy_qt",
            "label": "Legacy",
            "widget": "QCustomDial",
            "default": 99,
        }),
    ];
    let mut form = Form::from_rows(&rows);
    let gain = form.get("gain").unwrap();
    assert!(matches!(&gain.widget, Widget::Opaque { class } if class == "x-acme.custom_slider"));
    assert!(gain.is_value());
    assert_eq!(gain.value, json!(0.4));
    assert_eq!(gain.caption.as_deref(), Some("Gain:"));
    assert_eq!(gain.row_size(), RowSize::Tall);
    assert_eq!(gain.schema.as_ref().and_then(|s| s.get("step")), Some(&json!(0.05)));

    let spec = form.get("spec").unwrap();
    assert!(!spec.is_value());
    assert_eq!(spec.value, json!({"bins": []}));
    assert_eq!(spec.row_size(), RowSize::Field);

    let fire = form.get("fire").unwrap();
    assert!(!fire.is_value());
    assert_eq!(fire.caption, None, "ACTION x-* suppresses trailing colon caption");
    assert!(!fire.enabled, "x-* respects enabled=false");

    let legacy = form.get("legacy_qt").unwrap();
    assert!(matches!(&legacy.widget, Widget::Opaque { class } if class == "QCustomDial"));
    assert!(!legacy.is_value());
    assert_eq!(legacy.value, json!(null), "legacy widget keeps Null");
    assert!(legacy.schema.is_none());

    // Edit & param sync
    assert_eq!(form.edit("gain", json!(0.8)), Some(json!(0.8)));
    assert_eq!(form.edit("spec", json!({})), None);
    let default_gain = Form::from_rows(&rows).get("gain").unwrap().clone();
    let menu_labels: Vec<String> = field_menu::entries(form.get("gain").unwrap(), Some(&default_gain), true)
        .into_iter()
        .map(|e| e.label)
        .collect();
    assert!(menu_labels.iter().any(|l| l.starts_with("Reset to default")));
    assert_eq!(
        field_menu::apply(form.get("gain").unwrap(), &FieldCommand::Reset, Some(&default_gain), None),
        Some(json!(0.4))
    );
    assert_eq!(
        field_menu::apply(form.get("gain").unwrap(), &FieldCommand::PasteValue, None, Some("0.9")),
        Some(json!(0.9))
    );

    form = form
        .with_params(&[ParamView {
            name: "gain".into(),
            role: "BIDIRECTIONAL".into(),
            value: json!(0.75),
            enabled: true,
            backs_input: false,
            recent: None,
        }])
        .with_displays(&BTreeMap::from([("spec".into(), json!({"bins": [1, 2, 3]}))]), 2);
    assert_eq!(form.get("gain").unwrap().value, json!(0.75));
    assert_eq!(form.get("spec").unwrap().value, json!({"bins": [1, 2, 3]}));
}

#[test]
fn node_progress_displays_and_node_live_events_update_without_describe() {
    use std::collections::{BTreeMap, BTreeSet};
    use weave_view::form::PROGRESS_STEPS;
    use weave_view::graph::{GraphModel, NodeView};

    let rows = vec![
        json!({"kind": "progress", "name": "prog", "default": 0.0}),
        json!({"kind": "display", "name": "status_text", "role": "DISPLAY", "default": "idle"}),
    ];

    // Form::with_progress updates Widget::Progress even when stale displays are present,
    // while explicit displays win when applied after (or via with_progress_except).
    let f_prog = Form::from_rows(&rows)
        .with_displays(&BTreeMap::from([("prog".into(), json!(0.75))]), 1)
        .with_progress(Some(42));
    assert_eq!(f_prog.get("prog").unwrap().value, json!((0.42 * PROGRESS_STEPS as f64).round() as i64));

    let f_zero_disp = Form::from_rows(&rows)
        .with_progress(Some(50))
        .with_displays(&BTreeMap::from([("prog".into(), json!(0.0))]), 1);
    assert_eq!(f_zero_disp.get("prog").unwrap().value, json!(0));

    let f_disp = Form::from_rows(&rows)
        .with_displays(&BTreeMap::from([("prog".into(), json!(75.0))]), 1)
        .with_progress_except(Some(10), &BTreeSet::from(["prog".into()]));
    assert_eq!(f_disp.get("prog").unwrap().value, json!((0.75 * PROGRESS_STEPS as f64).round() as i64));

    // GraphModel::stale handles node.live directly with run_gen monotonicity.
    let mut g = GraphModel::new();
    g.insert(NodeView::from_json(
        &json!({"uid": "n1", "kind": "SlowTask", "title": "Slow", "pos": [0, 0], "progress": 10}),
    ));

    let stale = g.stale(&[
        json!({"seq": 1, "kind": "node.live", "uid": "n1", "run_gen": 2, "progress": 35, "displays": {"status_text": "Running 35%"}, "streams": [{"port": "out", "value": 1}]}),
        json!({"seq": 2, "kind": "node.live", "uid": "n1", "run_gen": 1, "progress": 99, "streams": [{"port": "out", "value": 999}]}),
    ]);
    assert!(stale.nodes.is_empty(), "node.live must not force node.describe");
    assert!(stale.live.contains("n1"));
    assert!(!stale.is_empty());

    let n = &g.nodes["n1"];
    assert_eq!(n.run_gen, 2);
    assert_eq!(n.progress, Some(35));
    assert_eq!(n.displays.get("status_text"), Some(&json!("Running 35%")));
    assert_eq!(n.streams, vec![("out".to_string(), json!(1))]);

    // Same run_gen stream-only tick preserves previous progress.
    let _ = g.stale(&[
        json!({"seq": 3, "kind": "node.live", "uid": "n1", "run_gen": 2, "displays": {"prog": 0.6}, "streams": [{"port": "out", "value": 2}]}),
    ]);
    assert_eq!(g.nodes["n1"].streams, vec![("out".to_string(), json!(1)), ("out".to_string(), json!(2))]);
    assert_eq!(g.nodes["n1"].progress, Some(35));
    assert!(g.nodes["n1"].explicit_displays.contains("prog"));

    // Higher run_gen clears prior run's streams, progress, and explicit display overrides.
    let _ = g.stale(&[
        json!({"seq": 4, "kind": "node.live", "uid": "n1", "run_gen": 3, "streams": [{"port": "out", "value": 3}]}),
    ]);
    assert_eq!(g.nodes["n1"].streams, vec![("out".to_string(), json!(3))]);
    assert_eq!(g.nodes["n1"].progress, None);
    assert!(g.nodes["n1"].explicit_displays.is_empty());
}

#[test]
fn node_live_truncations_are_recorded_per_port_and_summed() {
    use weave_view::graph::{GraphModel, NodeView};

    let mut g = GraphModel::new();
    g.insert(NodeView::from_json(
        &json!({"uid": "n1", "kind": "FrameStream", "title": "Frames", "pos": [0, 0]}),
    ));
    assert!(g.nodes["n1"].stream_dropped.is_empty(), "a fresh node has lost nothing");

    let stale = g.stale(&[
        json!({"seq": 1, "kind": "node.live", "uid": "n1", "run_gen": 1,
               "streams": [{"port": "frames", "value": 1}],
               "truncated": [{"port": "frames", "dropped": 7}]}),
        // A tick whose only news is the loss: the count moves even when the
        // port had nothing left that the cap would admit.
        json!({"seq": 2, "kind": "node.live", "uid": "n1", "run_gen": 1,
               "streams": [],
               "truncated": [{"port": "frames", "dropped": 3}, {"port": "log", "dropped": 2}]}),
    ]);
    assert!(stale.live.contains("n1"), "a truncation is news about the node: {stale:?}");

    let n = &g.nodes["n1"];
    assert_eq!(
        n.stream_dropped.get("frames"),
        Some(&10),
        "the chunk counts add up per port: {:?}",
        n.stream_dropped
    );
    assert_eq!(n.stream_dropped.get("log"), Some(&2));
    assert_eq!(
        n.streams,
        vec![("frames".to_string(), json!(1))],
        "the stream itself keeps only the values it was given"
    );

    // A newer run starts its count over, exactly as it starts its stream over:
    // what an earlier run lost says nothing about this one (P7).
    let _ = g.stale(&[json!({"seq": 3, "kind": "node.live", "uid": "n1", "run_gen": 2,
                             "streams": [{"port": "frames", "value": 2}],
                             "truncated": [{"port": "frames", "dropped": 5}]})]);
    assert_eq!(
        g.nodes["n1"].stream_dropped.get("frames"),
        Some(&5),
        "a newer run's count is its own: {:?}",
        g.nodes["n1"].stream_dropped
    );
    assert_eq!(
        g.nodes["n1"].stream_dropped.get("log"),
        None,
        "a port the earlier run lost is not carried into this one"
    );
    assert_eq!(g.nodes["n1"].streams, vec![("frames".to_string(), json!(2))], "the new run's chunks");

    // An event with no `truncated` claims nothing was lost on top of it.
    let _ = g.stale(&[json!({"seq": 4, "kind": "node.live", "uid": "n1", "run_gen": 2,
                             "streams": [{"port": "frames", "value": 3}]})]);
    assert_eq!(g.nodes["n1"].stream_dropped.get("frames"), Some(&5), "unchanged by a clean tick");

    // A complete run after a lossy one is not called short: the newer `run_gen`
    // clears the count with the stream, so a panel showing it draws nothing
    // missing from a run that lost nothing.
    let _ = g.stale(&[json!({"seq": 5, "kind": "node.live", "uid": "n1", "run_gen": 3,
                             "streams": [{"port": "frames", "value": 4}]})]);
    assert!(
        g.nodes["n1"].stream_dropped.is_empty(),
        "a fresh run has lost nothing: {:?}",
        g.nodes["n1"].stream_dropped
    );
}

#[test]
fn progress_display_and_ctx_progress_precedence_and_rerun_reset() {
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use weave_view::ViewError;
    use weave_view::form::PROGRESS_STEPS;

    struct ScriptedClient {
        events: RefCell<VecDeque<J>>,
        seq: RefCell<u64>,
        displays_progress: RefCell<f64>,
        node_progress: RefCell<i32>,
    }
    impl Client for ScriptedClient {
        fn call(&mut self, method: &str, _params: J) -> Result<J, ViewError> {
            match method {
                "events.take" => {
                    let mut out = Vec::new();
                    let mut q = self.events.borrow_mut();
                    while let Some(ev) = q.pop_front() {
                        out.push(ev);
                    }
                    let last = *self.seq.borrow();
                    Ok(json!({"events": out, "last": last, "dropped": false}))
                }
                "history.state" => Ok(json!({"revision": 1, "dirty": false})),
                "graph.kinds" => Ok(json!({"kinds": [{
                    "kind": "test.mixed_progress",
                    "controls": [
                        {"kind": "progress", "name": "progress", "label": "Progress", "role": "DISPLAY", "default": 0.0},
                        {"kind": "display", "name": "status_text", "role": "DISPLAY", "default": ""}
                    ]
                }]})),
                "graph.describe" => Ok(json!({
                    "nodes": [{
                        "uid": "n1",
                        "kind": "test.mixed_progress",
                        "title": "Mixed",
                        "pos": [0.0, 0.0],
                        "inputs": [],
                        "outputs": []
                    }],
                    "wires": [],
                    "groups": []
                })),
                "node.describe" => Ok(json!({
                    "uid": "n1",
                    "kind": "test.mixed_progress",
                    "title": "Mixed",
                    "pos": [0.0, 0.0],
                    "inputs": [],
                    "outputs": [],
                    "params": [],
                    "displays": {
                        "progress": *self.displays_progress.borrow(),
                        "status_text": "describe"
                    },
                    "progress": *self.node_progress.borrow()
                })),
                "types.connects" => Ok(json!({"connects": {}})),
                _ => Ok(json!({})),
            }
        }

        fn needs_resync(&mut self) -> bool {
            false
        }
    }

    let client = ScriptedClient {
        events: RefCell::new(VecDeque::new()),
        seq: RefCell::new(0),
        displays_progress: RefCell::new(0.0),
        node_progress: RefCell::new(0),
    };
    let mut v = CanvasView::open(client).unwrap();
    assert_eq!(v.form("n1").unwrap().get("progress").unwrap().value, json!(0));

    let push = |v: &mut CanvasView<ScriptedClient>, mut ev: J| {
        let mut s = v.client.seq.borrow_mut();
        *s += 1;
        ev["seq"] = json!(*s);
        v.client.events.borrow_mut().push_back(ev);
    };

    // Run 1: ctx.display("progress", 0.8) -> 800
    *v.client.displays_progress.borrow_mut() = 0.8;
    push(
        &mut v,
        json!({"kind": "node.live", "uid": "n1", "run_gen": 1, "displays": {"progress": 0.8}, "progress": null, "streams": []}),
    );
    v.sync().unwrap();
    assert_eq!(v.form("n1").unwrap().get("progress").unwrap().value, json!(800));

    // Run 2: ctx.progress(25) even while displays["progress"] still holds stale 0.8 from Run 1,
    // AND a concurrent node.describe caused by status_text display event.
    *v.client.node_progress.borrow_mut() = 25;
    push(
        &mut v,
        json!({"kind": "node.live", "uid": "n1", "run_gen": 2, "displays": {"status_text": "Running"}, "progress": 25, "streams": []}),
    );
    push(&mut v, json!({"kind": "display", "uid": "n1", "detail": "status_text"}));
    v.sync().unwrap();
    assert_eq!(v.form("n1").unwrap().get("progress").unwrap().value, json!(250));

    // Run 2 finishes at 100 -> 1000.
    *v.client.node_progress.borrow_mut() = 100;
    push(
        &mut v,
        json!({"kind": "node.live", "uid": "n1", "run_gen": 2, "displays": {}, "progress": 100, "streams": []}),
    );
    push(&mut v, json!({"kind": "evaluated", "uid": "n1"}));
    v.sync().unwrap();
    assert_eq!(v.form("n1").unwrap().get("progress").unwrap().value, json!(PROGRESS_STEPS));

    // Run 3: explicit ctx.display("progress", 0.0) MUST win over stale node.progress=100,
    // including across node.describe!
    *v.client.displays_progress.borrow_mut() = 0.0;
    push(
        &mut v,
        json!({"kind": "node.live", "uid": "n1", "run_gen": 3, "displays": {"progress": 0.0}, "progress": null, "streams": []}),
    );
    push(&mut v, json!({"kind": "display", "uid": "n1", "detail": "progress"}));
    push(&mut v, json!({"kind": "evaluated", "uid": "n1"}));
    v.sync().unwrap();
    assert_eq!(v.form("n1").unwrap().get("progress").unwrap().value, json!(0));

    // Run 4 (synchronous evaluate, no node.live): ctx.progress(50) overrides stale displays["progress"]=0.8
    *v.client.displays_progress.borrow_mut() = 0.8;
    push(&mut v, json!({"kind": "display", "uid": "n1", "detail": "progress"}));
    v.sync().unwrap();
    assert_eq!(v.form("n1").unwrap().get("progress").unwrap().value, json!(800));

    *v.client.node_progress.borrow_mut() = 50;
    push(&mut v, json!({"kind": "evaluated", "uid": "n1"}));
    v.sync().unwrap();
    assert_eq!(v.form("n1").unwrap().get("progress").unwrap().value, json!(500));

    // Run 5 (synchronous evaluate, no node.live): explicit ctx.display("progress", 0.0) overrides node.progress=50
    *v.client.displays_progress.borrow_mut() = 0.0;
    push(&mut v, json!({"kind": "display", "uid": "n1", "detail": "progress"}));
    push(&mut v, json!({"kind": "evaluated", "uid": "n1"}));
    v.sync().unwrap();
    assert_eq!(v.form("n1").unwrap().get("progress").unwrap().value, json!(0));
}

#[test]
fn canvas_body_measure_expands_and_replaces_node_box_height() {
    use std::sync::Arc;
    use weave_view::{BodyExtent, BodyMeasure};
    let body = |height: f64, width: f64, full: bool| -> BodyMeasure {
        Arc::new(move |_node: &weave_view::NodeView| Some(BodyExtent { height, width, full }))
    };
    let mut v = view();
    let mut m = v.metrics;
    m.field_row = 30.0;
    m.text_row = 22.0;
    m.tall_row = 156.0;
    m.form_gap = 24.0;
    m.form_inset = 14.0;
    v.set_metrics(m);
    let a = add(&mut v, "weave.math.arithmetic", (0.0, 0.0), json!({}));
    let base_h = v.layout.node(&a).unwrap().rect.h;
    let base_form_h = v.graph.nodes[&a].form_height;
    let base_form_w = v.graph.nodes[&a].form_width;
    assert!(base_form_h > 0.0);

    v.set_body_measure(Some(body(50.0, 0.0, false)));
    let below_h = v.layout.node(&a).unwrap().rect.h;
    assert!((below_h - (base_h + 50.0)).abs() < 1e-6, "BelowForm adds extra height: {base_h} -> {below_h}");
    assert_eq!(v.graph.nodes[&a].form_width, base_form_w, "and no width without one");

    // A body wider than the form widens the node too, inset either side.
    v.set_body_measure(Some(body(50.0, 400.0, false)));
    assert!((v.graph.nodes[&a].form_width - (400.0 + 2.0 * m.form_inset)).abs() < 1e-6);

    v.set_body_measure(Some(body(20.0, 0.0, true)));
    let full_h = v.layout.node(&a).unwrap().rect.h;
    assert!(full_h < below_h, "Full replaces tall form height: {below_h} -> {full_h}");
    assert!((v.graph.nodes[&a].form_height - (20.0 + m.form_gap)).abs() < 1e-6);

    // A full body's width is its own: the form's rows are not drawn beside it.
    v.set_body_measure(Some(body(20.0, 320.0, true)));
    assert!((v.graph.nodes[&a].form_width - (320.0 + 2.0 * m.form_inset)).abs() < 1e-6);

    // Zero preferred_height still reserves a positive floor for both Full and BelowForm.
    v.set_body_measure(Some(body(0.0, 0.0, true)));
    assert!(v.graph.nodes[&a].form_height >= m.field_row * 2.0 + m.form_gap);
    v.set_body_measure(Some(body(0.0, 0.0, false)));
    assert!(v.layout.node(&a).unwrap().rect.h > base_h);
}

#[test]
fn canvas_control_measure_sets_a_rows_height_and_its_widgets_width() {
    use std::sync::Arc;
    use weave_view::geometry::RowSize;
    let mut v = view();
    let mut m = v.metrics;
    m.field_row = 30.0;
    m.text_row = 22.0;
    m.tall_row = 156.0;
    m.form_gap = 24.0;
    m.form_char = 6.5;
    m.form_inset = 14.0;
    v.set_metrics(m);
    let a = add(&mut v, "weave.math.arithmetic", (0.0, 0.0), json!({}));
    let plain_h = v.graph.nodes[&a].form_height;
    let plain_w = v.graph.nodes[&a].form_width;
    assert!(plain_h > 0.0 && plain_w > 0.0);

    // Every row a tall control 300 px high needing 500 px else: the node
    // grows by what the controls ask for, not by what the fields would.
    v.set_control_measure(Some(Arc::new(|_f: &weave_view::Field| Some((RowSize::Tall, 300.0, 500.0)))));
    assert!(
        v.graph.nodes[&a].form_height > plain_h,
        "a taller row: {plain_h} -> {}",
        v.graph.nodes[&a].form_height
    );
    assert!(v.graph.nodes[&a].form_width > plain_w, "a wider widget");
    assert!(v.graph.nodes[&a].form_width >= 500.0 + 2.0 * m.form_inset);

    // Without one, the field's own row and width stand.
    v.set_control_measure(None);
    assert!((v.graph.nodes[&a].form_height - plain_h).abs() < 1e-6);
    assert!((v.graph.nodes[&a].form_width - plain_w).abs() < 1e-6);
}

#[test]
fn the_last_node_pressed_lies_on_top_and_covers_what_is_under_it() {
    use weave_view::canvas::{Button, Modifiers};
    let mut v = view();
    let a = add(&mut v, "weave.math.arithmetic", (0.0, 0.0), json!({}));
    let b = add(&mut v, "weave.math.arithmetic", (60.0, 10.0), json!({}));
    let c = add(&mut v, "weave.math.arithmetic", (900.0, 0.0), json!({}));
    let top = |v: &CanvasView<Local>| v.layout.boxes.last().unwrap().uid.clone();
    let press = |v: &mut CanvasView<Local>, x: f64, y: f64| {
        let p = at(v, x, y);
        v.pointer_down(p, Button::Left, Modifiers::default());
        v.pointer_up(p);
    };
    let document = v.graph.order.clone();

    // A's output ports lie under B: B is what is there, and no wire snaps
    // to a port nobody can see.
    let port = v.layout.node(&a).unwrap().ports.iter().find(|p| p.output).unwrap().at;
    assert!(v.layout.node(&b).unwrap().rect.contains(port));
    let hit = v.hit(at(&v, port.x, port.y));
    assert!(matches!(&hit, weave_view::Hit::Node { uid, .. } if *uid == b), "{hit:?}");

    // A press on what shows of A brings it to the front, its ports too.
    press(&mut v, 20.0, 5.0);
    assert_eq!(top(&v), a);
    let hit = v.hit(at(&v, port.x, port.y));
    assert!(matches!(&hit, weave_view::Hit::Port { node, .. } if *node == a), "{hit:?}");
    press(&mut v, 910.0, 5.0);
    assert_eq!(top(&v), c);
    let order: Vec<_> = v.layout.boxes.iter().map(|b| b.uid.clone()).collect();
    assert_eq!(order, [b.clone(), a.clone(), c.clone()], "last selected on top, the rest as they were");
    assert_eq!(v.graph.order, document, "the document's order is not the view's");

    // A new node lies over all; a change read back keeps the order.
    let d = add(&mut v, "weave.core.constant", (0.0, 600.0), json!({}));
    let order: Vec<_> = v.layout.boxes.iter().map(|b| b.uid.clone()).collect();
    assert_eq!(order, [b, a, c, d]);
}

#[test]
fn a_curve_leaves_and_arrives_level_however_steep_it_is() {
    use weave_view::geometry::{MIN_REACH, Point, REACH, curve};
    let reach = |x: f64, y: f64| {
        let [a, b, c, d] = curve(Point::new(0.0, 0.0), Point::new(x, y));
        assert_eq!((a.y, c.y), (b.y, d.y), "level at both ends");
        assert_eq!(b.x - a.x, d.x - c.x, "alike at both ends");
        b.x - a.x
    };
    assert_eq!(reach(300.0, 150.0), REACH * 300.0);
    assert_eq!(reach(0.0, 200.0), MIN_REACH, "straight down");
    assert_eq!(reach(0.0, 20.0), 10.0, "a short one keeps in proportion");
    assert!((reach(0.01, 200.0) - reach(-0.01, 200.0)).abs() < 1.0, "no jump where it turns back");
    assert!(reach(-400.0, 0.0) > MIN_REACH, "a backward one loops around");
}

#[test]
fn a_nodes_and_its_ports_descriptions_reach_the_view() {
    let mut v = view();
    let m = add(&mut v, "weave.math.arithmetic", (0.0, 0.0), json!({}));
    let name = v.graph.nodes[&m].kind.clone();
    let kind = v.kinds.get_mut(&name).unwrap();
    kind["meta"]["description"] = json!("Long text");
    kind["meta"]["summary"] = json!("");
    kind["ports"]["inputs"][0]["description"] = json!("The first number");
    kind["ports"]["outputs"][0]["description"] = json!("  ");
    assert_eq!(v.node_summary(&m), Some("Long text"), "a blank summary is no summary");
    v.kinds.get_mut(&name).unwrap()["meta"]["summary"] = json!("Short");
    assert_eq!(v.node_summary(&m), Some("Short"));
    assert_eq!(v.kind_summary(&name), Some("Short"), "the same text without a node");
    assert_eq!(v.kind_summary("no.such.kind"), None);
    assert_eq!(v.port_description(&m, "A", false), Some("The first number"));
    assert_eq!(v.port_description(&m, "A", true), None, "A is no output");
    assert_eq!(v.port_description(&m, "result", true), None, "blank says nothing");
}

#[test]
fn error_upstream_is_kept_and_root_cause_finds_first_real_failure() {
    use weave_view::graph::{GraphModel, NodeView, WireView};

    let real = NodeView::from_json(&json!({
        "uid": "a", "kind": "ScalarMath", "title": "Divide", "state": "ERROR",
        "error": {"message": "Cannot divide by zero", "traceback": ""}
    }));
    let mid = NodeView::from_json(&json!({
        "uid": "b", "kind": "ScalarMath", "title": "Add", "state": "ERROR",
        "error": {"message": "No value for B (number): \"Divide\" failed", "traceback": "", "upstream": true}
    }));
    let leaf = NodeView::from_json(&json!({
        "uid": "c", "kind": "ScalarFunction", "title": "Sqrt", "state": "ERROR",
        "error": {"message": "No value for val (number): \"Add\" failed", "traceback": "", "upstream": true}
    }));
    let ok = NodeView::from_json(&json!({
        "uid": "ok", "kind": "ScalarMath", "title": "Fine", "state": "NORMAL",
        "error": null
    }));

    assert!(!real.error_upstream);
    assert!(mid.error_upstream);
    assert!(leaf.error_upstream);
    assert!(!ok.error_upstream);

    // String error form is never marked upstream.
    let bare = NodeView::from_json(&json!({
        "uid": "s", "kind": "K", "title": "S", "error": "boom"
    }));
    assert_eq!(bare.error.as_deref(), Some("boom"));
    assert!(!bare.error_upstream);

    let mut g = GraphModel::new();
    g.insert(real);
    g.insert(mid);
    g.insert(leaf);
    g.insert(ok);
    g.wires = vec![
        WireView { src: "ok".into(), output: "result".into(), dst: "b".into(), input: "A".into() },
        WireView { src: "a".into(), output: "result".into(), dst: "b".into(), input: "B".into() },
        WireView { src: "b".into(), output: "result".into(), dst: "c".into(), input: "val".into() },
    ];

    assert_eq!(g.root_cause("a"), None, "real failure has no upstream cause");
    assert_eq!(g.root_cause("ok"), None);
    assert_eq!(g.root_cause("b"), Some(("a".into(), "Divide".into())));
    assert_eq!(g.root_cause("c"), Some(("a".into(), "Divide".into())), "walks past direct neighbour");

    // Cycle of upstream failures terminates cleanly.
    let mut cyc = GraphModel::new();
    cyc.insert(NodeView::from_json(&json!({
        "uid": "x", "kind": "K", "title": "X", "error": {"message": "u", "upstream": true}
    })));
    cyc.insert(NodeView::from_json(&json!({
        "uid": "y", "kind": "K", "title": "Y", "error": {"message": "u", "upstream": true}
    })));
    cyc.wires = vec![
        WireView { src: "x".into(), output: "o".into(), dst: "y".into(), input: "i".into() },
        WireView { src: "y".into(), output: "o".into(), dst: "x".into(), input: "i".into() },
    ];
    assert_eq!(cyc.root_cause("x"), None);
}
