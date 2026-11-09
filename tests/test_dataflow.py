# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Headless functional tests for the dataflow engine.

Exercises the paths refactored in Phase 1: typed downstream
propagation, EvaluationContext fence accounting, restore-batch
suppression, and compute-error surfacing.

Run directly (``python tests/test_dataflow.py``) or via pytest.
"""

from __future__ import annotations

import os
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))


def _process_events(app, ms: int = 50) -> None:
    """Drain the event loop long enough for 0ms singleShot chains."""
    from PySide6.QtCore import QEventLoop, QTimer

    loop = QEventLoop()
    QTimer.singleShot(ms, loop.quit)
    loop.exec()


def _make_app():
    from PySide6.QtWidgets import QApplication

    return QApplication.instance() or QApplication([])


def test_dataflow_engine():
    app = _make_app()

    from weave.node.base import BaseControlNode
    from weave.canvas.core import Canvas
    from weave.evalcontext import get_eval_context
    from weave.node.port_utils import ConnectionFactory

    canvas = Canvas()
    ctx = get_eval_context(canvas)
    assert ctx is not None, "Canvas must own an EvaluationContext"
    assert ctx.is_idle

    # ── Source → doubler chain ───────────────────────────────────────
    class SourceNode(BaseControlNode):
        def __init__(self):
            super().__init__("Source")
            self.add_output("out", datatype="any")
            self.value = 3

        def compute(self, inputs):
            return {"out": self.value}

    class DoubleNode(BaseControlNode):
        def __init__(self):
            super().__init__("Double")
            self.add_input("in", datatype="any")
            self.add_output("out", datatype="any")
            self.compute_count = 0

        def compute(self, inputs):
            self.compute_count += 1
            return {"out": (inputs.get("in") or 0) * 2}

    src = SourceNode()
    dbl = DoubleNode()
    canvas.add_node(src, (0, 0))
    canvas.add_node(dbl, (200, 0))

    trace = ConnectionFactory.create(canvas, src.outputs[0], dbl.inputs[0])
    assert trace is not None, "connection must be created"

    _process_events(app)
    assert dbl.request_data("out") == 6, "3 doubled must flow downstream"
    assert ctx.is_idle, "fence must return to idle after evaluation"

    # Dirty propagation: change source, downstream recomputes.
    src.value = 5
    src.set_dirty("test_change")
    _process_events(app)
    assert dbl.request_data("out") == 10
    assert ctx.is_idle

    # ── Restore batch suppresses evaluation ─────────────────────────
    before = dbl.compute_count
    with ctx.restore_batch():
        assert ctx.is_restoring
        src.set_dirty("during_restore")  # must be swallowed
        _process_events(app)
    assert not ctx.is_restoring

    # ── Compute errors are surfaced ──────────────────────────────────
    class BrokenNode(BaseControlNode):
        def __init__(self):
            super().__init__("Broken")
            self.add_output("out", datatype="any")

        def compute(self, inputs):
            raise ValueError("boom")

    errors = []
    broken = BrokenNode()
    canvas.add_node(broken, (0, 200))
    broken.node_error.connect(errors.append)
    _process_events(app)

    assert broken.last_error is not None, "failed compute must record last_error"
    assert isinstance(broken.last_error[0], ValueError)
    assert "boom" in broken.last_error[1]
    assert errors and "boom" in errors[0], "node_error signal must fire"
    assert ctx.is_idle, "fence must not leak on compute failure"

    # ── Visual ERROR state ───────────────────────────────────────────
    from weave.node.enums import NodeState
    assert broken._state == NodeState.ERROR, "failed compute must enter ERROR"
    assert broken._overlay_color.alpha() > 0, "ERROR must draw an overlay"

    # ERROR is derived — never persisted in snapshots.
    snap = broken.get_state()
    assert snap["node_state"] == NodeState.NORMAL.value, \
        "ERROR must not be persisted"

    # Cycling from ERROR clears it to NORMAL (acknowledge, not PASSTHROUGH).
    broken.cycle_state()
    assert broken._state == NodeState.NORMAL
    assert broken._overlay_color.alpha() == 0, "overlay must clear with ERROR"

    # A successful evaluation clears a re-entered ERROR state.
    class FlakyNode(BaseControlNode):
        def __init__(self):
            super().__init__("Flaky")
            self.add_output("out", datatype="any")
            self.fail = True

        def compute(self, inputs):
            if self.fail:
                raise ValueError("flaky")
            return {"out": 1}

    flaky = FlakyNode()
    canvas.add_node(flaky, (200, 200))
    _process_events(app)
    assert flaky._state == NodeState.ERROR
    flaky.fail = False
    flaky.set_dirty("retry")
    _process_events(app)
    assert flaky.request_data("out") == 1
    assert flaky._state == NodeState.NORMAL, "success must clear ERROR"
    assert ctx.is_idle

    # ── Fence accounting under explicit acquire/release ─────────────
    idle_fired = []
    ctx.idle.connect(lambda: idle_fired.append(True))
    ctx.acquire()
    assert not ctx.is_idle
    ctx.release()
    assert ctx.is_idle and idle_fired, "idle must fire when count hits zero"

    print("OK: dataflow engine tests passed")


def test_exec_wires_carry_no_dirtiness():
    """An exec wire carries a pulse, not a value: dirtying its source
    neither marks nor cancels nor blocks the node at the other end,
    while a data wire from the same node still does."""
    app = _make_app()

    from weave.node.base import BaseControlNode
    from weave.canvas.core import Canvas
    from weave.engine.dataflow import is_exec_port
    from weave.node.port_utils import ConnectionFactory

    class Step(BaseControlNode):
        def __init__(self):
            super().__init__("Step")
            self.add_input("run", datatype="exec")
            self.add_input("in", datatype="any")
            self.add_output("done", datatype="exec")
            self.add_output("out", datatype="any")

        def compute(self, inputs):
            return {"out": 1}

    canvas = Canvas()
    a, b, c = Step(), Step(), Step()
    for node, x in ((a, 0), (b, 200), (c, 400)):
        canvas.add_node(node, (x, 0))

    def port(ports, name):
        return next(p for p in ports if p.name == name)

    assert is_exec_port(port(a.outputs, "done"))
    assert not is_exec_port(port(a.outputs, "out"))
    ConnectionFactory.create(canvas, port(a.outputs, "done"), port(b.inputs, "run"),
                             validate=False, trigger_compute=False)
    ConnectionFactory.create(canvas, port(a.outputs, "out"), port(c.inputs, "in"),
                             validate=False, trigger_compute=False)
    _process_events(app)

    cancels = []
    b.cancel_compute = lambda: cancels.append(True)
    for node in (a, b, c):
        node._is_dirty = False
    a.set_dirty("value_change")
    assert not b._is_dirty and cancels == []
    assert c._is_dirty, "the data wire still carries dirtiness"
    a._is_computing = True
    try:
        assert b._barrier_blockers() == []
        assert c._barrier_blockers() == [a]
    finally:
        a._is_computing = False
    for node in (a, b, c):
        node.cleanup()


if __name__ == "__main__":
    try:
        test_dataflow_engine()
    except AssertionError as e:
        print(f"FAIL: {e}", file=sys.stderr)
        sys.exit(1)
