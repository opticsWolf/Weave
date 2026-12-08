// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The minimap overlay, as Qt's `CanvasMinimap` draws it: a rounded frame
//! in a corner with each node a block in its header colour, the lens (what
//! the canvas shows), the pin, snap, reset and fit buttons along the top
//! and the zoom at the bottom right. Auto-hiding, it shrinks to an icon.
//! The state and the maths are `weave_view::minimap`'s; this draws them
//! and forwards the pointer. Its corner and pin, and the grid and wire
//! style, are kept in the window's settings file, when it has one.

use std::path::PathBuf;
use std::time::Instant;

use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{
    AnyElement, Context, FontWeight, MouseButton, MouseDownEvent, SharedString, Window, div, prelude::*, px,
    svg,
};
use serde_json::{Value as J, json};
use weave_view::Point;
use weave_view::geometry::Rect;
use weave_view::minimap::{self, Corner, MapButton, MapPress, Minimap};

use crate::theme::with_alpha;
use crate::{WeaveWindow, hsla, mods, sel};

/// Qt's minimap icons (`weave/resources/minimap_icons`, Tabler, MIT).
const ICON_PIN: &[u8] = include_bytes!("../../../weave/resources/minimap_icons/pin.svg");
const ICON_UNPIN: &[u8] = include_bytes!("../../../weave/resources/minimap_icons/unpin.svg");
const ICON_SNAP: &[u8] = include_bytes!("../../../weave/resources/minimap_icons/snapping.svg");
const ICON_RESET: &[u8] = include_bytes!("../../../weave/resources/minimap_icons/reset-zoom.svg");
const ICON_FIT: &[u8] = include_bytes!("../../../weave/resources/minimap_icons/fit-to-content.svg");
const ICON_MAP: &[u8] = include_bytes!("../../../weave/resources/minimap_icons/minimap.svg");

/// The zoom label's size (Qt's 10 pt bold) and inset.
const LABEL_PX: f32 = 10.0 * 96.0 / 72.0;
const LABEL_INSET: f32 = 10.0;

/// Where the window keeps its settings: `$XDG_CONFIG_HOME/weave/gpui.json`
/// (or under `~/.config`).
pub fn default_settings_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("weave").join("gpui.json"))
}

impl WeaveWindow {
    /// Keep the window's settings (the minimap's corner and pin) in the
    /// JSON file at *path*, starting from what it holds.
    pub fn use_settings(&mut self, path: PathBuf) {
        let saved: J = std::fs::read_to_string(&path)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or(J::Null);
        let corner =
            saved["minimap_corner"].as_str().and_then(Corner::from_name).unwrap_or(self.minimap.corner);
        let auto_hide = saved["minimap_auto_hide"].as_bool().unwrap_or(self.minimap.auto_hide);
        self.minimap = Minimap::new(corner, auto_hide);
        if let Some(g) = saved["grid_type"].as_str().and_then(weave_view::grid::GridType::from_name) {
            self.canvas.grid_type = g;
        }
        if let Some(on) = saved["grid_snap"].as_bool() {
            self.canvas.grid_snap = on;
        }
        if let Some(w) = saved["wire_style"].as_str().and_then(weave_view::WireStyle::from_name) {
            self.canvas.set_wire_style(w);
        }
        // Theme files: those loaded before, and any in `themes/` beside
        // the settings file.
        let mut files: Vec<PathBuf> = saved["theme_files"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| p.as_str().map(PathBuf::from))
            .collect();
        if let Ok(dir) = std::fs::read_dir(path.with_file_name("themes")) {
            let mut found: Vec<PathBuf> = dir
                .filter_map(|e| Some(e.ok()?.path()))
                .filter(|p| p.extension().is_some_and(|x| x == "json"))
                .collect();
            found.sort();
            for p in found {
                if !files.contains(&p) {
                    files.push(p);
                }
            }
        }
        for file in files {
            match crate::theme_file::load(&file) {
                Ok(theme) => {
                    self.file_themes.retain(|t| t.name != theme.name);
                    self.file_themes.push(theme);
                    self.theme_files.push(file);
                }
                Err(e) => eprintln!("weave-gpui: theme file {e}"),
            }
        }
        self.saved_theme = saved["theme"].as_str().map(String::from);
        if let Some(s) = saved["font_scale"].as_f64() {
            self.font_scale = s as f32;
        }
        self.panel_accent = saved["panel_node_accent"].as_bool().unwrap_or(false);
        self.file.read_recent(&saved);
        // Layouts live in the graph file (`file.rs`), as the Qt app keeps
        // them; a settings file from before keeps its `layouts` unread.
        self.settings = Some(path);
    }

    pub(crate) fn save_settings(&self) {
        let Some(path) = &self.settings else { return };
        let mut saved: J = std::fs::read_to_string(path)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or(json!({}));
        if !saved.is_object() {
            saved = json!({});
        }
        saved["minimap_corner"] = json!(self.minimap.corner.name());
        saved["minimap_auto_hide"] = json!(self.minimap.auto_hide);
        saved["grid_type"] = json!(self.canvas.grid_type.name());
        saved["grid_snap"] = json!(self.canvas.grid_snap);
        saved["wire_style"] = json!(self.canvas.wire_style.name());
        saved["theme"] = json!(self.theme.name);
        saved["font_scale"] = json!(self.font_scale);
        saved["panel_node_accent"] = json!(self.panel_accent);
        saved["theme_files"] =
            json!(self.theme_files.iter().map(|p| p.display().to_string()).collect::<Vec<_>>());
        saved["recent_files"] = self.file.recent_json();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, serde_json::to_string_pretty(&saved).unwrap_or_default());
    }

    /// The minimap's frame now, in canvas pixels.
    pub fn minimap_frame(&self) -> Rect {
        self.minimap.frame(self.screen(), Instant::now())
    }

    /// A press at canvas point *p*: `true` if the map took it.
    pub(crate) fn minimap_press(&mut self, p: Point, ev: &MouseDownEvent, cx: &mut Context<Self>) -> bool {
        let now = Instant::now();
        let frame = self.minimap.frame(self.screen(), now);
        let Some(press) = self.minimap.press(p, frame, mods(&ev.modifiers).control) else { return false };
        match press {
            MapPress::Expand => self.minimap.expand(now),
            MapPress::Button(b) => self.minimap_button(b, cx),
            MapPress::Move => {}
            MapPress::Pan => self.minimap_pan(p),
        }
        cx.notify();
        true
    }

    /// Run minimap button *b*.
    pub fn minimap_button(&mut self, b: MapButton, cx: &mut Context<Self>) {
        match b {
            MapButton::Pin => {
                self.minimap.toggle_pin(Instant::now());
                self.save_settings();
            }
            MapButton::Snap => {
                self.canvas.grid_snap = !self.canvas.grid_snap;
                self.save_settings();
            }
            MapButton::Reset => {
                let screen = self.screen();
                self.canvas.reset_zoom(screen);
            }
            MapButton::Fit => {
                let screen = self.screen();
                self.canvas.fit(screen);
            }
        }
        cx.notify();
    }

    fn minimap_pan(&mut self, p: Point) {
        let screen = self.screen();
        let frame = self.minimap.frame(screen, Instant::now());
        let world = self.canvas.map_transform(screen, frame).to_world(p);
        self.canvas.center_on(world, screen);
    }

    /// The pointer moved to canvas point *p*: hover, and a map gesture.
    /// `true` if a map gesture has it.
    pub(crate) fn minimap_move(&mut self, p: Point) -> bool {
        let now = Instant::now();
        let screen = self.screen();
        let inside = self.minimap.frame(screen, now).contains(p);
        self.minimap.hover(inside, now);
        if self.minimap.gesture == minimap::MapGesture::Idle {
            return false;
        }
        if self.minimap.drag(p) {
            self.minimap_pan(p);
        }
        true
    }

    /// The left button came up: `true` if a map gesture had it.
    pub(crate) fn minimap_release(&mut self) -> bool {
        if self.minimap.gesture == minimap::MapGesture::Idle {
            return false;
        }
        if self.minimap.release(self.screen(), Instant::now()) {
            self.save_settings();
        }
        true
    }

    /// The minimap, and while it is being moved the corners it can land in.
    pub(crate) fn minimap_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let now = Instant::now();
        self.minimap.tick(now);
        if self.minimap.due().is_some() || self.minimap.animating(now) {
            window.request_animation_frame();
        }
        let screen = self.screen();
        if screen.w <= 0.0 || screen.h <= 0.0 {
            return Vec::new();
        }
        let th = &self.theme;
        let (c, g) = (th.map, th.geometry);
        let frame = self.minimap.frame(screen, now);
        let fold = self.minimap.fold(now);
        let mut out = Vec::new();
        for s in self.minimap.snap_frames(screen) {
            out.push(
                div()
                    .absolute()
                    .left(px(s.x as f32))
                    .top(px(s.y as f32))
                    .w(px(s.w as f32))
                    .h(px(s.h as f32))
                    .rounded(px(g.map_radius as f32))
                    .border(px(1.5))
                    .border_dashed()
                    .border_color(hsla(c.snap))
                    .into_any_element(),
            );
        }
        let (fx, fy) = (frame.x as f32, frame.y as f32);
        let mut map = div()
            .id("minimap")
            .debug_selector(sel("minimap".into()))
            .absolute()
            .left(px(fx))
            .top(px(fy))
            .w(px(frame.w as f32))
            .h(px(frame.h as f32))
            .rounded(px(g.map_radius as f32))
            .border(px(g.map_border_width as f32))
            .border_color(hsla(c.border))
            .bg(hsla(c.bg))
            .overflow_hidden()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                    let p = this.local(ev.position);
                    if this.minimap_press(p, ev, cx) {
                        this.focus_canvas(window, cx);
                        cx.stop_propagation();
                    }
                }),
            );
        if self.minimap.minimized() && fold >= 1.0 {
            let side = (frame.w.min(frame.h) * 0.65).max(8.0) as f32;
            map = map
                .flex()
                .items_center()
                .justify_center()
                .debug_selector(sel("minimap:icon".into()))
                .child(svg().data(ICON_MAP).size(px(side)).text_color(hsla(c.text)));
            out.push(map.into_any_element());
            return out;
        }
        let at = |r: Rect| {
            (px((r.x - frame.x) as f32), px((r.y - frame.y) as f32), px(r.w as f32), px(r.h as f32))
        };
        let t = self.canvas.map_transform(screen, frame);
        let mut blocks = Vec::new();
        for b in &self.canvas.layout.boxes {
            let Some(node) = self.canvas.graph.nodes.get(&b.uid) else { continue };
            let color = if node.color.is_some() { th.header(node.color) } else { th.header(None) };
            let a = (color[3] as f64 * c.node_opacity).round() as u8;
            let (x, y, w, h) = at(t.rect_to_map(b.rect));
            blocks.push(
                div()
                    .absolute()
                    .left(x)
                    .top(y)
                    .w(w)
                    .h(h)
                    .rounded(px(g.map_node_radius as f32))
                    .bg(hsla(with_alpha(color, a)))
                    .into_any_element(),
            );
        }
        let (lx, ly, lw, lh) = at(minimap::lens(&t, &self.canvas.viewport, screen));
        let lens = div()
            .debug_selector(sel("minimap:lens".into()))
            .absolute()
            .left(lx)
            .top(ly)
            .w(lw)
            .h(lh)
            .rounded(px(g.lens_radius as f32))
            .border_1()
            .border_color(hsla(c.lens_border))
            .bg(hsla(c.lens_fill));
        map = map.children(blocks).child(lens);
        // Buttons and zoom only at full size (Qt draws them once expanded).
        if fold <= 0.0 {
            let (pinned, snapping) = (self.minimap.pinned(), self.canvas.grid_snap);
            for (b, r) in minimap::buttons(frame, &self.minimap.size) {
                let (x, y, w, h) = at(r);
                let (icon, on) = match b {
                    MapButton::Pin => (if pinned { ICON_PIN } else { ICON_UNPIN }, pinned),
                    MapButton::Snap => (ICON_SNAP, snapping),
                    MapButton::Reset => (ICON_RESET, false),
                    MapButton::Fit => (ICON_FIT, false),
                };
                let ink = if on { c.active } else { c.border };
                let ink = if matches!(b, MapButton::Reset | MapButton::Fit) { c.text } else { ink };
                let tip = SharedString::from(b.tooltip(pinned, snapping));
                map = map.child(
                    div()
                        .id(SharedString::from(format!("minimap:{}", b.id())))
                        .debug_selector(sel(format!("minimap:{}", b.id())))
                        .absolute()
                        .left(x)
                        .top(y)
                        .w(w)
                        .h(h)
                        .rounded(px(4.0))
                        .border_1()
                        .border_color(hsla(c.border))
                        .hover(move |s| s.bg(hsla(c.icon_hover)))
                        .flex()
                        .items_center()
                        .justify_center()
                        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                        .child(svg().data(icon).size(px(16.0)).text_color(hsla(ink))),
                );
            }
            map = map.child(
                div()
                    .debug_selector(sel("minimap:zoom".into()))
                    .absolute()
                    .right(px(LABEL_INSET))
                    .bottom(px(LABEL_INSET - 4.0))
                    .text_size(px(LABEL_PX))
                    .font_weight(FontWeight::BOLD)
                    .text_color(hsla(c.text))
                    .when_some(self.font.clone(), |d, f| d.font_family(f))
                    .child(SharedString::from(minimap::zoom_label(self.canvas.viewport.zoom))),
            );
        }
        out.push(map.into_any_element());
        out
    }
}
