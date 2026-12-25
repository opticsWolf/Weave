// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Reading, checking and working out views, without a window.

use std::collections::BTreeMap;

use serde_json::{Value as J, json};
use weave_component::*;

/// A node: control values by name.
struct Node(BTreeMap<String, J>);

impl Source for Node {
    fn value(&self, name: &str) -> Option<J> {
        self.0.get(name).cloned()
    }
    fn shown(&self, _: &str) -> Option<String> {
        None
    }
}

fn node(values: J) -> Node {
    Node(values.as_object().unwrap().iter().map(|(k, v)| (k.clone(), v.clone())).collect())
}

fn view_of(rest: J) -> J {
    let mut v = json!({"format": FORMAT, "root": {"column": []}});
    for (k, x) in rest.as_object().unwrap() {
        v[k] = x.clone();
    }
    v
}

fn good(rest: J) -> View {
    let (view, problems) = read(&view_of(rest));
    view.unwrap_or_else(|| panic!("{problems:#?}"))
}

/// The rules of what is wrong, and whether there is a view.
fn bad(rest: J) -> (Vec<&'static str>, bool) {
    let (view, problems) = read(&view_of(rest));
    (problems.iter().map(|p| p.rule).collect(), view.is_some())
}

#[test]
fn what_is_wrong_is_said_and_only_some_of_it_stops_a_view() {
    assert_eq!(bad(json!({"root": {"colum": []}})), (vec!["WL131"], false));
    assert_eq!(bad(json!({"root": {"label": "a", "colour": "red"}})), (vec!["WL131"], true));
    assert_eq!(
        bad(json!({"root": {"section": {"title": "a", "open": "ui:x", "children": []}}})).0,
        ["WL132"]
    );
    assert_eq!(bad(json!({"root": {"label": "{let:x}"}})).0, ["WL136"]);
    assert_eq!(bad(json!({"root": {"label": "{x"}})).0, ["WL131"]);
    // Every part is read: both mistakes show.
    let two = json!({"root": {"column": [{"nope": 1}, {"label": "ok"}, {"row": [{"nah": 1}]}]}});
    assert_eq!(bad(two).0, ["WL131", "WL131"]);
    let circle = json!({"let": {"a": {"add": ["let:b", 1]}, "b": {"add": ["let:a", 1]}}});
    assert_eq!(bad(circle), (vec!["WL136"], false));
    let (view, problems) = read(&json!({"format": "weave-control-view-9", "root": {"label": "a"}}));
    assert!(view.is_none() && problems[0].message.contains(FORMAT));
}

#[test]
fn a_view_that_is_too_big_is_refused() {
    let many: Vec<J> = (0..MAX_PARTS + 5).map(|_| json!({"label": "a"})).collect();
    let (rules, usable) = bad(json!({"root": {"column": many}}));
    assert!(!usable && rules == ["WL136"], "{rules:?}");
    let mut deep = json!({"label": "a"});
    for _ in 0..MAX_DEPTH + 2 {
        deep = json!({"column": [deep]});
    }
    assert!(!bad(json!({"root": deep})).1);
    let long = "x".repeat(MAX_BYTES);
    assert_eq!(bad(json!({"root": {"label": long}})).0, ["WL136"]);
}

#[test]
fn values_conditions_and_texts() {
    let v = good(json!({
        "ui": {"tab": 0, "open": true},
        // Out of order: a value may be written after one that uses it.
        "let": {
            "half": {"div": ["let:sum", 2]}, "sum": {"add": ["low", "high"]}, "none": {"div": [1, 0]},
            "at": {"map": "hz", "from": [20, 20000], "to": [0, 300], "scale": "log"},
            "over": {"map": "high", "from": [0, 10], "to": [0, 1]}
        },
        "root": {"column": [
            {"value": "{low:.1} to {high} {{%}} {gone}"},
            {"label": "{let:half}", "when": {"all": [{"bind": "low", "above": 1}, {"not": {"bind": "on", "is": true}}]}},
            {"label": "p", "when": {"bind": "ui:place", "is": "panel"}}
        ]}
    }));
    let n = node(json!({"low": 2, "high": 80.25, "on": false, "hz": 632.455532}));
    let ui = State::new();
    let env = Env::new(&v, &n, &ui, Place::Node);
    let children = v.root.children();
    let PartKind::Value(text) = &children[0].kind else { panic!() };
    assert_eq!(env.text(text), "2.0 to 80.25 {%} \u{2013}");
    let PartKind::Label(text) = &children[1].kind else { panic!() };
    assert_eq!(env.text(text), "41.125");
    assert!(env.holds(children[1].when.as_ref()));
    assert!(!env.holds(children[2].when.as_ref()), "a node is no panel");
    assert!(Env::new(&v, &n, &ui, Place::Panel).holds(children[2].when.as_ref()));
    let at = |name: &str| {
        let i = v.lets.iter().position(|(n, _)| n == name).unwrap();
        env.number(&Expr::Ref(Ref::Let(i)))
    };
    assert_eq!((at("none"), at("over")), (0.0, 1.0), "no infinity, and kept inside");
    assert!((at("at") - 150.0).abs() < 1e-3, "the middle of a logarithmic range: {}", at("at"));
    assert!(env.is_on("open"));
    let ui = State::from([("open".to_string(), json!(false)), ("tab".to_string(), json!(2))]);
    let env = Env::new(&v, &n, &ui, Place::Node);
    assert!(!env.is_on("open") && env.page("tab") == 2);
}

fn controls() -> Vec<J> {
    vec![
        json!({"kind": "float", "name": "low"}),
        json!({"kind": "choice", "name": "mode"}),
        json!({"kind": "display", "name": "level"}),
        json!({"kind": "action", "name": "go"}),
        json!({"kind": "x-lab.a", "name": "a", "owns": ["low", "level"]}),
        json!({"kind": "x-lab.b", "name": "b", "owns": ["low", "b", "gone"]}),
    ]
}

#[test]
fn a_view_is_checked_against_its_node() {
    let check_of = |root: J, owner: &str| {
        let found = check(&good(json!({"root": root})), owner, &controls());
        found.into_iter().map(|p| (p.rule, p.fatal)).collect::<Vec<_>>()
    };
    let fine =
        json!({"column": [{"slider": {"bind": "low"}}, {"value": "{level}"}, {"button": {"press": "go"}}]});
    assert_eq!(check_of(fine.clone(), "a"), []);
    let b = check_of(fine, "b");
    assert_eq!(b, [("WL133", true), ("WL133", true), ("WL133", true)], "taken, itself, missing");
    assert_eq!(
        check_of(json!({"slider": {"bind": "mode"}}), "a"),
        [("WL132", true), ("WL134", false), ("WL134", false)]
    );
    assert_eq!(check_of(json!({"value": "{nope}{level}"}), "a"), [("WL132", true), ("WL134", false)]);
    let twice = json!({"column": [{"number": {"bind": "low"}}, {"field": "low"}, {"value": "{level}"}]});
    assert_eq!(check_of(twice, "a"), [("WL135", true)]);
    let read_only = json!({"value": "{low}{level}"});
    assert_eq!(check_of(read_only, "a"), [("WL134", false)], "shown, but nowhere to change it");
}

fn drawing(v: &View) -> &Drawing {
    let PartKind::Draw(d) = &v.root.kind else { panic!("no drawing") };
    d
}

#[test]
fn a_drawing_fits_its_place_and_its_handles_are_where_they_show() {
    let of = |fit: &str| {
        good(json!({"root": {"draw": {
            "size": [100, 50], "label": "d", "fit": fit,
            "shapes": [
                {"line": {"from": [0, 0], "to": ["x", 50]}, "stroke": "accent", "width": 2},
                {"rect": {"at": [0, 0], "size": [10, 10]}, "when": {"bind": "x", "above": 1000}}
            ],
            "handles": [
                {"id": "a", "at": ["x", 25], "label": "A", "drag": {"x": {"bind": "x", "per": [100, 1]}}},
                {"id": "r", "region": {"rect": {"at": [0, 0], "size": [20, 20]}}, "label": "R", "on_click": {"press": "go"}}
            ]
        }}}))
    };
    let n = node(json!({"x": 100}));
    let ui = State::new();
    // Twice as wide as it needs to be, at a zoom of 2.
    let frame = Frame { w: 400.0, h: 100.0, k: 2.0 };
    let v = of("stretch_x");
    let (shapes, grabs) = paint(drawing(&v), &Env::new(&v, &n, &ui, Place::Panel), frame);
    assert_eq!(shapes.len(), 1, "the hidden one is not painted");
    let Drawn::Path { points, pen: Some(pen), closed: false, .. } = &shapes[0] else { panic!() };
    assert_eq!((points[1], pen.width), ((400.0, 100.0), 4.0), "the line stretches, its width does not");
    assert_eq!(grabs[0].at, (400.0, 50.0));
    assert!(grabs[0].takes((393.0, 50.0), 2.0) && !grabs[0].takes((380.0, 50.0), 2.0), "never under 16 px");
    assert!(grabs[1].takes((79.0, 39.0), 0.0) && !grabs[1].takes((81.0, 39.0), 0.0));
    let v = of("center");
    let (_, grabs) = paint(drawing(&v), &Env::new(&v, &n, &ui, Place::Panel), frame);
    assert_eq!(grabs[0].at, (300.0, 50.0), "centred, in proportion");
    assert_eq!(drawing(&v).scale(frame), (2.0, 2.0));
}

#[test]
fn long_data_keeps_its_peaks_and_lists_repeat_shapes() {
    let v = good(json!({"root": {"draw": {"size": [100, 50], "label": "d", "shapes": [
        {"polyline": {"points": {"data": "wave", "x": [0, 100], "y": [50, 0], "range": [0, 1]}}, "stroke": "accent"},
        {"each": {"in": "marks", "shapes": [
            {"line": {"from": ["item:x", 0], "to": ["item:x", 50]}, "stroke": "series-2"},
            {"text": {"at": ["item:x", 9], "text": "{item:name}"}, "fill": "text"}
        ]}}
    ]}}}));
    let mut wave = vec![0.0; 100_000];
    wave[54_321] = 1.0;
    let n = node(json!({"wave": wave, "marks": [{"x": 10, "name": "a"}, {"x": 20, "name": "b"}]}));
    let ui = State::new();
    let (shapes, _) =
        paint(drawing(&v), &Env::new(&v, &n, &ui, Place::Node), Frame { w: 100.0, h: 50.0, k: 1.0 });
    let Drawn::Path { points, .. } = &shapes[0] else { panic!() };
    assert!(points.len() <= 400, "{}", points.len());
    assert!(points.iter().any(|p| p.1 == 0.0), "the one peak is still there");
    assert_eq!(shapes.len(), 5);
    assert!(matches!(&shapes[4], Drawn::Text { text, at: (20.0, 9.0), .. } if text == "b"));
}

#[test]
fn the_points_of_a_graph_keep_their_limits_order_and_ends() {
    let of = |more: J| {
        let mut points = json!({"in": "curve", "add": true, "remove": true, "min": 2, "max": 4,
            "x": {"item": 0, "from": [0, 1], "to": [0, 200], "step": 0.01},
            "y": {"item": 1, "from": [0, 10], "to": [100, 0], "step": 0.1}});
        for (k, v) in more.as_object().unwrap() {
            points[k] = v.clone();
        }
        good(json!({"root": {"draw": {"size": [200, 100], "label": "d",
            "shapes": [{"polyline": {"points": {"each": "curve", "at": [
                {"map": "item:0", "from": [0, 1], "to": [0, 200]},
                {"map": "item:1", "from": [0, 10], "to": [100, 0]}]}}, "stroke": "accent"}],
            "handles": [{"id": "p", "label": "Point", "points": points}]}}}))
    };
    let rows = json!([[0, 0, "a"], [0.5, 5, "b"], [1, 10, "c"]]);
    let rows = rows.as_array().unwrap();
    let v = of(json!({}));
    assert!(v.edits("curve"));
    let (n, ui) = (node(json!({"curve": rows})), State::new());
    let frame = Frame { w: 400.0, h: 200.0, k: 2.0 };
    let (shapes, grabs) = paint(drawing(&v), &Env::new(&v, &n, &ui, Place::Node), frame);
    let Drawn::Path { points, .. } = &shapes[0] else { panic!() };
    let at: Vec<Px> = grabs.iter().map(|g| g.at).collect();
    assert_eq!((points, at), (&vec![(0.0, 200.0), (200.0, 100.0), (400.0, 0.0)], points.clone()));
    assert_eq!((grabs[1].index, grabs[1].item), (0, Some(1)));
    assert_eq!(drawing(&v).units(frame, (200.0, 100.0)), (100.0, 50.0));

    let list = |v: &View| drawing(v).handles[0].points.clone().unwrap();
    let p = list(&v);
    // 20 units right and 10 up are a tenth and one.
    let to = p.moved((0.5, 5.0), (20.0, -10.0));
    assert_eq!(p.with_moved(rows, 1, to), Some(json!([[0, 0, "a"], [0.6, 6.0, "b"], [1, 10, "c"]])));
    let far = p.with_moved(rows, 1, (7.0, 70.0)).unwrap();
    assert_eq!(far[1], json!([1.0, 10.0, "b"]), "no further than its neighbour and the graph");
    assert_eq!(p.stepped((0.5, 5.0), 1.0, 1.0), (0.51, 5.1), "right and up are more here");

    let (more, i) = p.with_added(rows, (50.0, 20.0)).unwrap();
    assert_eq!((i, &more[1]), (1, &json!([0.25, 8.0, "a"])), "between its neighbours");
    assert_eq!(p.with_added(more.as_array().unwrap(), (0.0, 0.0)), None, "four are enough");
    assert_eq!(p.with_split(rows, 2).unwrap().0[2], json!([0.75, 7.5, "b"]));
    let two = p.without(rows, 1).unwrap();
    assert_eq!(two, json!([[0, 0, "a"], [1, 10, "c"]]));
    assert_eq!(p.without(two.as_array().unwrap(), 0), None, "two have to stay");

    let p = list(&of(json!({"lock_ends": true})));
    assert_eq!(p.with_moved(rows, 0, (0.3, 3.0)).unwrap()[0], json!([0, 3.0, "a"]), "only up and down");
    assert_eq!((p.without(rows, 0), p.without(rows, 2)), (None, None));
    let p = list(&of(json!({"sorted": false, "add": false})));
    assert_eq!(p.with_moved(rows, 0, (0.9, 3.0)).unwrap()[0][0], json!(0.9), "past the others");
    assert_eq!(p.with_added(rows, (0.0, 0.0)), None);
    // Nothing there yet, and rows with names.
    let mut p = list(&v);
    assert_eq!(p.with_added(&[], (100.0, 50.0)), Some((json!([[0.5, 5.0]]), 0)));
    (p.x.item, p.y.item) = ("x".into(), "y".into());
    assert_eq!(p.with_added(&[], (100.0, 50.0)), Some((json!([{"x": 0.5, "y": 5.0}]), 0)));
}

#[test]
fn a_node_can_send_its_own_drawing_with_numbers_only() {
    let v = good(json!({"root": {"draw": {"size": [10, 10], "label": "d", "scene": "display:scene"}}}));
    let ui = State::new();
    let frame = Frame { w: 10.0, h: 10.0, k: 1.0 };
    let shapes = |scene: J| {
        let n = node(json!({"scene": scene, "secret": 5}));
        paint(drawing(&v), &Env::new(&v, &n, &ui, Place::Node), frame).0
    };
    let line = json!({"line": {"from": [0, 0], "to": [5, 5]}, "stroke": "accent"});
    let reach = json!({"line": {"from": [0, 0], "to": ["secret", 5]}, "stroke": "accent"});
    assert_eq!(shapes(json!({"format": SCENE_FORMAT, "shapes": [line, reach, {"nope": 1}]})).len(), 1);
    assert_eq!(shapes(json!({"shapes": [line]})).len(), 0, "without its format it is not one");
}
