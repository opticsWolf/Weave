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
use crate::form::Form;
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
}

/// What a gesture did when it ended.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    None,
    Moved(Vec<String>),
    Connected { src: String, output: String, dst: String, input: String },
    Refused(ViewError),
    Selected(Vec<String>),
    /// A wire let go over nothing: the shell offers the kinds that can take
    /// it ([`CanvasView::kinds_for`]) and places one with
    /// [`CanvasView::place_connected`].
    Dropped { node: String, port: String, output: bool, at: Point },
    Resized(String),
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
    h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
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

/// Optional callback measuring an extension node body: returns `(height, replaces_form)`.
pub type BodyMeasure = std::sync::Arc<dyn Fn(&NodeView) -> Option<(f64, bool)> + Send + Sync>;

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
        };
        // weave-control 1.1-draft; a server without it leaves every port open.
        if let Ok(t) = view.client.call("types.connects", json!({})) {
            view.connects = t["connects"].as_object().map(|m| {
                m.iter()
                    .map(|(k, v)| {
                        let to = v.as_array().into_iter().flatten().filter_map(|s| s.as_str().map(str::to_string));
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
                let base_h = m.form_height(shown().map(|f| f.row_size()));
                let base_w = if m.form_char > 0.0 && base_h > 0.0 {
                    crate::form::form_least_width(shown(), m.form_char) + 2.0 * m.form_inset
                } else {
                    0.0
                };
                let (h, w) = match (&self.body_measure, self.graph.nodes.get(uid)) {
                    (Some(measure), Some(node)) => {
                        let floor = if m.field_row > 0.0 { m.field_row * 2.0 } else { 40.0 };
                        match measure(node) {
                            Some((body_h, true)) => {
                                let body_h = if body_h > 0.0 { body_h } else { floor };
                                (body_h + m.form_gap, 0.0)
                            }
                            Some((body_h, false)) => {
                                let body_h = if body_h > 0.0 { body_h } else { floor };
                                let total_h = if base_h > 0.0 {
                                    base_h + body_h
                                } else {
                                    body_h + m.form_gap
                                };
                                (total_h, base_w)
                            }
                            None => (base_h, base_w),
                        }
                    }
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
        let to = crate::arrange::layered(&self.graph, &self.layout, &only, crate::arrange::Spacing::default());
        let moves: serde_json::Map<String, J> = to
            .iter()
            .filter(|(u, p)| self.graph.nodes.get(*u).is_some_and(|n| (n.pos.0 - p.x).abs() > 1e-6 || (n.pos.1 - p.y).abs() > 1e-6))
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
                let ok = if *output { self.types_connect(&from, &p.datatype) } else { self.types_connect(&p.datatype, &from) };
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
    pub fn search_kinds_for(&self, node: &str, port: &str, output: bool, query: &str) -> Vec<(String, String)> {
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
        let uids: Vec<String> = self.graph.order.iter().filter(|u| self.selection.contains(*u)).cloned().collect();
        if uids.is_empty() {
            return Ok(0);
        }
        let corner = uids.iter().filter_map(|u| self.graph.nodes.get(u)).fold((f64::MAX, f64::MAX), |c, n| {
            (c.0.min(n.pos.0), c.1.min(n.pos.1))
        });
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
            nodes.push(json!({"kind": n.kind, "title": n.title, "offset": [n.pos.0 - corner.0, n.pos.1 - corner.1],
                              "size": n.size.map(|s| json!([s.0, s.1])), "params": params}));
        }
        let index = |u: &str| uids.iter().position(|x| x == u);
        let wires = self
            .graph
            .wires
            .iter()
            .filter_map(|w| Some((index(&w.src)?, w.output.clone(), index(&w.dst)?, w.input.clone())))
            .collect();
        let n = nodes.len();
        self.copied = Some(Copied { nodes, wires });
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
            let pos = [at.x + n["offset"][0].as_f64().unwrap_or(0.0), at.y + n["offset"][1].as_f64().unwrap_or(0.0)];
            let mut op = json!({"op": "add_node", "uid": uid, "kind": n["kind"], "title": n["title"], "pos": pos,
                                "params": n["params"]});
            if !n["size"].is_null() {
                op["size"] = n["size"].clone();
            }
            ops.push(op);
        }
        for (a, out, b, input) in &c.wires {
            ops.push(json!({"op": "connect", "src": uids[*a], "output": out, "dst": uids[*b], "input": input}));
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
    pub fn table_window(&mut self, uid: &str, name: &str, row: usize, rows: Option<usize>) -> Result<J, ViewError> {
        let mut params = json!({"uid": uid, "name": name, "row": row});
        if let Some(n) = rows {
            params["rows"] = json!(n);
        }
        self.client.call("node.table", params)
    }

    /// The entries of folder *path* in permission tree (*uid*, *name*), as
    /// `(name, path, is_folder)`, folders first (`fs.list`, weave-control
    /// 1.1-draft: only under the roots the node shows the tree).
    pub fn list_folder(&mut self, uid: &str, name: &str, path: &str) -> Result<Vec<(String, String, bool)>, ViewError> {
        let out = self.client.call("fs.list", json!({"uid": uid, "name": name, "path": path}))?;
        Ok(out["entries"]
            .as_array()
            .map(|e| {
                e.iter()
                    .filter_map(|e| {
                        Some((e["name"].as_str()?.to_string(), e["path"].as_str()?.to_string(), e["dir"].as_bool()?))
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
            .fold(None, |c: Option<(f64, f64)>, n| Some(c.map_or(n.pos, |c| (c.0.min(n.pos.0), c.1.min(n.pos.1)))));
        let out = match corner {
            Some((x, y)) if self.copy()? > 0 => self.paste(Point::new(x + DUPLICATE_OFFSET, y + DUPLICATE_OFFSET)),
            _ => Ok(Vec::new()),
        };
        self.copied = kept;
        out
    }

    /// Group the selected nodes (two or more): one `group.create`.
    pub fn group_selected(&mut self) -> Result<Option<String>, ViewError> {
        let uids: Vec<&String> = self.graph.order.iter().filter(|u| self.selection.contains(*u)).collect();
        if uids.len() < 2 {
            return Ok(None);
        }
        let uid = self.client.call("group.create", json!({"uids": uids}))?["uid"].as_str().map(str::to_string);
        self.sync()?;
        Ok(uid)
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
    pub fn update_group(&mut self, uid: &str, title: Option<&str>, members: Option<&[String]>) -> Result<bool, ViewError> {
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
                g["members"].as_array().is_some_and(|m| m.iter().any(|u| u.as_str().is_some_and(|u| self.selection.contains(u))))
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
            .filter(|w| if output { w.src == node && w.output == port } else { w.dst == node && w.input == port })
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
        let world = self.layout.bounds().map_or_else(
            || self.viewport.to_world(mid),
            |b| Point::new(b.x + b.w / 2.0, b.y + b.h / 2.0),
        );
        self.viewport.zoom = 1.0;
        self.center_on(world, screen);
    }

    /// Give the selection's headers palette colour *color* (`None`: the
    /// theme's own), in one step (Qt's "Set Header Color").
    pub fn set_color(&mut self, color: Option<i64>) -> Result<(), ViewError> {
        let ops: Vec<J> = self.selection.iter().map(|u| json!({"op": "set_color", "uid": u, "color": color})).collect();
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
        let r = self.selection.iter().filter_map(|u| self.layout.node(u)).map(|b| b.rect).reduce(|a, b| a.union(&b));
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
        self.viewport.pan = Point::new(screen.x + screen.w / 2.0 - world.x * z, screen.y + screen.h / 2.0 - world.y * z);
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
            let from = self.layout.node(&uid).map_or((0.0, 0.0), |b| (b.rect.w, b.rect.h));
            self.selection = BTreeSet::from([uid.clone()]);
            self.gesture = Gesture::Resize { uid, start: world, from };
            self.generation += 1;
            return;
        }
        self.gesture = match (button, self.hit(screen)) {
            (Button::Middle, _) | (Button::Right, Hit::Empty) => Gesture::Pan { last: screen },
            // A wired input picks its wire up by that end, as in Qt.
            (Button::Left, Hit::Port { node, name, output: false })
                if self.graph.wires.iter().any(|w| w.dst == node && w.input == name) =>
            {
                let w = self.graph.wires.iter().find(|w| w.dst == node && w.input == name).cloned().expect("found");
                Gesture::Wire { node: w.src.clone(), port: w.output.clone(), output: true, to: world, detached: Some(w) }
            }
            (Button::Left, Hit::Port { node, name, output }) => {
                Gesture::Wire { node, port: name, output, to: world, detached: None }
            }
            (Button::Left, Hit::Node { uid, .. }) => {
                if mods.shift || mods.control {
                    if !self.selection.remove(&uid) {
                        self.selection.insert(uid.clone());
                    }
                } else if !self.selection.contains(&uid) {
                    self.selection = BTreeSet::from([uid.clone()]);
                }
                let from = self
                    .selection
                    .iter()
                    .filter_map(|u| Some((u.clone(), self.graph.nodes.get(u)?.pos)))
                    .collect();
                Gesture::Drag { start: world, from, moved: false, anchor: uid, last: world, shake: Shake::default() }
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

    pub fn pointer_move(&mut self, screen: Point) {
        let world = self.viewport.to_world(screen);
        match &mut self.gesture {
            Gesture::Idle => return,
            Gesture::Drag { start, from, moved, anchor, last, shake } => {
                let shaken = self.shake_to_disconnect && shake.update(world.x - last.x, std::time::Instant::now());
                *last = world;
                let (mut dx, mut dy) = (world.x - start.x, world.y - start.y);
                self.guides.clear();
                if self.snap {
                    if let (Some(&(ax, ay)), Some(b)) = (from.get(anchor.as_str()), self.layout.node(anchor)) {
                        let (w, h) = (b.rect.w, b.rect.h);
                        let tol = SNAP_PX / self.viewport.zoom;
                        let others: Vec<Rect> =
                            self.layout.boxes.iter().filter(|o| !from.contains_key(&o.uid)).map(|o| o.rect).collect();
                        let lines = |r: &Rect, vertical: bool| {
                            if vertical { [r.x, r.x + r.w / 2.0, r.x + r.w] } else { [r.y, r.y + r.h / 2.0, r.y + r.h] }
                        };
                        let mine = Rect::new(ax + dx, ay + dy, w, h);
                        for vertical in [true, false] {
                            let mut best: Option<(f64, f64)> = None; // (shift, line)
                            for o in &others {
                                for line in lines(o, vertical) {
                                    for edge in lines(&mine, vertical) {
                                        let shift = line - edge;
                                        if shift.abs() <= tol && best.map_or(true, |(b, _)| shift.abs() < b.abs()) {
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
                for (uid, (x, y)) in from.iter() {
                    if let Some(n) = self.graph.nodes.get_mut(uid) {
                        let (mut nx, mut ny) = (x + dx, y + dy);
                        if on_grid {
                            let (sx, sy) = crate::grid::snap((nx, ny), grid);
                            if !held_x {
                                nx = sx;
                            }
                            if !held_y {
                                ny = sy;
                            }
                        }
                        n.pos = (nx, ny);
                    }
                }
                // Curves while dragging: routing every move would lag.
                self.layout = quick_layout(&self.graph, &self.metrics, self.wire_style);
                if shaken {
                    let nodes: Vec<String> = from.keys().cloned().collect();
                    self.shake_off(&nodes);
                }
            }
            Gesture::Wire { .. } => {
                let snapped = self.snap_target(screen).map(|(_, _, _, at)| at);
                if let Gesture::Wire { to, .. } = &mut self.gesture {
                    *to = snapped.unwrap_or(world);
                }
            }
            Gesture::Band { to, .. } => *to = world,
            Gesture::Resize { uid, start, from } => {
                let (w, h) = (from.0 + world.x - start.x, from.1 + world.y - start.y);
                let uid = uid.clone();
                let least = self.least_size(&uid);
                if let Some(n) = self.graph.nodes.get_mut(&uid) {
                    n.size = Some((w.max(least.0).round(), h.max(least.1).round()));
                }
                self.layout = quick_layout(&self.graph, &self.metrics, self.wire_style);
            }
            Gesture::Pan { last } => {
                self.viewport.pan_by(screen.x - last.x, screen.y - last.y);
                *last = screen;
            }
        }
        self.generation += 1;
    }

    /// The node whose resize grip is under *screen*: along its whole path
    /// (`Metrics::grip`), not a minimized one, and not one another node
    /// lies over there (Qt's `ResizeHandleHandler`). The grip can reach
    /// past its node's outline.
    pub fn grip_at(&self, screen: Point) -> Option<String> {
        let p = self.viewport.to_world(screen);
        let grip = self.metrics.grip;
        let pad = grip.pad.max(GRIP_MIN_SCREEN_PAD / self.viewport.zoom);
        let front = self.layout.boxes.iter().rev().find(|b| b.rect.contains(p)).map(|b| b.uid.as_str());
        let reach = GRIP_REACH + pad;
        self.layout
            .boxes
            .iter()
            .rev()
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
        let Some(n) = self.graph.nodes.get(uid) else { return (MIN_NODE_WIDTH, self.metrics.header) };
        let natural = crate::geometry::node_box(&NodeView { size: None, minimized: false, ..n.clone() }, &self.metrics);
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
        if ops.is_empty() || self.client.call("graph.apply", json!({"label": "Shake to disconnect", "ops": ops})).is_err() {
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
        // Whether a picked-up wire was removed (the outcome may not say so).
        let mut changed = false;
        let result = match gesture {
            // Where the drag left them: on the grid already when it snaps.
            Gesture::Drag { from, moved: true, .. } => {
                let moves: serde_json::Map<String, J> = from
                    .keys()
                    .filter_map(|u| {
                        Some((
                            u.clone(),
                            json!([self.graph.nodes.get(u)?.pos.0, self.graph.nodes.get(u)?.pos.1]),
                        ))
                    })
                    .collect();
                match self.client.call("node.move", json!({"moves": moves})) {
                    Ok(_) => Ok(Outcome::Moved(from.into_keys().collect())),
                    Err(e) => Err(e),
                }
            }
            Gesture::Wire { node, port, output, detached, .. } => {
                let target = match self.hit(screen) {
                    Hit::Port { node: other, name, output: other_output } if other_output != output && other != node => {
                        Some((other, name))
                    }
                    _ => self.snap_target_for(&node, &port, output, screen).map(|(n, p, _, _)| (n, p)),
                };
                match (target, detached) {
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
                            Some(w) => self.client.call("wire.disconnect", json!({"dst": w.dst, "input": w.input})).map(|_| ()),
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
                }
            }
            Gesture::Resize { uid, from, .. } => match self.graph.nodes.get(&uid).and_then(|n| n.size) {
                Some(size) if size != from => self
                    .client
                    .call("node.resize", json!({"uid": uid, "size": [size.0, size.1]}))
                    .map(|_| Outcome::Resized(uid)),
                _ => Ok(Outcome::None),
            },
            Gesture::Band { start, to, add } => {
                let band = Rect::new(
                    start.x.min(to.x),
                    start.y.min(to.y),
                    (to.x - start.x).abs(),
                    (to.y - start.y).abs(),
                );
                let hit = self.layout.select(band);
                if !add {
                    self.selection.clear();
                }
                self.selection.extend(hit.iter().cloned());
                Ok(Outcome::Selected(hit))
            }
            _ => Ok(Outcome::None),
        };
        match result {
            Ok(outcome) => {
                if changed || !matches!(outcome, Outcome::None | Outcome::Selected(_) | Outcome::Dropped { .. }) {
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

    fn snap_target_for(&self, node: &str, port: &str, output: bool, screen: Point) -> Option<(String, String, bool, Point)> {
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
        let at = self.layout.node(node)?.ports.iter().find(|p| &p.name == port && p.output == *output)?.at;
        let (from, end) = if *output { (at, *to) } else { (*to, at) };
        Some(match self.wire_style {
            WireStyle::Straight => crate::geometry::straight(from, end),
            WireStyle::Angular => crate::geometry::angular(from, end),
            WireStyle::Orthogonal => {
                let rects: Vec<Rect> = self.layout.boxes.iter().map(|b| b.rect).collect();
                let own = self.layout.boxes.iter().position(|b| &b.uid == node);
                let ends = if *output { (own, None) } else { (None, own) };
                crate::geometry::route_orthogonal(&rects, &[(from, end, ends.0, ends.1)])
                    .pop()
                    .filter(|r| r.len() >= 2)
                    .unwrap_or_else(|| crate::geometry::straight(from, end))
            }
            WireStyle::Curve => crate::geometry::WireCurve {
                wire: WireView { src: String::new(), output: String::new(), dst: String::new(), input: String::new() },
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
