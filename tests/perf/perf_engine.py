# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Perf harness P1.1 — Qt-free engine benchmarks (PERF_REFACTOR_PLAN.md §2).

Measures, per topology and size:

* cold  — build graph, evaluate everything via ``run_graph``
* warm  — dirty the head node(s), re-settle the cascade
* topo  — ``topological_order`` alone over the full node set

Budget B3: 500-node chain settle ≤ 250 ms. The assertion ceiling is 2×
budget (500 ms) so ordinary machine noise never fails a run, only real
regressions do.

Run:  python tests/perf/perf_engine.py
Not part of the default test battery.
"""

from __future__ import annotations

import os
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__)))))

from weave.engine.graph import topological_order  # noqa: E402
from weave.engine.headless import HeadlessNode, connect, run_graph, _successors  # noqa: E402

B3_CEILING_S = 0.5  # 2x the 250 ms budget for the 500-node chain settle


class AddOne(HeadlessNode):
    def __init__(self, title: str = "AddOne"):
        super().__init__(title, inputs=["in"], outputs=["out"])

    def compute(self, inputs):
        return {"out": (inputs.get("in") or 0) + 1}


class Join(HeadlessNode):
    def __init__(self, title: str = "Join"):
        super().__init__(title, inputs=["a", "b"], outputs=["out"])

    def compute(self, inputs):
        return {"out": (inputs.get("a") or 0) + (inputs.get("b") or 0)}


def build_chain(n):
    """src -> AddOne x (n-1). Returns (all_nodes, head, tail)."""
    src = HeadlessNode("src", outputs=["out"])
    src.set_output("out", 0)
    nodes = [src]
    prev = src
    for i in range(n - 1):
        nxt = AddOne(f"n{i}")
        connect(prev.output("out"), nxt.input("in"))
        nodes.append(nxt)
        prev = nxt
    return nodes, src, prev


def build_diamond_ladder(n_diamonds):
    """src -> (a,b) -> join, repeated; ~3 nodes per rung + src."""
    src = HeadlessNode("src", outputs=["out"])
    src.set_output("out", 0)
    nodes = [src]
    prev = src
    for i in range(n_diamonds):
        a, b, j = AddOne(f"a{i}"), AddOne(f"b{i}"), Join(f"j{i}")
        connect(prev.output("out"), a.input("in"))
        connect(prev.output("out"), b.input("in"))
        connect(a.output("out"), j.input("a"))
        connect(b.output("out"), j.input("b"))
        nodes += [a, b, j]
        prev = j
    return nodes, src, prev


def build_fanout(n_leaves):
    """One source feeding n leaves."""
    src = HeadlessNode("src", outputs=["out"])
    src.set_output("out", 0)
    nodes = [src]
    for i in range(n_leaves):
        leaf = AddOne(f"leaf{i}")
        connect(src.output("out"), leaf.input("in"))
        nodes.append(leaf)
    return nodes, src, nodes[-1]


def bench(label, builder, size, expected_tail=None):
    t0 = time.perf_counter()
    nodes, head, tail = builder(size)
    t_build = time.perf_counter() - t0

    t0 = time.perf_counter()
    run_graph(nodes)
    t_cold = time.perf_counter() - t0

    if expected_tail is not None:
        got = tail.request_data("out")
        assert got == expected_tail, f"{label}: tail={got}, want {expected_tail}"

    head.set_dirty("perf")
    t0 = time.perf_counter()
    run_graph([head])
    t_warm = time.perf_counter() - t0

    t0 = time.perf_counter()
    order = topological_order(nodes, _successors)
    t_topo = time.perf_counter() - t0
    assert len(order) == len(nodes)

    print(f"{label:<22} n={len(nodes):>5}  build={t_build * 1e3:7.1f}ms  "
          f"cold={t_cold * 1e3:7.1f}ms  warm={t_warm * 1e3:7.1f}ms  "
          f"topo={t_topo * 1e3:6.2f}ms")
    return t_warm


def main():
    print(f"perf_engine — Python {sys.version.split()[0]}")
    print("-" * 78)

    for n in (100, 500, 2000):
        bench(f"chain[{n}]", build_chain, n, expected_tail=n - 1)
    warm_500 = None
    for n in (33, 166, 666):  # ~3n+1 nodes
        t = bench(f"diamond[{n}]", build_diamond_ladder, n,
                  expected_tail=None)
        if n == 166:
            warm_500 = t
    for n in (99, 499, 1999):
        bench(f"fanout[{n}]", build_fanout, n)

    # Regression gate (budget B3, 2x ceiling): 500-node chain warm settle.
    nodes, head, tail = build_chain(500)
    run_graph(nodes)
    head.set_dirty("gate")
    t0 = time.perf_counter()
    run_graph([head])
    t_gate = time.perf_counter() - t0
    print("-" * 78)
    print(f"B3 gate: 500-node chain warm settle = {t_gate * 1e3:.1f} ms "
          f"(ceiling {B3_CEILING_S * 1e3:.0f} ms)")
    assert t_gate < B3_CEILING_S, (
        f"B3 regression: warm settle {t_gate * 1e3:.1f} ms exceeds ceiling")
    if warm_500 is not None:
        pass  # informational only

    print("OK: engine perf within ceilings")


if __name__ == "__main__":
    main()
