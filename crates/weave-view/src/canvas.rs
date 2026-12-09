// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The canvas a shell shows: graph, layout, viewport, selection, and the
//! pointer gestures that edit them -- all without a toolkit.
//!
//! A shell forwards pointer input ([`CanvasView::pointer_down`],
//! [`CanvasView::pointer_move`], [`CanvasView::pointer_up`],
//! [`CanvasView::scroll`]) in screen pixels and paints [`CanvasView::layout`]
//! through [`CanvasView::viewport`]. A finished gesture is one API call --
//! a drag is one `node.move`, a wire drawn port to port one `wire.connect`
//! -- so each is one undo step on whatever Weave serves the API.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{json, Value as J};

use crate::client::{Client, ViewError};
use crate::form::{Field, Form};
use crate::geometry::{Hit, Layout, Metrics, Point, Rect, RowSize, Viewport, Visible, WireStyle};
use crate::graph::{GraphModel, NodeView, Stale, WireView};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Left,
    Middle,
    Right,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub shift: bool,
    pub control: bool,
}

/// A gesture in progress.
#[derive(Clone, Debug, PartialEq)]
pub enum Gesture {
    Idle,
    /// Moving the selection: where the pointer started (world) and each
    /// node's position then.
    Drag {
        start: Point,
        from: BTreeMap<String, (f64, f64)>,
        moved: bool,
        /// The node grabbed: the one snapped to the guides.
        anchor: String,
        /// The pointer's last place (world) and the shake it is tracing.
        last: Point,
        shake: Shake,
    },
    /// A wire from a port to the pointer: a new one, or one picked up by
    /// its input end (`detached`), which is drawn from its source instead.
    Wire {
        node: String,
        port: String,
        output: bool,
        to: Point,
        detached: Option<WireView>,
    },
    /// A rubber band (world corners).
    Band {
        start: Point,
        to: Point,
        add: bool,
    },
    /// Panning (screen).
    Pan {
        last: Point,
    },
    /// Resizing a node by its grip: where the pointer started (world) and
    /// the node's size then.
    Resize {
        uid: String,
        start: Point,
        from: (f64, f64),
    },
    /// Dragging the handle between two of group *group*'s panes: the
    /// handle as it stood when pressed, and where the pointer was (world).
    Gutter {
        group: String,
        gutter: crate::group::Gutter,
        start: Point,
        /// The group's layout then, to send nothing for a click.
        before: J,
    },
}

/// What a gesture did when it ended.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    None,
    Moved(Vec<String>),
    Connected {
        src: String,
        output: String,
        dst: String,
        input: String,
    },
    Refused(ViewError),
    Selected(Vec<String>),
    /// A wire let go over nothing: the shell offers the kinds that can take
    /// it ([`CanvasView::kinds_for`]) and places one with
    /// [`CanvasView::place_connected`].
    Dropped {
        node: String,
        port: String,
        output: bool,
        at: Point,
    },
    Resized(String),
}

/// What releasing a gesture did: its outcome, and whether the scene changed
/// even when the outcome does not say so (a picked-up wire taken away).
struct Released {
    outcome: Result<Outcome, ViewError>,
    changed: bool,
}

impl Released {
    /// An outcome that speaks for itself.
    fn new(outcome: Result<Outcome, ViewError>) -> Self {
        Self { outcome, changed: false }
    }
}

/// An alignment guide shown while dragging (world): a vertical line at
/// `x = at`, or a horizontal one at `y = at`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Guide {
    pub vertical: bool,
    pub at: f64,
}

/// A shake while dragging, as Qt's `OptimizedShakeRecognizer` reads one:
/// [`SHAKE_CHANGES`] reversals of horizontal direction, each after a stroke
/// of [`SHAKE_STROKE`] world units, within [`SHAKE_WINDOW`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shake {
    changes: u32,
    last_dx: f64,
    stroke: f64,
    since: Option<std::time::Instant>,
}

impl Default for Shake {
    fn default() -> Self {
        Shake { changes: 0, last_dx: 0.0, stroke: 0.0, since: None }
    }
}

pub const SHAKE_CHANGES: u32 = 4;
pub const SHAKE_STROKE: f64 = 50.0;
pub const SHAKE_WINDOW: std::time::Duration = std::time::Duration::from_millis(500);

impl Shake {
    /// Take a horizontal move *dx* at *now*; `true` when it completes a shake.
    pub fn update(&mut self, dx: f64, now: std::time::Instant) -> bool {
        let since = *self.since.get_or_insert(now);
        if now.duration_since(since) > SHAKE_WINDOW {
            *self = Shake { since: Some(now), ..Shake::default() };
            return false;
        }
        if dx.abs() < 2.0 {
            return false;
        }
        if self.last_dx != 0.0 && (dx > 0.0) != (self.last_dx > 0.0) && self.stroke >= SHAKE_STROKE {
            self.changes += 1;
            self.stroke = 0.0;
        }
        self.last_dx = dx;
        self.stroke += dx.abs();
        if self.changes >= SHAKE_CHANGES {
            *self = Shake { since: Some(now), ..Shake::default() };
            return true;
        }
        false
    }
}

/// How close (screen pixels) an edge or centre must come to another node's
/// to snap to it.
pub const SNAP_PX: f64 = 6.0;
/// How close (screen pixels) a wire being drawn must come to a port it can
/// reach to snap to it (Qt's `connection_snap_radius`).
pub const WIRE_SNAP_PX: f64 = 20.0;
/// A resize grip is never narrower to hit than this many screen pixels
/// either side of its path (Qt's `MIN_SCREEN_PAD`).
pub const GRIP_MIN_SCREEN_PAD: f64 = 6.0;
/// Room, screen px, round a group's splitter handle that still takes it.
pub const GUTTER_SLACK_SCREEN: f64 = 2.0;
/// How far (world) past its node's corner a grip may reach, to look for
/// one near a press (Qt's `_node_with_handle_at` reach).
const GRIP_REACH: f64 = 40.0;
/// A node is never resized narrower than this (Qt's `min_width`).
pub const MIN_NODE_WIDTH: f64 = 100.0;
/// How far a duplicate lands from what it copies (world units: a grid step).
pub const DUPLICATE_OFFSET: f64 = 20.0;

/// A copied sub-graph: nodes (kind, title, offset from the copy's corner,
/// size, values) and the wires among them, by index.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Copied {
    pub nodes: Vec<J>,
    pub wires: Vec<(usize, String, usize, String)>,
    /// The copied nodes' uids, in the order of `nodes`.
    pub uids: Vec<String>,
    /// The specs of the groups all of whose members were copied.
    pub groups: Vec<J>,
}

/// The layout while the pointer moves: in wire *style*, the router's
/// included (a few milliseconds for a hundred wires), so routed wires
/// follow a dragged node as Qt's do.
fn quick_layout(graph: &GraphModel, metrics: &Metrics, style: WireStyle) -> Layout {
    Layout::styled(graph, metrics, style)
}

fn new_uid() -> String {
    use std::hash::{BuildHasher, Hasher};
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u64(N.fetch_add(1, Ordering::Relaxed));
    h.write_u128(
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0),
    );
    let a = h.finish();
    h.write_u64(a);
    let b = h.finish();
    let v = ((a as u128) << 64) | b as u128;
    let x = format!("{v:032x}");
    format!("{}-{}-4{}-{}-{}", &x[0..8], &x[8..12], &x[13..16], &x[16..20], &x[20..32])
}

/// Every kind the server can build, by name (`graph.kinds`).
fn read_kinds<C: Client>(client: &mut C) -> Result<BTreeMap<String, J>, ViewError> {
    Ok(client.call("graph.kinds", json!({}))?["kinds"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|d| Some((d["kind"].as_str()?.to_string(), d.clone())))
        .collect())
}

/// What an extension node body needs on the canvas: its height, its least
/// width and whether it takes the node's body from its form.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BodyExtent {
    /// Its height; zero means the shell's floor (`field_row * 2`).
    pub height: f64,
    /// Its least width; zero means it asks for none.
    pub width: f64,
    /// `true` for a body that replaces the form (`BodyPlacement::Full`).
    pub full: bool,
}

/// Optional callback measuring an extension node body: what it needs, if its
/// kind has a renderer.
pub type BodyMeasure = std::sync::Arc<dyn Fn(&NodeView) -> Option<BodyExtent> + Send + Sync>;

/// Optional callback measuring an extension control: its row size, its
/// preferred height and its preferred width (a zero one meaning "no
/// preference": the row's own height, and the field's own width).
pub type ControlMeasure = std::sync::Arc<dyn Fn(&Field) -> Option<(RowSize, f64, f64)> + Send + Sync>;

/// A canvas over a client.
pub struct CanvasView<C: Client> {
    pub client: C,
    pub graph: GraphModel,
    pub layout: Layout,
    pub viewport: Viewport,
    pub metrics: Metrics,
    pub selection: BTreeSet<String>,
    /// Shaking a dragged node disconnects it (Qt's `shake_to_disconnect`).
    pub shake_to_disconnect: bool,
    pub gesture: Gesture,
    /// Each node kind's declaration (`graph.kinds`), for its form.
    pub kinds: BTreeMap<String, J>,
    /// Bumped whenever what is drawn changed (a shell repaints on it).
    pub generation: u64,
    /// How wires are drawn.
    pub wire_style: WireStyle,
    /// Whether a drag snaps to other nodes' edges and centres.
    pub snap: bool,
    /// Whether a dragged node lands on the grid (Qt's `snapping_enabled`).
    pub grid_snap: bool,
    /// The grid drawn (a shell's) and snapped to, and its spacing.
    pub grid_type: crate::grid::GridType,
    pub grid: f64,
    /// The guides of the drag in progress.
    pub guides: Vec<Guide>,
    /// Which port types connect to which (`types.connects`), when the server
    /// says: lower-case source type -> target types.
    pub connects: Option<BTreeMap<String, BTreeSet<String>>>,
    /// The last copy.
    pub copied: Option<Copied>,
    /// The modifier keys held (a shell keeps it current): Shift while
    /// dragging inverts grid snapping, as in Qt.
    pub modifiers: Modifiers,
    /// Whether [`CanvasView::start`] asks the server to evaluate what turned
    /// dirty in the background, as Qt's canvas does by itself. It turns off
    /// for a server without `graph.start` (1.0, drafts off) or one whose
    /// canvas evaluates by itself.
    pub background: bool,
    body_measure: Option<BodyMeasure>,
    control_measure: Option<ControlMeasure>,
}

impl<C: Client> CanvasView<C> {
    /// Open the graph *client* serves.
    pub fn open(mut client: C) -> Result<Self, ViewError> {
        let mut graph = GraphModel::new();
        graph.load(&mut client)?;
        let kinds = read_kinds(&mut client)?;
        let metrics = Metrics::default();
        let layout = Layout::of(&graph, &metrics);
        let mut view = CanvasView {
            client,
            graph,
            layout,
            viewport: Viewport::default(),
            metrics,
            selection: BTreeSet::new(),
            shake_to_disconnect: true,
            gesture: Gesture::Idle,
            kinds,
            generation: 0,
            wire_style: WireStyle::Curve,
            grid_snap: false,
            modifiers: Modifiers::default(),
            grid_type: crate::grid::GridType::default(),
            grid: crate::grid::SPACING,
            snap: true,
            guides: Vec::new(),
            connects: None,
            copied: None,
            background: true,
            body_measure: None,
            control_measure: None,
        };
        // weave-control 1.1-draft; a server without it leaves every port open.
        if let Ok(t) = view.client.call("types.connects", json!({})) {
            view.connects = t["connects"].as_object().map(|m| {
                m.iter()
                    .map(|(k, v)| {
                        let to =
                            v.as_array().into_iter().flatten().filter_map(|s| s.as_str().map(str::to_string));
                        (k.clone(), to.collect())
                    })
                    .collect()
            });
        }
        for uid in view.graph.order.clone() {
            view.graph.describe(&mut view.client, &uid)?;
        }
        view.relayout();
        Ok(view)
    }

    fn relayout(&mut self) {
        self.measure_forms();
        self.layout = Layout::styled(&self.graph, &self.metrics, self.wire_style);
        self.generation += 1;
    }

    /// Each node's form height in its body, and the least width its form
    /// takes, under the current metrics.
    ///
    /// An extension control is measured by [`Self::set_control_measure`] when
    /// the shell has a renderer for it: the height it asks for instead of its
    /// row's, and the width its widget needs instead of the field's own. An
    /// extension body is measured by [`Self::set_body_measure`], and adds its
    /// width to the node's as well as its height.
    fn measure_forms(&mut self) {
        let m = self.metrics;
        let sizes: Vec<(String, f64, f64)> = self
            .graph
            .order
            .iter()
            .map(|uid| {
                // A ghost has a row for its note instead of a form.
                if self.is_ghost(uid) {
                    return (uid.clone(), m.form_height([RowSize::Field]), 0.0);
                }
                let fields = self.form(uid).map(|f| f.fields).unwrap_or_default();
                let shown = || fields.iter().filter(|f| f.visible);
                // The form's rows: a caption column beside the widgets, and
                // the rows that span the whole form.
                let mut row_h = 0.0_f64;
                let mut width = crate::form::FormWidth::default();
                for f in shown() {
                    let (_, row_height, widget_w) = self.field_extent(f);
                    row_h += row_height;
                    width.add(f, m.form_char, widget_w);
                }
                let base_h = if row_h > 0.0 { row_h + m.form_gap } else { 0.0 };
                let form_w =
                    if m.form_char > 0.0 && base_h > 0.0 { width.width() + 2.0 * m.form_inset } else { 0.0 };
                // A node is also never too narrow for its title and the labels
                // of its ports: a narrow node truncates them otherwise.
                let labels_w = self
                    .graph
                    .nodes
                    .get(uid)
                    .map_or(0.0, |node| crate::geometry::labels_least_width(node, m.form_char));
                let base_w = form_w.max(labels_w);
                let (h, w) = match (&self.body_measure, self.graph.nodes.get(uid)) {
                    (Some(measure), Some(node)) => match measure(node) {
                        Some(ext) => {
                            let floor = if m.field_row > 0.0 { m.field_row * 2.0 } else { 40.0 };
                            let body_h = if ext.height > 0.0 { ext.height } else { floor };
                            let body_w = if ext.width > 0.0 { ext.width + 2.0 * m.form_inset } else { 0.0 };
                            if ext.full {
                                // A body that takes the node's whole body has
                                // no form rows beside it.
                                (body_h + m.form_gap, body_w.max(labels_w))
                            } else {
                                let total_h =
                                    if base_h > 0.0 { base_h + body_h } else { body_h + m.form_gap };
                                (total_h, base_w.max(body_w))
                            }
                        }
                        None => (base_h, base_w),
                    },
                    _ => (base_h, base_w),
                };
                (uid.clone(), h, w)
            })
            .collect();
        for (uid, h, w) in sizes {
            if let Some(n) = self.graph.nodes.get_mut(&uid) {
                n.form_height = h;
                n.form_width = w;
            }
        }
    }

    /// How tall one visible field's row is, and how wide its widget is: what
    /// its extension control asks for when the shell has one for its kind,
    /// and its own row size and widget width otherwise.
    fn field_extent(&self, f: &Field) -> (RowSize, f64, f64) {
        let m = self.metrics;
        match self.control_measure.as_ref().and_then(|measure| measure(f)) {
            Some((row_sz, preferred_h, preferred_w)) => {
                let row_h = if preferred_h > 0.0 { preferred_h } else { m.row_height(row_sz) };
                let widget_w = if preferred_w > 0.0 { preferred_w } else { f.widget_width(m.form_char) };
                (row_sz, row_h, widget_w)
            }
            None => (f.row_size(), m.row_height(f.row_size()), f.widget_width(m.form_char)),
        }
    }

    /// Measure extension controls (`ControlRenderer`) when laying nodes out.
    pub fn set_control_measure(&mut self, measure: Option<ControlMeasure>) {
        self.control_measure = measure;
        self.relayout();
    }

    /// Measure extension node bodies (`BodyRenderer`) when laying out nodes.
    pub fn set_body_measure(&mut self, measure: Option<BodyMeasure>) {
        self.body_measure = measure;
        self.relayout();
    }

    /// Draw nodes with *metrics* (a shell's own sizes).
    pub fn set_metrics(&mut self, metrics: Metrics) {
        self.metrics = metrics;
        self.relayout();
    }

    /// Draw wires as *style*.
    pub fn set_wire_style(&mut self, style: WireStyle) {
        self.wire_style = style;
        self.relayout();
    }

    /// What is on a *screen* of this size: what a shell paints.
    pub fn visible(&self, screen: Rect, margin_px: f64) -> Visible {
        self.layout.visible(self.viewport.rect_to_world(screen), margin_px / self.viewport.zoom)
    }

    /// Arrange the selection (every node when nothing is selected) in
    /// layers, as one `node.move`: one undo step. Returns the nodes moved.
    pub fn arrange(&mut self) -> Result<usize, ViewError> {
        let only: Vec<String> = self.selection.iter().cloned().collect();
        let to =
            crate::arrange::layered(&self.graph, &self.layout, &only, crate::arrange::Spacing::default());
        let moves: serde_json::Map<String, J> = to
            .iter()
            .filter(|(u, p)| {
                self.graph
                    .nodes
                    .get(*u)
                    .is_some_and(|n| (n.pos.0 - p.x).abs() > 1e-6 || (n.pos.1 - p.y).abs() > 1e-6)
            })
            .map(|(u, p)| (u.clone(), json!([p.x, p.y])))
            .collect();
        if moves.is_empty() {
            return Ok(0);
        }
        let n = moves.len();
        self.client.call("node.move", json!({"moves": moves}))?;
        self.sync()?;
        Ok(n)
    }

    /// Whether a wire may run from an output of type *src* to an input of
    /// type *dst* (`types.connects`; open when the server does not say).
    pub fn types_connect(&self, src: &str, dst: &str) -> bool {
        let Some(c) = &self.connects else { return true };
        let (src, dst) = (src.to_lowercase(), dst.to_lowercase());
        match c.get(&src) {
            Some(to) => to.contains(&dst) || to.contains(&resolve_generic(&dst, c)),
            // A type the server does not know is generic, which reaches only generic.
            None => c.get("generic").is_some_and(|to| to.contains(&dst)) || dst == "any" || dst == "generic",
        }
    }

    /// While a wire is drawn: the ports it can end on (node, port, output).
    pub fn wire_targets(&self) -> BTreeSet<(String, String, bool)> {
        let Gesture::Wire { node, port, output, .. } = &self.gesture else { return BTreeSet::new() };
        let Some(from) = self.port_type(node, port, *output) else { return BTreeSet::new() };
        let mut out = BTreeSet::new();
        for n in self.graph.ordered().filter(|n| &n.uid != node) {
            let side = if *output { &n.inputs } else { &n.outputs };
            for p in side {
                let ok = if *output {
                    self.types_connect(&from, &p.datatype)
                } else {
                    self.types_connect(&p.datatype, &from)
                };
                if ok {
                    out.insert((n.uid.clone(), p.name.clone(), !*output));
                }
            }
        }
        out
    }

    fn port_type(&self, node: &str, port: &str, output: bool) -> Option<String> {
        let n = self.graph.nodes.get(node)?;
        let side = if output { &n.outputs } else { &n.inputs };
        side.iter().find(|p| p.name == port).map(|p| p.datatype.clone())
    }

    /// The kinds a wire let go from (*node*, *port*, *output*) can be
    /// joined to: those with a port of the other direction that its type
    /// connects to, with that port's name.
    pub fn kinds_for(&self, node: &str, port: &str, output: bool) -> Vec<(String, String)> {
        let Some(ty) = self.port_type(node, port, output) else { return Vec::new() };
        let key = if output { "inputs" } else { "outputs" };
        let mut out = Vec::new();
        for (kind, decl) in &self.kinds {
            let ports = decl[key].as_array().into_iter().flatten();
            for p in ports {
                let (name, dt) = (p["name"].as_str().unwrap_or(""), p["datatype"].as_str().unwrap_or("any"));
                let ok = if output { self.types_connect(&ty, dt) } else { self.types_connect(dt, &ty) };
                if ok && !name.is_empty() {
                    out.push((kind.clone(), name.to_string()));
                    break;
                }
            }
        }
        out
    }

    /// Every kind matching *query* (all kinds when it is empty), best
    /// first: the canvas menu's search.
    pub fn search_kinds(&self, query: &str) -> Vec<String> {
        let items: Vec<(String, ())> = self.kinds.keys().map(|k| (k.clone(), ())).collect();
        crate::search::rank(query, &items, |k| self.kinds.get(k).cloned()).into_iter().map(|i| i.0).collect()
    }

    /// [`kinds_for`](Self::kinds_for) filtered by *query*, best first: the
    /// menu a dropped wire opens, as it is typed into.
    pub fn search_kinds_for(
        &self,
        node: &str,
        port: &str,
        output: bool,
        query: &str,
    ) -> Vec<(String, String)> {
        crate::search::rank(query, &self.kinds_for(node, port, output), |k| self.kinds.get(k).cloned())
    }

    /// Place a node of *kind* at the world point *at*, wired to (*node*,
    /// *port*, *output*) through its port *their_port*: one `graph.apply`,
    /// one undo step. Returns the new node's uid.
    pub fn place_connected(
        &mut self,
        kind: &str,
        at: Point,
        (node, port, output): (&str, &str, bool),
        their_port: &str,
    ) -> Result<String, ViewError> {
        let uid = new_uid();
        let wire = if output {
            json!({"op": "connect", "src": node, "output": port, "dst": uid, "input": their_port})
        } else {
            json!({"op": "connect", "src": uid, "output": their_port, "dst": node, "input": port})
        };
        self.client.call(
            "graph.apply",
            json!({"label": format!("Add {kind}"), "ops": [
                {"op": "add_node", "uid": uid, "kind": kind, "pos": [at.x, at.y]}, wire]}),
        )?;
        self.sync()?;
        self.selection = BTreeSet::from([uid.clone()]);
        Ok(uid)
    }

    /// Copy the selection: its nodes' kinds, titles, places and saved
    /// values, and the wires among them.
    pub fn copy(&mut self) -> Result<usize, ViewError> {
        let uids: Vec<String> =
            self.graph.order.iter().filter(|u| self.selection.contains(*u)).cloned().collect();
        if uids.is_empty() {
            return Ok(0);
        }
        let corner = uids
            .iter()
            .filter_map(|u| self.graph.nodes.get(u))
            .fold((f64::MAX, f64::MAX), |c, n| (c.0.min(n.pos.0), c.1.min(n.pos.1)));
        let mut nodes = Vec::new();
        for u in &uids {
            let d = self.client.call("node.describe", json!({"uid": u}))?;
            let params: serde_json::Map<String, J> = d["params"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|p| p["persisted"] == true && p["role"] != "DISPLAY")
                .filter_map(|p| Some((p["name"].as_str()?.to_string(), p["value"].clone())))
                .collect();
            let n = &self.graph.nodes[u];
            nodes.push(
                json!({"kind": n.kind, "title": n.title, "offset": [n.pos.0 - corner.0, n.pos.1 - corner.1],
                              "size": n.size.map(|s| json!([s.0, s.1])), "params": params}),
            );
        }
        let index = |u: &str| uids.iter().position(|x| x == u);
        let wires = self
            .graph
            .wires
            .iter()
            .filter_map(|w| Some((index(&w.src)?, w.output.clone(), index(&w.dst)?, w.input.clone())))
            .collect();
        let n = nodes.len();
        let groups = self
            .graph
            .groups
            .iter()
            .filter(|g| {
                g["members"].as_array().is_some_and(|m| {
                    !m.is_empty() && m.iter().all(|u| u.as_str().is_some_and(|u| uids.iter().any(|x| x == u)))
                })
            })
            .cloned()
            .collect();
        self.copied = Some(Copied { nodes, wires, uids, groups });
        Ok(n)
    }

    /// Paste the last copy with its corner at the world point *at*: new
    /// nodes and their wires in one `graph.apply`, one undo step. The new
    /// nodes become the selection.
    pub fn paste(&mut self, at: Point) -> Result<Vec<String>, ViewError> {
        let Some(c) = self.copied.clone() else { return Ok(Vec::new()) };
        let uids: Vec<String> = c.nodes.iter().map(|_| new_uid()).collect();
        let mut ops = Vec::new();
        for (n, uid) in c.nodes.iter().zip(&uids) {
            let pos = [
                at.x + n["offset"][0].as_f64().unwrap_or(0.0),
                at.y + n["offset"][1].as_f64().unwrap_or(0.0),
            ];
            let mut op = json!({"op": "add_node", "uid": uid, "kind": n["kind"], "title": n["title"], "pos": pos,
                                "params": n["params"]});
            if !n["size"].is_null() {
                op["size"] = n["size"].clone();
            }
            ops.push(op);
        }
        for (a, out, b, input) in &c.wires {
            ops.push(
                json!({"op": "connect", "src": uids[*a], "output": out, "dst": uids[*b], "input": input}),
            );
        }
        // A copied group comes over its new members.
        let to = |u: &str| c.uids.iter().position(|x| x == u).map_or(u.to_string(), |i| uids[i].clone());
        for g in &c.groups {
            let spec = match crate::group::GroupSpec::parse(g) {
                Some(s) => {
                    let mut s = s.renamed(&new_uid(), &to);
                    if let (Some(lead), Some(i)) =
                        (s.members.first(), s.members.first().and_then(|l| uids.iter().position(|x| x == l)))
                    {
                        let n = &c.nodes[i];
                        let o = s.offset(lead).unwrap_or_default();
                        s.pos = (
                            at.x + n["offset"][0].as_f64().unwrap_or(0.0) - o.0,
                            at.y + n["offset"][1].as_f64().unwrap_or(0.0) - o.1,
                        );
                    }
                    s.to_json()
                }
                None => {
                    let mut s = g.clone();
                    s["uuid"] = json!(new_uid());
                    s["members"] = J::Array(
                        g["members"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(J::as_str)
                            .map(|u| json!(to(u)))
                            .collect(),
                    );
                    s
                }
            };
            ops.push(json!({"op": "add_group", "spec": spec}));
        }
        self.client.call("graph.apply", json!({"label": "Paste", "ops": ops}))?;
        self.sync()?;
        self.selection = uids.iter().cloned().collect();
        Ok(uids)
    }

    /// Read the whole graph again, as [`CanvasView::open`] does (another
    /// session was opened, or a new one started): every node described,
    /// the selection and any gesture dropped.
    pub fn reread(&mut self) -> Result<(), ViewError> {
        self.graph.load(&mut self.client)?;
        // A session may come with other kinds bound (a plugin set loaded).
        self.kinds = read_kinds(&mut self.client)?;
        let uids: Vec<String> = self.graph.ordered().map(|n| n.uid.clone()).collect();
        for uid in uids {
            self.graph.describe(&mut self.client, &uid)?;
        }
        self.selection.clear();
        self.gesture = Gesture::Idle;
        self.guides.clear();
        self.relayout();
        Ok(())
    }

    /// Follow what changed on the server (another client, the user of a
    /// canvas, an evaluation); returns what was read back.
    pub fn sync(&mut self) -> Result<Stale, ViewError> {
        let stale = self.graph.sync(&mut self.client)?;
        if !stale.is_empty() {
            if stale.graph {
                // The graph lists no parameters: describe new nodes.
                let missing: Vec<String> =
                    self.graph.ordered().filter(|n| n.params.is_empty()).map(|n| n.uid.clone()).collect();
                for uid in missing {
                    self.graph.describe(&mut self.client, &uid)?;
                }
            }
            self.selection.retain(|u| self.graph.nodes.contains_key(u));
            self.relayout();
        }
        Ok(stale)
    }

    /// Fit the whole graph into *screen*.
    pub fn fit(&mut self, screen: Rect) {
        if let Some(bounds) = self.layout.bounds() {
            self.viewport.fit(bounds, screen, 40.0);
            self.generation += 1;
        }
    }

    /// Whether node *uid* is a ghost: its kind is not one the server can
    /// build (a plugin set not loaded, a kind renamed), so it stands in for
    /// that node, keeping its wires and saved values, and does not run
    /// (Qt's `GhostNode`). A server that lists no kinds has no ghosts.
    pub fn is_ghost(&self, uid: &str) -> bool {
        !self.kinds.is_empty() && self.graph.nodes.get(uid).is_some_and(|n| !self.kinds.contains_key(&n.kind))
    }

    /// What a ghost says about itself (its body and tooltip), as Qt's does.
    pub fn ghost_note(&self, uid: &str) -> Option<String> {
        let node = self.graph.nodes.get(uid).filter(|_| self.is_ghost(uid))?;
        Some(format!(
            "Missing node class: {}\nIts data and connections are preserved; load the plugin set it came from and reopen \
             the file to restore it.",
            node.kind
        ))
    }

    /// A node's form: its declaration's rows (a dynamic node's rows for
    /// its current shape) with its current values and what its displays
    /// show now.
    pub fn form(&self, uid: &str) -> Option<Form> {
        let node = self.graph.nodes.get(uid)?;
        let decl = self.kinds.get(&node.kind)?;
        let form = match &node.controls {
            Some(rows) => {
                let mut shaped = decl.clone();
                shaped["controls"] = J::Array(rows.clone());
                Form::from_declaration(&shaped)
            }
            None => Form::from_declaration(decl),
        };
        Some(
            form.with_params(&node.params)
                .with_displays(&node.displays, node.described)
                .with_progress_except(node.progress, &node.explicit_displays),
        )
    }

    /// Cells of a table display, `node.table` (weave-control 1.1-draft):
    /// rows `row .. row+rows` (`None`: to the end), all columns. The result
    /// is `{"rows", "cols", "row", "column", "columns", "cells"}`.
    pub fn table_window(
        &mut self,
        uid: &str,
        name: &str,
        row: usize,
        rows: Option<usize>,
    ) -> Result<J, ViewError> {
        let mut params = json!({"uid": uid, "name": name, "row": row});
        if let Some(n) = rows {
            params["rows"] = json!(n);
        }
        self.client.call("node.table", params)
    }

    /// The entries of folder *path* in permission tree (*uid*, *name*), as
    /// `(name, path, is_folder)`, folders first (`fs.list`, weave-control
    /// 1.1-draft: only under the roots the node shows the tree).
    pub fn list_folder(
        &mut self,
        uid: &str,
        name: &str,
        path: &str,
    ) -> Result<Vec<(String, String, bool)>, ViewError> {
        let out = self.client.call("fs.list", json!({"uid": uid, "name": name, "path": path}))?;
        Ok(out["entries"]
            .as_array()
            .map(|e| {
                e.iter()
                    .filter_map(|e| {
                        Some((
                            e["name"].as_str()?.to_string(),
                            e["path"].as_str()?.to_string(),
                            e["dir"].as_bool()?,
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default())
    }

    /// A finished pick of a path control with a history (the dialog, the
    /// recent list, typing done): *path* goes first among its recent paths
    /// (`param.remember`, weave-control 1.1-draft), and the node is read
    /// again so its form offers them. Returns them.
    pub fn remember_path(&mut self, uid: &str, name: &str, path: &str) -> Result<Vec<String>, ViewError> {
        let out = self.client.call("param.remember", json!({"uid": uid, "name": name, "path": path}))?;
        self.graph.describe(&mut self.client, uid)?;
        Ok(out["recent"]
            .as_array()
            .map(|r| r.iter().filter_map(J::as_str).map(str::to_string).collect())
            .unwrap_or_default())
    }

    /// Set a parameter (a form edit): one `param.set`.
    pub fn set_param(&mut self, uid: &str, name: &str, value: J) -> Result<J, ViewError> {
        let out = self.client.call("param.set", json!({"uid": uid, "name": name, "value": value}))?;
        self.sync()?;
        Ok(out)
    }

    /// Place a node of *kind* at a screen point.
    pub fn add_node(&mut self, kind: &str, at: Point) -> Result<String, ViewError> {
        let w = self.viewport.to_world(at);
        let uid = self.client.call("node.add", json!({"kind": kind, "pos": [w.x, w.y]}))?["uid"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        self.sync()?;
        self.selection = BTreeSet::from([uid.clone()]);
        Ok(uid)
    }

    /// Select every node.
    pub fn select_all(&mut self) {
        self.selection = self.graph.order.iter().cloned().collect();
    }

    /// Duplicate the selection beside itself, its wires with it (one
    /// step); the copy becomes the selection and the clipboard is kept.
    pub fn duplicate(&mut self) -> Result<Vec<String>, ViewError> {
        let kept = self.copied.take();
        let corner = self
            .selection
            .iter()
            .filter_map(|u| self.graph.nodes.get(u))
            .fold(None, |c: Option<(f64, f64)>, n| {
                Some(c.map_or(n.pos, |c| (c.0.min(n.pos.0), c.1.min(n.pos.1))))
            });
        let out = match corner {
            Some((x, y)) if self.copy()? > 0 => {
                self.paste(Point::new(x + DUPLICATE_OFFSET, y + DUPLICATE_OFFSET))
            }
            _ => Ok(Vec::new()),
        };
        self.copied = kept;
        out
    }

    /// Group the selected nodes (two or more) as one node over their
    /// panes (V6's view group): the spec laid out from where they are, its
    /// ports those not wired among them, in one `graph.apply` that first
    /// dissolves any group a selected node was in.
    pub fn group_selected(&mut self) -> Result<Option<String>, ViewError> {
        use crate::group::{build_spec, Bounds, Member};
        let uids: Vec<String> =
            self.graph.order.iter().filter(|u| self.selection.contains(*u)).cloned().collect();
        if uids.len() < 2 {
            return Ok(None);
        }
        let members: Vec<Member> = uids
            .iter()
            .filter_map(|u| {
                let n = self.graph.nodes.get(u)?;
                let r = self.layout.node(u).map_or(
                    Rect::new(n.pos.0, n.pos.1, self.metrics.node_width, self.metrics.header),
                    |b| {
                        // A pane's place is its group's: its own is where it was.
                        if b.pane.is_some() {
                            Rect::new(n.pos.0, n.pos.1, b.rect.w, b.rect.h)
                        } else {
                            b.rect
                        }
                    },
                );
                let ports = n
                    .inputs
                    .iter()
                    .map(|p| (p.name.clone(), false))
                    .chain(n.outputs.iter().map(|p| (p.name.clone(), true)));
                Some(Member {
                    uid: u.clone(),
                    bounds: Bounds { x: r.x, y: r.y, w: r.w, h: r.h },
                    title: n.title.clone(),
                    ports: ports.collect(),
                })
            })
            .collect();
        let wires: Vec<crate::group::Wire> = self
            .graph
            .wires
            .iter()
            .map(|w| (w.src.clone(), w.output.clone(), w.dst.clone(), w.input.clone()))
            .collect();
        let uid = new_uid();
        // The header colour most of them have; where none has more than
        // another, the first's (in the canvas's order).
        let colors: Vec<Option<i64>> =
            uids.iter().map(|u| self.graph.nodes.get(u).and_then(|n| n.color)).collect();
        let count = |c: &Option<i64>| colors.iter().filter(|x| *x == c).count();
        let top = colors.iter().map(count).max().unwrap_or(0);
        let color = if colors.iter().filter(|c| count(c) == top).collect::<BTreeSet<_>>().len() == 1 {
            colors.iter().find(|c| count(c) == top).copied().flatten()
        } else {
            colors.first().copied().flatten()
        };
        let spec = match build_spec(&uid, &members, &wires, color) {
            Ok(s) => s,
            // Overlapping nodes have no guillotine layout: stack them,
            // keeping where each was.
            Err(_) => {
                let stacked: Vec<Member> = members
                    .iter()
                    .enumerate()
                    .map(|(i, m)| Member {
                        bounds: Bounds { x: 0.0, y: i as f64 * 1e4, ..m.bounds },
                        ..m.clone()
                    })
                    .collect();
                let mut s =
                    build_spec(&uid, &stacked, &wires, color).map_err(|e| ViewError::new(-32602, e))?;
                let (left, top) = members
                    .iter()
                    .fold((f64::MAX, f64::MAX), |c, m| (c.0.min(m.bounds.x), c.1.min(m.bounds.y)));
                let mut offsets = serde_json::Map::new();
                for m in &members {
                    offsets.insert(m.uid.clone(), json!([m.bounds.x - left, m.bounds.y - top]));
                }
                s["offsets"] = J::Object(offsets);
                s["pos"] = json!([left, top]);
                s["size"] = json!([0.0, 0.0]);
                s
            }
        };
        let mut ops: Vec<J> = self
            .graph
            .groups
            .iter()
            .filter(|g| {
                g["members"].as_array().is_some_and(|m| {
                    m.iter().any(|u| u.as_str().is_some_and(|u| uids.iter().any(|x| x == u)))
                })
            })
            .filter_map(|g| Some(json!({"op": "remove_group", "uid": g["uuid"].as_str()?})))
            .collect();
        ops.push(json!({"op": "add_group", "spec": spec}));
        self.client
            .call("graph.apply", json!({"label": format!("Group {} nodes", uids.len()), "ops": ops}))?;
        self.sync()?;
        Ok(Some(uid))
    }

    /// Put *spec* in place of group `spec["uuid"]`'s (one undo step,
    /// *label*): its ports, layout, title, size or minimized changed.
    pub fn replace_group(&mut self, spec: J, label: &str) -> Result<(), ViewError> {
        self.replace_group_and(Some(spec), Vec::new(), label)
    }

    /// [`replace_group`](Self::replace_group) (when *spec* is given) and
    /// graph ops *more* (a member's `set_title`, say), in one step.
    pub fn replace_group_and(&mut self, spec: Option<J>, more: Vec<J>, label: &str) -> Result<(), ViewError> {
        let mut ops = more;
        if let Some(spec) = spec {
            let uid = spec["uuid"].as_str().unwrap_or_default().to_string();
            ops.push(json!({"op": "remove_group", "uid": uid}));
            ops.push(json!({"op": "add_group", "spec": spec}));
        }
        if ops.is_empty() {
            return Ok(());
        }
        self.client.call("graph.apply", json!({"label": label, "ops": ops}))?;
        self.sync()?;
        Ok(())
    }

    /// Minimize group *uid* to its header, or open it again.
    pub fn toggle_group_minimized(&mut self, uid: &str) -> Result<bool, ViewError> {
        let Some(g) = self.layout.group(uid) else { return Ok(false) };
        let mut spec = g.spec.clone();
        spec.minimized = !spec.minimized;
        spec.pos = (g.rect.x, g.rect.y);
        let label = if spec.minimized { "Minimize group" } else { "Expand group" };
        self.replace_group(spec.to_json(), label)?;
        Ok(true)
    }

    /// Group *uid*'s minimize button (V6's `_step_minimize`): full, then
    /// its ports collapsed, then minimized, then full again; with *shift*
    /// only the ports fold or unfold (a minimized group opens with them
    /// folded). One undo step.
    pub fn step_group_minimize(&mut self, uid: &str, shift: bool) -> Result<bool, ViewError> {
        let Some(g) = self.layout.group(uid) else { return Ok(false) };
        let mut spec = g.spec.clone();
        let (minimized, collapsed, label) = match (spec.minimized, spec.ports_collapsed, shift) {
            (true, _, false) => (false, false, "Expand group"),
            (true, _, true) => (false, true, "Collapse group ports"),
            (false, c, true) => (false, !c, if c { "Expand group ports" } else { "Collapse group ports" }),
            (false, false, false) => (false, true, "Collapse group ports"),
            (false, true, false) => (true, true, "Minimize group"),
        };
        spec.minimized = minimized;
        spec.ports_collapsed = collapsed;
        spec.pos = (g.rect.x, g.rect.y);
        self.replace_group(spec.to_json(), label)?;
        Ok(true)
    }

    /// The state group *uid* shows (V6's `derived_state`): its members'
    /// worst, `DISABLED` over `PASSTHROUGH` over `NORMAL`. A failed member
    /// does not change it (the failure is shown apart, as a node's is).
    pub fn group_state(&self, uid: &str) -> Option<String> {
        let g = self.layout.group(uid)?;
        let rank = |s: &str| ["NORMAL", "PASSTHROUGH", "DISABLED"].iter().position(|x| *x == s).unwrap_or(0);
        g.members
            .iter()
            .filter_map(|u| self.graph.nodes.get(u))
            .map(|n| if rank(&n.state) == 0 { "NORMAL" } else { n.state.as_str() })
            .max_by_key(|s| rank(s))
            .map(str::to_string)
    }

    /// Group *uid*'s failure: each failed member's error, "Member: error",
    /// a line each; and whether one of them waits for an edit.
    pub fn group_error(&self, uid: &str) -> Option<(String, bool)> {
        let g = self.layout.group(uid)?;
        let failed: Vec<_> =
            g.members.iter().filter_map(|u| self.graph.nodes.get(u)).filter(|n| n.error.is_some()).collect();
        if failed.is_empty() {
            return None;
        }
        let text = failed
            .iter()
            .map(|n| format!("{}: {}", n.title, n.error.as_deref().unwrap_or_default()))
            .collect::<Vec<_>>()
            .join("\n");
        Some((text, failed.iter().any(|n| n.waiting)))
    }

    /// Group *uid*'s state slider: every member to the state after the
    /// group's (NORMAL, PASSTHROUGH, DISABLED, round again), in one
    /// `graph.apply`; failed members too.
    pub fn cycle_group_state(&mut self, uid: &str) -> Result<bool, ViewError> {
        let Some(now) = self.group_state(uid) else { return Ok(false) };
        let next = match now.as_str() {
            "NORMAL" => "PASSTHROUGH",
            "PASSTHROUGH" => "DISABLED",
            _ => "NORMAL",
        };
        let members = self.layout.group(uid).map(|g| g.members.clone()).unwrap_or_default();
        let ops: Vec<J> =
            members.iter().map(|u| json!({"op": "set_state", "uid": u, "state": next})).collect();
        self.client.call("graph.apply", json!({"label": "Set group state", "ops": ops}))?;
        self.sync()?;
        Ok(true)
    }

    /// The spec of the group node *uid* is in, if any.
    pub fn group_of(&self, uid: &str) -> Option<&J> {
        self.graph
            .groups
            .iter()
            .find(|g| g["members"].as_array().is_some_and(|m| m.iter().any(|u| u.as_str() == Some(uid))))
    }

    /// Configure group *uid* (`group.update`, one undo step): a new
    /// *title*, and only the *members* given (two or more). Whether
    /// anything changed.
    pub fn update_group(
        &mut self,
        uid: &str,
        title: Option<&str>,
        members: Option<&[String]>,
    ) -> Result<bool, ViewError> {
        let mut params = json!({"uid": uid});
        if let Some(t) = title {
            params["title"] = json!(t);
        }
        if let Some(m) = members {
            params["members"] = json!(m);
        }
        let changed = self.client.call("group.update", params)?["changed"].as_bool().unwrap_or(false);
        if changed {
            self.sync()?;
        }
        Ok(changed)
    }

    /// Dissolve group *uid* (its nodes stay).
    pub fn remove_group(&mut self, uid: &str) -> Result<(), ViewError> {
        self.client.call("group.remove", json!({"uid": uid}))?;
        self.sync()?;
        Ok(())
    }

    /// Remove the groups that hold a selected node (their nodes stay).
    pub fn ungroup_selected(&mut self) -> Result<usize, ViewError> {
        let groups: Vec<String> = self
            .graph
            .groups
            .iter()
            .filter(|g| {
                g["members"]
                    .as_array()
                    .is_some_and(|m| m.iter().any(|u| u.as_str().is_some_and(|u| self.selection.contains(u))))
            })
            .filter_map(|g| g["uuid"].as_str().map(str::to_string))
            .collect();
        for uid in &groups {
            self.client.call("group.remove", json!({"uid": uid}))?;
        }
        if !groups.is_empty() {
            self.sync()?;
        }
        Ok(groups.len())
    }

    /// Remove every wire on a port (an output's fan-out, an input's
    /// source) in one `graph.apply`: one undo step. Returns how many.
    pub fn disconnect_port(&mut self, node: &str, port: &str, output: bool) -> Result<usize, ViewError> {
        let ops: Vec<J> = self
            .graph
            .wires
            .iter()
            .filter(
                |w| if output { w.src == node && w.output == port } else { w.dst == node && w.input == port },
            )
            .map(|w| json!({"op": "disconnect", "dst": w.dst, "input": w.input}))
            .collect();
        if !ops.is_empty() {
            self.client.call("graph.apply", json!({"label": "Disconnect", "ops": ops}))?;
            self.sync()?;
        }
        Ok(ops.len())
    }

    /// Remove one wire (the input it feeds).
    pub fn remove_wire(&mut self, wire: &WireView) -> Result<(), ViewError> {
        self.client.call("wire.disconnect", json!({"dst": wire.dst, "input": wire.input}))?;
        self.sync()?;
        Ok(())
    }

    /// Zoom to 1 about the middle of *screen*.
    pub fn reset_zoom(&mut self, screen: Rect) {
        // On the content's middle, as Qt's `reset_zoom`; on the screen's
        // own middle when there is none.
        let mid = Point::new(screen.x + screen.w / 2.0, screen.y + screen.h / 2.0);
        let world = self
            .layout
            .bounds()
            .map_or_else(|| self.viewport.to_world(mid), |b| Point::new(b.x + b.w / 2.0, b.y + b.h / 2.0));
        self.viewport.zoom = 1.0;
        self.center_on(world, screen);
    }

    /// Give node *uid* alone header colour *color*, a group member too
    /// (its caption's colour), in one step.
    pub fn set_node_color(&mut self, uid: &str, color: Option<i64>) -> Result<(), ViewError> {
        self.client.call(
            "graph.apply",
            json!({"label": "Change header color", "ops": [{"op": "set_color", "uid": uid, "color": color}]}),
        )?;
        self.sync().map(|_| ())
    }

    /// Give the selection's headers palette colour *color* (`None`: the
    /// theme's own), in one step (Qt's "Set Header Color").
    /// A group takes the colour on its own header; its members keep theirs.
    pub fn set_color(&mut self, color: Option<i64>) -> Result<(), ViewError> {
        let mut ops: Vec<J> = Vec::new();
        let mut groups: BTreeSet<String> = BTreeSet::new();
        for u in &self.selection {
            match self.layout.group_of(u) {
                Some(g) => {
                    if groups.insert(g.uid.clone()) {
                        let mut spec = g.spec.clone();
                        spec.color = color;
                        spec.pos = (g.rect.x, g.rect.y);
                        ops.push(json!({"op": "remove_group", "uid": g.uid}));
                        ops.push(json!({"op": "add_group", "spec": spec.to_json()}));
                    }
                }
                None => ops.push(json!({"op": "set_color", "uid": u, "color": color})),
            }
        }
        if ops.is_empty() {
            return Ok(());
        }
        self.client.call("graph.apply", json!({"label": "Change header color", "ops": ops}))?;
        self.sync().map(|_| ())
    }

    /// Frame the selection's nodes (Qt's `_focus_on_item`: a small one
    /// zooms in, up to the most, a large one out), with 5 % round it; with
    /// nothing selected, fit everything.
    pub fn focus_selection(&mut self, screen: Rect) {
        let r = self
            .selection
            .iter()
            .filter_map(|u| self.layout.node(u))
            .map(|b| b.rect)
            .reduce(|a, b| a.union(&b));
        match r {
            Some(r) => {
                let (mx, my) = (r.w * 0.05, r.h * 0.05);
                self.viewport.fit(Rect::new(r.x - mx, r.y - my, r.w + 2.0 * mx, r.h + 2.0 * my), screen, 0.0);
                self.generation += 1;
            }
            None => self.fit(screen),
        }
    }

    /// Centre *screen* on the world point *world*, zoom kept (a click on
    /// the minimap).
    pub fn center_on(&mut self, world: Point, screen: Rect) {
        let z = self.viewport.zoom;
        self.viewport.pan =
            Point::new(screen.x + screen.w / 2.0 - world.x * z, screen.y + screen.h / 2.0 - world.y * z);
        self.generation += 1;
    }

    /// The minimap's transform for its *frame*: the content and what
    /// *screen* shows, fitted in.
    pub fn map_transform(&self, screen: Rect, frame: Rect) -> crate::minimap::MapTransform {
        let ext = crate::minimap::extent(self.layout.bounds(), self.viewport.rect_to_world(screen));
        crate::minimap::MapTransform::fit(ext, frame)
    }

    /// Drop the gesture under way (a wire being drawn, a band), as Esc does.
    pub fn cancel(&mut self) {
        self.gesture = Gesture::Idle;
        self.guides.clear();
    }

    /// Remove the selected nodes (one step).
    pub fn remove_selected(&mut self) -> Result<(), ViewError> {
        if self.selection.is_empty() {
            return Ok(());
        }
        let uids: Vec<&String> = self.selection.iter().collect();
        self.client.call("node.remove", json!({"uids": uids}))?;
        self.selection.clear();
        self.sync()?;
        Ok(())
    }

    pub fn undo(&mut self) -> Result<bool, ViewError> {
        let done = self.client.call("history.undo", json!({}))?["done"].as_bool().unwrap_or(false);
        self.sync()?;
        Ok(done)
    }

    pub fn redo(&mut self) -> Result<bool, ViewError> {
        let done = self.client.call("history.redo", json!({}))?["done"].as_bool().unwrap_or(false);
        self.sync()?;
        Ok(done)
    }

    /// Move the server's background evaluation on (`graph.start`,
    /// weave-control 1.1-draft): what finished is applied, and dirty,
    /// non-manual nodes whose upstream is settled start. Returns at once; a
    /// shell calls it before each [`CanvasView::sync`], which then reads
    /// back the states (COMPUTING while a node runs) and results.
    pub fn start(&mut self) -> Result<(), ViewError> {
        if !self.background {
            return Ok(());
        }
        match self.client.call("graph.start", json!({})) {
            Ok(r) => {
                if r["host"] == json!(true) {
                    self.background = false;
                }
                Ok(())
            }
            // Not served: F5 evaluates.
            Err(e) if e.code == -32601 => {
                self.background = false;
                Ok(())
            }
            Err(e) => Err(e),
        }
    }

    /// Run the selected nodes once, manual ones too; what is below them
    /// follows. In the background (`graph.start`'s `run`) where the server
    /// has it, else `node.trigger`, which blocks until each has run.
    pub fn run_selected(&mut self) -> Result<(), ViewError> {
        let uids: Vec<String> = self.selection.iter().cloned().collect();
        if uids.is_empty() {
            return Ok(());
        }
        if self.background {
            match self.client.call("graph.start", json!({"run": uids})) {
                Ok(r) => {
                    if r["host"] == json!(true) {
                        // A canvas host ran them before it answered.
                        self.background = false;
                    }
                    return self.sync().map(|_| ());
                }
                Err(e) if e.code == -32601 => self.background = false,
                Err(e) => return Err(e),
            }
        }
        for uid in &uids {
            self.client.call("node.trigger", json!({"uid": uid}))?;
        }
        self.sync().map(|_| ())
    }

    /// Evaluate the graph (or *roots*) on the server.
    pub fn evaluate(&mut self) -> Result<J, ViewError> {
        let out = self.client.call("graph.evaluate", json!({}))?;
        self.sync()?;
        Ok(out)
    }

    // ── pointer gestures ─────────────────────────────────────────────

    pub fn hit(&self, screen: Point) -> Hit {
        self.layout.hit(self.viewport.to_world(screen), self.viewport.zoom, &self.metrics)
    }

    pub fn pointer_down(&mut self, screen: Point, button: Button, mods: Modifiers) {
        self.modifiers = mods;
        let world = self.viewport.to_world(screen);
        let grip = if button == Button::Left { self.grip_at(screen) } else { None };
        if let Some(uid) = grip {
            let from = match self.layout.group(&uid) {
                Some(g) => (g.rect.w, g.rect.h),
                None => self.layout.node(&uid).map_or((0.0, 0.0), |b| (b.rect.w, b.rect.h)),
            };
            self.selection = match self.layout.group(&uid) {
                Some(g) => g.members.iter().cloned().collect(),
                None => BTreeSet::from([uid.clone()]),
            };
            self.gesture = Gesture::Resize { uid, start: world, from };
            self.generation += 1;
            return;
        }
        if let Some((group, i)) = self.gutter_at(screen).filter(|_| button == Button::Left) {
            let g = self.layout.group(&group).expect("a gutter's group");
            self.selection = g.members.iter().cloned().collect();
            let (gutter, before) = (g.gutters[i].clone(), g.spec.layout.to_json());
            self.gesture = Gesture::Gutter { group, gutter, start: world, before };
            self.generation += 1;
            return;
        }
        self.gesture = match (button, self.hit(screen)) {
            (Button::Middle, _) | (Button::Right, Hit::Empty) => Gesture::Pan { last: screen },
            // A wired input picks its wire up by that end, as in Qt.
            (Button::Left, Hit::Port { node, name, output: false })
                if self.graph.wires.iter().any(|w| w.dst == node && w.input == name) =>
            {
                let w = self
                    .graph
                    .wires
                    .iter()
                    .find(|w| w.dst == node && w.input == name)
                    .cloned()
                    .expect("found");
                Gesture::Wire {
                    node: w.src.clone(),
                    port: w.output.clone(),
                    output: true,
                    to: world,
                    detached: Some(w),
                }
            }
            (Button::Left, Hit::Port { node, name, output }) => {
                Gesture::Wire { node, port: name, output, to: world, detached: None }
            }
            (Button::Left, Hit::Node { uid, .. }) => {
                // A group is selected, moved and toggled as one.
                let unit: Vec<String> = match self.layout.group_of(&uid) {
                    Some(g) => g.members.clone(),
                    None => vec![uid.clone()],
                };
                if mods.shift || mods.control {
                    if self.selection.contains(&uid) {
                        for u in &unit {
                            self.selection.remove(u);
                        }
                    } else {
                        self.selection.extend(unit);
                    }
                } else if !self.selection.contains(&uid) {
                    self.selection = unit.into_iter().collect();
                }
                self.selection = self.layout.whole_groups(std::mem::take(&mut self.selection));
                let from = self
                    .selection
                    .iter()
                    .filter_map(|u| Some((u.clone(), self.graph.nodes.get(u)?.pos)))
                    .collect();
                Gesture::Drag {
                    start: world,
                    from,
                    moved: false,
                    anchor: uid,
                    last: world,
                    shake: Shake::default(),
                }
            }
            (Button::Left, _) => {
                if !(mods.shift || mods.control) {
                    self.selection.clear();
                }
                Gesture::Band { start: world, to: world, add: mods.shift || mods.control }
            }
            _ => Gesture::Idle,
        };
        self.generation += 1;
    }

    /// Move the pointer: one step of the gesture state machine, one handler
    /// per state (Qt's handlers, in one place). Idle moves nothing at all.
    pub fn pointer_move(&mut self, screen: Point) {
        if matches!(self.gesture, Gesture::Idle) {
            return;
        }
        let world = self.viewport.to_world(screen);
        // The state comes out of the view for the step: a handler then holds
        // both it and the scene it changes.
        let mut gesture = std::mem::replace(&mut self.gesture, Gesture::Idle);
        match gesture {
            Gesture::Idle => {}
            Gesture::Drag { .. } => self.drag_to(&mut gesture, world),
            Gesture::Wire { .. } => self.wire_to(&mut gesture, screen, world),
            Gesture::Band { .. } => self.band_to(&mut gesture, world),
            Gesture::Resize { .. } => self.resize_to(&mut gesture, world),
            Gesture::Pan { .. } => self.pan_to(&mut gesture, screen),
            Gesture::Gutter { .. } => self.gutter_to(&mut gesture, world),
        }
        self.gesture = gesture;
        self.generation += 1;
    }

    /// The `Drag` state's move: the selection follows the pointer, held to the
    /// guides other boxes give it and then to the grid.
    fn drag_to(&mut self, gesture: &mut Gesture, world: Point) {
        let Gesture::Drag { start, from, moved, anchor, last, shake } = gesture else {
            return;
        };
        let shaken = self.shake_to_disconnect && shake.update(world.x - last.x, std::time::Instant::now());
        *last = world;
        let (mut dx, mut dy) = (world.x - start.x, world.y - start.y);
        self.guides.clear();
        if self.snap {
            let now = self.graph.nodes.get(anchor.as_str()).map(|n| n.pos);
            if let (Some(&(ax, ay)), Some(b), Some(now)) =
                (from.get(anchor.as_str()), self.layout.outer(anchor), now)
            {
                let tol = SNAP_PX / self.viewport.zoom;
                // Not what moves: the dragged nodes, their groups
                // and the panes in any group.
                let layout = &self.layout;
                let others: Vec<Rect> = layout
                    .boxes
                    .iter()
                    .filter(|o| o.pane.is_none() && !from.contains_key(&o.uid))
                    .filter(|o| {
                        o.group.is_none_or(|gi| {
                            !layout.group_boxes[gi].members.iter().any(|m| from.contains_key(m))
                        })
                    })
                    .map(|o| o.rect)
                    .collect();
                let lines = |r: &Rect, vertical: bool| {
                    if vertical {
                        [r.x, r.x + r.w / 2.0, r.x + r.w]
                    } else {
                        [r.y, r.y + r.h / 2.0, r.y + r.h]
                    }
                };
                // The anchor's box (its group's) where this move puts it.
                let mine =
                    Rect::new(b.rect.x + ax + dx - now.0, b.rect.y + ay + dy - now.1, b.rect.w, b.rect.h);
                for vertical in [true, false] {
                    let mut best: Option<(f64, f64)> = None; // (shift, line)
                    for o in &others {
                        for line in lines(o, vertical) {
                            for edge in lines(&mine, vertical) {
                                let shift = line - edge;
                                if shift.abs() <= tol && best.is_none_or(|(b, _)| shift.abs() < b.abs()) {
                                    best = Some((shift, line));
                                }
                            }
                        }
                    }
                    if let Some((shift, line)) = best {
                        if vertical {
                            dx += shift;
                        } else {
                            dy += shift;
                        }
                        self.guides.push(Guide { vertical, at: line });
                    }
                }
            }
        }
        *moved |= dx != 0.0 || dy != 0.0;
        // On the grid as it moves (Qt's `apply_grid_snapping`;
        // Shift inverts it), each node on its own, but not along
        // an axis a guide holds it to.
        let on_grid = self.grid_snap != self.modifiers.shift && self.grid > 0.0;
        let (held_x, held_y) =
            (self.guides.iter().any(|g| g.vertical), self.guides.iter().any(|g| !g.vertical));
        let grid = self.grid;
        // A group's members keep their places in it: they move by
        // what the grid makes of the group's corner.
        let corner = |uid: &str| -> Option<(f64, f64, f64, f64)> {
            let g = self.layout.group_of(uid)?;
            let lead = g.members.first()?;
            let &(lx, ly) = from.get(lead)?;
            let n = self.graph.nodes.get(lead)?;
            // The group's corner less the lead's place.
            Some((lx, ly, g.rect.x - n.pos.0, g.rect.y - n.pos.1))
        };
        let shifts: Vec<(String, (f64, f64))> = from
            .iter()
            .map(|(uid, &(x, y))| {
                let (bx, by, cx, cy) = corner(uid).unwrap_or((x, y, 0.0, 0.0));
                let (mut nx, mut ny) = (bx + dx, by + dy);
                if on_grid {
                    let (sx, sy) = crate::grid::snap((nx + cx, ny + cy), grid);
                    if !held_x {
                        nx = sx - cx;
                    }
                    if !held_y {
                        ny = sy - cy;
                    }
                }
                (uid.clone(), (x + nx - bx, y + ny - by))
            })
            .collect();
        for (uid, pos) in shifts {
            if let Some(n) = self.graph.nodes.get_mut(&uid) {
                n.pos = pos;
            }
        }
        // Curves while dragging: routing every move would lag.
        self.layout = quick_layout(&self.graph, &self.metrics, self.wire_style);
        if shaken {
            let nodes: Vec<String> = from.keys().cloned().collect();
            self.shake_off(&nodes);
        }
    }

    /// The `Wire` state's move: the wire's loose end follows the pointer,
    /// snapped to a port it can reach.
    fn wire_to(&mut self, gesture: &mut Gesture, screen: Point, world: Point) {
        let Gesture::Wire { node, port, output, to, .. } = gesture else {
            return;
        };
        // [`CanvasView::snap_target`] reads the gesture, which is out of the view
        // for this step: ask for the wire's own ports instead.
        let snapped = self.snap_target_for(node, port, *output, screen).map(|(_, _, _, at)| at);
        *to = snapped.unwrap_or(world);
    }

    /// The `Band` state's move: the rubber band's far corner.
    fn band_to(&mut self, gesture: &mut Gesture, world: Point) {
        if let Gesture::Band { to, .. } = gesture {
            *to = world;
        }
    }

    /// The `Resize` state's move: the node (or group) grows with the pointer,
    /// never past what it needs.
    fn resize_to(&mut self, gesture: &mut Gesture, world: Point) {
        let Gesture::Resize { uid, start, from } = gesture else {
            return;
        };
        let (w, h) = (from.0 + world.x - start.x, from.1 + world.y - start.y);
        let uid = uid.clone();
        // A group's least height follows its width (its panes
        // restack): the width first, then the height there.
        let least = match self.layout.group(&uid) {
            Some(g) => g.least_at(w),
            None => self.least_size(&uid),
        };
        let size = (w.max(least.0).round(), h.max(least.1).round());
        if let Some(n) = self.graph.nodes.get_mut(&uid) {
            n.size = Some(size);
        } else if let Some(g) =
            self.graph.groups.iter_mut().find(|g| g["uuid"].as_str() == Some(uid.as_str()))
        {
            // A group's size is its spec's (sent when let go).
            g["size"] = json!([size.0, size.1]);
        }
        self.layout = quick_layout(&self.graph, &self.metrics, self.wire_style);
    }

    /// The `Pan` state's move: the viewport follows the pointer.
    fn pan_to(&mut self, gesture: &mut Gesture, screen: Point) {
        let Gesture::Pan { last } = gesture else {
            return;
        };
        self.viewport.pan_by(screen.x - last.x, screen.y - last.y);
        *last = screen;
    }

    /// The `Gutter` state's move: the group's panes take the sizes the
    /// handle gives them.
    fn gutter_to(&mut self, gesture: &mut Gesture, world: Point) {
        let Gesture::Gutter { group, gutter, start, .. } = gesture else {
            return;
        };
        let by = if gutter.horizontal { world.x - start.x } else { world.y - start.y };
        let sizes = gutter.dragged(by);
        let path = gutter.path.clone();
        if let Some(g) = self.graph.groups.iter_mut().find(|g| g["uuid"].as_str() == Some(group.as_str())) {
            // The spec's layout as shown (sent when let go).
            let mut at = &mut g["layout"];
            for i in path {
                at = &mut at["children"][i];
            }
            if at.get("children").is_some() {
                at["sizes"] = json!(sizes);
            }
        }
        self.layout = quick_layout(&self.graph, &self.metrics, self.wire_style);
    }

    /// The handle between two of a group's panes under *screen*, as (the
    /// group, its index in [`GroupBox::gutters`](crate::GroupBox)): the
    /// front-most group's, a few screen px round it.
    pub fn gutter_at(&self, screen: Point) -> Option<(String, usize)> {
        let p = self.viewport.to_world(screen);
        let slack = GUTTER_SLACK_SCREEN / self.viewport.zoom;
        let front =
            self.layout.boxes.iter().rev().filter(|b| b.pane.is_none()).find(|b| b.rect.contains(p))?;
        let g = self.layout.group(&front.uid)?;
        g.gutter_at(p, slack).map(|i| (g.uid.clone(), i))
    }

    /// The node whose resize grip is under *screen*: along its whole path
    /// (`Metrics::grip`), not a minimized one, and not one another node
    /// lies over there (Qt's `ResizeHandleHandler`). The grip can reach
    /// past its node's outline.
    pub fn grip_at(&self, screen: Point) -> Option<String> {
        let p = self.viewport.to_world(screen);
        let grip = self.metrics.grip;
        let pad = grip.pad.max(GRIP_MIN_SCREEN_PAD / self.viewport.zoom);
        // A group's panes are part of it: its grip is the group's.
        let front = self
            .layout
            .boxes
            .iter()
            .rev()
            .filter(|b| b.pane.is_none())
            .find(|b| b.rect.contains(p))
            .map(|b| b.uid.as_str());
        let reach = GRIP_REACH + pad;
        self.layout
            .boxes
            .iter()
            .rev()
            .filter(|b| b.pane.is_none() && !b.minimized)
            .filter(|b| front.is_none_or(|f| f == b.uid))
            .filter(|b| !self.graph.nodes.get(&b.uid).is_some_and(|n| n.minimized))
            .find(|b| {
                let (cx, cy) = (b.rect.x + b.rect.w, b.rect.y + b.rect.h);
                (p.x - cx).abs() <= reach
                    && (p.y - cy).abs() <= reach
                    && grip.contains(Point::new(p.x - cx, p.y - cy), pad)
            })
            .map(|b| b.uid.clone())
    }

    /// The least size node *uid* resizes to: [`MIN_NODE_WIDTH`], and the
    /// height its ports and form take.
    pub fn least_size(&self, uid: &str) -> (f64, f64) {
        if let Some(g) = self.layout.group(uid) {
            return g.least_at(g.least_width);
        }
        let Some(n) = self.graph.nodes.get(uid) else { return (MIN_NODE_WIDTH, self.metrics.header) };
        let natural =
            crate::geometry::node_box(&NodeView { size: None, minimized: false, ..n.clone() }, &self.metrics);
        (MIN_NODE_WIDTH.max(n.form_width), natural.rect.h)
    }

    /// Shaken loose: every wire on *nodes* goes, in one `graph.apply`, and
    /// the drag carries on from where the nodes are.
    fn shake_off(&mut self, nodes: &[String]) {
        let ops: Vec<J> = self
            .graph
            .wires
            .iter()
            .filter(|w| nodes.contains(&w.src) || nodes.contains(&w.dst))
            .map(|w| json!({"op": "disconnect", "dst": w.dst, "input": w.input}))
            .collect();
        if ops.is_empty()
            || self.client.call("graph.apply", json!({"label": "Shake to disconnect", "ops": ops})).is_err()
        {
            return;
        }
        let held: Vec<(String, (f64, f64))> =
            nodes.iter().filter_map(|u| Some((u.clone(), self.graph.nodes.get(u)?.pos))).collect();
        let _ = self.sync();
        for (u, pos) in held {
            if let Some(n) = self.graph.nodes.get_mut(&u) {
                n.pos = pos;
            }
        }
        self.layout = quick_layout(&self.graph, &self.metrics, self.wire_style);
    }

    pub fn pointer_up(&mut self, screen: Point) -> Outcome {
        let gesture = std::mem::replace(&mut self.gesture, Gesture::Idle);
        self.guides.clear();
        self.generation += 1;
        // The release is the state machine's last step: one handler per state.
        let released = match gesture {
            Gesture::Drag { from, moved, .. } => Released::new(self.finish_drag(&from, moved)),
            Gesture::Wire { node, port, output, detached, .. } => {
                self.finish_wire(node, port, output, detached, screen)
            }
            Gesture::Gutter { group, before, .. } => Released::new(self.finish_gutter(group, before)),
            Gesture::Resize { uid, from, .. } => Released::new(self.finish_resize(uid, from)),
            Gesture::Band { start, to, add } => Released::new(self.finish_band(start, to, add)),
            Gesture::Idle | Gesture::Pan { .. } => Released::new(Ok(Outcome::None)),
        };
        match released.outcome {
            Ok(outcome) => {
                if released.changed
                    || !matches!(outcome, Outcome::None | Outcome::Selected(_) | Outcome::Dropped { .. })
                {
                    if let Err(e) = self.sync() {
                        return Outcome::Refused(e);
                    }
                }
                outcome
            }
            Err(e) => {
                // Put the scene back where the server has it.
                let _ = self.graph.load(&mut self.client);
                self.relayout();
                Outcome::Refused(e)
            }
        }
    }

    /// The `Drag` state released: where the drag left the nodes. A group among
    /// them goes back in the same step, at the place its panes were dragged to
    /// (what V6 reads it from); the rest is one `node.move`.
    fn finish_drag(
        &mut self,
        from: &BTreeMap<String, (f64, f64)>,
        moved: bool,
    ) -> Result<Outcome, ViewError> {
        if !moved {
            // A click, not a drag: nothing moved, nothing to send.
            return Ok(Outcome::None);
        }
        let moved_nodes = || Outcome::Moved(from.keys().cloned().collect());
        // Where the drag left them: on the grid already when it snaps.
        if from.keys().any(|u| self.layout.group_of(u).is_some()) {
            let mut ops: Vec<J> = from
                .keys()
                .filter_map(|u| {
                    let n = self.graph.nodes.get(u)?;
                    Some(json!({"op": "set_meta", "uid": u, "pos": [n.pos.0, n.pos.1],
                                    "size": n.size.map(|s| json!([s.0, s.1])), "minimized": n.minimized,
                                    "ports_collapsed": n.ports_collapsed}))
                })
                .collect();
            let mut moved_groups = BTreeSet::new();
            for u in from.keys() {
                if let Some(g) = self.layout.group_of(u) {
                    if moved_groups.insert(g.uid.clone()) {
                        let mut spec = g.spec.clone();
                        spec.pos = (g.rect.x, g.rect.y);
                        ops.push(json!({"op": "remove_group", "uid": g.uid}));
                        ops.push(json!({"op": "add_group", "spec": spec.to_json()}));
                    }
                }
            }
            match self.client.call("graph.apply", json!({"label": "Move nodes", "ops": ops})) {
                Ok(_) => Ok(moved_nodes()),
                Err(e) => Err(e),
            }
        } else {
            let moves: serde_json::Map<String, J> = from
                .keys()
                .filter_map(|u| {
                    Some((u.clone(), json!([self.graph.nodes.get(u)?.pos.0, self.graph.nodes.get(u)?.pos.1])))
                })
                .collect();
            match self.client.call("node.move", json!({"moves": moves})) {
                Ok(_) => Ok(moved_nodes()),
                Err(e) => Err(e),
            }
        }
    }

    /// The `Wire` state released: connect what it found under the pointer, or
    /// put a picked-up wire back, or take it away.
    fn finish_wire(
        &mut self,
        node: String,
        port: String,
        output: bool,
        detached: Option<WireView>,
        screen: Point,
    ) -> Released {
        // Whether a picked-up wire was removed (the outcome may not say so).
        let mut changed = false;
        let target = match self.hit(screen) {
            Hit::Port { node: other, name, output: other_output }
                if other_output != output && other != node =>
            {
                Some((other, name))
            }
            _ => self.snap_target_for(&node, &port, output, screen).map(|(n, p, _, _)| (n, p)),
        };
        let outcome = match (target, detached) {
            // Put back where it was: nothing changed.
            (Some((n, p)), Some(w)) if n == w.dst && p == w.input => Ok(Outcome::None),
            // Moved to another input: one step.
            (Some((dst, input)), Some(w)) => {
                let ops = json!([
                    {"op": "disconnect", "dst": w.dst, "input": w.input},
                    {"op": "connect", "src": w.src, "output": w.output, "dst": dst, "input": input},
                ]);
                match self.client.call("graph.apply", json!({"label": "Reconnect", "ops": ops})) {
                    Ok(_) => Ok(Outcome::Connected { src: w.src, output: w.output, dst, input }),
                    Err(e) => Ok(Outcome::Refused(e)),
                }
            }
            (Some((other, name)), None) => {
                let (src, out, dst, input) =
                    if output { (node, port, other, name) } else { (other, name, node, port) };
                match self.client.call(
                    "wire.connect",
                    json!({"src": src, "output": out, "dst": dst, "input": input, "replace": true}),
                ) {
                    Ok(_) => Ok(Outcome::Connected { src, output: out, dst, input }),
                    Err(e) => Ok(Outcome::Refused(e)),
                }
            }
            // Let go over nothing: a picked-up wire is removed, and
            // either way the shell offers what can take its source.
            (None, detached) if matches!(self.hit(screen), Hit::Empty) => {
                let removed = match &detached {
                    Some(w) => self
                        .client
                        .call("wire.disconnect", json!({"dst": w.dst, "input": w.input}))
                        .map(|_| ()),
                    None => Ok(()),
                };
                changed = detached.is_some();
                match removed {
                    Ok(()) => Ok(Outcome::Dropped { node, port, output, at: self.viewport.to_world(screen) }),
                    Err(e) => Ok(Outcome::Refused(e)),
                }
            }
            (None, Some(w)) => {
                changed = true;
                match self.client.call("wire.disconnect", json!({"dst": w.dst, "input": w.input})) {
                    Ok(_) => Ok(Outcome::None),
                    Err(e) => Ok(Outcome::Refused(e)),
                }
            }
            (None, None) => Ok(Outcome::None),
        };
        Released { outcome, changed }
    }

    /// The `Gutter` state released: the group's pane sizes, when the drag
    /// moved a splitter.
    fn finish_gutter(&mut self, group: String, before: J) -> Result<Outcome, ViewError> {
        match self.layout.group(&group) {
            Some(g) if g.spec.layout.to_json() != before => {
                let mut spec = g.spec.clone();
                spec.pos = (g.rect.x, g.rect.y);
                spec.size = (g.rect.w, g.rect.h);
                let ops = json!([{"op": "remove_group", "uid": group}, {"op": "add_group", "spec": spec.to_json()}]);
                self.client
                    .call("graph.apply", json!({"label": "Resize panes", "ops": ops}))
                    .map(|_| Outcome::Resized(group))
            }
            _ => Ok(Outcome::None),
        }
    }

    /// The `Resize` state released: the node's (or the group's) new size.
    fn finish_resize(&mut self, uid: String, from: (f64, f64)) -> Result<Outcome, ViewError> {
        if let Some(g) = self.layout.group(&uid) {
            if (g.rect.w, g.rect.h) == from {
                return Ok(Outcome::None);
            }
            let mut spec = g.spec.clone();
            spec.pos = (g.rect.x, g.rect.y);
            spec.size = (g.rect.w, g.rect.h);
            let ops =
                json!([{"op": "remove_group", "uid": uid}, {"op": "add_group", "spec": spec.to_json()}]);
            return self
                .client
                .call("graph.apply", json!({"label": "Resize group", "ops": ops}))
                .map(|_| Outcome::Resized(uid));
        }
        match self.graph.nodes.get(&uid).and_then(|n| n.size) {
            Some(size) if size != from => self
                .client
                .call("node.resize", json!({"uid": uid, "size": [size.0, size.1]}))
                .map(|_| Outcome::Resized(uid)),
            _ => Ok(Outcome::None),
        }
    }

    /// The `Band` state released: what the rubber band enclosed.
    fn finish_band(&mut self, start: Point, to: Point, add: bool) -> Result<Outcome, ViewError> {
        let band =
            Rect::new(start.x.min(to.x), start.y.min(to.y), (to.x - start.x).abs(), (to.y - start.y).abs());
        let hit = self.layout.select(band);
        if !add {
            self.selection.clear();
        }
        self.selection.extend(hit.iter().cloned());
        Ok(Outcome::Selected(hit))
    }

    /// Zoom by wheel *notches* around a screen point, as Qt's `wheelEvent`:
    /// each notch up zooms in by [`Viewport::ZOOM_STEP`], each down out;
    /// a notch that would leave [`Viewport::MIN_ZOOM`]..=[`Viewport::MAX_ZOOM`]
    /// is dropped, so the zoom stays on the steps.
    pub fn scroll(&mut self, at: Point, notches: i32) {
        let factor = if notches > 0 { Viewport::ZOOM_STEP } else { 1.0 / Viewport::ZOOM_STEP };
        let mut moved = false;
        for _ in 0..notches.unsigned_abs() {
            let next = self.viewport.zoom * factor;
            if !(Viewport::MIN_ZOOM..=Viewport::MAX_ZOOM).contains(&next) {
                break;
            }
            self.viewport.zoom_at(at, factor);
            moved = true;
        }
        if moved {
            self.generation += 1;
        }
    }

    /// The wire being drawn, if any: from its port to the pointer (world).
    /// The port a wire being drawn snaps to under the pointer *screen*: the
    /// nearest one it can reach within [`WIRE_SNAP_PX`], `(node, port,
    /// output, its spot)`.
    pub fn snap_target(&self, screen: Point) -> Option<(String, String, bool, Point)> {
        let Gesture::Wire { node, port, output, .. } = &self.gesture else { return None };
        self.snap_target_for(node, port, *output, screen)
    }

    fn snap_target_for(
        &self,
        node: &str,
        port: &str,
        output: bool,
        screen: Point,
    ) -> Option<(String, String, bool, Point)> {
        let from = self.port_type(node, port, output)?;
        let mut best: Option<(f64, &crate::geometry::PortSpot)> = None;
        for spot in self.layout.boxes.iter().flat_map(|b| b.ports.iter()) {
            if spot.node == node || spot.output == output {
                continue;
            }
            let s = self.viewport.to_screen(spot.at);
            let d = (s.x - screen.x).hypot(s.y - screen.y);
            if d > WIRE_SNAP_PX || best.is_some_and(|(b, _)| b <= d) {
                continue;
            }
            let Some(ty) = self.port_type(&spot.node, &spot.name, spot.output) else { continue };
            let ok = if output { self.types_connect(&from, &ty) } else { self.types_connect(&ty, &from) };
            if ok {
                best = Some((d, spot));
            }
        }
        best.map(|(_, s)| (s.node.clone(), s.name.clone(), s.output, s.at))
    }

    /// The wire picked up by its input end, while it is being moved (the
    /// painter leaves it out and draws the pending wire instead).
    pub fn detached_wire(&self) -> Option<&WireView> {
        match &self.gesture {
            Gesture::Wire { detached, .. } => detached.as_ref(),
            _ => None,
        }
    }

    ///
    /// Drawn in the wire style, as Qt's `DragTrace` takes the connection
    /// type: a polyline from the output end to the input end (the pointer
    /// stands in for the end not yet on a port), routed around the nodes
    /// in the router's style.
    pub fn pending_wire(&self) -> Option<Vec<Point>> {
        let Gesture::Wire { node, port, output, to, .. } = &self.gesture else {
            return None;
        };
        self.loose_wire(node, port, *output, *to)
    }

    /// A wire from port (*node*, *port*, *output*) to the world point *to*,
    /// drawn as [`pending_wire`](Self::pending_wire) draws one: what a
    /// shell keeps showing while the menu a dropped wire opened is up.
    pub fn loose_wire(&self, node: &str, port: &str, output: bool, to: Point) -> Option<Vec<Point>> {
        let at = self.layout.node(node)?.ports.iter().find(|p| p.name == port && p.output == output)?.at;
        let (from, end) = if output { (at, to) } else { (to, at) };
        let output = &output;
        Some(match self.wire_style {
            WireStyle::Straight => crate::geometry::straight(from, end),
            WireStyle::Angular => crate::geometry::angular(from, end),
            WireStyle::Orthogonal => {
                let rects: Vec<Rect> = self.layout.boxes.iter().map(|b| b.rect).collect();
                let own = self.layout.boxes.iter().position(|b| b.uid == node);
                let ends = if *output { (own, None) } else { (None, own) };
                crate::geometry::route_orthogonal(&rects, &[(from, end, ends.0, ends.1)])
                    .pop()
                    .filter(|r| r.len() >= 2)
                    .unwrap_or_else(|| crate::geometry::straight(from, end))
            }
            WireStyle::Curve => crate::geometry::WireCurve {
                wire: WireView {
                    src: String::new(),
                    output: String::new(),
                    dst: String::new(),
                    input: String::new(),
                },
                points: crate::geometry::curve(from, end),
                route: Vec::new(),
                dangling: false,
            }
            .polyline(32),
        })
    }

    /// Clone node *uid* beside itself (Qt's Ctrl+double-click): the whole
    /// selection when it is part of it, else that node alone.
    pub fn clone_node(&mut self, uid: &str) -> Result<Vec<String>, ViewError> {
        if !self.selection.contains(uid) {
            self.selection = BTreeSet::from([uid.to_string()]);
        }
        self.duplicate()
    }

    /// The rubber band, if any (world).
    pub fn band(&self) -> Option<Rect> {
        let Gesture::Band { start, to, .. } = &self.gesture else {
            return None;
        };
        Some(Rect::new(start.x.min(to.x), start.y.min(to.y), (to.x - start.x).abs(), (to.y - start.y).abs()))
    }
}

/// *dst* as the server names it: a type it does not list is generic.
fn resolve_generic(dst: &str, c: &BTreeMap<String, BTreeSet<String>>) -> String {
    if c.contains_key(dst) {
        dst.to_string()
    } else {
        "generic".to_string()
    }
}
