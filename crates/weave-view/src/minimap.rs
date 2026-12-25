// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The minimap: the whole graph small in a corner of the canvas, after Qt's
//! `CanvasMinimap` (V6 `canvas/minimap.py`).
//!
//! It sits in one of the four corners and is moved by a Ctrl-drag that
//! snaps to the nearest one. With auto-hide on (the pin button off) it
//! shrinks to an icon when the pointer leaves it and grows back when the
//! pointer comes in. A click or a drag on the map centres the canvas there;
//! the lens is the part of the world the canvas shows. Its buttons, left to
//! right: pin, grid snap, auto-align, reset zoom, fit.
//!
//! All of it is maths and state here; a shell draws the frame, the blocks,
//! the lens and the buttons, and forwards the pointer.

use std::time::{Duration, Instant};

use crate::geometry::{Point, Rect, Viewport};

/// A corner of the canvas.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Corner {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl Corner {
    pub const ALL: [Corner; 4] = [Corner::TopLeft, Corner::TopRight, Corner::BottomLeft, Corner::BottomRight];

    /// Its settings name (`top-right`, ...).
    pub fn name(self) -> &'static str {
        match self {
            Corner::TopLeft => "top-left",
            Corner::TopRight => "top-right",
            Corner::BottomLeft => "bottom-left",
            Corner::BottomRight => "bottom-right",
        }
    }

    /// The corner *name* names, as [`Corner::name`] or Qt's `TOP_RIGHT`
    /// spells it.
    pub fn from_name(name: &str) -> Option<Corner> {
        let n = name.to_ascii_lowercase().replace('_', "-");
        Corner::ALL.into_iter().find(|c| c.name() == n)
    }
}

/// The minimap's sizes, in screen pixels (Qt's `MinimapStyleSchema`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MapSize {
    pub width: f64,
    pub height: f64,
    /// From the canvas's edges.
    pub margin: f64,
    /// The icon it shrinks to (square).
    pub minimized: f64,
    pub icon: f64,
    pub icon_padding: f64,
    pub icon_spacing: f64,
}

pub const MAP_SIZE: MapSize = MapSize {
    width: 200.0,
    height: 150.0,
    margin: 20.0,
    minimized: 40.0,
    icon: 22.0,
    icon_padding: 6.0,
    icon_spacing: 4.0,
};

impl MapSize {
    /// These sizes with the buttons on whole device pixels at *scale* device
    /// pixels each: a step of half a pixel would make every other gap wider.
    pub fn on_pixels(self, scale: f64) -> MapSize {
        if scale <= 0.0 {
            return self;
        }
        let whole = |v: f64| (v * scale).round() / scale;
        MapSize {
            icon: whole(self.icon),
            icon_padding: whole(self.icon_padding),
            icon_spacing: whole(self.icon_spacing),
            ..self
        }
    }
}

/// The pointer must rest this long inside a minimized map before it grows.
pub const ENTER_DELAY: Duration = Duration::from_millis(25);
/// ... and this long outside an auto-hiding one before it shrinks.
pub const LEAVE_DELAY: Duration = Duration::from_millis(200);
/// How long growing or shrinking takes.
pub const ANIMATION: Duration = Duration::from_millis(35);

/// The world the map always shows around the content (Qt's scene margin
/// and least scene size).
pub const EXTENT_MARGIN: f64 = 500.0;
pub const EXTENT_MIN: (f64, f64) = (3000.0, 2000.0);

/// A minimap button.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MapButton {
    /// Auto-hide off (pinned) or on.
    Pin,
    /// Grid snapping on or off.
    Snap,
    /// Aligning to other nodes on or off.
    Align,
    /// Zoom 100 %, keeping the middle.
    Reset,
    /// Fit the content.
    Fit,
}

impl MapButton {
    /// Left to right.
    pub const ALL: [MapButton; 5] =
        [MapButton::Pin, MapButton::Snap, MapButton::Align, MapButton::Reset, MapButton::Fit];

    /// Its id in a shell (`pin`, `snap`, `align`, `reset`, `fit`).
    pub fn id(self) -> &'static str {
        match self {
            MapButton::Pin => "pin",
            MapButton::Snap => "snap",
            MapButton::Align => "align",
            MapButton::Reset => "reset",
            MapButton::Fit => "fit",
        }
    }

    /// Its tooltip, given whether what it toggles is *on*.
    pub fn tooltip(self, on: bool) -> &'static str {
        match self {
            MapButton::Pin if on => "Unpin Minimap",
            MapButton::Pin => "Pin Minimap",
            MapButton::Snap if on => "Disable Grid Snapping",
            MapButton::Snap => "Enable Grid Snapping",
            MapButton::Align if on => "Disable Auto-Align",
            MapButton::Align => "Enable Auto-Align",
            MapButton::Reset => "Reset Zoom (100%)",
            MapButton::Fit => "Fit View",
        }
    }
}

/// Where a *w* by *h* map sits in *corner* of *screen*.
pub fn frame_in(corner: Corner, screen: Rect, w: f64, h: f64, margin: f64) -> Rect {
    let x = match corner {
        Corner::TopLeft | Corner::BottomLeft => screen.x + margin,
        _ => screen.x + screen.w - w - margin,
    };
    let y = match corner {
        Corner::TopLeft | Corner::TopRight => screen.y + margin,
        _ => screen.y + screen.h - h - margin,
    };
    Rect::new(x.round(), y.round(), w, h)
}

/// The corner whose full-size frame's top left is nearest *top_left*.
pub fn nearest_corner(top_left: Point, screen: Rect, size: &MapSize) -> Corner {
    let d = |c: Corner| {
        let f = frame_in(c, screen, size.width, size.height, size.margin);
        (f.x - top_left.x).powi(2) + (f.y - top_left.y).powi(2)
    };
    Corner::ALL.into_iter().min_by(|a, b| d(*a).total_cmp(&d(*b))).unwrap_or(Corner::TopRight)
}

/// The world the map shows: the *content* with [`EXTENT_MARGIN`] round it,
/// at least [`EXTENT_MIN`] about its middle, and what the canvas shows
/// (*visible*), so the lens is always on the map. An empty canvas is as large
/// a world about the middle of what it shows: the lens has the size it will
/// have with the first node.
pub fn extent(content: Option<Rect>, visible: Rect) -> Rect {
    let c = content
        .unwrap_or_else(|| Rect::new(visible.x + visible.w / 2.0, visible.y + visible.h / 2.0, 0.0, 0.0));
    let (w, h) =
        ((c.w + 2.0 * EXTENT_MARGIN).max(EXTENT_MIN.0), (c.h + 2.0 * EXTENT_MARGIN).max(EXTENT_MIN.1));
    let (mx, my) = (c.x + c.w / 2.0, c.y + c.h / 2.0);
    Rect::new(mx - w / 2.0, my - h / 2.0, w, h).union(&visible)
}

/// World to map: the extent fitted into the frame, aspect kept, centred.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MapTransform {
    pub scale: f64,
    /// Where world (0, 0) lands, in screen pixels.
    pub origin: Point,
}

impl MapTransform {
    pub fn fit(extent: Rect, frame: Rect) -> MapTransform {
        let scale =
            if extent.w > 0.0 && extent.h > 0.0 { (frame.w / extent.w).min(frame.h / extent.h) } else { 1.0 };
        let (mx, my) = (extent.x + extent.w / 2.0, extent.y + extent.h / 2.0);
        MapTransform {
            scale,
            origin: Point::new(frame.x + frame.w / 2.0 - mx * scale, frame.y + frame.h / 2.0 - my * scale),
        }
    }

    pub fn to_map(&self, world: Point) -> Point {
        Point::new(world.x * self.scale + self.origin.x, world.y * self.scale + self.origin.y)
    }

    pub fn to_world(&self, map: Point) -> Point {
        Point::new((map.x - self.origin.x) / self.scale, (map.y - self.origin.y) / self.scale)
    }

    pub fn rect_to_map(&self, r: Rect) -> Rect {
        let o = self.to_map(Point::new(r.x, r.y));
        Rect::new(o.x, o.y, r.w * self.scale, r.h * self.scale)
    }
}

/// The buttons' squares along the top of *frame*, right-aligned, left to
/// right as [`MapButton::ALL`].
pub fn buttons(frame: Rect, size: &MapSize) -> Vec<(MapButton, Rect)> {
    let n = MapButton::ALL.len() as f64;
    let right = frame.x + frame.w - size.icon_padding;
    let left = right - n * size.icon - (n - 1.0) * size.icon_spacing;
    MapButton::ALL
        .into_iter()
        .enumerate()
        .map(|(i, b)| {
            let x = left + i as f64 * (size.icon + size.icon_spacing);
            (b, Rect::new(x, frame.y + size.icon_padding, size.icon, size.icon))
        })
        .collect()
}

/// The zoom label (`100%`).
pub fn zoom_label(zoom: f64) -> String {
    format!("{}%", (zoom * 100.0).round() as i64)
}

/// What the pointer is doing to the map.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MapGesture {
    Idle,
    /// Centring the canvas on the point under the pointer.
    Pan,
    /// Moving the map: the pointer's offset from its frame's top left.
    Move {
        grab: Point,
        at: Point,
    },
}

/// A minimap's state: its corner, auto-hide, whether it is minimized, and
/// what the pointer is doing to it.
#[derive(Clone, Debug, PartialEq)]
pub struct Minimap {
    pub corner: Corner,
    /// Shrink to an icon when the pointer leaves (the pin button off).
    pub auto_hide: bool,
    pub size: MapSize,
    pub gesture: MapGesture,
    minimized: bool,
    /// A grow (`false`) or shrink (`true`) due at the instant.
    pending: Option<(bool, Instant)>,
    /// When it last started growing or shrinking.
    changed: Option<Instant>,
    inside: bool,
}

impl Default for Minimap {
    fn default() -> Self {
        Minimap::new(Corner::TopRight, false)
    }
}

impl Minimap {
    /// A map in *corner*; one that auto-hides starts as an icon (as Qt
    /// restores it).
    pub fn new(corner: Corner, auto_hide: bool) -> Minimap {
        Minimap {
            corner,
            auto_hide,
            size: MAP_SIZE,
            gesture: MapGesture::Idle,
            minimized: auto_hide,
            pending: None,
            changed: None,
            inside: false,
        }
    }

    /// Whether it is (or is shrinking to) an icon.
    pub fn minimized(&self) -> bool {
        self.minimized
    }

    pub fn pinned(&self) -> bool {
        !self.auto_hide
    }

    /// How far from full size toward the icon it is at *now*: 0 full, 1 icon.
    pub fn fold(&self, now: Instant) -> f64 {
        let target = if self.minimized { 1.0 } else { 0.0 };
        let Some(start) = self.changed else { return target };
        let t = (now.saturating_duration_since(start).as_secs_f64() / ANIMATION.as_secs_f64()).min(1.0);
        if self.minimized { t } else { 1.0 - t }
    }

    /// Whether it is growing or shrinking at *now*.
    pub fn animating(&self, now: Instant) -> bool {
        self.changed.is_some_and(|s| now.saturating_duration_since(s) < ANIMATION)
    }

    /// Its frame in *screen* at *now*: full size, the icon, or between, in
    /// its corner; where the pointer has it while it is being moved.
    pub fn frame(&self, screen: Rect, now: Instant) -> Rect {
        let s = &self.size;
        if let MapGesture::Move { grab, at } = self.gesture {
            let x = (at.x - grab.x).clamp(screen.x, (screen.x + screen.w - s.width).max(screen.x));
            let y = (at.y - grab.y).clamp(screen.y, (screen.y + screen.h - s.height).max(screen.y));
            return Rect::new(x.round(), y.round(), s.width, s.height);
        }
        let f = self.fold(now);
        let (w, h) = (s.width + (s.minimized - s.width) * f, s.height + (s.minimized - s.height) * f);
        frame_in(self.corner, screen, w.round(), h.round(), s.margin)
    }

    /// The pointer is *inside* the map's frame, or not, at *now*.
    pub fn hover(&mut self, inside: bool, now: Instant) {
        if inside == self.inside {
            return;
        }
        self.inside = inside;
        self.pending = match (inside, self.minimized) {
            (true, true) => Some((false, now + ENTER_DELAY)),
            (false, false) if self.auto_hide && self.gesture == MapGesture::Idle => {
                Some((true, now + LEAVE_DELAY))
            }
            _ => None,
        };
    }

    /// When the next grow or shrink is due (a shell wakes then).
    pub fn due(&self) -> Option<Instant> {
        self.pending.map(|p| p.1)
    }

    /// Start a grow or shrink that is due at *now*; `true` if one started.
    pub fn tick(&mut self, now: Instant) -> bool {
        match self.pending {
            Some((to, when)) if when <= now => {
                self.pending = None;
                self.set_minimized(to, now);
                true
            }
            _ => false,
        }
    }

    fn set_minimized(&mut self, minimized: bool, now: Instant) {
        if self.minimized != minimized {
            self.minimized = minimized;
            self.changed = Some(now);
        }
    }

    /// Grow now (a click on the icon).
    pub fn expand(&mut self, now: Instant) {
        self.pending = None;
        self.set_minimized(false, now);
    }

    /// The pin button: auto-hide off or on. Turned on with the pointer
    /// away, it shrinks after the leave delay.
    pub fn toggle_pin(&mut self, now: Instant) {
        self.auto_hide = !self.auto_hide;
        self.pending =
            (self.auto_hide && !self.inside && !self.minimized).then_some((true, now + LEAVE_DELAY));
    }

    /// What a press at *p* (screen) on a full-size map at *frame* does:
    /// a button, a move (with *move_map*, Qt's Ctrl), or a pan. `None` when
    /// *p* is not on it.
    pub fn press(&mut self, p: Point, frame: Rect, move_map: bool) -> Option<MapPress> {
        if !frame.contains(p) {
            return None;
        }
        if self.minimized {
            return Some(MapPress::Expand);
        }
        if let Some((b, _)) = buttons(frame, &self.size).into_iter().find(|(_, r)| r.contains(p)) {
            return Some(MapPress::Button(b));
        }
        if move_map {
            self.gesture = MapGesture::Move { grab: Point::new(p.x - frame.x, p.y - frame.y), at: p };
            Some(MapPress::Move)
        } else {
            self.gesture = MapGesture::Pan;
            Some(MapPress::Pan)
        }
    }

    /// The pointer moved to *p* during a gesture; `true` if that pans.
    pub fn drag(&mut self, p: Point) -> bool {
        match &mut self.gesture {
            MapGesture::Move { at, .. } => {
                *at = p;
                false
            }
            MapGesture::Pan => true,
            MapGesture::Idle => false,
        }
    }

    /// The button came up: a moved map snaps to the nearest corner (`true`,
    /// the corner changed and is worth keeping).
    pub fn release(&mut self, screen: Rect, now: Instant) -> bool {
        let moved = if let MapGesture::Move { .. } = self.gesture {
            let f = self.frame(screen, now);
            let corner = nearest_corner(Point::new(f.x, f.y), screen, &self.size);
            let changed = corner != self.corner;
            self.corner = corner;
            changed
        } else {
            false
        };
        self.gesture = MapGesture::Idle;
        if !self.inside && self.auto_hide && !self.minimized {
            self.pending = Some((true, now + LEAVE_DELAY));
        }
        moved
    }

    /// The four places a moved map can land (Qt's `SnapOverlay`), while it
    /// is being moved.
    pub fn snap_frames(&self, screen: Rect) -> Vec<Rect> {
        if !matches!(self.gesture, MapGesture::Move { .. }) {
            return Vec::new();
        }
        let s = &self.size;
        Corner::ALL.into_iter().map(|c| frame_in(c, screen, s.width, s.height, s.margin)).collect()
    }
}

/// What a press on the map does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MapPress {
    /// It was an icon: it grows.
    Expand,
    Button(MapButton),
    Move,
    Pan,
}

/// The lens: what *viewport* shows of *screen*, on the map.
pub fn lens(map: &MapTransform, viewport: &Viewport, screen: Rect) -> Rect {
    map.rect_to_map(viewport.rect_to_world(screen))
}
