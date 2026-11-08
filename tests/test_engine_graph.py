# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Unit tests for the pure-Python engine graph core (no Qt required).

Run directly (``python tests/test_engine_graph.py``) or via pytest.
"""

from __future__ import annotations

import os
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from weave.engine.graph import GraphModel, dirty_closure, topological_order


class N:
    """Trivial identity-bearing test node."""

    def __init__(self, name: str) -> None:
        self.name = name

    def __repr__(self) -> str:
        return self.name


def _names(nodes) -> list:
    return [n.name for n in nodes]


def test_dirty_closure_diamond():
    a, b, c, d = N("a"), N("b"), N("c"), N("d")
    succ = {id(a): [b, c], id(b): [d], id(c): [d], id(d): []}
    closure = dirty_closure([a], lambda n: succ[id(n)])
    assert _names(closure) == ["a", "b", "c", "d"]


def test_dirty_closure_cycle_safe():
    a, b = N("a"), N("b")
    succ = {id(a): [b], id(b): [a]}
    closure = dirty_closure([a], lambda n: succ[id(n)])
    assert _names(closure) == ["a", "b"]


def test_topological_order_diamond():
    a, b, c, d = N("a"), N("b"), N("c"), N("d")
    succ = {id(a): [b, c], id(b): [d], id(c): [d], id(d): []}
    # Feed in scrambled order; topo must still put a first and d last.
    order = topological_order([d, c, b, a], lambda n: succ[id(n)])
    pos = {n.name: i for i, n in enumerate(order)}
    assert pos["a"] < pos["b"] and pos["a"] < pos["c"]
    assert pos["b"] < pos["d"] and pos["c"] < pos["d"]


def test_topological_order_ignores_outside_edges():
    a, b, outside = N("a"), N("b"), N("x")
    succ = {id(a): [outside], id(b): [a], id(outside): []}
    order = topological_order([a, b], lambda n: succ[id(n)])
    assert _names(order) == ["b", "a"]


def test_topological_order_cycle_appends_in_input_order():
    a, b, c = N("a"), N("b"), N("c")
    succ = {id(a): [b], id(b): [c], id(c): [b]}  # b <-> c cycle
    order = topological_order([a, b, c], lambda n: succ[id(n)])
    assert order[0] is a
    assert _names(order[1:]) == ["b", "c"]  # input order for the cyclic part


def test_graph_model_edges_and_removal():
    g = GraphModel()
    a, b, c = N("a"), N("b"), N("c")
    g.add_edge(a, b)
    g.add_edge(b, c)
    g.add_edge(a, b)  # duplicate ignored
    assert len(g) == 3
    assert _names(g.successors(a)) == ["b"]
    assert _names(g.predecessors(c)) == ["b"]
    assert _names(g.topological_order()) == ["a", "b", "c"]
    assert not g.has_cycle()

    g.add_edge(c, a)
    assert g.has_cycle()

    g.remove_node(b)
    assert len(g) == 2
    assert g.successors(a) == []
    assert _names(g.predecessors(a)) == ["c"]


def test_graph_model_dirty_closure():
    g = GraphModel()
    a, b, c, d = N("a"), N("b"), N("c"), N("d")
    g.add_edge(a, b)
    g.add_edge(b, c)
    g.add_node(d)  # disconnected
    assert _names(g.dirty_closure([a])) == ["a", "b", "c"]


def main() -> int:
    failures = 0
    for name, fn in sorted(globals().items()):
        if name.startswith("test_") and callable(fn):
            try:
                fn()
                print(f"PASS {name}")
            except AssertionError as e:
                failures += 1
                print(f"FAIL {name}: {e}", file=sys.stderr)
    return failures


if __name__ == "__main__":
    sys.exit(1 if main() else 0)
