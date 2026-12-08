// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Theme files: a node theme from a JSON file, as Qt's
//! `StyleManager.load_from_file` reads one. The file holds style
//! categories (`CANVAS`, `NODE`, `PORT`, `TRACE`, `MINIMAP`), each a map of
//! Qt's style keys to values (colours as `[r, g, b, a]`, `"#rrggbb"` or
//! Qt's `{"__type__": "QColor", "rgba": [...]}`), over a base:
//! `__meta__.base_theme` (one of the sixteen; `dark` when it names none),
//! or the five Lace seeds of a `LACE` category (`base`, `accent`, `text`,
//! `surface`, `border`, and `neo`), from which the whole theme is derived
//! as the built-in ones are. `__meta__.theme_name` (else the file's stem)
//! names it. Keys this canvas does not draw are left alone.

use std::path::Path;

use serde_json::Value as J;

use crate::theme::{NodeTheme, Rgba};

/// A theme file read and built.
pub fn load(path: &Path) -> Result<NodeTheme, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let data: J = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("theme");
    from_json(&data, stem).map_err(|e| format!("{}: {e}", path.display()))
}

/// The theme *data* describes; *fallback_name* when it names none.
pub fn from_json(data: &J, fallback_name: &str) -> Result<NodeTheme, String> {
    if !data.is_object() {
        return Err("a theme file is a JSON object".into());
    }
    let meta = &data["__meta__"];
    let name = meta["theme_name"].as_str().unwrap_or(fallback_name).to_string();
    let mut theme = match data.get("LACE").filter(|l| l.is_object()) {
        Some(lace) => from_seeds(lace, &name)?,
        None => {
            let base = meta["base_theme"].as_str().unwrap_or("dark");
            NodeTheme::by_name(base).or_else(|| NodeTheme::by_name("dark")).ok_or("no base theme")?
        }
    };
    theme.name = name;
    apply(&mut theme, data);
    Ok(theme)
}

/// A theme derived from Lace seeds, as the built-ins are.
fn from_seeds(lace: &J, name: &str) -> Result<NodeTheme, String> {
    let seed = |k: &str| lace.get(k).and_then(color);
    let (Some(base), Some(accent), Some(text)) = (seed("base"), seed("accent"), seed("text")) else {
        return Err("LACE needs base, accent and text colours".into());
    };
    let spec = lace_gpui::engine::ThemeSpec {
        // The kit keeps a spec's name for the process's life.
        name: Box::leak(name.to_string().into_boxed_str()),
        base,
        accent,
        text,
        surface: seed("surface"),
        border: seed("border"),
        ..lace_gpui::engine::ThemeSpec::DEFAULT
    };
    Ok(NodeTheme::build(name, &spec, lace["neo"].as_bool().unwrap_or(false)))
}

/// A colour as a theme file writes one.
pub fn color(v: &J) -> Option<Rgba> {
    let list = |a: &Vec<J>| -> Option<Rgba> {
        let c: Vec<u8> =
            a.iter().map(|x| x.as_f64().map(|f| f.round().clamp(0.0, 255.0) as u8)).collect::<Option<_>>()?;
        match c.as_slice() {
            [r, g, b] => Some([*r, *g, *b, 255]),
            [r, g, b, a] => Some([*r, *g, *b, *a]),
            _ => None,
        }
    };
    match v {
        J::Array(a) => list(a),
        J::Object(o) if o.get("__type__").and_then(J::as_str) == Some("QColor") => {
            o.get("rgba")?.as_array().and_then(list)
        }
        J::String(s) => {
            let h = s.strip_prefix('#')?;
            let byte = |i: usize| u8::from_str_radix(h.get(i..i + 2)?, 16).ok();
            match h.len() {
                6 => Some([byte(0)?, byte(2)?, byte(4)?, 255]),
                8 => Some([byte(0)?, byte(2)?, byte(4)?, byte(6)?]),
                _ => None,
            }
        }
        _ => None,
    }
}

fn palette(v: &J) -> Option<Vec<Rgba>> {
    let colours: Vec<Rgba> = v.as_array()?.iter().filter_map(color).collect();
    (!colours.is_empty()).then_some(colours)
}

/// Each category's keys this canvas draws, over *theme*.
pub fn apply(theme: &mut NodeTheme, data: &J) {
    let cat = |c: &str| data.get(c).filter(|v| v.is_object());
    macro_rules! colours {
        ($c:expr, $($key:literal => $field:expr),* $(,)?) => {
            if let Some(c) = $c {
                $(if let Some(v) = c.get($key).and_then(color) { $field = v; })*
            }
        };
    }
    macro_rules! numbers {
        ($c:expr, $($key:literal => $field:expr),* $(,)?) => {
            if let Some(c) = $c {
                $(if let Some(v) = c.get($key).and_then(J::as_f64) { $field = v as _; })*
            }
        };
    }
    let (canvas, node, port, trace, map) =
        (cat("CANVAS"), cat("NODE"), cat("PORT"), cat("TRACE"), cat("MINIMAP"));
    colours!(canvas, "bg_color" => theme.canvas_bg, "grid_color" => theme.grid_color);
    colours!(node,
        "body_bg" => theme.body_bg,
        "title_text_color" => theme.title_ink,
        "body_text_color" => theme.body_text,
        "sel_border_color" => theme.sel_border,
        "hover_glow_color" => theme.hover_glow,
        "minimize_btn_normal_color" => theme.minimize_normal,
        "minimize_btn_hover_color" => theme.minimize_hover,
        "minimize_btn_minimized_color" => theme.minimize_minimized,
        "resize_handle_color" => theme.grip,
        "resize_handle_hover_color" => theme.grip_hover,
    );
    if let Some(p) = node.and_then(|n| n.get("header_color_palette")).and_then(palette) {
        theme.headers = p;
    }
    if let Some(h) = node.and_then(|n| n.get("header_bg")).and_then(color) {
        theme.headers[0] = h;
    }
    let g = &mut theme.geometry;
    numbers!(node,
        "radius" => g.radius,
        "border_width" => g.border_width,
        "header_height" => g.header_height,
        "header_gradient_shift" => g.header_gradient_shift,
        "header_bottom_line_width" => g.header_bottom_line_width,
        "sel_border_width" => g.sel_border_width,
        "sel_border_offset" => g.sel_border_offset,
        "sel_glow_width" => g.sel_glow_width,
        "hover_glow_width" => g.hover_glow_width,
        "shadow_offset" => g.shadow_offset,
        "shadow_blur_radius" => g.shadow_blur_radius,
        "resize_handle_radius" => g.resize_handle_radius,
        "resize_handle_width" => g.resize_handle_width,
        "resize_handle_hover_width" => g.resize_handle_hover_width,
        "resize_handle_offset" => g.resize_handle_offset,
        "resize_handle_extend" => g.resize_handle_extend,
    );
    numbers!(node, "header_bottom_line_shift" => theme.header_bottom_line_shift);
    numbers!(port, "radius" => g.port_radius, "inner_radius" => g.port_inner_radius, "offset" => g.port_offset);
    numbers!(trace, "width" => g.trace_width, "outline_width" => g.trace_outline_width, "drag_width" => g.drag_width);
    numbers!(map,
        "corner_radius" => g.map_radius,
        "border_width" => g.map_border_width,
        "lens_corner_radius" => g.lens_radius,
        "node_radius" => g.map_node_radius,
    );
    colours!(port, "inner_color" => theme.port_inner, "label_color" => theme.port_label);
    numbers!(port, "label_connected_color_shift" => theme.port_label_connected_shift);
    colours!(trace,
        "outline_color" => theme.trace_outline,
        "shadow_color" => theme.trace_shadow,
        "drag_color" => theme.drag_color,
    );
    if let Some(p) = trace.and_then(|t| t.get("trace_color_palette")).and_then(palette) {
        theme.traces = p;
    }
    let m = &mut theme.map;
    colours!(map,
        "bg_color" => m.bg,
        "border_color" => m.border,
        "lens_fill_color" => m.lens_fill,
        "lens_border_color" => m.lens_border,
        "node_color" => m.node,
        "icon_hover_color" => m.icon_hover,
        "active_icon_color" => m.active,
        "text_color" => m.text,
        "snap_color" => m.snap,
    );
    numbers!(map, "node_opacity" => m.node_opacity);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_file_overrides_its_base_by_category() {
        let data = json!({
            "__meta__": {"version": "1.0", "theme_name": "ocean", "base_theme": "dark_neo"},
            "CANVAS": {"bg_color": [10, 20, 30, 255], "grid_color": "#405060"},
            "NODE": {"radius": 6, "header_color_palette": [[200, 0, 0, 255], {"__type__": "QColor", "rgba": [0, 200, 0, 255]}]},
            "TRACE": {"width": 4.5},
            "MINIMAP": {"bg_color": [1, 2, 3, 4]},
            "SOMETHING_ELSE": {"x": 1},
        });
        let t = from_json(&data, "file").unwrap();
        assert_eq!(t.name, "ocean");
        assert!(t.neo, "on dark_neo");
        assert_eq!(t.canvas_bg, [10, 20, 30, 255]);
        assert_eq!(t.grid_color, [0x40, 0x50, 0x60, 255]);
        assert_eq!(t.geometry.radius, 6.0);
        assert_eq!(t.headers, vec![[200, 0, 0, 255], [0, 200, 0, 255]]);
        assert_eq!(t.geometry.trace_width, 4.5);
        assert_eq!(t.map.bg, [1, 2, 3, 4]);
        let dark = NodeTheme::by_name("dark_neo").unwrap();
        assert_eq!(t.body_bg, dark.body_bg, "what the file leaves alone is its base's");
    }

    #[test]
    fn lace_seeds_derive_a_whole_theme() {
        let data = json!({"LACE": {"base": "#101418", "accent": "#3fa7d6", "text": "#e6e6e6", "neo": true}});
        let t = from_json(&data, "seeded").unwrap();
        assert_eq!(t.name, "seeded");
        assert_eq!(t.canvas_bg, [0x10, 0x14, 0x18, 255]);
        assert!(t.neo && t.headers.len() >= 8);
        assert!(from_json(&json!({"LACE": {"base": "#000000"}}), "x").is_err());
        assert!(from_json(&json!([1, 2]), "x").is_err());
    }
}
