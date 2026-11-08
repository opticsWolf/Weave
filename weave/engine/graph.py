# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Pure-Python graph core for the dataflow engine.

No Qt imports here — everything in this module is unit-testable
headless.  Nodes are arbitrary objects; identity is ``id()``-based so
unhashable objects (e.g. QGraphicsObject subclasses) work too.

Two usage styles:

* Function style — :func:`dirty_closure` and :func:`topological_order`
  take a ``successors`` callable, so callers can walk a *live*
  structure (e.g. canvas nodes via their traces) without mirroring it.
* Model style — :class:`GraphModel` holds an explicit node/edge set
  for fully headless graphs.

Ordering guarantees: results are deterministic.  Ties are broken by
input/insertion order; nodes on cycles are appended in input order
after the acyclic part (matching the engine's tolerance of cycles via
its per-request ``visited`` set).
"""

from __future__ import annotations

from typing import Any, Callable, Dict, Iterable, List, Optional

__all__ = ["GraphModel", "dirty_closure", "topological_order"]

SuccessorsFn = Callable[[Any], Iterable[Any]]


def dirty_closure(roots: Iterable[Any], successors: SuccessorsFn) -> List[Any]:
    """All nodes reachable from *roots* (inclusive), breadth-first.

    Deterministic: order is discovery order starting from the given
    root order.  Cycle-safe via an ``id()`` visited set.
    """
    seen: Dict[int, Any] = {}
    queue: List[Any] = []
    for root in roots:
        if id(root) not in seen:
            seen[id(root)] = root
            queue.append(root)

    i = 0
    while i < len(queue):
        node = queue[i]
        i += 1
        for succ in successors(node):
            if succ is not None and id(succ) not in seen:
                seen[id(succ)] = succ
                queue.append(succ)
    return queue


def topological_order(nodes: Iterable[Any], successors: SuccessorsFn) -> List[Any]:
    """Order *nodes* so that every node precedes its successors.

    Only edges between members of *nodes* are considered (induced
    subgraph).  Kahn's algorithm with deterministic tie-breaking by
    input order; any nodes left on cycles are appended in input order.
    """
    node_list = list(nodes)
    by_id = {id(n): n for n in node_list}

    # Induced-subgraph adjacency + in-degrees.
    out_edges: Dict[int, List[int]] = {id(n): [] for n in node_list}
    in_degree: Dict[int, int] = {id(n): 0 for n in node_list}
    for node in node_list:
        seen_targets = set()
        for succ in successors(node):
            sid = id(succ)
            if sid in by_id and sid != id(node) and sid not in seen_targets:
                seen_targets.add(sid)
                out_edges[id(node)].append(sid)
                in_degree[sid] += 1

    # Kahn, preserving input order among ready nodes.
    ready = [n for n in node_list if in_degree[id(n)] == 0]
    ordered: List[Any] = []
    placed = set()
    i = 0
    while i < len(ready):
        node = ready[i]
        i += 1
        ordered.append(node)
        placed.add(id(node))
        for sid in out_edges[id(node)]:
            in_degree[sid] -= 1
            if in_degree[sid] == 0:
                ready.append(by_id[sid])

    if len(ordered) < len(node_list):
        # Remainder sits on one or more cycles — append in input order.
        ordered.extend(n for n in node_list if id(n) not in placed)
    return ordered


class GraphModel:
    """Explicit node/edge store for headless graphs.

    Thin by design: enough to represent a dataflow topology and answer
    ordering queries.  Insertion order of nodes and edges is preserved
    and drives all tie-breaking.
    """

    def __init__(self) -> None:
        self._nodes: Dict[int, Any] = {}
        self._succ: Dict[int, List[Any]] = {}
        self._pred: Dict[int, List[Any]] = {}

    def __contains__(self, node: Any) -> bool:
        return id(node) in self._nodes

    def __len__(self) -> int:
        return len(self._nodes)

    @property
    def nodes(self) -> List[Any]:
        return list(self._nodes.values())

    def add_node(self, node: Any) -> None:
        if id(node) not in self._nodes:
            self._nodes[id(node)] = node
            self._succ[id(node)] = []
            self._pred[id(node)] = []

    def remove_node(self, node: Any) -> None:
        nid = id(node)
        if nid not in self._nodes:
            return
        for succ in self._succ.pop(nid):
            self._pred[id(succ)] = [p for p in self._pred[id(succ)] if id(p) != nid]
        for pred in self._pred.pop(nid):
            self._succ[id(pred)] = [s for s in self._succ[id(pred)] if id(s) != nid]
        del self._nodes[nid]

    def add_edge(self, src: Any, dst: Any) -> None:
        self.add_node(src)
        self.add_node(dst)
        if not any(id(s) == id(dst) for s in self._succ[id(src)]):
            self._succ[id(src)].append(dst)
            self._pred[id(dst)].append(src)

    def remove_edge(self, src: Any, dst: Any) -> None:
        if id(src) in self._succ:
            self._succ[id(src)] = [s for s in self._succ[id(src)] if id(s) != id(dst)]
        if id(dst) in self._pred:
            self._pred[id(dst)] = [p for p in self._pred[id(dst)] if id(p) != id(src)]

    def successors(self, node: Any) -> List[Any]:
        return list(self._succ.get(id(node), ()))

    def predecessors(self, node: Any) -> List[Any]:
        return list(self._pred.get(id(node), ()))

    def dirty_closure(self, roots: Iterable[Any]) -> List[Any]:
        return dirty_closure(roots, self.successors)

    def topological_order(self, nodes: Optional[Iterable[Any]] = None) -> List[Any]:
        return topological_order(
            self.nodes if nodes is None else nodes, self.successors)

    def has_cycle(self) -> bool:
        order = self.topological_order()
        pos = {id(n): i for i, n in enumerate(order)}
        return any(
            pos[id(node)] >= pos[id(succ)]
            for node in self.nodes
            for succ in self.successors(node)
        )
