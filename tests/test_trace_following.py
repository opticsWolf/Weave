# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Trace-following robustness.

1. Moving a node updates its connected traces (position-driven via
   Node.itemChange — covers drags that start on embedded body widgets).
2. Fault isolation: one dead/stale trace must not stop the remaining
   healthy traces from following (the "traces forget to follow" bug),
   and the dead trace is pruned from the port registries.
3. The trace boundingRect covers the outline/shadow overdraw so moves
   fully invalidate the painted area (no ghost pixels).
"""
from __future__ import annotations

import os
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from PySide6.QtCore import QEventLoop, QPointF, QTimer
from PySide6.QtWidgets import QApplication

app = QApplication.instance() or QApplication([])


def pump(ms=50):
    loop = QEventLoop()
    QTimer.singleShot(ms, loop.quit)
    loop.exec()


from weave.canvas.core import Canvas
from weave.library.basic import FloatInputNode
from weave.spec.registration import canvas_class
from weave.library.generic_display import GenericDisplayNode
from weave.node.port_utils import ConnectionFactory


def _make_graph():
    canvas = Canvas()
    a = canvas_class(FloatInputNode)()
    b = canvas_class(GenericDisplayNode)()
    c = canvas_class(GenericDisplayNode)()
    canvas.add_node(a, (0, 0))
    canvas.add_node(b, (400, -150))
    canvas.add_node(c, (400, 150))
    pump(100)
    t_ab = ConnectionFactory.create(canvas, a.outputs[0], b.inputs[0])
    t_ac = ConnectionFactory.create(canvas, a.outputs[0], c.inputs[0])
    pump(50)
    return canvas, a, b, c, t_ab, t_ac


def _endpoint_dist(trace, port):
    p = trace.path()
    tgt = port.scenePos()
    a = trace.mapToScene(p.pointAtPercent(0.0))
    b = trace.mapToScene(p.pointAtPercent(1.0))
    return min((a - tgt).manhattanLength(), (b - tgt).manhattanLength())


def test_traces_follow_node_move():
    canvas, a, b, c, t_ab, t_ac = _make_graph()
    a.setPos(a.pos() + QPointF(123, -77))
    pump(30)
    assert _endpoint_dist(t_ab, a.outputs[0]) < 1.0, "A->B trace did not follow"
    assert _endpoint_dist(t_ac, a.outputs[0]) < 1.0, "A->C trace did not follow"
    print("PASS test_traces_follow_node_move")


def test_dead_trace_does_not_block_others():
    canvas, a, b, c, t_ab, t_ac = _make_graph()

    # Sabotage one trace: simulates a stale trace whose peer port's C++
    # object was torn down by a dynamic-port rebuild.
    def boom():
        raise RuntimeError("Internal C++ object already deleted (simulated)")

    t_ab.update_path = boom

    a.setPos(a.pos() + QPointF(-90, 140))
    pump(30)

    # The healthy trace still follows...
    assert _endpoint_dist(t_ac, a.outputs[0]) < 1.0, \
        "healthy trace stopped following because a sibling trace is dead"
    # ...and the dead trace was pruned from this node's port registries.
    assert t_ab not in a.outputs[0].connected_traces, \
        "dead trace was not pruned from the port"
    print("PASS test_dead_trace_does_not_block_others")


def test_bounding_rect_covers_overdraw():
    canvas, a, b, c, t_ab, t_ac = _make_graph()
    from PySide6.QtGui import QPen, QColor

    # Give the trace an outline + shadow wider than the main pen.
    t_ab._outline_pen = QPen(QColor(0, 0, 0, 60), t_ab._main_pen.widthF() + 6.0)
    t_ab._shadow_pen = QPen(QColor(0, 0, 0, 90), t_ab._main_pen.widthF() + 1.0)
    t_ab._shadow_offset = QPointF(3.0, 3.0)

    from PySide6.QtWidgets import QGraphicsPathItem
    base = QGraphicsPathItem.boundingRect(t_ab)
    grown = t_ab.boundingRect()
    assert grown.contains(base), "extended rect must contain the base rect"
    assert grown.width() > base.width() and grown.height() > base.height(), \
        "boundingRect does not cover outline/shadow overdraw"
    print("PASS test_bounding_rect_covers_overdraw")


if __name__ == "__main__":
    test_traces_follow_node_move()
    test_dead_trace_does_not_block_others()
    test_bounding_rect_covers_overdraw()
    print("OK: trace-following tests passed")
