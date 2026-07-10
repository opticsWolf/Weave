# -*- coding: utf-8 -*-
"""
Headless tests for scheduler-driven canvas evaluation (Phase 2.2).

Verifies that dirty cascades settle through the SceneScheduler in
topological order (join nodes evaluate once per change, upstream
before downstream) and that ThreadedNode workers still deliver
results through the scheduler path.
"""

from __future__ import annotations

import os
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))


def _process_events(ms: int = 80) -> None:
    from PySide6.QtCore import QEventLoop, QTimer

    loop = QEventLoop()
    QTimer.singleShot(ms, loop.quit)
    loop.exec()


def _make_app():
    from PySide6.QtWidgets import QApplication

    return QApplication.instance() or QApplication([])


def test_scheduler_diamond_and_threaded():
    app = _make_app()

    from weave.node.base import BaseControlNode
    from weave.canvas.core import Canvas
    from weave.engine.scene_scheduler import get_scene_scheduler
    from weave.evalcontext import get_eval_context
    from weave.node.port_utils import ConnectionFactory
    from weave.node.threaded import ThreadedNode

    canvas = Canvas()
    assert get_scene_scheduler(canvas) is not None, "Canvas must own a SceneScheduler"
    ctx = get_eval_context(canvas)

    eval_log = []

    class Src(BaseControlNode):
        def __init__(self):
            super().__init__("Src")
            self.add_output("out", datatype="any")
            self.value = 1

        def compute(self, inputs):
            eval_log.append("src")
            return {"out": self.value}

    class AddOne(BaseControlNode):
        def __init__(self, name):
            super().__init__(name)
            self._name = name
            self.add_input("in", datatype="any")
            self.add_output("out", datatype="any")

        def compute(self, inputs):
            eval_log.append(self._name)
            return {"out": (inputs.get("in") or 0) + 1}

    class Join(BaseControlNode):
        def __init__(self):
            super().__init__("Join")
            self.add_input("a", datatype="any")
            self.add_input("b", datatype="any")
            self.add_output("out", datatype="any")

        def compute(self, inputs):
            eval_log.append("join")
            return {"out": (inputs.get("a") or 0) + (inputs.get("b") or 0)}

    # Diamond: src → (b1, b2) → join
    src, b1, b2, join = Src(), AddOne("b1"), AddOne("b2"), Join()
    for i, n in enumerate((src, b1, b2, join)):
        canvas.add_node(n, (i * 150, 0))
    assert ConnectionFactory.create(canvas, src.outputs[0], b1.inputs[0])
    assert ConnectionFactory.create(canvas, src.outputs[0], b2.inputs[0])
    assert ConnectionFactory.create(canvas, b1.outputs[0], join.inputs[0])
    assert ConnectionFactory.create(canvas, b2.outputs[0], join.inputs[1])
    _process_events()

    assert join.request_data("out") == 4, "1+1 twice = 4 through the diamond"

    # A single source change must evaluate the join exactly once and
    # strictly after both branches.
    eval_log.clear()
    src.value = 10
    src.set_dirty("test")
    _process_events()

    assert join.request_data("out") == 22
    assert eval_log.count("join") == 1, f"join must evaluate once, log={eval_log}"
    assert eval_log.index("join") > eval_log.index("b1")
    assert eval_log.index("join") > eval_log.index("b2")
    assert eval_log.index("b1") > eval_log.index("src")
    assert ctx.is_idle

    # ── Threaded chain: worker result must flow to sync downstream ──
    class SlowDouble(ThreadedNode):
        def __init__(self):
            super().__init__("SlowDouble")
            self.add_input("in", datatype="any")
            self.add_output("out", datatype="any")

        def compute(self, inputs):
            import time as _t
            _t.sleep(0.05)
            return {"out": (inputs.get("in") or 0) * 2}

    slow = SlowDouble()
    tail = AddOne("tail")
    canvas.add_node(slow, (0, 300))
    canvas.add_node(tail, (150, 300))
    assert ConnectionFactory.create(canvas, src.outputs[0], slow.inputs[0])
    assert ConnectionFactory.create(canvas, slow.outputs[0], tail.inputs[0])

    for _ in range(30):  # worker needs real wall time
        _process_events(50)
        if tail._cached_values.get("out") is not None and not slow._is_computing:
            if tail.request_data("out") == 21 and ctx.is_idle:
                break

    assert tail.request_data("out") == 21, "10*2+1 must flow through worker chain"
    assert ctx.is_idle, "fence must settle after threaded chain"

    # ── Threaded last_error parity: failure stores (exc, tb), success clears ──
    from weave.node.enums import NodeState

    class FlakyThreaded(ThreadedNode):
        def __init__(self):
            super().__init__("FlakyThreaded")
            self.add_output("out", datatype="any")
            self.fail = True

        def compute(self, inputs):
            if self.fail:
                raise ValueError("threaded boom")
            return {"out": 7}

    flaky = FlakyThreaded()
    canvas.add_node(flaky, (0, 450))
    flaky.set_dirty("test")
    for _ in range(30):
        _process_events(50)
        if flaky.last_error is not None and not flaky._is_computing:
            break
    assert flaky.last_error is not None, "worker failure must record last_error"
    exc, tb = flaky.last_error
    assert isinstance(exc, ValueError) and "threaded boom" in str(exc)
    assert "Traceback" in tb, "last_error must carry the worker traceback"
    assert flaky._state == NodeState.ERROR

    flaky.fail = False
    flaky.set_dirty("retry")
    for _ in range(30):
        _process_events(50)
        if flaky.last_error is None and not flaky._is_computing:
            break
    assert flaky.last_error is None, "successful run must clear last_error"
    assert flaky.request_data("out") == 7

    print("OK: scheduler tests passed")


if __name__ == "__main__":
    try:
        test_scheduler_diamond_and_threaded()
    except AssertionError as e:
        print(f"FAIL: {e}", file=sys.stderr)
        sys.exit(1)
