# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Perf harness — undo/baseline costs at scale (PERF_REFACTOR_PLAN §5, P4.3).

P4.3 is a *watch* item: the point is to know where the cliff is before a
user hits it, not to fix anything yet. Two linear-in-node-count costs the
audit flagged:

* ``UndoManager.snapshot_widget_baselines()`` — walks every connected
  widget core (× its bindings) on every quiescence exit.
* ``RemoveNodesCommand`` — serializes full node state per delete
  (``capture_node_snapshot`` → ``node.get_state()``), and restores it all
  on undo.

We build N-node scenes (chain-connected) and time, at N = 100 / 500 / 1000:

  A. delete cycle (B6): snapshot build, redo (delete), undo (restore)
  B. snapshot_widget_baselines() over N stub widget cores (2 bindings each)

Numbers are REPORTED (this is a watch item); a generous ceiling on the
500-node delete guards against a future O(n²) regression. Not part of the
default test battery.

Run:
  python tests/perf/perf_undo.py
"""

from __future__ import annotations

import os
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__)))))
os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")

try:
    sys.stdout.reconfigure(errors="replace")  # type: ignore[union-attr]
except (AttributeError, ValueError):
    pass

from PySide6.QtWidgets import QApplication  # noqa: E402
from PySide6.QtCore import QEventLoop, QTimer  # noqa: E402

app = QApplication.instance() or QApplication(sys.argv)

from weave.canvas.core import Canvas  # noqa: E402
from weave.node.base import ActiveNode  # noqa: E402
from weave.node.port_utils import ConnectionFactory  # noqa: E402
from weave.canvas.undo_commands import (  # noqa: E402
    capture_node_snapshot, capture_node_connections, RemoveNodesCommand,
)

SIZES = (100, 500, 1000)
#: 2× the worst observed 500-node delete, as an O(n²)-regression tripwire.
DELETE_CEILING_500_S = 2.0

#: Holds each size's scene alive to the end of the run so its pending Qt
#: timers don't fire against a half-collected Canvas between sizes.
_KEEPALIVE: list = []


def pump(ms: int = 30) -> None:
    loop = QEventLoop()
    QTimer.singleShot(ms, loop.quit)
    loop.exec()


class UndoPerfNode(ActiveNode):
    """Chain-linkable node with a couple of ports (module-level so its
    class name round-trips through the RemoveNodesCommand registry map)."""

    def __init__(self, title: str = "u"):
        super().__init__(title)
        self.add_input("in", datatype="any")
        self.add_output("out", datatype="any")

    def compute(self, inputs):
        return {"out": inputs.get("in")}


class _StubCore:
    """Minimal stand-in for a WidgetCore, to measure the baseline walk
    without building real widget nodes: exposes the three attributes
    ``snapshot_widget_baselines`` reads."""

    __slots__ = ("_node_ref", "_vals")

    def __init__(self, node_ref):
        self._node_ref = node_ref
        self._vals = {"a": 0, "b": "x"}

    def bindings(self):
        return self._vals

    def get_port_value(self, port_name):
        return self._vals.get(port_name)


def build_scene(n: int):
    canvas = Canvas()
    nodes = []
    for i in range(n):
        node = UndoPerfNode(f"u{i}")
        canvas.add_node(node, ((i % 25) * 40, (i // 25) * 40))
        nodes.append(node)
    for a, b in zip(nodes, nodes[1:], strict=False):
        ConnectionFactory.create(canvas, a.outputs[0], b.inputs[0])
    pump(200)  # settle initial evaluation
    return canvas, nodes


def measure_delete_cycle(canvas, nodes):
    registry = {"UndoPerfNode": UndoPerfNode}

    t0 = time.perf_counter()
    snapshots = [capture_node_snapshot(n) for n in nodes]
    conns = []
    seen = set()
    for n in nodes:
        for c in capture_node_connections(canvas, n):
            if c not in seen:
                conns.append(c)
                seen.add(c)
    t_snapshot = time.perf_counter() - t0

    cmd = RemoveNodesCommand(snapshots, conns, registry)

    t0 = time.perf_counter()
    cmd.redo(canvas)          # delete all N nodes
    t_delete = time.perf_counter() - t0
    pump(50)

    t0 = time.perf_counter()
    cmd.undo(canvas)          # re-create all N nodes + reconnect
    t_restore = time.perf_counter() - t0
    pump(50)

    return t_snapshot, t_delete, t_restore, len(conns)


def measure_baseline_walk(canvas, nodes):
    um = canvas.undo_manager
    um._connected_cores.clear()
    for n in nodes:
        um._connected_cores[id(n)] = (_StubCore(n), None)

    # warm (uuid lookups, dict sizing) then measure
    um.snapshot_widget_baselines()
    t0 = time.perf_counter()
    um.snapshot_widget_baselines()
    t_walk = time.perf_counter() - t0
    n_base = len(um._widget_baselines)

    # Drop the stubs so they don't intercept the real delete path
    # (_on_node_removed would try to touch value_changed on them).
    um._connected_cores.clear()
    um._widget_baselines.clear()
    um._active_node_uuids.clear()
    return t_walk, n_base


def main():
    print("perf_undo — baseline + delete/undo costs at scale (P4.3 watch)")
    print("-" * 78)
    print(f"{'N':>5} | {'baseline walk':>14} | {'snapshot':>10} | "
          f"{'delete':>9} | {'restore':>9} | conns")
    print("-" * 78)

    delete_500 = None
    for n in SIZES:
        canvas, nodes = build_scene(n)
        t_walk, n_base = measure_baseline_walk(canvas, nodes)
        t_snap, t_del, t_res, n_conns = measure_delete_cycle(canvas, nodes)
        if n == 500:
            delete_500 = t_del
        print(f"{n:>5} | {t_walk * 1e3:11.2f} ms | {t_snap * 1e3:7.2f} ms | "
              f"{t_del * 1e3:6.1f} ms | {t_res * 1e3:6.1f} ms | {n_conns}")
        # Keep a reference so the scene's pending timers don't fire against a
        # half-collected Canvas between sizes; they die with the process.
        _KEEPALIVE.append((canvas, nodes))
        pump(30)

    print("-" * 78)
    if delete_500 is not None:
        status = "OK" if delete_500 < DELETE_CEILING_500_S else "OVER CEILING"
        print(f"500-node delete = {delete_500 * 1e3:.0f} ms "
              f"(ceiling {DELETE_CEILING_500_S * 1e3:.0f} ms) — {status}")
    print("Finding: baseline walk (~1.5 us/node) and snapshot/get_state "
          "(~20 us/node) are linear and cheap — NOT the cliff the audit\n"
          "         assumed. The dominant cost is undo/RESTORE of a bulk "
          "delete (~7 ms/node): fine for B6's 12-node case (~85 ms) but\n"
          "         multi-second for 500+ nodes. See PERF_REFACTOR_PLAN §8 "
          "for the watch note.")


if __name__ == "__main__":
    main()
