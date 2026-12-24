// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! What lies under the pointer: nodes, ports, grips, splitter handles, and
//! the ports a wire being drawn may end on.

use std::collections::{BTreeMap, BTreeSet};

use crate::client::Client;
use crate::geometry::{Hit, Layout, Metrics, Point, PortSpot, Viewport};
use crate::graph::GraphModel;

use super::{CanvasView, GRIP_MIN_SCREEN_PAD, GRIP_REACH, GUTTER_SLACK_SCREEN, WIRE_SNAP_PX};

/// The parts of a canvas hit testing reads: the scene as laid out, the
/// viewport it is seen through, and which port types connect.
pub(super) struct HitTester<'a> {
    graph: &'a GraphModel,
    layout: &'a Layout,
    viewport: &'a Viewport,
    metrics: &'a Metrics,
    connects: Option<&'a BTreeMap<String, BTreeSet<String>>>,
}

impl<'a> HitTester<'a> {
    pub(super) fn of<C: Client>(view: &'a CanvasView<C>) -> Self {
        HitTester {
            graph: &view.graph,
            layout: &view.layout,
            viewport: &view.viewport,
            metrics: &view.metrics,
            connects: view.connects.as_ref(),
        }
    }

    pub(super) fn hit(&self, screen: Point) -> Hit {
        self.layout.hit(self.viewport.to_world(screen), self.viewport.zoom, self.metrics)
    }

    /// Whether a wire may run from an output of type *src* to an input of
    /// type *dst* (`types.connects`; open when the server does not say).
    pub(super) fn types_connect(&self, src: &str, dst: &str) -> bool {
        let Some(c) = self.connects else { return true };
        let (src, dst) = (src.to_lowercase(), dst.to_lowercase());
        match c.get(&src) {
            Some(to) => to.contains(&dst) || to.contains(&resolve_generic(&dst, c)),
            // A type the server does not know is generic, which reaches only generic.
            None => c.get("generic").is_some_and(|to| to.contains(&dst)) || dst == "any" || dst == "generic",
        }
    }

    /// The data type of port (*node*, *port*, *output*).
    pub(super) fn port_type(&self, node: &str, port: &str, output: bool) -> Option<String> {
        let n = self.graph.nodes.get(node)?;
        let side = if output { &n.outputs } else { &n.inputs };
        side.iter().find(|p| p.name == port).map(|p| p.datatype.clone())
    }

    /// Whether a wire from a port of type *from* (an output when *output*)
    /// can end on a port of type *to*.
    fn reaches(&self, from: &str, to: &str, output: bool) -> bool {
        if output { self.types_connect(from, to) } else { self.types_connect(to, from) }
    }

    /// The ports a wire drawn from (*node*, *port*, *output*) can end on.
    pub(super) fn wire_targets(
        &self,
        node: &str,
        port: &str,
        output: bool,
    ) -> BTreeSet<(String, String, bool)> {
        let Some(from) = self.port_type(node, port, output) else { return BTreeSet::new() };
        let mut out = BTreeSet::new();
        for n in self.graph.ordered().filter(|n| n.uid != node) {
            let side = if output { &n.inputs } else { &n.outputs };
            for p in side.iter().filter(|p| self.reaches(&from, &p.datatype, output)) {
                out.insert((n.uid.clone(), p.name.clone(), !output));
            }
        }
        out
    }

    /// The port a wire drawn from (*node*, *port*, *output*) snaps to under
    /// the pointer *screen*: the nearest one it can reach within
    /// [`WIRE_SNAP_PX`], `(node, port, output, its spot)`.
    pub(super) fn snap_target(
        &self,
        node: &str,
        port: &str,
        output: bool,
        screen: Point,
    ) -> Option<(String, String, bool, Point)> {
        let from = self.port_type(node, port, output)?;
        let mut best: Option<(f64, &PortSpot)> = None;
        let boxes = self.layout.boxes.iter().enumerate();
        for (i, spot) in boxes.flat_map(|(i, b)| b.ports.iter().map(move |p| (i, p))) {
            if spot.node == node || spot.output == output || self.layout.covered(i, spot.at) {
                continue;
            }
            let s = self.viewport.to_screen(spot.at);
            let d = (s.x - screen.x).hypot(s.y - screen.y);
            if d > WIRE_SNAP_PX || best.is_some_and(|(b, _)| b <= d) {
                continue;
            }
            let Some(ty) = self.port_type(&spot.node, &spot.name, spot.output) else { continue };
            if self.reaches(&from, &ty, output) {
                best = Some((d, spot));
            }
        }
        best.map(|(_, s)| (s.node.clone(), s.name.clone(), s.output, s.at))
    }

    /// The front-most box (not a pane) under the world point *p*.
    fn front_at(&self, p: Point) -> Option<&'a str> {
        self.layout
            .boxes
            .iter()
            .rev()
            .filter(|b| b.pane.is_none())
            .find(|b| b.rect.contains(p))
            .map(|b| b.uid.as_str())
    }

    /// The handle between two of a group's panes under *screen*, as (the
    /// group, its index in its gutters): the front-most group's, a few
    /// screen px round it.
    pub(super) fn gutter_at(&self, screen: Point) -> Option<(String, usize)> {
        let p = self.viewport.to_world(screen);
        let slack = GUTTER_SLACK_SCREEN / self.viewport.zoom;
        let g = self.layout.group(self.front_at(p)?)?;
        g.gutter_at(p, slack).map(|i| (g.uid.clone(), i))
    }

    /// The node whose resize grip is under *screen*: along its whole path
    /// (`Metrics::grip`), not a minimized one, and not one another node lies
    /// over there (Qt's `ResizeHandleHandler`). The grip can reach past its
    /// node's outline.
    pub(super) fn grip_at(&self, screen: Point) -> Option<String> {
        let p = self.viewport.to_world(screen);
        let grip = self.metrics.grip;
        let pad = grip.pad.max(GRIP_MIN_SCREEN_PAD / self.viewport.zoom);
        // A group's panes are part of it: its grip is the group's.
        let front = self.front_at(p);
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
}

/// *dst* as the server names it: a type it does not list is generic.
fn resolve_generic(dst: &str, c: &BTreeMap<String, BTreeSet<String>>) -> String {
    if c.contains_key(dst) { dst.to_string() } else { "generic".to_string() }
}
