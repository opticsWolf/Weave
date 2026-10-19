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
use crate::geometry::{Hit, Layout, Metrics, Point, Rect, Viewport};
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
        };
        for uid in view.graph.order.clone() {
            view.graph.describe(&mut view.client, &uid)?;
        }
        view.relayout();
        Ok(view)
    }

    fn relayout(&mut self) {
        self.layout = Layout::of(&self.graph, &self.metrics);
        self.generation += 1;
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
                Gesture::Drag { start: world, from, moved: false }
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
            Gesture::Drag { start, from, moved } => {
                let (dx, dy) = (world.x - start.x, world.y - start.y);
                *moved |= dx != 0.0 || dy != 0.0;
                for (uid, (x, y)) in from.iter() {
                    if let Some(n) = self.graph.nodes.get_mut(uid) {
                        n.pos = (x + dx, y + dy);
                    }
                }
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
                if !matches!(outcome, Outcome::None | Outcome::Selected(_)) {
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
