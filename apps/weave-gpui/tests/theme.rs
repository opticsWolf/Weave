// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The Rust node themes against Weave's Python ones: every value the
//! painter reads, for all sixteen themes, as `weave.themes.basic_themes`
//! builds it (`tests/data/basic_themes.json`, from `tools/gen_node_themes.py`).

use serde_json::Value as J;
use weave_gpui::theme::{NodeTheme, Rgba, outline_of, theme_names, type_index};

fn fixture() -> J {
    serde_json::from_str(include_str!("data/basic_themes.json")).unwrap()
}

fn rgba(v: &J) -> Rgba {
    let a: Vec<u8> = v.as_array().unwrap().iter().map(|x| x.as_u64().unwrap() as u8).collect();
    [a[0], a[1], a[2], *a.get(3).unwrap_or(&255)]
}

fn num(v: &J) -> f64 {
    v.as_f64().unwrap()
}

#[test]
fn every_theme_matches_the_python_build() {
    let f = fixture();
    for name in theme_names() {
        let py = &f[&name];
        let t = NodeTheme::by_name(&name).unwrap();
        let (node, port, trace, canvas) = (&py["node"], &py["port"], &py["trace"], &py["canvas"]);
        let g = t.geometry;
        let at = |what: &str| format!("{name}: {what}");
        for (key, ours) in [
            ("radius", g.radius),
            ("border_width", g.border_width),
            ("header_height", g.header_height),
            ("header_gradient_shift", g.header_gradient_shift as f64),
            ("header_bottom_line_width", g.header_bottom_line_width),
            ("sel_border_width", g.sel_border_width),
            ("sel_border_offset", g.sel_border_offset),
            ("sel_glow_width", g.sel_glow_width),
            ("hover_glow_width", g.hover_glow_width),
            ("shadow_offset", g.shadow_offset),
            ("shadow_blur_radius", g.shadow_blur_radius),
            ("resize_handle_radius", g.resize_handle_radius),
            ("resize_handle_width", g.resize_handle_width),
            ("resize_handle_hover_width", g.resize_handle_hover_width),
            ("resize_handle_offset", g.resize_handle_offset),
            ("resize_handle_extend", g.resize_handle_extend),
            ("header_bottom_line_shift", t.header_bottom_line_shift as f64),
        ] {
            assert!((num(&node[key]) - ours).abs() < 1e-9, "{}", at(key));
        }
        for (key, ours) in [
            ("radius", g.port_radius),
            ("inner_radius", g.port_inner_radius),
            ("offset", g.port_offset),
            ("label_connected_color_shift", t.port_label_connected_shift as f64),
        ] {
            assert!((num(&port[key]) - ours).abs() < 1e-9, "{}", at(key));
        }
        for (key, ours) in
            [("width", g.trace_width), ("outline_width", g.trace_outline_width), ("drag_width", g.drag_width)]
        {
            assert!((num(&trace[key]) - ours).abs() < 1e-9, "{}", at(key));
        }
        for (cat, key, ours) in [
            (node, "body_bg", t.body_bg),
            (node, "title_text_color", t.title_ink),
            (node, "body_text_color", t.body_text),
            (node, "sel_border_color", t.sel_border),
            (node, "hover_glow_color", t.hover_glow),
            (node, "minimize_btn_normal_color", t.minimize_normal),
            (node, "minimize_btn_hover_color", t.minimize_hover),
            (node, "header_bg", t.header(None)),
            (node, "resize_handle_color", t.grip),
            (node, "resize_handle_hover_color", t.grip_hover),
            (port, "inner_color", t.port_inner),
            (port, "label_color", t.port_label),
            (trace, "outline_color", t.trace_outline),
            (trace, "shadow_color", t.trace_shadow),
            (trace, "drag_color", t.drag_color),
            (canvas, "bg_color", t.canvas_bg),
            (canvas, "grid_color", t.grid_color),
        ] {
            assert_eq!(rgba(&cat[key]), ours, "{}", at(key));
        }
        let headers: Vec<Rgba> = node["header_color_palette"].as_array().unwrap().iter().map(rgba).collect();
        assert_eq!(headers, t.headers, "{}", at("header_color_palette"));
        for (ty, colour) in trace["type_colors"].as_object().unwrap() {
            assert_eq!(rgba(colour), t.port_color(ty), "{}", at(&format!("trace colour of {ty}")));
        }
    }
}

#[test]
fn port_types_keep_their_python_index() {
    let f = fixture();
    for (ty, i) in f["port_types"].as_object().unwrap() {
        assert_eq!(type_index(ty) as u64, i.as_u64().unwrap(), "{ty}");
        assert_eq!(
            type_index(&ty.to_uppercase()) as u64,
            i.as_u64().unwrap(),
            "the API spells types capitalised"
        );
    }
}

#[test]
fn paint_time_adjustments_follow_qcolor() {
    use weave_gpui::theme::{highlight, shift};
    // (colour, highlight -25/-25 (the outline), +40/+40 (the header's bottom
    // line), shift -12 (the header gradient's end), highlight +50 (a port's
    // inner)), as PySide6's QColor computes them.
    let qt: [(Rgba, Rgba, Rgba, Rgba, Rgba); 5] = [
        (
            [23, 130, 212, 255],
            [27, 102, 159, 255],
            [65, 170, 251, 255],
            [26, 125, 186, 255],
            [98, 177, 238, 255],
        ),
        ([0, 120, 212, 255], [8, 91, 154, 255], [37, 161, 255, 255], [4, 115, 184, 255], [57, 169, 255, 255]),
        ([25, 26, 27, 255], [1, 1, 1, 255], [53, 66, 79, 255], [14, 14, 14, 255], [73, 76, 79, 255]),
        (
            [240, 242, 246, 255],
            [212, 216, 224, 255],
            [255, 255, 255, 255],
            [226, 230, 236, 255],
            [255, 255, 255, 255],
        ),
        (
            [200, 100, 50, 255],
            [150, 83, 50, 255],
            [233, 142, 97, 255],
            [175, 86, 51, 255],
            [223, 159, 127, 255],
        ),
    ];
    let near = |a: Rgba, b: Rgba| a.iter().zip(b.iter()).all(|(x, y)| (*x as i32 - *y as i32).abs() <= 1);
    for (c, outline, line, end, inner) in qt {
        assert!(near(highlight(c, -25, -25), outline), "{c:?}: {:?}", highlight(c, -25, -25));
        assert!(near(highlight(c, 40, 40), line), "{c:?}: {:?}", highlight(c, 40, 40));
        assert!(near(shift(c, -12), end), "{c:?}: {:?}", shift(c, -12));
        assert!(near(highlight(c, 50, 0), inner), "{c:?}: {:?}", highlight(c, 50, 0));
    }
    // The grip's contrast is measured against the Python themes' own HLS
    // outline, a channel off QColor's.
    assert_eq!(outline_of([23, 130, 212, 255]), [27, 101, 158, 255]);
}

#[test]
fn the_chrome_is_laces_own_theme_and_greys_read_on_the_body() {
    use lace_gpui::color::{contrast_ratio, relative_luminance};
    for name in theme_names() {
        let t = NodeTheme::by_name(&name).unwrap();
        assert_eq!(&t.chrome, lace_gpui::by_name(&name).unwrap(), "{name}");
        let body = t.palette.surface;
        // A minimap button that is off: readable, and dimmer than one on.
        let (idle, on) = (contrast_ratio(t.map.idle, body), contrast_ratio(t.map.active, body));
        assert!(idle >= 3.5 && on > idle * 1.4, "{name}: off {idle:.2}, on {on:.2}");
        // The proxy port stands out from the body and the canvas.
        assert!(contrast_ratio(t.proxy_port, body) >= 2.5, "{name}: proxy");
        assert!(contrast_ratio(t.proxy_port, t.canvas_bg) >= 2.5, "{name}: proxy on canvas");
        if !t.palette.is_light {
            assert!(relative_luminance(t.proxy_port) > relative_luminance([120, 120, 120, 255]), "{name}");
        }
    }
}
