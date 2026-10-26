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
use crate::geometry::{Hit, Layout, Metrics, Point, Rect, Viewport, Visible, WireStyle};
use crate::graph::{GraphModel, Stale};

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
    },
    /// A wire from a port to the pointer.
    Wire {
        node: String,
        port: String,
        output: bool,
        to: Point,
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
}

/// An alignment guide shown while dragging (world): a vertical line at
/// `x = at`, or a horizontal one at `y = at`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Guide {
    pub vertical: bool,
    pub at: f64,
}

/// How close (screen pixels) an edge or centre must come to another node's
/// to snap to it.
pub const SNAP_PX: f64 = 6.0;
/// How far a duplicate lands from what it copies (world units: a grid step).
pub const DUPLICATE_OFFSET: f64 = 20.0;

/// A copied sub-graph: nodes (kind, title, offset from the copy's corner,
/// size, values) and the wires among them, by index.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Copied {
    pub nodes: Vec<J>,
    pub wires: Vec<(usize, String, usize, String)>,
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

/// A canvas over a client.
pub struct CanvasView<C: Client> {
    pub client: C,
    pub graph: GraphModel,
    pub layout: Layout,
    pub viewport: Viewport,
    pub metrics: Metrics,
    pub selection: BTreeSet<String>,
    pub gesture: Gesture,
    /// Each node kind's declaration (`graph.kinds`), for its form.
    pub kinds: BTreeMap<String, J>,
    /// Bumped whenever what is drawn changed (a shell repaints on it).
    pub generation: u64,
    /// How wires are drawn.
    pub wire_style: WireStyle,
    /// Whether a drag snaps to other nodes' edges and centres.
    pub snap: bool,
    /// The guides of the drag in progress.
    pub guides: Vec<Guide>,
    /// Which port types connect to which (`types.connects`), when the server
    /// says: lower-case source type -> target types.
    pub connects: Option<BTreeMap<String, BTreeSet<String>>>,
    /// The last copy.
    pub copied: Option<Copied>,
}

impl<C: Client> CanvasView<C> {
    /// Open the graph *client* serves.
    pub fn open(mut client: C) -> Result<Self, ViewError> {
        let mut graph = GraphModel::new();
        graph.load(&mut client)?;
        let kinds = client.call("graph.kinds", json!({}))?["kinds"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|d| Some((d["kind"].as_str()?.to_string(), d.clone())))
            .collect();
        let metrics = Metrics::default();
        let layout = Layout::of(&graph, &metrics);
        let mut view = CanvasView {
            client,
            graph,
            layout,
            viewport: Viewport::default(),
            metrics,
            selection: BTreeSet::new(),
            gesture: Gesture::Idle,
            kinds,
            generation: 0,
            wire_style: WireStyle::Curve,
            snap: true,
            guides: Vec::new(),
            connects: None,
            copied: None,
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

    /// Each node's form height in its body, under the current metrics.
    fn measure_forms(&mut self) {
        let heights: Vec<(String, f64)> = self
            .graph
            .order
            .iter()
            .map(|uid| {
                let rows = self.form(uid).map(|f| f.fields).unwrap_or_default();
                let rows = rows.iter().filter(|f| f.visible).map(|f| matches!(f.widget, crate::form::Widget::Separator));
                (uid.clone(), self.metrics.form_height(rows))
            })
            .collect();
        for (uid, h) in heights {
            if let Some(n) = self.graph.nodes.get_mut(&uid) {
                n.form_height = h;
            }
        }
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

    /// A node's form: its declaration's rows with its current values.
    pub fn form(&self, uid: &str) -> Option<Form> {
        let node = self.graph.nodes.get(uid)?;
        let decl = self.kinds.get(&node.kind)?;
        Some(Form::from_declaration(decl).with_params(&node.params))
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
    pub fn remove_wire(&mut self, wire: &crate::graph::WireView) -> Result<(), ViewError> {
        self.client.call("wire.disconnect", json!({"dst": wire.dst, "input": wire.input}))?;
        self.sync()?;
        Ok(())
    }

    /// Zoom to 1 about the middle of *screen*.
    pub fn reset_zoom(&mut self, screen: Rect) {
        let mid = Point::new(screen.x + screen.w / 2.0, screen.y + screen.h / 2.0);
        let world = self.viewport.to_world(mid);
        self.viewport.zoom = 1.0;
        self.viewport.pan = Point::new(mid.x - world.x, mid.y - world.y);
        self.generation += 1;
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
        let world = self.viewport.to_world(screen);
        self.gesture = match (button, self.hit(screen)) {
            (Button::Middle, _) | (Button::Right, Hit::Empty) => Gesture::Pan { last: screen },
            (Button::Left, Hit::Port { node, name, output }) => {
                Gesture::Wire { node, port: name, output, to: world }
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
                Gesture::Drag { start: world, from, moved: false, anchor: uid }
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
            Gesture::Drag { start, from, moved, anchor } => {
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
                for (uid, (x, y)) in from.iter() {
                    if let Some(n) = self.graph.nodes.get_mut(uid) {
                        n.pos = (x + dx, y + dy);
                    }
                }
                // Curves while dragging: routing every move would lag.
                self.layout = Layout::of(&self.graph, &self.metrics);
            }
            Gesture::Wire { to, .. } => *to = world,
            Gesture::Band { to, .. } => *to = world,
            Gesture::Pan { last } => {
                self.viewport.pan_by(screen.x - last.x, screen.y - last.y);
                *last = screen;
            }
        }
        self.generation += 1;
    }

    pub fn pointer_up(&mut self, screen: Point) -> Outcome {
        let gesture = std::mem::replace(&mut self.gesture, Gesture::Idle);
        self.guides.clear();
        self.generation += 1;
        let result = match gesture {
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
            Gesture::Wire { node, port, output, .. } => match self.hit(screen) {
                Hit::Port { node: other, name, output: other_output }
                    if other_output != output && other != node =>
                {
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
                Hit::Empty => Ok(Outcome::Dropped { node, port, output, at: self.viewport.to_world(screen) }),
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
                if !matches!(outcome, Outcome::None | Outcome::Selected(_) | Outcome::Dropped { .. }) {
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

    /// Zoom by wheel *steps* around a screen point.
    pub fn scroll(&mut self, at: Point, steps: f64) {
        self.viewport.zoom_at(at, 1.1f64.powf(steps));
        self.generation += 1;
    }

    /// The wire being drawn, if any: from its port to the pointer (world).
    pub fn pending_wire(&self) -> Option<[Point; 4]> {
        let Gesture::Wire { node, port, output, to } = &self.gesture else {
            return None;
        };
        let from = self.layout.node(node)?.ports.iter().find(|p| &p.name == port && p.output == *output)?.at;
        Some(if *output { crate::geometry::curve(from, *to) } else { crate::geometry::curve(*to, from) })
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
