# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Headless engine tests — must run with NO Qt.

The whole point of Phase 2.3/2.4: identical dataflow semantics without
a QApplication.  The final assertion verifies PySide6 was never even
imported.
"""

from __future__ import annotations

import os
import subprocess
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from weave.engine import (
    DisabledBehavior, HeadlessNode, NodeState, connect, disconnect, run_graph,
)


class Double(HeadlessNode):
    def __init__(self):
        super().__init__(inputs=["in"], outputs=["out"])
        self.compute_count = 0

    def compute(self, inputs):
        self.compute_count += 1
        return {"out": (inputs.get("in") or 0) * 2}


class Add(HeadlessNode):
    def __init__(self):
        super().__init__(inputs=["a", "b"], outputs=["out"])
        self.compute_count = 0

    def compute(self, inputs):
        self.compute_count += 1
        return {"out": (inputs.get("a") or 0) + (inputs.get("b") or 0)}


def _source(value):
    src = HeadlessNode("Src", outputs=["out"])
    src.set_output("out", value)
    return src


def test_chain_pull_and_dirty_propagation():
    src, dbl = _source(21), Double()
    connect(src.output("out"), dbl.input("in"))

    assert dbl.request_data("out") == 42
    assert dbl.compute_count == 1

    # Clean pull: no recompute.
    assert dbl.request_data("out") == 42
    assert dbl.compute_count == 1

    # Source change propagates dirtiness; next pull recomputes.
    src.set_output("out", 5)
    assert dbl.request_data("out") == 10
    assert dbl.compute_count == 2


def test_diamond():
    src = _source(1)
    b1, b2, join = Double(), Double(), Add()
    connect(src.output("out"), b1.input("in"))
    connect(src.output("out"), b2.input("in"))
    connect(b1.output("out"), join.input("a"))
    connect(b2.output("out"), join.input("b"))

    assert join.request_data("out") == 4  # (1*2) + (1*2)
    src.set_output("out", 3)
    assert join.request_data("out") == 12


def test_disabled_behavior():
    src, dbl = _source(4), Double()
    connect(src.output("out"), dbl.input("in"))
    assert dbl.request_data("out") == 8

    dbl._state = NodeState.DISABLED
    dbl._preserve_valid_values()

    dbl.set_disabled_behavior(DisabledBehavior.USE_NONE)
    assert dbl.request_data("out") is None

    dbl.set_disabled_behavior(DisabledBehavior.USE_LAST_VALID)
    assert dbl.request_data("out") == 8

    dbl.set_disabled_behavior(DisabledBehavior.USE_DEFAULT)
    dbl.set_port_default("out", -1)
    assert dbl.request_data("out") == -1


def test_passthrough():
    src, dbl = _source(7), Double()
    connect(src.output("out"), dbl.input("in"))
    dbl._state = NodeState.PASSTHROUGH
    assert dbl.request_data("out") == 7, "passthrough must forward, not compute"
    assert dbl.compute_count == 0


def test_compute_error_recorded():
    class Broken(HeadlessNode):
        def __init__(self):
            super().__init__(outputs=["out"])

        def compute(self, inputs):
            raise RuntimeError("kaputt")

    node = Broken()
    node.request_data("out")
    assert node.last_error is not None
    assert isinstance(node.last_error[0], RuntimeError)
    assert "kaputt" in node.last_error[1]
    assert node._state == NodeState.ERROR, "failed compute must enter ERROR"


def test_error_state_recovers_on_success():
    class Flaky(HeadlessNode):
        def __init__(self):
            super().__init__(outputs=["out"])
            self.fail = True

        def compute(self, inputs):
            if self.fail:
                raise RuntimeError("first run fails")
            return {"out": 7}

    node = Flaky()
    node.request_data("out")
    assert node._state == NodeState.ERROR

    node.fail = False
    node.set_dirty("retry")
    assert node.request_data("out") == 7
    assert node._state == NodeState.NORMAL, "success must clear ERROR"
    assert node.last_error is None


def test_disconnect():
    src, dbl = _source(2), Double()
    trace = connect(src.output("out"), dbl.input("in"))
    assert dbl.request_data("out") == 4
    disconnect(trace)
    assert dbl.request_data("out") == 0  # unconnected input → None → 0


def test_run_graph_side_effect_terminal():
    sink_values = []

    class Sink(HeadlessNode):
        def __init__(self):
            super().__init__(inputs=["in"])

        def compute(self, inputs):
            sink_values.append(inputs.get("in"))
            return {}

    src, dbl, sink = _source(10), Double(), Sink()
    connect(src.output("out"), dbl.input("in"))
    connect(dbl.output("out"), sink.input("in"))

    run_graph([src])
    assert sink_values == [20], "terminal side-effect node must run exactly once"


def test_deep_chain_dirty_cascade_is_iterative():
    """A dirty cascade over a chain far deeper than Python's recursion
    limit must not overflow the stack (found by the perf harness at
    ~500 nodes; the walk is now worklist-driven)."""
    depth = 3000
    src = _source(0)
    nodes = [src]
    prev = src
    for _ in range(depth):
        nxt = Double()
        connect(prev.output("out"), nxt.input("in"))
        nodes.append(nxt)
        prev = nxt

    run_graph(nodes)
    assert not prev._is_dirty

    src.set_output("out", 1)  # set_dirty cascade over the full chain
    assert prev._is_dirty, "cascade must reach the tail"
    run_graph([src])
    assert not prev._is_dirty


def test_no_qt_imported():
    """The headless engine must import without pulling in Qt.

    Checked in a fresh interpreter: an in-process assertion on
    ``sys.modules`` is order-dependent under pytest — any earlier
    Qt-importing test in the shared session pollutes it.
    """
    repo_root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    code = (
        f"import sys; sys.path.insert(0, {repo_root!r}); "
        "from weave.engine import ("
        "DisabledBehavior, HeadlessNode, NodeState, connect, disconnect, run_graph); "
        "sys.exit(1 if 'PySide6' in sys.modules else 0)"
    )
    proc = subprocess.run(
        [sys.executable, "-c", code], capture_output=True, text=True, timeout=60,
    )
    assert proc.returncode == 0, (
        f"headless engine must not pull in Qt "
        f"(exit {proc.returncode}): {proc.stderr.strip()}"
    )


def main() -> int:
    failures = 0
    # Deterministic order; the no-Qt check runs last.
    names = sorted(n for n in globals() if n.startswith("test_") and n != "test_no_qt_imported")
    names.append("test_no_qt_imported")
    for name in names:
        try:
            globals()[name]()
            print(f"PASS {name}")
        except AssertionError as e:
            failures += 1
            print(f"FAIL {name}: {e}", file=sys.stderr)
    return failures


if __name__ == "__main__":
    sys.exit(1 if main() else 0)
