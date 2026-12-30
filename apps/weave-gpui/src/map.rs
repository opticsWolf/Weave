// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The minimap overlay, as Qt's `CanvasMinimap` draws it: a rounded frame
//! in a corner with each node a block in its header colour, the lens (what
//! the canvas shows), the pin, snap, align, reset and fit buttons on top
//! and the zoom at the bottom right. Auto-hiding, it shrinks to an icon.
//! The state and the maths are `weave_view::minimap`'s; this draws them
//! and forwards the pointer. Its corner and pin, and the grid and wire
//! style, are kept in the window's settings file, when it has one.
//!
//! [`Minimap`] is a component the window owns: it reads the canvas through a
//! read-only [`MapView`] and answers the pointer with [`MapCommand`]s (pan,
//! snap, align, reset, fit, save the settings) that the window runs on
//! itself.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Instant;

use gpui_kit::{
    AnyElement, App, FontWeight, MouseButton, MouseDownEvent, SharedString, Window, div, prelude::*, px, svg,
};
use serde_json::{Value as J, json};
use weave_view::geometry::Rect;
use weave_view::minimap::{self, Corner, MapButton, MapPress};
use weave_view::{CanvasView, Point};

use crate::hint::Hinted as _;
use crate::theme::{NodeTheme, with_alpha};
use crate::{SharedClient, hsla, sel};

/// The minimap's own state: corner, pin, size, gesture (`weave_view`'s).
pub use weave_view::minimap::Minimap as MapState;

/// Qt's minimap icons (`weave/resources/minimap_icons`, Tabler, MIT); the
/// menus' own for the commands that are in both.
const ICON_PIN: &[u8] = include_bytes!("../../../weave/resources/minimap_icons/pin.svg");
const ICON_UNPIN: &[u8] = include_bytes!("../../../weave/resources/minimap_icons/unpin.svg");
const ICON_SNAP: &[u8] = include_bytes!("../../../weave/resources/minimap_icons/snapping.svg");
const ICON_ALIGN: &[u8] = include_bytes!("../../../weave/resources/minimap_icons/align.svg");
const ICON_RESET: &[u8] = include_bytes!("../../../weave/resources/menu_icons/restore.svg");
const ICON_FIT: &[u8] = include_bytes!("../../../weave/resources/widget_icons/zoom-scan.svg");
const ICON_MAP: &[u8] = include_bytes!("../../../weave/resources/minimap_icons/minimap.svg");

/// The zoom label's size (Qt's 10 pt bold) and inset.
const LABEL_PX: f32 = 10.0 * 96.0 / 72.0;
const LABEL_INSET: f32 = 10.0;

/// Where the window keeps its settings: `$XDG_CONFIG_HOME/weave/gpui.json`
/// (or under `~/.config`).
pub fn default_settings_path() -> Option<PathBuf> {
    use std::env::var_os;
    settings_path_from(var_os("XDG_CONFIG_HOME"), var_os("HOME"), var_os("USERPROFILE"))
}

/// The settings file for these values of `XDG_CONFIG_HOME`, `HOME` and
/// `USERPROFILE`. Windows sets only the last of them for a program started
/// from the desktop.
pub fn settings_path_from(
    config: Option<OsString>,
    home: Option<OsString>,
    profile: Option<OsString>,
) -> Option<PathBuf> {
    let set = |v: Option<OsString>| v.filter(|v| !v.is_empty()).map(PathBuf::from);
    let base = set(config).or_else(|| set(home).or_else(|| set(profile)).map(|h| h.join(".config")))?;
    Some(base.join("weave").join("gpui.json"))
}

/// The theme files a settings file names: those loaded before (*saved*'s
/// `theme_files`), then any in *themes* (the `themes/` beside it).
pub fn settings_theme_files(saved: &J, themes: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = saved["theme_files"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| p.as_str().map(PathBuf::from))
        .collect();
    if let Ok(dir) = std::fs::read_dir(themes) {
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
    files
}

/// What the minimap asks the window to do.
#[derive(Clone, Debug, PartialEq)]
pub enum MapCommand {
    /// Centre the canvas on this world point (a click or drag on the map).
    CenterOn(Point),
    /// The snap button: grid snapping on or off.
    ToggleSnap,
    /// The align button: aligning to other nodes on or off.
    ToggleAlign,
    /// The reset button: zoom 1.
    ResetZoom,
    /// The fit button: the whole graph in view.
    Fit,
    /// Keep the window's settings (the map moved or was pinned).
    SaveSettings,
    /// Keep the window's settings in this file from now on, starting from
    /// what it holds.
    UseSettings(PathBuf),
}

/// What the minimap reads of the window, read-only: the canvas area, the
/// canvas, and how to draw.
pub struct MapView<'a> {
    pub screen: Rect,
    pub canvas: &'a CanvasView<SharedClient>,
    pub theme: &'a NodeTheme,
    pub font: Option<SharedString>,
}

/// The minimap in its corner, and the settings file it is kept in.
#[derive(Default)]
pub struct Minimap {
    pub state: MapState,
    /// The settings file the minimap's corner and pin (and the window's own
    /// settings) are kept in.
    pub settings: Option<PathBuf>,
}

impl Minimap {
    /// The map's frame now, in canvas pixels.
    pub fn frame(&self, screen: Rect) -> Rect {
        self.state.frame(screen, Instant::now())
    }

    /// Read the settings file at *path* and keep the settings there from
    /// now on: the map takes its corner and pin, and the window gets the
    /// rest of what the file holds.
    pub fn load_settings(&mut self, path: PathBuf) -> J {
        let saved: J = std::fs::read_to_string(&path)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or(J::Null);
        let corner =
            saved["minimap_corner"].as_str().and_then(Corner::from_name).unwrap_or(self.state.corner);
        let auto_hide = saved["minimap_auto_hide"].as_bool().unwrap_or(self.state.auto_hide);
        self.state = MapState::new(corner, auto_hide);
        self.settings = Some(path);
        saved
    }

    /// Write the settings file, if there is one: the map's corner and pin,
    /// and each of the window's *values* (an object), over what it holds.
    pub fn save_settings(&self, values: J) {
        let Some(path) = &self.settings else { return };
        let mut saved: J = std::fs::read_to_string(path)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or(json!({}));
        if !saved.is_object() {
            saved = json!({});
        }
        saved["minimap_corner"] = json!(self.state.corner.name());
        saved["minimap_auto_hide"] = json!(self.state.auto_hide);
        if let J::Object(values) = values {
            for (k, v) in values {
                saved[k] = v;
            }
        }
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let text = serde_json::to_string_pretty(&saved).unwrap_or_default();
        if let Err(e) = crate::disk::write_whole(path, &text) {
            eprintln!("weave-gpui: settings {e}");
        }
    }

    /// A press at canvas point *p* (*control*: Ctrl held, to move the map):
    /// `None` if the map did not take it, else what the window runs.
    pub fn press(&mut self, p: Point, control: bool, view: &MapView) -> Option<Vec<MapCommand>> {
        let now = Instant::now();
        let frame = self.state.frame(view.screen, now);
        let press = self.state.press(p, frame, control)?;
        Some(match press {
            MapPress::Expand => {
                self.state.expand(now);
                Vec::new()
            }
            MapPress::Button(b) => vec![self.button(b)],
            MapPress::Move => Vec::new(),
            MapPress::Pan => vec![self.pan(p, view)],
        })
    }

    /// Run minimap button *b*: what the window runs for it.
    pub fn button(&mut self, b: MapButton) -> MapCommand {
        match b {
            MapButton::Pin => {
                self.state.toggle_pin(Instant::now());
                MapCommand::SaveSettings
            }
            MapButton::Snap => MapCommand::ToggleSnap,
            MapButton::Align => MapCommand::ToggleAlign,
            MapButton::Reset => MapCommand::ResetZoom,
            MapButton::Fit => MapCommand::Fit,
        }
    }

    /// Centre the canvas on the world point under map point *p*.
    fn pan(&self, p: Point, view: &MapView) -> MapCommand {
        let frame = self.frame(view.screen);
        MapCommand::CenterOn(view.canvas.map_transform(view.screen, frame).to_world(p))
    }

    /// The pointer moved to canvas point *p*: hover, and a map gesture.
    /// `None` if no map gesture has it, else what the window runs.
    pub fn pointer_move(&mut self, p: Point, view: &MapView) -> Option<Vec<MapCommand>> {
        let now = Instant::now();
        let inside = self.state.frame(view.screen, now).contains(p);
        self.state.hover(inside, now);
        if self.state.gesture == minimap::MapGesture::Idle {
            return None;
        }
        Some(if self.state.drag(p) { vec![self.pan(p, view)] } else { Vec::new() })
    }

    /// The left button came up: `None` if no map gesture had it, else what
    /// the window runs.
    pub fn release(&mut self, screen: Rect) -> Option<Vec<MapCommand>> {
        if self.state.gesture == minimap::MapGesture::Idle {
            return None;
        }
        Some(if self.state.release(screen, Instant::now()) {
            vec![MapCommand::SaveSettings]
        } else {
            Vec::new()
        })
    }

    /// The minimap, and while it is being moved the corners it can land in.
    /// A press on it goes to *on_press*.
    pub fn overlay(
        &mut self,
        view: &MapView,
        window: &mut Window,
        on_press: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    ) -> Vec<AnyElement> {
        let now = Instant::now();
        self.state.tick(now);
        self.state.size = minimap::MAP_SIZE.on_pixels(f64::from(window.scale_factor()));
        if self.state.due().is_some() || self.state.animating(now) {
            window.request_animation_frame();
        }
        let screen = view.screen;
        if screen.w <= 0.0 || screen.h <= 0.0 {
            return Vec::new();
        }
        let frame = self.state.frame(screen, now);
        let fold = self.state.fold(now);
        let mut out = self.snap_frames(view);
        let c = view.theme.map;
        let map = div()
            .id("minimap")
            .debug_selector(sel("minimap".into()))
            .absolute()
            .left(px(frame.x as f32))
            .top(px(frame.y as f32))
            .w(px(frame.w as f32))
            .h(px(frame.h as f32))
            .rounded(px(view.theme.geometry.map_radius as f32))
            .border(px(view.theme.geometry.map_border_width as f32))
            .border_color(hsla(c.border))
            .bg(hsla(c.bg))
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, on_press);
        if self.state.minimized() && fold >= 1.0 {
            let side = (frame.w.min(frame.h) * 0.65).max(8.0) as f32;
            let icon = map
                .flex()
                .items_center()
                .justify_center()
                .debug_selector(sel("minimap:icon".into()))
                .child(svg().data(ICON_MAP).size(px(side)).text_color(hsla(c.text)));
            out.push(icon.into_any_element());
            return out;
        }
        let mut map = map.children(self.blocks(view, frame)).child(self.lens(view, frame));
        // Buttons and zoom only at full size (Qt draws them once expanded).
        if fold <= 0.0 {
            map = map.children(self.buttons(view, frame)).child(zoom_label(view));
        }
        out.push(map.into_any_element());
        out
    }

    /// The dashed corners the map can land in, while it is being moved.
    fn snap_frames(&self, view: &MapView) -> Vec<AnyElement> {
        let (c, g) = (view.theme.map, view.theme.geometry);
        self.state
            .snap_frames(view.screen)
            .into_iter()
            .map(|s| {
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
                    .into_any_element()
            })
            .collect()
    }

    /// Each node, a block in its header colour.
    fn blocks(&self, view: &MapView, frame: Rect) -> Vec<AnyElement> {
        let (th, c) = (view.theme, view.theme.map);
        let t = view.canvas.map_transform(view.screen, frame);
        let mut blocks = Vec::new();
        for b in &view.canvas.layout.boxes {
            let Some(node) = view.canvas.graph.nodes.get(&b.uid) else { continue };
            let color = if node.color.is_some() { th.header(node.color) } else { th.header(None) };
            let a = (color[3] as f64 * c.node_opacity).round() as u8;
            let (x, y, w, h) = local(t.rect_to_map(b.rect), frame);
            blocks.push(
                div()
                    .absolute()
                    .left(x)
                    .top(y)
                    .w(w)
                    .h(h)
                    .rounded(px(th.geometry.map_node_radius as f32))
                    .bg(hsla(with_alpha(color, a)))
                    .into_any_element(),
            );
        }
        blocks
    }

    /// The lens: what the canvas shows.
    fn lens(&self, view: &MapView, frame: Rect) -> AnyElement {
        let c = view.theme.map;
        let t = view.canvas.map_transform(view.screen, frame);
        let (lx, ly, lw, lh) = local(minimap::lens(&t, &view.canvas.viewport, view.screen), frame);
        div()
            .debug_selector(sel("minimap:lens".into()))
            .absolute()
            .left(lx)
            .top(ly)
            .w(lw)
            .h(lh)
            .rounded(px(view.theme.geometry.lens_radius as f32))
            .border_1()
            .border_color(hsla(c.lens_border))
            .bg(hsla(c.lens_fill))
            .into_any_element()
    }

    /// The pin, snap, align, reset and fit buttons along the top.
    fn buttons(&self, view: &MapView, frame: Rect) -> Vec<AnyElement> {
        let c = view.theme.map;
        let pinned = self.state.pinned();
        let mut out = Vec::new();
        for (b, r) in minimap::buttons(frame, &self.state.size) {
            let (x, y, w, h) = local(r, frame);
            let (icon, on) = match b {
                MapButton::Pin => (if pinned { ICON_PIN } else { ICON_UNPIN }, pinned),
                MapButton::Snap => (ICON_SNAP, view.canvas.grid_snap),
                MapButton::Align => (ICON_ALIGN, view.canvas.snap),
                MapButton::Reset => (ICON_RESET, false),
                MapButton::Fit => (ICON_FIT, false),
            };
            let ink = match b {
                MapButton::Reset | MapButton::Fit => c.text,
                _ if on => c.active,
                _ => c.idle,
            };
            out.push(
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
                    .border_color(hsla(if on { c.lens_border } else { c.border }))
                    .when(on, |d| d.bg(hsla(c.lens_fill)))
                    .hover(move |s| s.bg(hsla(c.icon_hover)))
                    .flex()
                    .items_center()
                    .justify_center()
                    .hint(b.tooltip(on))
                    .child(svg().data(icon).size(px(16.0)).text_color(hsla(ink)))
                    .into_any_element(),
            );
        }
        out
    }
}

/// Rect *r* (canvas pixels) as left, top, width and height in *frame*.
fn local(r: Rect, frame: Rect) -> (gpui_kit::Pixels, gpui_kit::Pixels, gpui_kit::Pixels, gpui_kit::Pixels) {
    (px((r.x - frame.x) as f32), px((r.y - frame.y) as f32), px(r.w as f32), px(r.h as f32))
}

/// The zoom, at the bottom right.
fn zoom_label(view: &MapView) -> AnyElement {
    div()
        .debug_selector(sel("minimap:zoom".into()))
        .absolute()
        .right(px(LABEL_INSET))
        .bottom(px(LABEL_INSET - 4.0))
        .text_size(px(LABEL_PX))
        .font_weight(FontWeight::BOLD)
        .text_color(hsla(view.theme.map.text))
        .when_some(view.font.clone(), |d, f| d.font_family(f))
        .child(SharedString::from(minimap::zoom_label(view.canvas.viewport.zoom)))
        .into_any_element()
}
