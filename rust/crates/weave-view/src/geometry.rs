// SPDX-License-Identifier: AGPL-3.0-only AND MIT
// (`bezier` follows xyflow's `getBezierPath` as gpui-flow 0.1.0 ports it,
// both MIT; see rust/THIRD_PARTY_NOTICES.md.)

//! Canvas geometry: where nodes, ports and wires are, what a point hits,
//! and the viewport that maps the graph's coordinates to the screen.
//!
//! Wires are drawn in one of two styles ([`WireStyle`]): curves (xyflow's
//! Bézier rule, which straightens short wires and loops backward ones) or
//! orthogonal routes around the node boxes ([`route_orthogonal`], the
//! "subway" router of [`crate::subway`]). A shell paints only what
//! [`Layout::visible`] says is on screen.
//!
//! Plain numbers, no toolkit: a shell paints the rectangles and curves
//! [`Layout`] gives it and routes pointer input through [`Layout::hit`].
//! World coordinates are the document's (a node's `pos` is its top left);
//! screen coordinates are the shell's pixels.

use crate::graph::{GraphModel, NodeView, WireView};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

impl Point {
    pub const fn new(x: f64, y: f64) -> Self {
        Point { x, y }
    }
    fn dist2(self, o: Point) -> f64 {
        (self.x - o.x).powi(2) + (self.y - o.y).powi(2)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub const fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Rect { x, y, w, h }
    }
    pub fn contains(&self, p: Point) -> bool {
        p.x >= self.x && p.x <= self.x + self.w && p.y >= self.y && p.y <= self.y + self.h
    }
    pub fn intersects(&self, o: &Rect) -> bool {
        self.x < o.x + o.w && o.x < self.x + self.w && self.y < o.y + o.h && o.y < self.y + self.h
    }
    pub fn union(&self, o: &Rect) -> Rect {
        let (x, y) = (self.x.min(o.x), self.y.min(o.y));
        Rect::new(x, y, (self.x + self.w).max(o.x + o.w) - x, (self.y + self.h).max(o.y + o.h) - y)
    }
}

/// How far a group's frame stands off its members when its spec has no
/// place of its own.
pub const GROUP_MARGIN: f64 = 12.0;

/// Sizes a node is drawn with when the document holds no size for it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Metrics {
    pub node_width: f64,
    pub header: f64,
    pub port_row: f64,
    pub body_padding: f64,
    pub port_radius: f64,
    /// How near (in screen pixels) a point must be to hit a wire.
    pub wire_slop: f64,
    /// Below the ports, room for a node's form drawn in its body: a field
    /// row, a separator row, a tall row (a Markdown box), and the gap above
    /// the first field (all 0: the form is drawn elsewhere, as an inspector).
    pub field_row: f64,
    pub separator_row: f64,
    pub tall_row: f64,
    pub form_gap: f64,
    /// For a node's least width from its form: the width of one caption
    /// character, and the inset of the form on each side (both 0: no
    /// least width from the form).
    pub form_char: f64,
    pub form_inset: f64,
    /// A sized node spreads its ports over its body; without, they keep
    /// their rows under the header, as for an unsized node (the form
    /// below them).
    pub spread_ports: bool,
    /// The resize grip, Qt's `ResizeHandle` path from the node's bottom
    /// right corner: a quarter arc of `grip_radius` about a centre
    /// `grip_offset` along the diagonal, with legs `grip_extend` long; a
    /// press within `grip_pad` of it takes it.
    pub grip: Grip,
}

/// A resize grip's shape (Qt's `resize_handle_*`), world units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grip {
    pub radius: f64,
    pub offset: f64,
    pub extend: f64,
    pub pad: f64,
}

impl Default for Grip {
    /// Qt's core theme.
    fn default() -> Self {
        Grip { radius: 10.0, offset: -14.0, extend: 0.0, pad: 4.0 }
    }
}

impl Grip {
    /// The arc's centre, from the node's bottom right corner.
    pub fn centre(&self) -> f64 {
        self.offset / std::f64::consts::SQRT_2
    }

    /// Whether *p* (from the node's bottom right corner) is within *pad*
    /// of the grip, or in the corner between it and the node's corner
    /// (Qt's `ResizeHandle._hit_shape`).
    pub fn contains(&self, p: Point, pad: f64) -> bool {
        let (c, r, e) = (self.centre(), self.radius, self.extend);
        let seg = |a: Point, b: Point| {
            let (dx, dy) = (b.x - a.x, b.y - a.y);
            let len = dx * dx + dy * dy;
            let t = if len > 0.0 { (((p.x - a.x) * dx + (p.y - a.y) * dy) / len).clamp(0.0, 1.0) } else { 0.0 };
            ((p.x - a.x - t * dx).powi(2) + (p.y - a.y - t * dy).powi(2)).sqrt()
        };
        let (vx, vy) = (p.x - c, p.y - c);
        let arc = if vx >= 0.0 && vy >= 0.0 { ((vx * vx + vy * vy).sqrt() - r).abs() } else { f64::INFINITY };
        let legs = seg(Point::new(c + r, c - e), Point::new(c + r, c))
            .min(seg(Point::new(c, c + r), Point::new(c - e, c + r)));
        let (lo, hi) = (c.min(pad), c.max(pad));
        let corner = (lo..=hi).contains(&p.x) && (lo..=hi).contains(&p.y);
        arc.min(legs) <= pad || corner
    }
}

impl Default for Metrics {
    fn default() -> Self {
        Metrics {
            node_width: 180.0,
            header: 28.0,
            port_row: 22.0,
            body_padding: 8.0,
            port_radius: 6.0,
            wire_slop: 5.0,
            field_row: 0.0,
            separator_row: 0.0,
            tall_row: 0.0,
            form_gap: 0.0,
            form_char: 0.0,
            form_inset: 0.0,
            spread_ports: true,
            grip: Grip::default(),
        }
    }
}

/// The view's pan and zoom: `screen = world * zoom + pan`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Viewport {
    pub pan: Point,
    pub zoom: f64,
}

impl Default for Viewport {
    fn default() -> Self {
        Viewport { pan: Point::default(), zoom: 1.0 }
    }
}

impl Viewport {
    /// Qt's `zoom_min`, `zoom_max` and `zoom_factor` (`core_theme.py`).
    pub const MIN_ZOOM: f64 = 0.2;
    pub const MAX_ZOOM: f64 = 3.0;
    pub const ZOOM_STEP: f64 = 1.15;

    pub fn to_screen(&self, p: Point) -> Point {
        Point::new(p.x * self.zoom + self.pan.x, p.y * self.zoom + self.pan.y)
    }
    pub fn to_world(&self, p: Point) -> Point {
        Point::new((p.x - self.pan.x) / self.zoom, (p.y - self.pan.y) / self.zoom)
    }
    /// A screen rect (the canvas area) in world coordinates.
    pub fn rect_to_world(&self, r: Rect) -> Rect {
        let o = self.to_world(Point::new(r.x, r.y));
        Rect::new(o.x, o.y, r.w / self.zoom, r.h / self.zoom)
    }
    pub fn rect_to_screen(&self, r: Rect) -> Rect {
        let o = self.to_screen(Point::new(r.x, r.y));
        Rect::new(o.x, o.y, r.w * self.zoom, r.h * self.zoom)
    }
    /// Zoom by *factor* keeping the world point under *anchor* (screen) in place.
    pub fn zoom_at(&mut self, anchor: Point, factor: f64) {
        let world = self.to_world(anchor);
        self.zoom = (self.zoom * factor).clamp(Self::MIN_ZOOM, Self::MAX_ZOOM);
        self.pan = Point::new(anchor.x - world.x * self.zoom, anchor.y - world.y * self.zoom);
    }
    pub fn pan_by(&mut self, dx: f64, dy: f64) {
        self.pan.x += dx;
        self.pan.y += dy;
    }
    /// Fit *bounds* (world) into a *screen* rect with a margin.
    pub fn fit(&mut self, bounds: Rect, screen: Rect, margin: f64) {
        if bounds.w <= 0.0 || bounds.h <= 0.0 {
            return;
        }
        let zx = (screen.w - 2.0 * margin).max(1.0) / bounds.w;
        let zy = (screen.h - 2.0 * margin).max(1.0) / bounds.h;
        self.zoom = zx.min(zy).clamp(Self::MIN_ZOOM, Self::MAX_ZOOM);
        let cx = bounds.x + bounds.w / 2.0;
        let cy = bounds.y + bounds.h / 2.0;
        self.pan = Point::new(
            screen.x + screen.w / 2.0 - cx * self.zoom,
            screen.y + screen.h / 2.0 - cy * self.zoom,
        );
    }
}

/// A port's place on its node.
#[derive(Clone, Debug, PartialEq)]
pub struct PortSpot {
    pub node: String,
    pub name: String,
    pub output: bool,
    pub at: Point,
}

/// A node's box and its ports.
#[derive(Clone, Debug, PartialEq)]
pub struct NodeBox {
    pub uid: String,
    pub rect: Rect,
    pub header: Rect,
    pub ports: Vec<PortSpot>,
    /// Minimized: its ports meet at the header's ends, drawn as one
    /// summary port a side, which takes no wire (Qt's `is_summary_port`).
    pub minimized: bool,
    /// Its ports meet at the header's ends (minimized, or its ports
    /// collapsed): drawn as the summary ports, which take no wire.
    pub summary: bool,
}

/// A wire: a cubic Bézier (from, two controls, to), or an orthogonal
/// route when [`WireCurve::route`] is not empty.
#[derive(Clone, Debug, PartialEq)]
pub struct WireCurve {
    pub wire: WireView,
    pub points: [Point; 4],
    /// The orthogonal route's corners, from the output to the input
    /// (empty: the curve).
    pub route: Vec<Point>,
    /// One end's port has gone (a dynamic node reshaped, a ghost that does
    /// not list it): the document keeps the wire, so the view draws it to
    /// that node's edge, beside its header, to be seen and removed.
    pub dangling: bool,
}

/// How wires are drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WireStyle {
    /// Bézier curves.
    #[default]
    Curve,
    /// Axis-aligned routes around the nodes.
    Orthogonal,
    /// Qt's "Straight": a 20 unit stub out of each port and a line between.
    Straight,
    /// Qt's "Angular": 10 unit stubs, then across, down and across again,
    /// turning half way.
    Angular,
}

impl WireStyle {
    /// Each style, in the order a toggle steps through them.
    pub const ALL: [WireStyle; 4] = [WireStyle::Curve, WireStyle::Straight, WireStyle::Angular, WireStyle::Orthogonal];

    /// Its settings name, as Qt's `connection_type` spells it.
    pub fn name(self) -> &'static str {
        match self {
            WireStyle::Curve => "bezier",
            WireStyle::Straight => "straight",
            WireStyle::Angular => "angular",
            WireStyle::Orthogonal => "routed",
        }
    }

    /// What a menu calls it.
    pub fn label(self) -> &'static str {
        match self {
            WireStyle::Curve => "Bézier",
            WireStyle::Straight => "Straight",
            WireStyle::Angular => "Angular",
            WireStyle::Orthogonal => "Routed",
        }
    }

    pub fn from_name(name: &str) -> Option<WireStyle> {
        WireStyle::ALL.into_iter().find(|s| s.name() == name)
    }

    /// The style after this one.
    pub fn next(self) -> WireStyle {
        let i = WireStyle::ALL.iter().position(|s| *s == self).unwrap_or(0);
        WireStyle::ALL[(i + 1) % WireStyle::ALL.len()]
    }

    /// Whether laying it out is cheap enough to do on every pointer move
    /// (all but the router's).
    pub fn cheap(self) -> bool {
        self != WireStyle::Orthogonal
    }
}

/// Qt's straight trace from an output at *from* to an input at *to*
/// (`TracePathMixin._calculate_path`).
pub fn straight(from: Point, to: Point) -> Vec<Point> {
    vec![from, Point::new(from.x + 20.0, from.y), Point::new(to.x - 20.0, to.y), to]
}

/// Qt's angular trace from an output at *from* to an input at *to*.
pub fn angular(from: Point, to: Point) -> Vec<Point> {
    let (p1, p2) = (Point::new(from.x + 10.0, from.y), Point::new(to.x - 10.0, to.y));
    let mid = (p1.x + p2.x) / 2.0;
    vec![from, p1, Point::new(mid, p1.y), Point::new(mid, p2.y), p2, to]
}

impl WireCurve {
    /// A curve from *from* to *to*.
    pub fn curve(wire: WireView, from: Point, to: Point) -> WireCurve {
        WireCurve { wire, points: curve(from, to), route: Vec::new(), dangling: false }
    }

    pub fn at(&self, t: f64) -> Point {
        let [p0, p1, p2, p3] = self.points;
        let u = 1.0 - t;
        let (a, b, c, d) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
        Point::new(a * p0.x + b * p1.x + c * p2.x + d * p3.x, a * p0.y + b * p1.y + c * p2.y + d * p3.y)
    }
    /// The wire as a polyline (what a painter strokes): the route's
    /// corners, or the curve in *n* segments.
    pub fn polyline(&self, n: usize) -> Vec<Point> {
        if !self.route.is_empty() {
            return self.route.clone();
        }
        (0..=n).map(|i| self.at(i as f64 / n as f64)).collect()
    }

    /// Where a label sits: the curve's middle, or the route's middle corner.
    pub fn middle(&self) -> Point {
        if self.route.is_empty() {
            self.at(0.5)
        } else {
            self.route[self.route.len() / 2]
        }
    }
}

/// How far xyflow bends a backward wire (its default curvature).
pub const CURVATURE: f64 = 0.25;

/// The curve from an output's spot to an input's: [`bezier`] at
/// [`CURVATURE`].
pub fn curve(from: Point, to: Point) -> [Point; 4] {
    bezier(from, to, CURVATURE)
}

/// xyflow's Bézier from an output on a node's right edge to an input on a
/// left edge: each control sits half the horizontal distance out, and a
/// wire running backward bends out by `curvature * 25 * sqrt(distance)`
/// instead, so it loops around rather than doubling back on itself.
pub fn bezier(from: Point, to: Point, curvature: f64) -> [Point; 4] {
    let offset = |d: f64| if d >= 0.0 { 0.5 * d } else { curvature * 25.0 * (-d).sqrt() };
    let d = to.x - from.x;
    [from, Point::new(from.x + offset(d), from.y), Point::new(to.x - offset(d), to.y), to]
}

/// Orthogonal routes for *wires* (output spot, input spot, the indices of
/// their nodes in *boxes*) around *boxes*, by [`crate::subway`]'s router:
/// one polyline of corners per wire, in order.
pub fn route_orthogonal(boxes: &[Rect], wires: &[(Point, Point, Option<usize>, Option<usize>)]) -> Vec<Vec<Point>> {
    use crate::subway;
    let p = |q: Point| subway::Point::new(q.x as f32, q.y as f32);
    let rects: Vec<subway::Rect> = boxes
        .iter()
        .map(|r| subway::Rect {
            origin: subway::Point::new(r.x as f32, r.y as f32),
            size: subway::Size { width: r.w as f32, height: r.h as f32 },
        })
        .collect();
    let conns: Vec<subway::SubwayConnection> = wires
        .iter()
        .map(|(a, b, sa, sb)| subway::SubwayConnection { start: p(*a), end: p(*b), start_obstacle: *sa, end_obstacle: *sb })
        .collect();
    subway::compute_subway_routes(&rects, &conns, &subway::SubwayOptions::default())
        .into_iter()
        .map(|route| route.into_iter().map(|q| Point::new(f64::from(q.x), f64::from(q.y))).collect())
        .collect()
}

/// What is on screen: indices into [`Layout::boxes`] and [`Layout::wires`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Visible {
    pub boxes: Vec<usize>,
    pub wires: Vec<usize>,
    pub groups: Vec<usize>,
}

/// What a point is over.
#[derive(Clone, Debug, PartialEq)]
pub enum Hit {
    Port {
        node: String,
        name: String,
        output: bool,
    },
    /// A node's header (drag to move) or body.
    Node {
        uid: String,
        header: bool,
    },
    Wire(WireView),
    Group(String),
    Empty,
}

/// The graph laid out: boxes in paint order (the last is on top), wires.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout {
    pub boxes: Vec<NodeBox>,
    pub wires: Vec<WireCurve>,
    /// Each group's frame (uid, rect).
    pub groups: Vec<(String, Rect)>,
}

/// How tall a form row is drawn in a node's body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowSize {
    Field,
    Separator,
    /// A Markdown editor or view: [`Metrics::tall_row`].
    Tall,
}

impl Metrics {
    /// The height of one row of *size*.
    pub fn row_height(&self, size: RowSize) -> f64 {
        match size {
            RowSize::Field => self.field_row,
            RowSize::Separator => self.separator_row,
            RowSize::Tall => self.tall_row.max(self.field_row),
        }
    }

    /// The height a form of *rows* takes in a node's body: nothing without
    /// a field row.
    pub fn form_height(&self, rows: impl IntoIterator<Item = RowSize>) -> f64 {
        if self.field_row <= 0.0 {
            return 0.0;
        }
        let h: f64 = rows.into_iter().map(|r| self.row_height(r)).sum();
        if h > 0.0 { h + self.form_gap } else { 0.0 }
    }
}

/// The box a node is drawn in.
pub fn node_box(node: &NodeView, m: &Metrics) -> NodeBox {
    let rows = node.inputs.len().max(node.outputs.len()) as f64;
    let summary = node.minimized || node.ports_collapsed;
    // Collapsed ports give up their rows (Qt's `_port_area_extent`).
    let port_area = if node.ports_collapsed { 0.0 } else { rows * m.port_row };
    let (w, h) = match (node.size, node.minimized) {
        (_, true) => (node.size.map_or(m.node_width, |s| s.0), m.header),
        (Some((w, h)), false) => {
            let folded = if node.ports_collapsed { rows * m.port_row } else { 0.0 };
            // Ports kept in rows under the header take their room above the
            // form, so a saved size (Qt's, with smaller rows) never lets the
            // form run past the node's bottom.
            let ports = if m.spread_ports { 0.0 } else { port_area };
            let least = m.header + ports + 2.0 * m.body_padding + node.form_height;
            (w.max(node.form_width), (h - folded).max(least).max(m.header))
        }
        (None, false) => (
            m.node_width.max(node.form_width),
            m.header + port_area + 2.0 * m.body_padding + node.form_height,
        ),
    };
    let rect = Rect::new(node.pos.0, node.pos.1, w, h);
    let header = Rect::new(rect.x, rect.y, w, m.header);
    let spot = |i: usize, n: usize, output: bool| {
        let y = if summary {
            // Minimized: every port of a side meets at the header's middle.
            rect.y + m.header / 2.0
        } else if node.size.is_some() && n > 0 && m.spread_ports {
            // A sized node spreads its ports over its body.
            let body = (h - m.header).max(m.port_row * n as f64);
            rect.y + m.header + body * (i as f64 + 0.5) / n as f64
        } else {
            rect.y + m.header + m.body_padding + m.port_row * (i as f64 + 0.5)
        };
        Point::new(if output { rect.x + w } else { rect.x }, y)
    };
    let mut ports = Vec::new();
    for (i, p) in node.inputs.iter().enumerate() {
        ports.push(PortSpot {
            node: node.uid.clone(),
            name: p.name.clone(),
            output: false,
            at: spot(i, node.inputs.len(), false),
        });
    }
    for (i, p) in node.outputs.iter().enumerate() {
        ports.push(PortSpot {
            node: node.uid.clone(),
            name: p.name.clone(),
            output: true,
            at: spot(i, node.outputs.len(), true),
        });
    }
    NodeBox { uid: node.uid.clone(), rect, header, ports, minimized: node.minimized, summary }
}

impl Layout {
    pub fn of(graph: &GraphModel, m: &Metrics) -> Layout {
        Layout::styled(graph, m, WireStyle::Curve)
    }

    /// The graph laid out with wires in *style*.
    pub fn styled(graph: &GraphModel, m: &Metrics, style: WireStyle) -> Layout {
        let boxes: Vec<NodeBox> = graph.ordered().map(|n| node_box(n, m)).collect();
        let find = |uid: &str, name: &str, output: bool| {
            boxes
                .iter()
                .find(|b| b.uid == uid)
                .and_then(|b| b.ports.iter().find(|p| p.name == name && p.output == output))
                .map(|p| p.at)
        };
        // Where a wire whose port has gone ends: the node's edge (right for
        // an output, left for an input) beside its header.
        let stub = |uid: &str, output: bool| {
            boxes.iter().find(|b| b.uid == uid).map(|b| {
                Point::new(if output { b.rect.x + b.rect.w } else { b.rect.x }, b.header.y + b.header.h / 2.0)
            })
        };
        let mut wires: Vec<WireCurve> = graph
            .wires
            .iter()
            .filter_map(|w| {
                let (from, to) = (find(&w.src, &w.output, true), find(&w.dst, &w.input, false));
                let dangling = from.is_none() || to.is_none();
                let from = from.or_else(|| stub(&w.src, true))?;
                let to = to.or_else(|| stub(&w.dst, false))?;
                let mut c = WireCurve::curve(w.clone(), from, to);
                c.dangling = dangling;
                Some(c)
            })
            .collect();
        if matches!(style, WireStyle::Straight | WireStyle::Angular) {
            for w in wires.iter_mut() {
                let (from, to) = (w.points[0], w.points[3]);
                w.route = if style == WireStyle::Straight { straight(from, to) } else { angular(from, to) };
            }
        }
        if style == WireStyle::Orthogonal && !wires.is_empty() {
            let index = |uid: &str| boxes.iter().position(|b| b.uid == uid);
            let rects: Vec<Rect> = boxes.iter().map(|b| b.rect).collect();
            let ends: Vec<_> = wires
                .iter()
                .map(|w| (w.points[0], w.points[3], index(&w.wire.src), index(&w.wire.dst)))
                .collect();
            for (w, route) in wires.iter_mut().zip(route_orthogonal(&rects, &ends)) {
                w.route = route;
            }
        }
        let groups = graph
            .groups
            .iter()
            .filter_map(|g| {
                let uid = g["uuid"].as_str()?.to_string();
                let placed = || {
                    let (x, y) = (g["pos"][0].as_f64()?, g["pos"][1].as_f64()?);
                    let (w, h) = (g["size"][0].as_f64()?, g["size"][1].as_f64()?);
                    Some(Rect::new(x, y, w, h))
                };
                // A spec without a place (one a native host made): round
                // its members as they are drawn.
                let around = || {
                    let members = g["members"].as_array()?;
                    let r = boxes
                        .iter()
                        .filter(|b| members.iter().any(|m| m.as_str() == Some(b.uid.as_str())))
                        .map(|b| b.rect)
                        .reduce(|a, b| a.union(&b))?;
                    Some(Rect::new(r.x - GROUP_MARGIN, r.y - GROUP_MARGIN, r.w + 2.0 * GROUP_MARGIN, r.h + 2.0 * GROUP_MARGIN))
                };
                Some((uid, placed().or_else(around)?))
            })
            .collect();
        Layout { boxes, wires, groups }
    }

    /// What lies within *view* (a world rect, the screen through the
    /// viewport) grown by *margin* world units: what a shell paints. A
    /// wire is on screen when its bounds are.
    pub fn visible(&self, view: Rect, margin: f64) -> Visible {
        let v = Rect::new(view.x - margin, view.y - margin, view.w + 2.0 * margin, view.h + 2.0 * margin);
        let bounds = |pts: &[Point]| {
            let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
            for p in pts {
                x0 = x0.min(p.x);
                y0 = y0.min(p.y);
                x1 = x1.max(p.x);
                y1 = y1.max(p.y);
            }
            Rect::new(x0, y0, (x1 - x0).max(1.0), (y1 - y0).max(1.0))
        };
        Visible {
            boxes: (0..self.boxes.len()).filter(|&i| self.boxes[i].rect.intersects(&v)).collect(),
            wires: (0..self.wires.len())
                .filter(|&i| {
                    let w = &self.wires[i];
                    let pts: &[Point] = if w.route.is_empty() { &w.points } else { &w.route };
                    bounds(pts).intersects(&v)
                })
                .collect(),
            groups: (0..self.groups.len()).filter(|&i| self.groups[i].1.intersects(&v)).collect(),
        }
    }

    /// The bounds of everything drawn (world).
    pub fn bounds(&self) -> Option<Rect> {
        self.boxes.iter().map(|b| b.rect).chain(self.groups.iter().map(|g| g.1)).reduce(|a, b| a.union(&b))
    }

    /// What the world point *p* is over, at *zoom* (slop is in screen pixels).
    pub fn hit(&self, p: Point, zoom: f64, m: &Metrics) -> Hit {
        let port_r2 = (m.port_radius.max(m.port_radius / zoom)).powi(2);
        // Summary ports (a minimized node's, or one with its ports
        // collapsed) take no wire: a press there is on the node.
        for b in self.boxes.iter().rev().filter(|b| !b.summary) {
            if let Some(port) = b.ports.iter().find(|s| s.at.dist2(p) <= port_r2) {
                return Hit::Port { node: port.node.clone(), name: port.name.clone(), output: port.output };
            }
        }
        if let Some(b) = self.boxes.iter().rev().find(|b| b.rect.contains(p)) {
            return Hit::Node { uid: b.uid.clone(), header: b.header.contains(p) };
        }
        let slop2 = (m.wire_slop / zoom).powi(2);
        for w in self.wires.iter().rev() {
            let line = w.polyline(24);
            if line.windows(2).any(|s| segment_dist2(p, s[0], s[1]) <= slop2) {
                return Hit::Wire(w.wire.clone());
            }
        }
        if let Some((uid, _)) = self.groups.iter().rev().find(|g| g.1.contains(p)) {
            return Hit::Group(uid.clone());
        }
        Hit::Empty
    }

    /// The nodes a rubber band (world rect) touches.
    pub fn select(&self, band: Rect) -> Vec<String> {
        self.boxes.iter().filter(|b| b.rect.intersects(&band)).map(|b| b.uid.clone()).collect()
    }

    pub fn node(&self, uid: &str) -> Option<&NodeBox> {
        self.boxes.iter().find(|b| b.uid == uid)
    }
}

fn segment_dist2(p: Point, a: Point, b: Point) -> f64 {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let len2 = dx * dx + dy * dy;
    let t = if len2 == 0.0 { 0.0 } else { (((p.x - a.x) * dx + (p.y - a.y) * dy) / len2).clamp(0.0, 1.0) };
    p.dist2(Point::new(a.x + t * dx, a.y + t * dy))
}
