// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! A drawing as plain lines, areas and texts in pixels, and the places to
//! grab in it. A front end paints these and nothing else.

use serde_json::Value as J;

use crate::env::Env;
use crate::model::{
    Align, At, Colour, Drawing, Fit, Handle, Mark, Points, Ref, Region, Shape, ShapeKind, Style,
};
use crate::{MAX_POINT_ROWS, MAX_POINTS, MAX_SHAPES, SCENE_FORMAT, reader};

/// Where a drawing is put: a box of *w* by *h* pixels, *k* pixels to one of
/// the drawing's own units of line width and text (zoom times font size).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub w: f64,
    pub h: f64,
    pub k: f64,
}

/// A point in pixels, from the top left of the box.
pub type Px = (f32, f32);

/// A colour and how much of it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ink {
    pub colour: Colour,
    pub opacity: f32,
}

/// A line's colour, width in pixels, and dashes.
#[derive(Clone, Debug, PartialEq)]
pub struct Pen {
    pub ink: Ink,
    pub width: f32,
    pub dash: Vec<f32>,
}

/// Which side of its point a text sits on.
pub type Anchor = Align;

/// One thing to paint.
#[derive(Clone, Debug, PartialEq)]
pub enum Drawn {
    Path { points: Vec<Px>, closed: bool, fill: Option<Ink>, pen: Option<Pen> },
    Text { at: Px, text: String, anchor: Anchor, size: f32, ink: Ink },
    Icon { at: Px, name: String, size: f32, ink: Ink },
}

/// A place to grab: handle *index* of the drawing.
#[derive(Clone, Debug, PartialEq)]
pub struct Grab {
    pub index: usize,
    /// The row it is, for the points of a graph.
    pub item: Option<usize>,
    pub at: Px,
    /// How it is marked; none for a region, which has its `outline`.
    pub mark: Option<Mark>,
    pub outline: Vec<Px>,
}

/// The least radius a handle is grabbed in, in screen pixels.
const REACH: f32 = 8.0;

impl Grab {
    /// Whether a press at *p* takes it, its mark *radius* pixels wide.
    pub fn takes(&self, p: Px, radius: f32) -> bool {
        if self.mark.is_none() {
            return inside(&self.outline, p);
        }
        let r = radius.max(REACH);
        (p.0 - self.at.0).hypot(p.1 - self.at.1) <= r
    }
}

/// Whether *p* is inside the closed *outline*.
fn inside(outline: &[Px], p: Px) -> bool {
    let mut odd = false;
    for (i, a) in outline.iter().enumerate() {
        let b = outline[(i + 1) % outline.len()];
        if (a.1 > p.1) != (b.1 > p.1) && p.0 < (b.0 - a.0) * (p.1 - a.1) / (b.1 - a.1) + a.0 {
            odd = !odd;
        }
    }
    odd
}

/// From a drawing's own coordinates to pixels.
#[derive(Clone, Copy)]
struct Fitted {
    sx: f64,
    sy: f64,
    dx: f64,
    dy: f64,
    k: f64,
}

impl Fitted {
    fn new(d: &Drawing, f: Frame) -> Self {
        let (sx, sy) = d.scale(f);
        Fitted { sx, sy, dx: (f.w - d.size.0 * sx) / 2.0, dy: (f.h - d.size.1 * sy) / 2.0, k: f.k }
    }

    fn px(&self, (x, y): (f64, f64)) -> Px {
        // A value far outside is still a place; a painter gets no infinity.
        let keep = |v: f64| v.clamp(-1e5, 1e5) as f32;
        (keep(self.dx + x * self.sx), keep(self.dy + y * self.sy))
    }
}

impl Drawing {
    /// Pixels to one of the drawing's units, across and down, in *f*.
    pub fn scale(&self, f: Frame) -> (f64, f64) {
        let (x, y) = (f.w / self.size.0, f.h / self.size.1);
        match self.fit {
            Fit::StretchX => (x, y),
            Fit::Center => (x.min(y), x.min(y)),
        }
    }
}

impl Drawing {
    /// Pixel *p* of *f* in the drawing's own coordinates.
    pub fn units(&self, f: Frame, p: Px) -> (f64, f64) {
        let fit = Fitted::new(self, f);
        let of = |p: f32, d: f64, s: f64| if s > 0.0 { (f64::from(p) - d) / s } else { 0.0 };
        (of(p.0, fit.dx, fit.sx), of(p.1, fit.dy, fit.sy))
    }
}

/// *d* in *frame*, with the values of *env*: what to paint, in order, and
/// the places to grab, the topmost last.
pub fn paint(d: &Drawing, env: &Env<'_>, frame: Frame) -> (Vec<Drawn>, Vec<Grab>) {
    let mut p = Painter { fit: Fitted::new(d, frame), size: d.size, out: Vec::new(), shapes: 0 };
    p.shapes(&d.shapes, env);
    if let Some(scene) = d.scene.as_ref().and_then(|name| env.value(&Ref::Display(name.clone())))
        && scene["format"].as_str() == Some(SCENE_FORMAT)
        && let Some(shapes) = scene["shapes"].as_array()
    {
        p.shapes(&reader::read_scene(shapes), env);
    }
    let grabs = d
        .handles
        .iter()
        .enumerate()
        .filter(|(_, h)| env.holds(h.when.as_ref()))
        .flat_map(|(index, h)| p.grabs(index, h, env))
        .collect();
    (p.out, grabs)
}

struct Painter {
    fit: Fitted,
    size: (f64, f64),
    out: Vec<Drawn>,
    shapes: usize,
}

fn ink(style: &Style, colour: Colour) -> Ink {
    Ink { colour, opacity: style.opacity as f32 }
}

/// Points round an ellipse's *arc* (degrees, 0 at the top, clockwise).
fn round(center: (f64, f64), radius: (f64, f64), start: f64, sweep: f64) -> Vec<(f64, f64)> {
    let sweep = sweep.clamp(-360.0, 360.0);
    let steps = ((sweep.abs() / 5.0).ceil() as usize).max(2);
    (0..=steps)
        .map(|i| {
            let a = (start % 360.0 + sweep * i as f64 / steps as f64).to_radians();
            (center.0 + radius.0 * a.sin(), center.1 - radius.1 * a.cos())
        })
        .collect()
}

/// A rectangle's corners, rounded by *radius*.
fn rect((x, y): (f64, f64), (w, h): (f64, f64), radius: f64) -> Vec<(f64, f64)> {
    let r = radius.min(w.abs() / 2.0).min(h.abs() / 2.0);
    if r <= 0.0 {
        return vec![(x, y), (x + w, y), (x + w, y + h), (x, y + h)];
    }
    [
        ((x + w - r, y + r), 0.0),
        ((x + w - r, y + h - r), 90.0),
        ((x + r, y + h - r), 180.0),
        ((x + r, y + r), 270.0),
    ]
    .into_iter()
    .flat_map(|(c, start)| round(c, (r, r), start, 90.0))
    .collect()
}

impl Painter {
    fn xy(&self, at: &At, env: &Env<'_>) -> (f64, f64) {
        (env.number(&at.0), env.number(&at.1))
    }

    fn at(&self, at: &At, env: &Env<'_>) -> Px {
        self.fit.px(self.xy(at, env))
    }

    fn all(&self, points: impl IntoIterator<Item = (f64, f64)>) -> Vec<Px> {
        points.into_iter().map(|p| self.fit.px(p)).collect()
    }

    /// Handle *index*, or its points.
    fn grabs(&self, index: usize, h: &Handle, env: &Env<'_>) -> Vec<Grab> {
        let Some(points) = &h.points else {
            return vec![Grab {
                index,
                item: None,
                at: self.at(&h.at, env),
                mark: h.region.is_none().then_some(h.mark),
                outline: h.region.as_ref().map_or_else(Vec::new, |r| self.region(r, env)),
            }];
        };
        let Some(J::Array(rows)) = env.value(&Ref::Control(points.list.clone())) else { return Vec::new() };
        let places = rows.iter().take(MAX_POINT_ROWS).enumerate();
        places
            .filter_map(|(i, row)| {
                let at = self.fit.px(points.place(points.values(row)?));
                Some(Grab { index, item: Some(i), at, mark: Some(h.mark), outline: Vec::new() })
            })
            .collect()
    }

    fn region(&self, r: &Region, env: &Env<'_>) -> Vec<Px> {
        match r {
            Region::Rect { at, size } => self.all(rect(self.xy(at, env), self.xy(size, env), 0.0)),
            Region::Ellipse { center, radius } => {
                self.all(round(self.xy(center, env), self.xy(radius, env), 0.0, 360.0))
            }
            Region::Points(p) => p.iter().map(|p| self.at(p, env)).collect(),
        }
    }

    fn shapes(&mut self, shapes: &[Shape], env: &Env<'_>) {
        for s in shapes {
            if self.shapes >= MAX_SHAPES {
                return;
            }
            if !env.holds(s.style.when.as_ref()) {
                continue;
            }
            self.shapes += 1;
            self.shape(s, env);
        }
    }

    fn path(&mut self, points: Vec<Px>, closed: bool, style: &Style) {
        if points.len() < 2 {
            return;
        }
        let k = self.fit.k as f32;
        let pen = style.stroke.filter(|_| style.width > 0.0).map(|c| Pen {
            ink: ink(style, c),
            width: style.width as f32 * k,
            dash: style.dash.iter().map(|d| *d as f32 * k).collect(),
        });
        let fill = style.fill.filter(|_| closed).map(|c| ink(style, c));
        self.out.push(Drawn::Path { points, closed, fill, pen });
    }

    fn shape(&mut self, s: &Shape, env: &Env<'_>) {
        let style = &s.style;
        let front = ink(style, style.stroke.or(style.fill).unwrap_or(Colour::Text));
        match &s.kind {
            ShapeKind::Line { from, to } => {
                self.path(vec![self.at(from, env), self.at(to, env)], false, style)
            }
            ShapeKind::Polyline { points, closed } => {
                let points = self.line(points, env);
                self.path(points, *closed, style);
            }
            ShapeKind::Area { points, base } => self.area(points, env.number(base), style, env),
            ShapeKind::Rect { at, size, radius } => {
                let points = self.all(rect(self.xy(at, env), self.xy(size, env), *radius));
                self.path(points, true, style);
            }
            ShapeKind::Ellipse { center, radius } => {
                let points = self.all(round(self.xy(center, env), self.xy(radius, env), 0.0, 360.0));
                self.path(points, true, style);
            }
            ShapeKind::Arc { center, radius, start, sweep } => {
                let r = env.number(radius);
                let points =
                    self.all(round(self.xy(center, env), (r, r), env.number(start), env.number(sweep)));
                self.path(points, false, style);
            }
            ShapeKind::Text { at, text, anchor, size } => self.out.push(Drawn::Text {
                at: self.at(at, env),
                text: env.text(text),
                anchor: *anchor,
                size: (*size * self.fit.k) as f32,
                ink: front,
            }),
            ShapeKind::Icon { at, name, size } => self.out.push(Drawn::Icon {
                at: self.at(at, env),
                name: name.clone(),
                size: (*size * self.fit.k) as f32,
                ink: front,
            }),
            ShapeKind::Grid { x, y } => self.grid(*x, *y, style),
            ShapeKind::Each { list, shapes } => {
                if let Some(J::Array(items)) = env.value(list) {
                    for item in &items {
                        self.shapes(shapes, &env.with_item(item));
                    }
                }
            }
        }
    }

    fn grid(&mut self, x: f64, y: f64, style: &Style) {
        let (w, h) = self.size;
        let steps = |step: f64, end: f64| {
            // Lines closer than a unit are a filled box, not a grid.
            let n = if step >= 1.0 { (end / step).ceil() as usize } else { 0 };
            (1..n).map(move |i| i as f64 * step)
        };
        for at in steps(x, w) {
            let points = self.all([(at, 0.0), (at, h)]);
            self.path(points, false, style);
        }
        for at in steps(y, h) {
            let points = self.all([(0.0, at), (w, at)]);
            self.path(points, false, style);
        }
    }

    /// The area between a line and *base*, its outline only along the line.
    fn area(&mut self, points: &Points, base: f64, style: &Style, env: &Env<'_>) {
        let line = self.line(points, env);
        let (Some(first), Some(last)) = (line.first().copied(), line.last().copied()) else { return };
        let floor = self.fit.px((0.0, base)).1;
        let mut around = line.clone();
        around.push((last.0, floor));
        around.push((first.0, floor));
        self.path(around, true, &Style { stroke: None, ..style.clone() });
        if style.stroke.is_some() {
            self.path(line, false, style);
        }
    }

    fn line(&self, points: &Points, env: &Env<'_>) -> Vec<Px> {
        match points {
            Points::List(list) => list.iter().map(|p| self.at(p, env)).collect(),
            Points::Each { list, at } => {
                let Some(J::Array(items)) = env.value(list) else { return Vec::new() };
                reduce(items.iter().map(|item| self.at(at, &env.with_item(item))).collect())
            }
            Points::Data { data, x, y, range } => {
                let Some(J::Array(items)) = env.value(data) else { return Vec::new() };
                let read: Vec<(f64, f64)> = items
                    .iter()
                    .enumerate()
                    .filter_map(|(i, v)| match v.as_array().map(Vec::as_slice) {
                        Some([a, b, ..]) => Some((a.as_f64()?, b.as_f64()?)),
                        _ => Some((i as f64, v.as_f64()?)),
                    })
                    .collect();
                let extent = |of: fn(&(f64, f64)) -> f64| {
                    let all = read.iter().map(of);
                    (all.clone().fold(f64::INFINITY, f64::min), all.fold(f64::NEG_INFINITY, f64::max))
                };
                let (across, up) = (extent(|p| p.0), range.unwrap_or_else(|| extent(|p| p.1)));
                let place = |v: f64, from: (f64, f64), to: (f64, f64)| {
                    // One value everywhere sits in the middle.
                    let share = if from.1 == from.0 { 0.5 } else { (v - from.0) / (from.1 - from.0) };
                    to.0 + share.clamp(0.0, 1.0) * (to.1 - to.0)
                };
                reduce(self.all(read.iter().map(|p| (place(p.0, across, *x), place(p.1, up, *y)))))
            }
        }
    }
}

/// A line with no more points than its width can show: of each pixel column
/// the first, lowest, highest and last, so a peak stays a peak.
fn reduce(line: Vec<Px>) -> Vec<Px> {
    let (Some(a), Some(b)) = (line.first(), line.last()) else { return line };
    let columns = ((b.0 - a.0).abs().ceil() as usize).clamp(1, MAX_POINTS / 4);
    if line.len() <= columns * 4 {
        return line;
    }
    let mut out = Vec::with_capacity(columns * 4);
    for i in 0..columns {
        let part = &line[i * line.len() / columns..(i + 1) * line.len() / columns];
        let by = |a: &usize, b: &usize| part[*a].1.total_cmp(&part[*b].1);
        let (Some(low), Some(high)) = ((0..part.len()).min_by(by), (0..part.len()).max_by(by)) else {
            continue;
        };
        let mut keep = [0, low.min(high), low.max(high), part.len() - 1].to_vec();
        keep.dedup();
        out.extend(keep.into_iter().map(|i| part[i]));
    }
    out
}
