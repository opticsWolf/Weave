// SPDX-License-Identifier: AGPL-3.0-only AND Apache-2.0
//
// The layering follows ferrum-flow 0.3.1's `LayeredDagLayout`
// (src/plugins/layout/layered_dag.rs, https://github.com/tu6ge/ferrum-flow,
// Apache-2.0); see THIRD_PARTY_NOTICES.md. Changes for Weave: node ids
// are uids and boxes come from `Layout`; positions are placed from the
// arranged nodes' top-left corner rather than the origin; nodes with no wire
// are packed in a strip under the rest (ferrum-flow's `PackIsolatedNodesLayout`
// idea, written anew); each column is centred on the tallest.

//! Arrange nodes: a layered layout for a dataflow graph.
//!
//! [`layered`] puts each node one column right of the furthest node that
//! feeds it (longest-path layering), stacks a column's nodes in their
//! existing top-to-bottom order, and packs nodes without wires into a row
//! below. A graph with a cycle falls back to a grid. The result is a map of
//! new positions that a front end sends as one `node.move`, so an arrange
//! is one undo step.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use crate::geometry::{Layout, Point, Rect};
use crate::graph::GraphModel;

/// Spacing for [`layered`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spacing {
    /// Between columns (layers).
    pub layer: f64,
    /// Between nodes in a column.
    pub sibling: f64,
}

impl Default for Spacing {
    fn default() -> Self {
        Spacing { layer: 80.0, sibling: 32.0 }
    }
}

/// New positions (top-left corners) for *only* (every node when empty).
/// Wires to nodes outside *only* do not layer it.
pub fn layered(
    graph: &GraphModel,
    layout: &Layout,
    only: &[String],
    spacing: Spacing,
) -> BTreeMap<String, Point> {
    let chosen: HashSet<&str> = if only.is_empty() {
        layout.boxes.iter().map(|b| b.uid.as_str()).collect()
    } else {
        only.iter().map(String::as_str).collect()
    };
    // In their present order: top to bottom, then left to right.
    let mut ordered: Vec<(&str, Rect)> = layout
        .boxes
        .iter()
        .filter(|b| chosen.contains(b.uid.as_str()))
        .map(|b| (b.uid.as_str(), b.rect))
        .collect();
    if ordered.is_empty() {
        return BTreeMap::new();
    }
    ordered.sort_by(|a, b| a.1.y.total_cmp(&b.1.y).then(a.1.x.total_cmp(&b.1.x)));
    let rect: HashMap<&str, Rect> = ordered.iter().copied().collect();
    let origin = ordered
        .iter()
        .fold(Point::new(f64::MAX, f64::MAX), |o, (_, r)| Point::new(o.x.min(r.x), o.y.min(r.y)));

    let mut edges: Vec<(&str, &str)> = Vec::new();
    for w in &graph.wires {
        if w.src != w.dst && rect.contains_key(w.src.as_str()) && rect.contains_key(w.dst.as_str()) {
            edges.push((w.src.as_str(), w.dst.as_str()));
        }
    }
    edges.sort();
    edges.dedup();
    let wired: HashSet<&str> = edges.iter().flat_map(|(a, b)| [*a, *b]).collect();
    let (connected, isolated): (Vec<_>, Vec<_>) =
        ordered.iter().map(|(u, _)| *u).partition(|u| wired.contains(u));

    let mut out = BTreeMap::new();
    let mut bottom = origin.y;
    match assign_layers(&connected, &edges) {
        Some(layers) => {
            let max_layer = layers.values().copied().max().unwrap_or(0);
            let mut columns: Vec<Vec<&str>> = vec![Vec::new(); max_layer + 1];
            for u in &connected {
                columns[layers[u]].push(u);
            }
            let widths: Vec<f64> =
                columns.iter().map(|c| c.iter().map(|u| rect[u].w).fold(0.0, f64::max)).collect();
            let heights: Vec<f64> = columns
                .iter()
                .map(|c| {
                    c.iter().map(|u| rect[u].h).sum::<f64>()
                        + spacing.sibling * c.len().saturating_sub(1) as f64
                })
                .collect();
            let tallest = heights.iter().copied().fold(0.0, f64::max);
            let mut x = origin.x;
            for (i, col) in columns.iter().enumerate() {
                let mut y = origin.y + (tallest - heights[i]) / 2.0;
                for u in col {
                    out.insert(u.to_string(), Point::new(x, y));
                    y += rect[u].h + spacing.sibling;
                }
                x += widths[i] + spacing.layer;
            }
            if !connected.is_empty() {
                bottom = origin.y + tallest + spacing.layer / 2.0;
            }
        }
        None => {
            // A cycle: a grid, in the present order.
            let cols = (connected.len() as f64).sqrt().ceil().max(1.0) as usize;
            let cw = connected.iter().map(|u| rect[u].w).fold(0.0, f64::max) + spacing.layer;
            let ch = connected.iter().map(|u| rect[u].h).fold(0.0, f64::max) + spacing.sibling;
            for (i, u) in connected.iter().enumerate() {
                out.insert(
                    u.to_string(),
                    Point::new(origin.x + (i % cols) as f64 * cw, origin.y + (i / cols) as f64 * ch),
                );
            }
            if !connected.is_empty() {
                bottom = origin.y + connected.len().div_ceil(cols) as f64 * ch + spacing.layer / 2.0;
            }
        }
    }
    let mut x = origin.x;
    for u in isolated {
        out.insert(u.to_string(), Point::new(x, bottom));
        x += rect[u].w + spacing.sibling;
    }
    out
}

/// Longest-path layers, or `None` for a graph with a cycle.
fn assign_layers<'a>(nodes: &[&'a str], edges: &[(&'a str, &'a str)]) -> Option<HashMap<&'a str, usize>> {
    let mut indegree: HashMap<&str, usize> = nodes.iter().map(|u| (*u, 0)).collect();
    let mut next: HashMap<&str, Vec<&str>> = HashMap::new();
    for (a, b) in edges {
        *indegree.entry(b).or_default() += 1;
        next.entry(a).or_default().push(b);
    }
    // Sources in their present order.
    let mut queue: VecDeque<&str> = nodes.iter().copied().filter(|u| indegree[u] == 0).collect();
    let mut topo = Vec::new();
    let mut left = indegree.clone();
    while let Some(u) = queue.pop_front() {
        topo.push(u);
        for v in next.get(u).into_iter().flatten() {
            let d = left.get_mut(v).expect("a node");
            *d -= 1;
            if *d == 0 {
                queue.push_back(v);
            }
        }
    }
    if topo.len() != nodes.len() {
        return None;
    }
    let mut layer: HashMap<&str, usize> = nodes.iter().map(|u| (*u, 0)).collect();
    for u in &topo {
        let lu = layer[u];
        for v in next.get(u).into_iter().flatten() {
            let lv = layer.get_mut(v).expect("a node");
            *lv = (*lv).max(lu + 1);
        }
    }
    Some(layer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::Metrics;
    use crate::graph::{GraphModel, NodeView, PortView, WireView};

    fn node(uid: &str, x: f64, y: f64) -> NodeView {
        let port = |n: &str| PortView {
            name: n.into(),
            datatype: "any".into(),
            type_label: "Any".into(),
            connected: false,
        };
        let mut n =
            NodeView::from_json(&serde_json::json!({"uid": uid, "kind": "K", "title": uid, "pos": [x, y]}));
        n.inputs = vec![port("in")];
        n.outputs = vec![port("out")];
        n
    }

    fn graph(nodes: &[(&str, f64, f64)], wires: &[(&str, &str)]) -> GraphModel {
        let mut g = GraphModel::new();
        for (u, x, y) in nodes {
            g.insert(node(u, *x, *y));
        }
        g.wires = wires
            .iter()
            .map(|(a, b)| WireView {
                src: a.to_string(),
                output: "out".into(),
                dst: b.to_string(),
                input: "in".into(),
            })
            .collect();
        g
    }

    #[test]
    fn a_chain_runs_left_to_right_and_a_lone_node_goes_below() {
        let g = graph(
            &[("a", 500.0, 300.0), ("b", 0.0, 0.0), ("c", 900.0, 900.0), ("lone", 50.0, 50.0)],
            &[("a", "b"), ("b", "c")],
        );
        let layout = Layout::of(&g, &Metrics::default());
        let to = layered(&g, &layout, &[], Spacing::default());
        assert_eq!(to.len(), 4);
        assert!(to["a"].x < to["b"].x && to["b"].x < to["c"].x, "{to:?}");
        assert!((to["a"].y - to["b"].y).abs() < 1e-9, "one per column, centred alike");
        assert!(to["lone"].y > to["a"].y, "isolated nodes in a strip below");
        let corner = Point::new(0.0, 0.0);
        assert!(to.values().all(|p| p.x >= corner.x && p.y >= corner.y), "placed from the nodes' top-left");
    }

    #[test]
    fn a_fan_in_takes_the_longest_path_and_siblings_stack() {
        let g = graph(
            &[("s1", 0.0, 0.0), ("s2", 0.0, 200.0), ("m", 0.0, 400.0), ("t", 0.0, 600.0)],
            &[("s1", "t"), ("s2", "m"), ("m", "t")],
        );
        let layout = Layout::of(&g, &Metrics::default());
        let to = layered(&g, &layout, &[], Spacing::default());
        assert!(
            (to["s1"].x - to["s2"].x).abs() < 1e-9 && to["s1"].y < to["s2"].y,
            "sources share column 0, in order"
        );
        assert!(to["m"].x > to["s2"].x && to["t"].x > to["m"].x, "t sits after m, its longest path");
    }

    #[test]
    fn a_cycle_falls_back_to_a_grid_and_only_the_chosen_move() {
        let g = graph(
            &[("a", 0.0, 0.0), ("b", 300.0, 0.0), ("c", 600.0, 0.0)],
            &[("a", "b"), ("b", "a"), ("b", "c")],
        );
        let layout = Layout::of(&g, &Metrics::default());
        let to = layered(&g, &layout, &[], Spacing::default());
        assert_eq!(to.len(), 3);
        let some = layered(&g, &layout, &["a".into(), "c".into()], Spacing::default());
        assert_eq!(some.keys().cloned().collect::<Vec<_>>(), ["a", "c"]);
    }
}
