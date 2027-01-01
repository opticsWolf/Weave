// SPDX-License-Identifier: AGPL-3.0-only AND MIT
// (`bezier` began as xyflow's `getBezierPath` as gpui-flow 0.1.0 ports it,
// both MIT; see THIRD_PARTY_NOTICES.md.)

//! Canvas geometry: where nodes, ports and wires are, what a point hits,
//! and the viewport that maps the graph's coordinates to the screen.
//!
//! Wires are drawn in one of two styles ([`WireStyle`]): curves (xyflow's
//! Bézier rule with longer ends, which loops backward wires around) or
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
/// A field row of a node: a control, 24 high, and the room round it, so two
/// controls are 10 apart. The other rows are measured beside it.
pub const FIELD_ROW: f64 = 34.0;
/// A row one types in (a number, a line of text, a path): its pale box makes
/// the same gap look wider than between two drop-downs, so it is less high.
pub const TYPED_ROW: f64 = 32.0;
/// A row of text alone (a status, a check box): a line has room of its own,
/// so it needs less round it to look as far from its neighbours.
pub const TEXT_ROW: f64 = 22.0;
/// The height each further line adds to a multi-line [`TEXT_ROW`].
pub const TEXT_LINE: f64 = 16.0;
/// The line a tall control's label takes when it stands above it.
pub const LABEL_LINE: f64 = 20.0;
/// A heading row: bold text followed by a line, taking the place of a
/// separator. It has more room above the text than below.
pub const HEADING_ROW: f64 = 30.0;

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
    /// row, a row of text, each further line of a multi-line display, a
    /// heading row, a separator row, a tall row (a Markdown box), and the gap above
    /// the first field (all 0: the form is drawn elsewhere, as an inspector).
    pub field_row: f64,
    pub text_row: f64,
    pub text_line: f64,
    pub heading_row: f64,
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
            let t =
                if len > 0.0 { (((p.x - a.x) * dx + (p.y - a.y) * dy) / len).clamp(0.0, 1.0) } else { 0.0 };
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
            text_row: 0.0,
            text_line: 0.0,
            heading_row: 0.0,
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
    /// A group member drawn as a pane of group *uid*: `rect` is the pane,
    /// `header` its caption (no height without captions), and it has no
    /// ports of its own (the group's alias ports stand for them).
    pub pane: Option<String>,
    /// A group's own box (`uid` is the group's): its index in
    /// [`Layout::group_boxes`]. Its ports are its members' exposed ports.
    pub group: Option<usize>,
}

/// How far a group's inner outline sits inside its edge (world units).
pub const GROUP_OUTLINE_GAP: f64 = 3.0;

/// A group drawn as one node over its members' panes.
#[derive(Clone, Debug, PartialEq)]
pub struct GroupBox {
    pub uid: String,
    pub title: String,
    pub color: Option<i64>,
    /// Its members, in the spec's order; the first is the lead, whose place
    /// less its offset is the group's.
    pub members: Vec<String>,
    pub rect: Rect,
    pub header: Rect,
    /// What each alias port is called ("Member · port" unless renamed), in
    /// the order of the group box's ports.
    pub labels: Vec<String>,
    /// Each member's pane, by member (none when minimized).
    pub panes: Vec<(String, Rect)>,
    pub gutters: Vec<crate::group::Gutter>,
    /// The size it takes with every split its own way, each pane at its
    /// least (a new group's, one whose spec has no size).
    pub natural: (f64, f64),
    pub minimized: bool,
    /// Its port rows folded into the header (the minimize cycle's middle).
    pub ports_collapsed: bool,
    pub captions: bool,
    pub spec: crate::group::GroupSpec,
    /// Each pane's least (w, h), by member.
    pub leaves: Vec<(String, (f64, f64))>,
    /// What the box adds round its body: (across, down).
    pub chrome: (f64, f64),
    /// The narrowest it goes: its panes all stacked.
    pub least_width: f64,
}

impl GroupBox {
    /// The least size it resizes to at width *w*: no narrower than
    /// [`least_width`](Self::least_width), and as tall as its panes need
    /// there, each split standing whichever way takes the least height
    /// (Weave's restacking splitter).
    pub fn least_at(&self, w: f64) -> (f64, f64) {
        let w = w.max(self.least_width);
        if self.minimized {
            return (w, self.header.h);
        }
        let leaf = |u: &str| self.leaves.iter().find(|l| l.0 == u).map_or((0.0, 0.0), |l| l.1);
        let body =
            crate::group::height(&self.spec.layout, w - self.chrome.0, &leaf, crate::group::Fit::Least);
        (w, self.chrome.1 + body)
    }

    /// The handle under world point *p* (*slack* more round it), by index.
    pub fn gutter_at(&self, p: Point, slack: f64) -> Option<usize> {
        if self.minimized {
            return None;
        }
        self.gutters.iter().position(|g| {
            let r = g.rect;
            p.x >= r.x - slack && p.x <= r.x + r.w + slack && p.y >= r.y - slack && p.y <= r.y + r.h + slack
        })
    }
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
    pub const ALL: [WireStyle; 4] =
        [WireStyle::Curve, WireStyle::Straight, WireStyle::Angular, WireStyle::Orthogonal];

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
        if self.route.is_empty() { self.at(0.5) } else { self.route[self.route.len() / 2] }
    }
}

/// How far a backward wire bends out (xyflow's own is 0.25).
pub const CURVATURE: f64 = 0.35;

/// How far each end of a forward wire runs out level before it turns, as a
/// share of the distance across (xyflow's own is 0.5).
pub const REACH: f64 = 0.7;

/// The least an end runs out, world units, however steep the wire (but never
/// more than half its length).
pub const MIN_REACH: f64 = 40.0;

/// The segments a curve is painted and hit in.
pub const CURVE_STEPS: usize = 48;

/// The curve from an output's spot to an input's: [`bezier`] at
/// [`CURVATURE`].
pub fn curve(from: Point, to: Point) -> [Point; 4] {
    bezier(from, to, CURVATURE)
}

/// xyflow's Bézier from an output on a node's right edge to an input on a
/// left edge, with longer ends: each control sits [`REACH`] of the
/// horizontal distance out, and a wire running backward bends out by
/// `curvature * 25 * sqrt(distance)` instead, so it loops around rather than
/// doubling back on itself. Either way an end runs out [`MIN_REACH`], so a
/// steep wire still leaves and arrives level.
pub fn bezier(from: Point, to: Point, curvature: f64) -> [Point; 4] {
    let d = to.x - from.x;
    let least = MIN_REACH.min(0.5 * d.hypot(to.y - from.y));
    let offset = if d >= 0.0 { REACH * d } else { curvature * 25.0 * (-d).sqrt() }.max(least);
    [from, Point::new(from.x + offset, from.y), Point::new(to.x - offset, to.y), to]
}

/// Orthogonal routes for *wires* (output spot, input spot, the indices of
/// their nodes in *boxes*) around *boxes*, by [`crate::subway`]'s router:
/// one polyline of corners per wire, in order.
pub fn route_orthogonal(
    boxes: &[Rect],
    wires: &[(Point, Point, Option<usize>, Option<usize>)],
) -> Vec<Vec<Point>> {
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
        .map(|(a, b, sa, sb)| subway::SubwayConnection {
            start: p(*a),
            end: p(*b),
            start_obstacle: *sa,
            end_obstacle: *sb,
        })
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
    /// Each group's frame (uid, rect): a group drawn as a node is not one.
    pub groups: Vec<(String, Rect)>,
    /// The groups drawn as nodes ([`NodeBox::group`] indexes this).
    pub group_boxes: Vec<GroupBox>,
}

/// How tall a form row is drawn in a node's body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowSize {
    Field,
    /// A number, a line of text or a path: [`TYPED_ROW`], in the scale of
    /// [`Metrics::field_row`].
    Typed,
    /// A line of text without a control's box: [`Metrics::text_row`].
    Text,
    /// A heading: bold text followed by a line; [`Metrics::heading_row`].
    Heading,
    /// A plain display of *n* lines (1 to 4): [`Metrics::text_row`] plus
    /// [`Metrics::text_line`] for each line after the first.
    Lines(u32),
    Separator,
    /// A Markdown editor or view: [`Metrics::tall_row`].
    Tall,
    /// A tall row with its label on a line of its own above it.
    TallLabelled,
}

impl RowSize {
    /// Whether the row takes a share of a node's spare height.
    pub fn is_tall(self) -> bool {
        matches!(self, RowSize::Tall | RowSize::TallLabelled)
    }
}

impl Metrics {
    /// The height of one row of *size*.
    pub fn row_height(&self, size: RowSize) -> f64 {
        match size {
            RowSize::Field => self.field_row,
            RowSize::Typed => self.field_row * TYPED_ROW / FIELD_ROW,
            RowSize::Text => self.text_row,
            RowSize::Heading => self.heading_row,
            RowSize::Lines(n) => self.text_row + self.text_line * f64::from(n.saturating_sub(1)),
            RowSize::Separator => self.separator_row,
            RowSize::Tall => self.tall_row.max(self.field_row),
            RowSize::TallLabelled => {
                self.tall_row.max(self.field_row) + LABEL_LINE * self.field_row / FIELD_ROW
            }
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

/// The room kept between an input's label and an output's on one node row
/// (Qt's `PORT_LABEL_GAP`), and how far either label stands off its node's
/// edge.
pub const PORT_LABEL_GAP: f64 = 40.0;
/// How far a port's label stands off its node's edge (Qt's label inset).
pub const PORT_LABEL_INSET: f64 = 15.0;
/// The room a node's header keeps right of its title for the state slider,
/// the minimize button and the paddings round them, so a title is not elided
/// to nothing on a narrow node.
pub const HEADER_ACTIONS_ROOM: f64 = 96.0;
/// The widest a node grows to show its title and port labels: a very long
/// port name widens its node, but never into an unreadable slab.
pub const PORT_LABEL_MAX_WIDTH: f64 = 360.0;

/// A port's label as a shell draws it beside its node: `name (type)`, or just
/// `name` when *type_label* is empty.
pub fn port_label(name: &str, type_label: &str) -> String {
    if type_label.is_empty() { name.to_string() } else { format!("{name} ({type_label})") }
}

/// The least width a node needs to show its own labels when a caption
/// character is *ch* wide: its title beside the header's controls, and its
/// widest input label beside its widest output one with [`PORT_LABEL_GAP`]
/// between them and [`PORT_LABEL_INSET`] at each edge. Folded ports count
/// too, so a node keeps its width through its minimize steps. Capped at
/// [`PORT_LABEL_MAX_WIDTH`], and zero without a character width (a shell that
/// draws no labels from the form).
pub fn labels_least_width(node: &NodeView, ch: f64) -> f64 {
    if ch <= 0.0 {
        return 0.0;
    }
    let chars = |ports: &[crate::graph::PortView]| {
        ports.iter().map(|p| port_label(&p.name, &p.type_label).chars().count() as f64).fold(0.0, f64::max)
    };
    let title = node.title.chars().count() as f64 * ch + HEADER_ACTIONS_ROOM;
    let ports = if node.inputs.is_empty() || node.outputs.is_empty() {
        0.0
    } else {
        chars(&node.inputs) * ch + PORT_LABEL_GAP + chars(&node.outputs) * ch + 2.0 * PORT_LABEL_INSET
    };
    title.max(ports).min(PORT_LABEL_MAX_WIDTH)
}

/// The box a node is drawn in.
pub fn node_box(node: &NodeView, m: &Metrics) -> NodeBox {
    let rows = node.inputs.len().max(node.outputs.len()) as f64;
    let summary = node.minimized || node.ports_collapsed;
    // Collapsed ports give up their rows (Qt's `_port_area_extent`).
    let port_area = if node.ports_collapsed { 0.0 } else { rows * m.port_row };
    // The same width full, with folded ports and minimized.
    let w = node.size.map_or(m.node_width, |s| s.0).max(node.form_width);
    let h = match (node.size, node.minimized) {
        (_, true) => m.header,
        (Some((_, h)), false) => {
            let folded = if node.ports_collapsed { rows * m.port_row } else { 0.0 };
            // Ports kept in rows under the header take their room above the
            // form, so a saved size (Qt's, with smaller rows) never lets the
            // form run past the node's bottom.
            let ports = if m.spread_ports { 0.0 } else { port_area };
            let least = m.header + ports + 2.0 * m.body_padding + node.form_height;
            (h - folded).max(least).max(m.header)
        }
        (None, false) => m.header + port_area + 2.0 * m.body_padding + node.form_height,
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
    NodeBox {
        uid: node.uid.clone(),
        rect,
        header,
        ports,
        minimized: node.minimized,
        summary,
        pane: None,
        group: None,
    }
}

/// The least width of a member's pane.
pub const PANE_MIN_WIDTH: f64 = 120.0;

/// Group *spec* laid out as one node over its members' panes, the members
/// as *graph* holds them, with its alias ports (each a member's port):
/// `None` when one of them is not there.
pub fn group_box(
    spec: &crate::group::GroupSpec,
    graph: &GraphModel,
    m: &Metrics,
) -> Option<(GroupBox, Vec<PortSpot>)> {
    use crate::group::{Fit, height, least_width, natural, place};
    let lead = graph.nodes.get(spec.members.first()?)?;
    if spec.members.iter().any(|u| !graph.nodes.contains_key(u)) {
        return None;
    }
    let (ox, oy) = spec.offset(&lead.uid).unwrap_or((lead.pos.0 - spec.pos.0, lead.pos.1 - spec.pos.1));
    let (x, y) = (lead.pos.0 - ox, lead.pos.1 - oy);
    let caption = if spec.captions { m.header } else { 0.0 };
    let leaf = |u: &str| {
        let n = &graph.nodes[u];
        (n.form_width.max(PANE_MIN_WIDTH), caption + 2.0 * m.body_padding + n.form_height)
    };
    let (ins, outs) = (spec.side(false), spec.side(true));
    // Ports collapsed (the minimize cycle's middle stage): no port rows,
    // the ports meet at the header's ends.
    let folded = spec.minimized || spec.ports_collapsed;
    let rows = if spec.ports_collapsed { 0.0 } else { ins.len().max(outs.len()) as f64 };
    let ports_h = if rows > 0.0 { m.body_padding + rows * m.port_row } else { 0.0 };
    // Panes with a line round them (captions on) sit as far inside the
    // group's inner outline as that sits inside its edge; without, the
    // body's padding.
    let pad = if spec.captions { 2.0 * GROUP_OUTLINE_GAP } else { m.body_padding };
    let chrome = (2.0 * pad, m.header + ports_h + 2.0 * pad);
    let body = natural(&spec.layout, &leaf);
    let natural_size = ((body.0 + chrome.0).max(m.node_width), chrome.1 + body.1);
    // The body adapts to the room it has (Weave's restacking splitters):
    // a group resized narrower than its panes stand side by side stacks
    // them, one too short for them stacked lays them side by side. It goes
    // as narrow as one column of them, and as short as they then allow.
    let least_width = (least_width(&spec.layout, &leaf) + chrome.0).max(m.node_width);
    let w = if spec.size.0 > 0.0 { spec.size.0.max(least_width) } else { natural_size.0 };
    let h = if spec.minimized {
        m.header
    } else {
        let at = |fit| chrome.1 + height(&spec.layout, w - chrome.0, &leaf, fit);
        if spec.size.1 > 0.0 { spec.size.1.max(at(Fit::Least)) } else { at(Fit::Preferred) }
    };
    let rect = Rect::new(x, y, w, h);
    let header = Rect::new(x, y, w, m.header);
    let title_of = |u: &str| graph.nodes.get(u).map_or(u.to_string(), |n| n.title.clone());
    let (mut ports, mut labels) = (Vec::new(), Vec::new());
    for (side, output) in [(&ins, false), (&outs, true)] {
        for (i, e) in side.iter().enumerate() {
            let py = if folded {
                y + m.header / 2.0
            } else {
                y + m.header + m.body_padding + m.port_row * (i as f64 + 0.5)
            };
            ports.push(PortSpot {
                node: e.member.clone(),
                name: e.port.clone(),
                output,
                at: Point::new(if output { x + w } else { x }, py),
            });
            labels.push(e.label.clone().unwrap_or_else(|| format!("{} · {}", title_of(&e.member), e.port)));
        }
    }
    let (mut panes, mut gutters) = (Vec::new(), Vec::new());
    if !spec.minimized {
        let top = y + m.header + ports_h + pad;
        let inner = Rect::new(x + pad, top, w - 2.0 * pad, (y + h - pad - top).max(0.0));
        // Restacked splits turn back only with room to spare: what stood
        // restacked last time is read, what stands so now is kept.
        let before = graph.restacked.borrow().clone();
        let held = |path: &[usize]| before.contains(&(spec.uid.clone(), path.to_vec()));
        place(&spec.layout, inner, &leaf, &held, &mut Vec::new(), &mut panes, &mut gutters);
        let mut memory = graph.restacked.borrow_mut();
        memory.retain(|(g, _)| *g != spec.uid);
        memory.extend(gutters.iter().filter(|g| g.restacked).map(|g| (spec.uid.clone(), g.path.clone())));
    }
    Some((
        GroupBox {
            uid: spec.uid.clone(),
            title: spec.title.clone(),
            color: spec.color,
            members: spec.members.clone(),
            rect,
            header,
            labels,
            panes,
            gutters,
            natural: natural_size,
            minimized: spec.minimized,
            ports_collapsed: spec.ports_collapsed,
            captions: spec.captions,
            spec: spec.clone(),
            leaves: spec.members.iter().map(|u| (u.clone(), leaf(u))).collect(),
            chrome,
            least_width,
        },
        ports,
    ))
}

impl Layout {
    pub fn of(graph: &GraphModel, m: &Metrics) -> Layout {
        Layout::styled(graph, m, WireStyle::Curve)
    }

    /// The graph laid out with wires in *style*.
    pub fn styled(graph: &GraphModel, m: &Metrics, style: WireStyle) -> Layout {
        // Groups with a layout are drawn as nodes over their members'
        // panes; the rest (a native host's bare record) as frames.
        let mut group_boxes: Vec<(GroupBox, Vec<PortSpot>)> = graph
            .groups
            .iter()
            .filter_map(crate::group::GroupSpec::parse)
            .filter_map(|s| group_box(&s, graph, m))
            .collect();
        // A node is in one group's panes at most (the first that has it).
        let mut taken: std::collections::HashSet<String> = std::collections::HashSet::new();
        group_boxes.retain(|(g, _)| {
            let free = g.members.iter().all(|u| !taken.contains(u));
            if free {
                taken.extend(g.members.iter().cloned());
            }
            free
        });
        let mut owner: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        for (i, (g, _)) in group_boxes.iter().enumerate() {
            for u in &g.members {
                owner.insert(u.clone(), i);
            }
        }
        let mut boxes: Vec<NodeBox> = Vec::new();
        let mut placed = vec![false; group_boxes.len()];
        for n in graph.painted() {
            let Some(&gi) = owner.get(n.uid.as_str()) else {
                boxes.push(node_box(n, m));
                continue;
            };
            // The group's box where its first member comes in paint
            // order, its panes on it.
            if std::mem::replace(&mut placed[gi], true) {
                continue;
            }
            let (g, ports) = &group_boxes[gi];
            boxes.push(NodeBox {
                uid: g.uid.clone(),
                rect: g.rect,
                header: g.header,
                ports: ports.clone(),
                minimized: g.minimized,
                summary: g.minimized || g.ports_collapsed,
                pane: None,
                group: Some(gi),
            });
            for (u, r) in &g.panes {
                let caption = if g.captions { m.header.min(r.h) } else { 0.0 };
                boxes.push(NodeBox {
                    uid: u.clone(),
                    rect: *r,
                    header: Rect::new(r.x, r.y, r.w, caption),
                    ports: Vec::new(),
                    minimized: false,
                    summary: false,
                    pane: Some(g.uid.clone()),
                    group: None,
                });
            }
        }
        let group_boxes: Vec<GroupBox> = group_boxes.into_iter().map(|(g, _)| g).collect();
        // The box a node's wires end on: its own, or its group's.
        let outer = |uid: &str| match owner.get(uid) {
            Some(&gi) => boxes.iter().position(|b| b.group == Some(gi)),
            None => boxes.iter().position(|b| b.uid == uid && b.pane.is_none()),
        };
        let find = |uid: &str, name: &str, output: bool| {
            boxes[outer(uid)?]
                .ports
                .iter()
                .find(|p| p.node == uid && p.name == name && p.output == output)
                .map(|p| p.at)
        };
        // Where a wire whose port has gone ends: the node's edge (right for
        // an output, left for an input) beside its header; a group's
        // hidden port's, its group's.
        let stub = |uid: &str, output: bool| {
            outer(uid).map(|i| {
                let b = &boxes[i];
                Point::new(if output { b.rect.x + b.rect.w } else { b.rect.x }, b.header.y + b.header.h / 2.0)
            })
        };
        let mut wires: Vec<WireCurve> = graph
            .wires
            .iter()
            .filter_map(|w| {
                // A wire between two members of one group is inside it.
                if let (Some(a), Some(b)) = (owner.get(w.src.as_str()), owner.get(w.dst.as_str()))
                    && a == b
                {
                    return None;
                }
                let (from, to) = (find(&w.src, &w.output, true), find(&w.dst, &w.input, false));
                // A minimized group's ports meet at its header: not gone.
                let folded = |u: &str| owner.get(u).is_some_and(|&gi| group_boxes[gi].minimized);
                let dangling = (from.is_none() && !folded(&w.src)) || (to.is_none() && !folded(&w.dst));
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
            // A group's panes lie inside its box: the box is the obstacle.
            let solid: Vec<usize> = (0..boxes.len()).filter(|&i| boxes[i].pane.is_none()).collect();
            let index = |uid: &str| outer(uid).and_then(|i| solid.iter().position(|&s| s == i));
            let rects: Vec<Rect> = solid.iter().map(|&i| boxes[i].rect).collect();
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
                if group_boxes.iter().any(|b| b.uid == uid) {
                    return None;
                }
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
                    Some(Rect::new(
                        r.x - GROUP_MARGIN,
                        r.y - GROUP_MARGIN,
                        r.w + 2.0 * GROUP_MARGIN,
                        r.h + 2.0 * GROUP_MARGIN,
                    ))
                };
                Some((uid, placed().or_else(around)?))
            })
            .collect();
        Layout { boxes, wires, groups, group_boxes }
    }

    /// The group node *uid* is drawn in (as a pane, or minimized away).
    pub fn group_of(&self, uid: &str) -> Option<&GroupBox> {
        self.group_boxes.iter().find(|g| g.members.iter().any(|m| m == uid))
    }

    /// The group drawn as a node with uid *uid*.
    pub fn group(&self, uid: &str) -> Option<&GroupBox> {
        self.group_boxes.iter().find(|g| g.uid == uid)
    }

    /// The box node *uid* moves with: its group's, or its own.
    pub fn outer(&self, uid: &str) -> Option<&NodeBox> {
        match self.group_of(uid) {
            Some(g) => self.boxes.iter().find(|b| b.uid == g.uid && b.group.is_some()),
            None => self.node(uid),
        }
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
        // Front to back, each node's ports before its body: what a node
        // covers is out of reach, its ports with it.
        for (i, outer) in self.boxes.iter().enumerate().rev().filter(|(_, b)| b.pane.is_none()) {
            // Summary ports (a minimized node's, or one with its ports
            // collapsed) take no wire: a press there is on the node.
            let port = outer.ports.iter().filter(|_| !outer.summary).find(|s| s.at.dist2(p) <= port_r2);
            if let Some(port) = port {
                return Hit::Port { node: port.node.clone(), name: port.name.clone(), output: port.output };
            }
            if !outer.rect.contains(p) {
                continue;
            }
            // A group's panes follow its box.
            let panes = self.boxes[i + 1..].iter().take_while(|b| b.pane.is_some());
            let b = panes.into_iter().find(|b| b.rect.contains(p)).unwrap_or(outer);
            // A group's own box is its lead member's, to select and drag
            // (the selection takes the rest of the group with it).
            let uid = match b.group {
                Some(gi) => self.group_boxes[gi].members[0].clone(),
                None => b.uid.clone(),
            };
            return Hit::Node { uid, header: b.header.contains(p) };
        }
        let slop2 = (m.wire_slop / zoom).powi(2);
        for w in self.wires.iter().rev() {
            let line = w.polyline(CURVE_STEPS);
            if line.windows(2).any(|s| segment_dist2(p, s[0], s[1]) <= slop2) {
                return Hit::Wire(w.wire.clone());
            }
        }
        if let Some((uid, _)) = self.groups.iter().rev().find(|g| g.1.contains(p)) {
            return Hit::Group(uid.clone());
        }
        Hit::Empty
    }

    /// Whether a node in front of box *i* lies over the world point *p*.
    pub fn covered(&self, i: usize, p: Point) -> bool {
        self.boxes[i + 1..].iter().any(|b| b.pane.is_none() && b.rect.contains(p))
    }

    /// The nodes a rubber band (world rect) touches.
    /// A group the band touches gives all its members.
    pub fn select(&self, band: Rect) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for b in self.boxes.iter().filter(|b| b.pane.is_none() && b.rect.intersects(&band)) {
            match b.group {
                Some(gi) => out.extend(self.group_boxes[gi].members.iter().cloned()),
                None => out.push(b.uid.clone()),
            }
        }
        let mut seen = std::collections::HashSet::new();
        out.retain(|u| seen.insert(u.clone()));
        out
    }

    /// *uids* with every group a member of which is in them: what a
    /// selection holds, so a group moves, copies and goes as one.
    pub fn whole_groups(&self, uids: impl IntoIterator<Item = String>) -> std::collections::BTreeSet<String> {
        let mut out: std::collections::BTreeSet<String> = uids.into_iter().collect();
        for g in &self.group_boxes {
            if g.members.iter().any(|m| out.contains(m)) {
                out.extend(g.members.iter().cloned());
            }
        }
        out
    }

    /// Node *uid*'s box (a group member's pane); not a group's own box.
    pub fn node(&self, uid: &str) -> Option<&NodeBox> {
        self.boxes.iter().find(|b| b.uid == uid && b.group.is_none())
    }
}

fn segment_dist2(p: Point, a: Point, b: Point) -> f64 {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let len2 = dx * dx + dy * dy;
    let t = if len2 == 0.0 { 0.0 } else { (((p.x - a.x) * dx + (p.y - a.y) * dy) / len2).clamp(0.0, 1.0) };
    p.dist2(Point::new(a.x + t * dx, a.y + t * dy))
}
