// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Ordering queries over a successor function -- the V6 `engine/graph.py`.
//!
//! Deterministic like the Python module: ties are broken by input order,
//! and nodes left on cycles are appended in input order after the
//! acyclic part.

use std::collections::{HashMap, HashSet};
use std::hash::Hash;

/// Every node reachable from `roots` (inclusive), breadth-first, in
/// discovery order.  Cycle-safe.
pub fn dirty_closure<N, F, I>(roots: &[N], mut successors: F) -> Vec<N>
where
    N: Copy + Eq + Hash,
    F: FnMut(N) -> I,
    I: IntoIterator<Item = N>,
{
    let mut seen: HashSet<N> = HashSet::new();
    let mut queue: Vec<N> = Vec::new();
    for &root in roots {
        if seen.insert(root) {
            queue.push(root);
        }
    }
    let mut i = 0;
    while i < queue.len() {
        let node = queue[i];
        i += 1;
        for succ in successors(node) {
            if seen.insert(succ) {
                queue.push(succ);
            }
        }
    }
    queue
}

/// `nodes` ordered so every node precedes its successors (Kahn's
/// algorithm over the induced subgraph).  Returns the order and whether
/// any node sat on a cycle.
pub fn topological_order<N, F, I>(nodes: &[N], mut successors: F) -> (Vec<N>, bool)
where
    N: Copy + Eq + Hash,
    F: FnMut(N) -> I,
    I: IntoIterator<Item = N>,
{
    let index: HashMap<N, usize> = nodes.iter().enumerate().map(|(i, &n)| (n, i)).collect();
    let mut out_edges: Vec<Vec<usize>> = vec![Vec::new(); nodes.len()];
    let mut in_degree: Vec<usize> = vec![0; nodes.len()];
    for (i, &node) in nodes.iter().enumerate() {
        let mut targets = HashSet::new();
        for succ in successors(node) {
            if let Some(&j) = index.get(&succ)
                && j != i
                && targets.insert(j)
            {
                out_edges[i].push(j);
                in_degree[j] += 1;
            }
        }
    }
    let mut ready: Vec<usize> = (0..nodes.len()).filter(|&i| in_degree[i] == 0).collect();
    let mut placed = vec![false; nodes.len()];
    let mut order = Vec::with_capacity(nodes.len());
    let mut k = 0;
    while k < ready.len() {
        let i = ready[k];
        k += 1;
        order.push(nodes[i]);
        placed[i] = true;
        for &j in &out_edges[i] {
            in_degree[j] -= 1;
            if in_degree[j] == 0 {
                ready.push(j);
            }
        }
    }
    let cyclic = order.len() < nodes.len();
    if cyclic {
        order.extend((0..nodes.len()).filter(|&i| !placed[i]).map(|i| nodes[i]));
    }
    (order, cyclic)
}

/// Group an acyclic, topologically ordered `order` into levels: a node's
/// level is one past its deepest predecessor within `order`.  Nodes in a
/// level do not depend on each other and can run at the same time.
pub fn levels<N, F, I>(order: &[N], mut successors: F) -> Vec<Vec<N>>
where
    N: Copy + Eq + Hash,
    F: FnMut(N) -> I,
    I: IntoIterator<Item = N>,
{
    let mut level: HashMap<N, usize> = order.iter().map(|&n| (n, 0)).collect();
    for &node in order {
        let l = level[&node];
        for succ in successors(node) {
            if let Some(s) = level.get_mut(&succ) {
                *s = (*s).max(l + 1);
            }
        }
    }
    let depth = level.values().copied().max().map_or(0, |d| d + 1);
    let mut out: Vec<Vec<N>> = vec![Vec::new(); depth];
    for &node in order {
        out[level[&node]].push(node);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn succ(edges: &[(u32, u32)]) -> impl FnMut(u32) -> Vec<u32> + '_ {
        move |n| edges.iter().filter(|e| e.0 == n).map(|e| e.1).collect()
    }

    #[test]
    fn closure_is_breadth_first() {
        let edges = [(1, 2), (1, 3), (2, 4), (3, 4), (4, 1)];
        assert_eq!(dirty_closure(&[1], succ(&edges)), vec![1, 2, 3, 4]);
    }

    #[test]
    fn topo_breaks_ties_by_input_order_and_appends_cycles() {
        let edges = [(3, 1), (2, 1)];
        assert_eq!(topological_order(&[1, 2, 3], succ(&edges)), (vec![2, 3, 1], false));
        let cyc = [(1, 2), (2, 1), (3, 1)];
        assert_eq!(topological_order(&[1, 2, 3], succ(&cyc)), (vec![3, 1, 2], true));
    }

    #[test]
    fn levels_group_independent_nodes() {
        let edges = [(1, 3), (2, 3), (3, 4), (1, 4)];
        let (order, _) = topological_order(&[1, 2, 3, 4], succ(&edges));
        assert_eq!(levels(&order, succ(&edges)), vec![vec![1, 2], vec![3], vec![4]]);
    }
}
