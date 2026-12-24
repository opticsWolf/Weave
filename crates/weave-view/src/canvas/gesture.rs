// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! The pointer gesture state machine: a press starts a [`Gesture`], each
//! move steps it (one handler per state, Qt's handlers in one place), and
//! the release ends it as one API call.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value as J, json};

use crate::client::{Client, ViewError};
use crate::geometry::{GroupBox, Hit, Layout, Point, Rect};
use crate::graph::{GraphModel, WireView};

use super::hit::HitTester;
use super::measure::relayout;
use super::{Button, CanvasView, Gesture, Guide, Modifiers, Outcome, SNAP_PX, Shake};

/// The layout while the pointer moves: in the view's wire style, the
/// router's included (a few milliseconds for a hundred wires), so routed
/// wires follow a dragged node as Qt's do.
fn quick_layout<C: Client>(view: &CanvasView<C>) -> Layout {
    Layout::styled(&view.graph, &view.metrics, view.wire_style)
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

/// The ops putting group *g* back at its place on screen, as its spec
/// (with *size* when given), in one step.
fn regroup_ops(g: &GroupBox, size: bool) -> Vec<J> {
    let mut spec = g.spec.clone();
    spec.pos = (g.rect.x, g.rect.y);
    if size {
        spec.size = (g.rect.w, g.rect.h);
    }
    vec![json!({"op": "remove_group", "uid": g.uid}), json!({"op": "add_group", "spec": spec.to_json()})]
}

/// Drives a canvas's gestures: the press, move and release handlers.
pub(super) struct GestureController<'v, C: Client> {
    view: &'v mut CanvasView<C>,
}

impl<'v, C: Client> GestureController<'v, C> {
    pub(super) fn new(view: &'v mut CanvasView<C>) -> Self {
        GestureController { view }
    }

    // ── press ────────────────────────────────────────────────────────

    /// Start the gesture a press of *button* at *screen* begins: a grip
    /// resizes, a splitter handle moves panes, a port draws a wire, a node
    /// drags, the background bands or pans.
    pub(super) fn press(&mut self, screen: Point, button: Button, mods: Modifiers) {
        self.view.modifiers = mods;
        let world = self.view.viewport.to_world(screen);
        let left = button == Button::Left;
        let (grip, gutter) = {
            let hit = HitTester::of(self.view);
            (hit.grip_at(screen).filter(|_| left), hit.gutter_at(screen).filter(|_| left))
        };
        self.view.gesture = if let Some(uid) = grip {
            self.press_grip(uid, world)
        } else if let Some((group, i)) = gutter {
            self.press_gutter(group, i, world)
        } else {
            let hit = self.view.hit(screen);
            self.press_on(button, hit, screen, world, mods)
        };
        self.view.generation += 1;
    }

    /// A press on node (or group) *uid*'s grip: it is selected and resized.
    fn press_grip(&mut self, uid: String, world: Point) -> Gesture {
        let layout = &self.view.layout;
        let from = match layout.group(&uid) {
            Some(g) => (g.rect.w, g.rect.h),
            None => layout.node(&uid).map_or((0.0, 0.0), |b| (b.rect.w, b.rect.h)),
        };
        self.view.selection = match layout.group(&uid) {
            Some(g) => g.members.iter().cloned().collect(),
            None => BTreeSet::from([uid.clone()]),
        };
        let front = self.view.selection.first().cloned().unwrap_or_else(|| uid.clone());
        self.view.raise_selected(&front);
        Gesture::Resize { uid, start: world, from }
    }

    /// A press on the handle *i* of *group*: its members are selected and
    /// the handle moves.
    fn press_gutter(&mut self, group: String, i: usize, world: Point) -> Gesture {
        let g = self.view.layout.group(&group).expect("a gutter's group");
        self.view.selection = g.members.iter().cloned().collect();
        let (gutter, before) = (g.gutters[i].clone(), g.spec.layout.to_json());
        let front = g.members[0].clone();
        self.view.raise_selected(&front);
        Gesture::Gutter { group, gutter, start: world, before }
    }

    /// A press of *button* on what *hit* found.
    fn press_on(
        &mut self,
        button: Button,
        hit: Hit,
        screen: Point,
        world: Point,
        mods: Modifiers,
    ) -> Gesture {
        match (button, hit) {
            (Button::Middle, _) | (Button::Right, Hit::Empty) => Gesture::Pan { last: screen },
            (Button::Left, Hit::Port { node, name, output }) => self.press_port(node, name, output, world),
            (Button::Left, Hit::Node { uid, .. }) => self.press_node(uid, mods, world),
            (Button::Left, _) => self.press_empty(mods, world),
            _ => Gesture::Idle,
        }
    }

    /// A press on a port draws a wire from it; a wired input picks its wire
    /// up by that end instead, as in Qt.
    fn press_port(&self, node: String, name: String, output: bool, world: Point) -> Gesture {
        let wired = if output {
            None
        } else {
            self.view.graph.wires.iter().find(|w| w.dst == node && w.input == name).cloned()
        };
        match wired {
            Some(w) => Gesture::Wire {
                node: w.src.clone(),
                port: w.output.clone(),
                output: true,
                to: world,
                detached: Some(w),
            },
            None => Gesture::Wire { node, port: name, output, to: world, detached: None },
        }
    }

    /// A press on node *uid*: it (its group, as one) joins, leaves or
    /// becomes the selection, which then drags.
    fn press_node(&mut self, uid: String, mods: Modifiers, world: Point) -> Gesture {
        let view = &mut *self.view;
        // A group is selected, moved and toggled as one.
        let unit: Vec<String> = match view.layout.group_of(&uid) {
            Some(g) => g.members.clone(),
            None => vec![uid.clone()],
        };
        if mods.shift || mods.control {
            toggle(&mut view.selection, &uid, unit);
        } else if !view.selection.contains(&uid) {
            view.selection = unit.into_iter().collect();
        }
        view.selection = view.layout.whole_groups(std::mem::take(&mut view.selection));
        if view.selection.contains(&uid) {
            view.raise_selected(&uid);
        }
        let from =
            view.selection.iter().filter_map(|u| Some((u.clone(), view.graph.nodes.get(u)?.pos))).collect();
        Gesture::Drag { start: world, from, moved: false, anchor: uid, last: world, shake: Shake::default() }
    }

    /// A press on nothing starts a rubber band, adding to the selection with
    /// Shift or Control held and replacing it otherwise.
    fn press_empty(&mut self, mods: Modifiers, world: Point) -> Gesture {
        let add = mods.shift || mods.control;
        if !add {
            self.view.selection.clear();
        }
        Gesture::Band { start: world, to: world, add }
    }

    // ── move ─────────────────────────────────────────────────────────

    /// Move the pointer: one step of the state machine. Idle moves nothing
    /// at all.
    pub(super) fn step(&mut self, screen: Point) {
        if matches!(self.view.gesture, Gesture::Idle) {
            return;
        }
        let world = self.view.viewport.to_world(screen);
        // The state comes out of the view for the step: a handler then holds
        // both it and the scene it changes.
        let mut gesture = std::mem::replace(&mut self.view.gesture, Gesture::Idle);
        match gesture {
            Gesture::Idle => {}
            Gesture::Drag { .. } => self.drag_to(&mut gesture, world),
            Gesture::Wire { .. } => self.wire_to(&mut gesture, screen, world),
            Gesture::Band { .. } => band_to(&mut gesture, world),
            Gesture::Resize { .. } => self.resize_to(&mut gesture, world),
            Gesture::Pan { .. } => self.pan_to(&mut gesture, screen),
            Gesture::Gutter { .. } => self.gutter_to(&mut gesture, world),
        }
        self.view.gesture = gesture;
        self.view.generation += 1;
    }

    /// The `Drag` state's move: the selection follows the pointer, held to
    /// the guides other boxes give it and then to the grid.
    fn drag_to(&mut self, gesture: &mut Gesture, world: Point) {
        let Gesture::Drag { start, from, moved, anchor, last, shake } = gesture else {
            return;
        };
        let shaken =
            self.view.shake_to_disconnect && shake.update(world.x - last.x, std::time::Instant::now());
        *last = world;
        self.view.guides.clear();
        let (dx, dy) = self.snap_to_guides(from, anchor, (world.x - start.x, world.y - start.y));
        *moved |= dx != 0.0 || dy != 0.0;
        self.move_dragged(from, dx, dy);
        // Curves while dragging: routing every move would lag.
        self.view.layout = quick_layout(self.view);
        if shaken {
            let nodes: Vec<String> = from.keys().cloned().collect();
            self.shake_off(&nodes);
        }
    }

    /// The drag's offset *d* held to the guides: the anchor's box (its
    /// group's) snaps to the nearest edge or centre line of another box
    /// within [`SNAP_PX`], each guide it snapped to shown.
    fn snap_to_guides(
        &mut self,
        from: &BTreeMap<String, (f64, f64)>,
        anchor: &str,
        d: (f64, f64),
    ) -> (f64, f64) {
        let view = &mut *self.view;
        if !view.snap {
            return d;
        }
        let now = view.graph.nodes.get(anchor).map(|n| n.pos);
        let (Some(&(ax, ay)), Some(b), Some(now)) = (from.get(anchor), view.layout.outer(anchor), now) else {
            return d;
        };
        let tol = SNAP_PX / view.viewport.zoom;
        let others = snap_candidates(&view.layout, |u| from.contains_key(u));
        // The anchor's box (its group's) where this move puts it.
        let mine = Rect::new(b.rect.x + ax + d.0 - now.0, b.rect.y + ay + d.1 - now.1, b.rect.w, b.rect.h);
        let mut d = [d.0, d.1];
        for (axis, vertical) in [true, false].into_iter().enumerate() {
            if let Some((shift, line)) = best_snap(&others, &mine, vertical, tol) {
                d[axis] += shift;
                view.guides.push(Guide { vertical, at: line });
            }
        }
        (d[0], d[1])
    }

    /// Put every dragged node at its start plus (*dx*, *dy*), on the grid as
    /// it moves (Qt's `apply_grid_snapping`; Shift inverts it), each node on
    /// its own, but not along an axis a guide holds it to.
    fn move_dragged(&mut self, from: &BTreeMap<String, (f64, f64)>, dx: f64, dy: f64) {
        let view = &mut *self.view;
        let on_grid = holds_to_grid(view);
        let held = (view.guides.iter().any(|g| g.vertical), view.guides.iter().any(|g| !g.vertical));
        let grid = view.grid;
        let shifts: Vec<(String, (f64, f64))> = from
            .iter()
            .map(|(uid, &(x, y))| {
                // A group's members keep their places in it: they move by
                // what the grid makes of the group's corner.
                let (bx, by, cx, cy) =
                    group_corner(&view.layout, &view.graph, from, uid).unwrap_or((x, y, 0.0, 0.0));
                let (mut nx, mut ny) = (bx + dx, by + dy);
                if on_grid {
                    let (sx, sy) = crate::grid::snap((nx + cx, ny + cy), grid);
                    if !held.0 {
                        nx = sx - cx;
                    }
                    if !held.1 {
                        ny = sy - cy;
                    }
                }
                (uid.clone(), (x + nx - bx, y + ny - by))
            })
            .collect();
        for (uid, pos) in shifts {
            if let Some(n) = view.graph.nodes.get_mut(&uid) {
                n.pos = pos;
            }
        }
    }

    /// The `Wire` state's move: the wire's loose end follows the pointer,
    /// snapped to a port it can reach.
    fn wire_to(&mut self, gesture: &mut Gesture, screen: Point, world: Point) {
        let Gesture::Wire { node, port, output, to, .. } = gesture else {
            return;
        };
        // The gesture is out of the view for this step: ask for the wire's
        // own ports.
        let snapped =
            HitTester::of(self.view).snap_target(node, port, *output, screen).map(|(_, _, _, at)| at);
        *to = snapped.unwrap_or(world);
    }

    /// The `Resize` state's move: the node (or group) grows with the
    /// pointer, never past what it needs. The two edges that move hold to
    /// the guides and then to the grid, as a drag does, each guide shown.
    fn resize_to(&mut self, gesture: &mut Gesture, world: Point) {
        let Gesture::Resize { uid, start, from } = gesture else {
            return;
        };
        let uid = uid.clone();
        let view = &mut *self.view;
        view.guides.clear();
        let (rect, moving) = match view.layout.group(&uid) {
            Some(g) => (g.rect, g.members.clone()),
            None => match view.layout.node(&uid) {
                Some(b) => (b.rect, vec![uid.clone()]),
                None => return,
            },
        };
        let others = if view.snap {
            snap_candidates(&view.layout, |u| moving.iter().any(|m| m == u))
        } else {
            Vec::new()
        };
        let (w, w_line) = held_size(view, &others, true, rect.x, from.0, world.x - start.x);
        let (h, h_line) = held_size(view, &others, false, rect.y, from.1, world.y - start.y);
        // A group's least height follows its width (its panes restack): the
        // width first, then the height there.
        let least = match view.layout.group(&uid) {
            Some(g) => g.least_at(w),
            None => view.least_size(&uid),
        };
        let size =
            (if w < least.0 { least.0.round() } else { w }, if h < least.1 { least.1.round() } else { h });
        // A guide only where the edge is on it: not past the least size.
        for (vertical, line, there) in [(true, w_line, size.0 == w), (false, h_line, size.1 == h)] {
            if let Some(at) = line.filter(|_| there) {
                view.guides.push(Guide { vertical, at });
            }
        }
        if let Some(n) = view.graph.nodes.get_mut(&uid) {
            n.size = Some(size);
        } else if let Some(g) =
            view.graph.groups.iter_mut().find(|g| g["uuid"].as_str() == Some(uid.as_str()))
        {
            // A group's size is its spec's (sent when let go).
            g["size"] = json!([size.0, size.1]);
        }
        view.layout = quick_layout(view);
    }

    /// The `Pan` state's move: the viewport follows the pointer.
    fn pan_to(&mut self, gesture: &mut Gesture, screen: Point) {
        let Gesture::Pan { last } = gesture else {
            return;
        };
        self.view.viewport.pan_by(screen.x - last.x, screen.y - last.y);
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
        let view = &mut *self.view;
        if let Some(g) = view.graph.groups.iter_mut().find(|g| g["uuid"].as_str() == Some(group.as_str())) {
            // The spec's layout as shown (sent when let go).
            let mut at = &mut g["layout"];
            for i in path {
                at = &mut at["children"][i];
            }
            if at.get("children").is_some() {
                at["sizes"] = json!(sizes);
            }
        }
        view.layout = quick_layout(view);
    }

    /// Shaken loose: every wire on *nodes* goes, in one `graph.apply`, and
    /// the drag carries on from where the nodes are.
    fn shake_off(&mut self, nodes: &[String]) {
        let view = &mut *self.view;
        let ops: Vec<J> = view
            .graph
            .wires
            .iter()
            .filter(|w| nodes.contains(&w.src) || nodes.contains(&w.dst))
            .map(|w| json!({"op": "disconnect", "dst": w.dst, "input": w.input}))
            .collect();
        if ops.is_empty()
            || view.client.call("graph.apply", json!({"label": "Shake to disconnect", "ops": ops})).is_err()
        {
            return;
        }
        let held: Vec<(String, (f64, f64))> =
            nodes.iter().filter_map(|u| Some((u.clone(), view.graph.nodes.get(u)?.pos))).collect();
        let _ = view.sync();
        for (u, pos) in held {
            if let Some(n) = view.graph.nodes.get_mut(&u) {
                n.pos = pos;
            }
        }
        view.layout = quick_layout(view);
    }

    // ── release ──────────────────────────────────────────────────────

    /// Let go at *screen*: the state machine's last step, one handler per
    /// state. What changed is read back; a refused change puts the scene
    /// back where the server has it.
    pub(super) fn release(&mut self, screen: Point) -> Outcome {
        let gesture = std::mem::replace(&mut self.view.gesture, Gesture::Idle);
        self.view.guides.clear();
        self.view.generation += 1;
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
                if (released.changed
                    || !matches!(outcome, Outcome::None | Outcome::Selected(_) | Outcome::Dropped { .. }))
                    && let Err(e) = self.view.sync()
                {
                    return Outcome::Refused(e);
                }
                outcome
            }
            Err(e) => {
                // Put the scene back where the server has it.
                let _ = self.view.graph.load(&mut self.view.client);
                relayout(self.view);
                Outcome::Refused(e)
            }
        }
    }

    /// The `Drag` state released: where the drag left the nodes (on the grid
    /// already when it snaps). A group among them goes back in the same step,
    /// at the place its panes were dragged to (what V6 reads it from); the
    /// rest is one `node.move`.
    fn finish_drag(
        &mut self,
        from: &BTreeMap<String, (f64, f64)>,
        moved: bool,
    ) -> Result<Outcome, ViewError> {
        if !moved {
            // A click, not a drag: nothing moved, nothing to send.
            return Ok(Outcome::None);
        }
        let view = &mut *self.view;
        let (method, params) = if from.keys().any(|u| view.layout.group_of(u).is_some()) {
            (
                "graph.apply",
                json!({"label": "Move nodes", "ops": grouped_move_ops(&view.layout, &view.graph, from)}),
            )
        } else {
            let moves: serde_json::Map<String, J> = from
                .keys()
                .filter_map(|u| {
                    Some((u.clone(), json!([view.graph.nodes.get(u)?.pos.0, view.graph.nodes.get(u)?.pos.1])))
                })
                .collect();
            ("node.move", json!({"moves": moves}))
        };
        view.client.call(method, params).map(|_| Outcome::Moved(from.keys().cloned().collect()))
    }

    /// The `Wire` state released: connect what it found under the pointer,
    /// or put a picked-up wire back, or take it away.
    fn finish_wire(
        &mut self,
        node: String,
        port: String,
        output: bool,
        detached: Option<WireView>,
        screen: Point,
    ) -> Released {
        let target = self.wire_target(&node, &port, output, screen);
        let outcome = match (target, detached) {
            // Put back where it was: nothing changed.
            (Some((n, p)), Some(w)) if n == w.dst && p == w.input => Ok(Outcome::None),
            // Moved to another input: one step.
            (Some((dst, input)), Some(w)) => self.reconnect(w, dst, input),
            (Some((other, name)), None) => {
                let (src, out, dst, input) =
                    if output { (node, port, other, name) } else { (other, name, node, port) };
                self.connect(src, out, dst, input)
            }
            // Let go over nothing: a picked-up wire is removed, and either
            // way the shell offers what can take its source.
            (None, detached) if matches!(self.view.hit(screen), Hit::Empty) => {
                return self.drop_wire(node, port, output, detached, screen);
            }
            (None, Some(w)) => {
                return Released {
                    outcome: self.disconnect(&w).map(|()| Outcome::None).or_else(refused),
                    changed: true,
                };
            }
            (None, None) => Ok(Outcome::None),
        };
        Released::new(outcome)
    }

    /// The port a wire from (*node*, *port*, *output*) let go at *screen*
    /// ends on: the one under the pointer, else the one it snaps to.
    fn wire_target(&self, node: &str, port: &str, output: bool, screen: Point) -> Option<(String, String)> {
        let hit = HitTester::of(self.view);
        match hit.hit(screen) {
            Hit::Port { node: other, name, output: other_output }
                if other_output != output && other != node =>
            {
                Some((other, name))
            }
            _ => hit.snap_target(node, port, output, screen).map(|(n, p, _, _)| (n, p)),
        }
    }

    /// Move picked-up wire *w* to input (*dst*, *input*), in one step.
    fn reconnect(&mut self, w: WireView, dst: String, input: String) -> Result<Outcome, ViewError> {
        let ops = json!([
            {"op": "disconnect", "dst": w.dst, "input": w.input},
            {"op": "connect", "src": w.src, "output": w.output, "dst": dst, "input": input},
        ]);
        match self.view.client.call("graph.apply", json!({"label": "Reconnect", "ops": ops})) {
            Ok(_) => Ok(Outcome::Connected { src: w.src, output: w.output, dst, input }),
            Err(e) => Ok(Outcome::Refused(e)),
        }
    }

    /// A new wire from (*src*, *output*) to (*dst*, *input*), replacing what
    /// fed that input.
    fn connect(
        &mut self,
        src: String,
        output: String,
        dst: String,
        input: String,
    ) -> Result<Outcome, ViewError> {
        match self.view.client.call(
            "wire.connect",
            json!({"src": src, "output": output, "dst": dst, "input": input, "replace": true}),
        ) {
            Ok(_) => Ok(Outcome::Connected { src, output, dst, input }),
            Err(e) => Ok(Outcome::Refused(e)),
        }
    }

    fn disconnect(&mut self, w: &WireView) -> Result<(), ViewError> {
        self.view.client.call("wire.disconnect", json!({"dst": w.dst, "input": w.input})).map(|_| ())
    }

    /// A wire let go over nothing: a picked-up one is removed, and the shell
    /// offers what can take the wire's source.
    fn drop_wire(
        &mut self,
        node: String,
        port: String,
        output: bool,
        detached: Option<WireView>,
        screen: Point,
    ) -> Released {
        let removed = match &detached {
            Some(w) => self.disconnect(w),
            None => Ok(()),
        };
        let at = self.view.viewport.to_world(screen);
        let outcome = removed.map(|()| Outcome::Dropped { node, port, output, at }).or_else(refused);
        Released { outcome, changed: detached.is_some() }
    }

    /// The `Gutter` state released: the group's pane sizes, when the drag
    /// moved a splitter.
    fn finish_gutter(&mut self, group: String, before: J) -> Result<Outcome, ViewError> {
        let view = &mut *self.view;
        match view.layout.group(&group) {
            Some(g) if g.spec.layout.to_json() != before => {
                let ops = regroup_ops(g, true);
                view.client
                    .call("graph.apply", json!({"label": "Resize panes", "ops": ops}))
                    .map(|_| Outcome::Resized(group))
            }
            _ => Ok(Outcome::None),
        }
    }

    /// The `Resize` state released: the node's (or the group's) new size.
    fn finish_resize(&mut self, uid: String, from: (f64, f64)) -> Result<Outcome, ViewError> {
        let view = &mut *self.view;
        if let Some(g) = view.layout.group(&uid) {
            if (g.rect.w, g.rect.h) == from {
                return Ok(Outcome::None);
            }
            let ops = regroup_ops(g, true);
            return view
                .client
                .call("graph.apply", json!({"label": "Resize group", "ops": ops}))
                .map(|_| Outcome::Resized(uid));
        }
        match view.graph.nodes.get(&uid).and_then(|n| n.size) {
            Some(size) if size != from => view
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
        let hit = self.view.layout.select(band);
        if !add {
            self.view.selection.clear();
        }
        self.view.selection.extend(hit.iter().cloned());
        Ok(Outcome::Selected(hit))
    }
}

/// A refusal as the release reports it: an outcome, not a failure.
fn refused(e: ViewError) -> Result<Outcome, ViewError> {
    Ok(Outcome::Refused(e))
}

/// Shift-click on *uid*: its *unit* (it, or its group) leaves the selection
/// when it is in it, and joins it otherwise.
fn toggle(selection: &mut BTreeSet<String>, uid: &str, unit: Vec<String>) {
    if selection.contains(uid) {
        for u in &unit {
            selection.remove(u);
        }
    } else {
        selection.extend(unit);
    }
}

/// The `Band` state's move: the rubber band's far corner.
fn band_to(gesture: &mut Gesture, world: Point) {
    if let Gesture::Band { to, .. } = gesture {
        *to = world;
    }
}

/// Whether what moves lands on the grid now: grid snapping, which Shift
/// inverts while it is held.
fn holds_to_grid<C: Client>(view: &CanvasView<C>) -> bool {
    view.grid_snap != view.modifiers.shift && view.grid > 0.0
}

/// The size along one axis a resize gives a box at *origin* that was *from*
/// long, its far edge pulled *by* world units: up to the nearest edge or
/// centre line of *others* within [`SNAP_PX`] (that line comes with it),
/// else to the grid when it holds. A pull too short to mean the axis leaves
/// it as it was on the grid, so widening a node does not change its height.
fn held_size<C: Client>(
    view: &CanvasView<C>,
    others: &[Rect],
    vertical: bool,
    origin: f64,
    from: f64,
    by: f64,
) -> (f64, Option<f64>) {
    if by == 0.0 {
        return (from, None);
    }
    let tol = SNAP_PX / view.viewport.zoom;
    let edge = origin + from + by;
    let line = others
        .iter()
        .flat_map(|o| snap_lines(o, vertical))
        .filter(|line| (line - edge).abs() <= tol)
        .min_by(|a, b| (a - edge).abs().total_cmp(&(b - edge).abs()));
    if let Some(line) = line {
        return (line - origin, Some(line));
    }
    if !holds_to_grid(view) {
        return ((from + by).round(), None);
    }
    if by.abs() <= tol.min(view.grid / 2.0) {
        return (from, None);
    }
    (crate::grid::snap((edge, 0.0), view.grid).0 - origin, None)
}

/// The boxes a drag or a resize snaps to: not what moves (as *moving* tells
/// by uid) -- those nodes, their groups and the panes in any group.
fn snap_candidates(layout: &Layout, moving: impl Fn(&str) -> bool) -> Vec<Rect> {
    layout
        .boxes
        .iter()
        .filter(|o| o.pane.is_none() && !moving(&o.uid))
        .filter(|o| o.group.is_none_or(|gi| !layout.group_boxes[gi].members.iter().any(|m| moving(m))))
        .map(|o| o.rect)
        .collect()
}

/// A box's three snap lines along one axis: its near edge, centre and far
/// edge (x for *vertical* guides, y otherwise).
fn snap_lines(r: &Rect, vertical: bool) -> [f64; 3] {
    if vertical { [r.x, r.x + r.w / 2.0, r.x + r.w] } else { [r.y, r.y + r.h / 2.0, r.y + r.h] }
}

/// The smallest shift within *tol* that puts one of *mine*'s lines on one of
/// *others*' along an axis, and that line: `(shift, line)`.
fn best_snap(others: &[Rect], mine: &Rect, vertical: bool, tol: f64) -> Option<(f64, f64)> {
    let mut best: Option<(f64, f64)> = None;
    let lines = others.iter().flat_map(|o| snap_lines(o, vertical));
    for (line, edge) in lines.flat_map(|line| snap_lines(mine, vertical).map(|edge| (line, edge))) {
        let shift = line - edge;
        if shift.abs() <= tol && best.is_none_or(|(b, _)| shift.abs() < b.abs()) {
            best = Some((shift, line));
        }
    }
    best
}

/// For a dragged member *uid* of a group: the lead member's start, and the
/// group's corner less the lead's place now -- what the grid snaps.
fn group_corner(
    layout: &Layout,
    graph: &GraphModel,
    from: &BTreeMap<String, (f64, f64)>,
    uid: &str,
) -> Option<(f64, f64, f64, f64)> {
    let g = layout.group_of(uid)?;
    let lead = g.members.first()?;
    let &(lx, ly) = from.get(lead)?;
    let n = graph.nodes.get(lead)?;
    Some((lx, ly, g.rect.x - n.pos.0, g.rect.y - n.pos.1))
}

/// A drag that moved group members, as one `graph.apply`: each dragged
/// node's place, and each group among them at its new place.
fn grouped_move_ops(layout: &Layout, graph: &GraphModel, from: &BTreeMap<String, (f64, f64)>) -> Vec<J> {
    let mut ops: Vec<J> = from
        .keys()
        .filter_map(|u| {
            let n = graph.nodes.get(u)?;
            Some(json!({"op": "set_meta", "uid": u, "pos": [n.pos.0, n.pos.1],
                            "size": n.size.map(|s| json!([s.0, s.1])), "minimized": n.minimized,
                            "ports_collapsed": n.ports_collapsed}))
        })
        .collect();
    let mut moved_groups = BTreeSet::new();
    for g in from.keys().filter_map(|u| layout.group_of(u)) {
        if moved_groups.insert(g.uid.clone()) {
            ops.extend(regroup_ops(g, false));
        }
    }
    ops
}
