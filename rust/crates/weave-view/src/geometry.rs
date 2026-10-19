//! Canvas geometry: where nodes, ports and wires are, what a point hits,
//! and the viewport that maps the graph's coordinates to the screen.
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
    pub const MIN_ZOOM: f64 = 0.1;
    pub const MAX_ZOOM: f64 = 4.0;

    pub fn to_screen(&self, p: Point) -> Point {
        Point::new(p.x * self.zoom + self.pan.x, p.y * self.zoom + self.pan.y)
    }
    pub fn to_world(&self, p: Point) -> Point {
        Point::new((p.x - self.pan.x) / self.zoom, (p.y - self.pan.y) / self.zoom)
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
}

/// A wire as a cubic Bézier: from, two controls, to.
#[derive(Clone, Debug, PartialEq)]
pub struct WireCurve {
    pub wire: WireView,
    pub points: [Point; 4],
}

impl WireCurve {
    pub fn at(&self, t: f64) -> Point {
        let [p0, p1, p2, p3] = self.points;
        let u = 1.0 - t;
        let (a, b, c, d) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
        Point::new(a * p0.x + b * p1.x + c * p2.x + d * p3.x, a * p0.y + b * p1.y + c * p2.y + d * p3.y)
    }
    /// The curve as a polyline of *n* segments (what a painter strokes).
    pub fn polyline(&self, n: usize) -> Vec<Point> {
        (0..=n).map(|i| self.at(i as f64 / n as f64)).collect()
    }
}

/// The curve between two port spots, bending out horizontally.
pub fn curve(from: Point, to: Point) -> [Point; 4] {
    let dx = ((to.x - from.x).abs() / 2.0).max(40.0);
    [from, Point::new(from.x + dx, from.y), Point::new(to.x - dx, to.y), to]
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

/// The box a node is drawn in.
pub fn node_box(node: &NodeView, m: &Metrics) -> NodeBox {
    let rows = node.inputs.len().max(node.outputs.len()) as f64;
    let (w, h) = match (node.size, node.minimized) {
        (_, true) => (node.size.map_or(m.node_width, |s| s.0), m.header),
        (Some((w, h)), false) => (w, h.max(m.header)),
        (None, false) => (m.node_width, m.header + rows * m.port_row + 2.0 * m.body_padding),
    };
    let rect = Rect::new(node.pos.0, node.pos.1, w, h);
    let header = Rect::new(rect.x, rect.y, w, m.header);
    let spot = |i: usize, n: usize, output: bool| {
        let y = if node.minimized {
            // Minimized: every port of a side meets at the header's middle.
            rect.y + m.header / 2.0
        } else if node.size.is_some() && n > 0 {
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
    NodeBox { uid: node.uid.clone(), rect, header, ports }
}

impl Layout {
    pub fn of(graph: &GraphModel, m: &Metrics) -> Layout {
        let boxes: Vec<NodeBox> = graph.ordered().map(|n| node_box(n, m)).collect();
        let find = |uid: &str, name: &str, output: bool| {
            boxes
                .iter()
                .find(|b| b.uid == uid)
                .and_then(|b| b.ports.iter().find(|p| p.name == name && p.output == output))
                .map(|p| p.at)
        };
        let wires = graph
            .wires
            .iter()
            .filter_map(|w| {
                let from = find(&w.src, &w.output, true)?;
                let to = find(&w.dst, &w.input, false)?;
                Some(WireCurve { wire: w.clone(), points: curve(from, to) })
            })
            .collect();
        let groups = graph
            .groups
            .iter()
            .filter_map(|g| {
                let uid = g["uuid"].as_str()?.to_string();
                let (x, y) = (g["pos"][0].as_f64()?, g["pos"][1].as_f64()?);
                let (w, h) = (g["size"][0].as_f64()?, g["size"][1].as_f64()?);
                Some((uid, Rect::new(x, y, w, h)))
            })
            .collect();
        Layout { boxes, wires, groups }
    }

    /// The bounds of everything drawn (world).
    pub fn bounds(&self) -> Option<Rect> {
        self.boxes.iter().map(|b| b.rect).chain(self.groups.iter().map(|g| g.1)).reduce(|a, b| a.union(&b))
    }

    /// What the world point *p* is over, at *zoom* (slop is in screen pixels).
    pub fn hit(&self, p: Point, zoom: f64, m: &Metrics) -> Hit {
        let port_r2 = (m.port_radius.max(m.port_radius / zoom)).powi(2);
        for b in self.boxes.iter().rev() {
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
