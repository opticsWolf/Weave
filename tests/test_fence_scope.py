# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

An undo step waits only for the evaluations its own edit set off (R5b).

Before: every undo macro and every restore waited on the *whole* fence,
so an unrelated long compute -- an LLM node mid-generation -- held every
undo step for as long as it ran (up to the budget). Now the history waits
for the cascade of the nodes the pending commands touch: those nodes,
their downstream, and the upstream computes the cascade is blocked on.
Holds nothing is known about (anonymous tokens, non-node owners) always
count, and a dataflow command that names no node waits on everything.
"""
from __future__ import annotations

import os
import sys
import threading
import time

import pytest

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from weave.canvas import rust_undo_manager  # noqa: E402

needs_rust = pytest.mark.skipif(not rust_undo_manager.available(),
                                reason="weave_rs.History is not built")


@pytest.fixture(scope="module")
def qapp():
    os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
    from PySide6.QtWidgets import QApplication
    return QApplication.instance() or QApplication([])


def _events(ms=40):
    from PySide6.QtCore import QCoreApplication
    deadline = time.monotonic() + ms / 1000.0
    while time.monotonic() < deadline:
        QCoreApplication.processEvents()
        time.sleep(0.002)


def _until(cond, timeout=3.0):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if cond():
            return True
        _events(10)
    return cond()


class _Graph:
    """Two independent chains on one canvas:

        src1 -> a1            (quick)
        src2 -> slow2 -> t2   (slow2 computes until released)
    """

    def __init__(self) -> None:
        from weave.canvas.core import Canvas
        from weave.node.base import BaseControlNode
        from weave.node.port_utils import ConnectionFactory
        from weave.node.threaded import ThreadedNode

        gate = self.gate = threading.Event()

        class Src(BaseControlNode):
            def __init__(self, name):
                super().__init__(name)
                self.add_output("out", datatype="any")

            def compute(self, inputs):
                return {"out": 1}

        class Pass(BaseControlNode):
            def __init__(self, name):
                super().__init__(name)
                self.add_input("in", datatype="any")
                self.add_output("out", datatype="any")

            def compute(self, inputs):
                return {"out": inputs.get("in")}

        class Slow(ThreadedNode):
            def __init__(self, name):
                super().__init__(name)
                self.add_input("in", datatype="any")
                self.add_output("out", datatype="any")

            def compute(self, inputs):
                gate.wait(10.0)
                return {"out": inputs.get("in")}

        self.canvas = Canvas()
        self.ctx = self.canvas.eval_context
        self.src1, self.a1 = Src("src1"), Pass("a1")
        self.src2, self.slow2, self.t2 = Src("src2"), Slow("slow2"), Pass("t2")
        for i, n in enumerate((self.src1, self.a1, self.src2, self.slow2, self.t2)):
            self.canvas.add_node(n, (i * 160, 0))
        for a, b in ((self.src1, self.a1), (self.src2, self.slow2), (self.slow2, self.t2)):
            assert ConnectionFactory.create(self.canvas, a.outputs[0], b.inputs[0])
        _events(60)
        self.release()
        assert _until(lambda: self.ctx.is_idle), "the graph settles first"
        self.gate.clear()

    def uid(self, node):
        return node.get_uuid_string()

    def start_slow(self):
        """slow2 starts a long compute (a model mid-generation)."""
        self.slow2.set_dirty("test")
        assert _until(lambda: self.slow2._is_computing), "slow2 is computing"
        assert self.ctx.count >= 1

    def release(self):
        self.gate.set()
        _until(lambda: not self.slow2._is_computing)


def _edit(*uids, dataflow=True):
    from weave.canvas.undo_commands import UndoCommand

    class Edit(UndoCommand):
        affects_dataflow = dataflow

        def get_affected_node_uuids(self):
            return set(uids)

        def undo(self, canvas):
            pass

        def redo(self, canvas):
            pass

    return Edit()


# ── which nodes a command scope covers ────────────────────────────────

def test_command_scope(qapp):
    from weave.canvas.fence_scope import command_scope
    from weave.canvas.undo_commands import CompoundCommand
    assert command_scope([_edit("a"), CompoundCommand([_edit("b"), _edit("c")])]) == {"a", "b", "c"}
    assert command_scope([_edit("a"), _edit(dataflow=False)]) == {"a"}, "UI commands add nothing"
    assert command_scope([_edit("a"), _edit()]) is None, "a dataflow command naming no node: unknown"


def test_the_cascade_is_downstream_plus_what_it_is_blocked_on(qapp):
    from weave.canvas.fence_scope import cascade_nodes
    g = _Graph()
    names = lambda nodes: sorted(n._get_title_text() for n in nodes)  # noqa: E731
    assert names(cascade_nodes(g.canvas, {g.uid(g.src1)})) == ["a1", "src1"]
    assert names(cascade_nodes(g.canvas, {g.uid(g.src2)})) == ["slow2", "src2", "t2"]
    g.start_slow()
    g.t2.set_dirty("test")                   # t2 now waits at its barrier for slow2
    _events(30)
    assert "slow2" in names(cascade_nodes(g.canvas, {g.uid(g.t2)}))
    g.release()


# ── the undo manager on the scoped fence ─────────────────────────────

@needs_rust
def test_an_unrelated_long_compute_does_not_hold_the_macro(qapp):
    from weave.canvas.undo_manager import UndoManager
    g = _Graph()
    rust = rust_undo_manager.RustUndoManager(g.canvas, lambda: {})
    python = UndoManager(g.canvas, lambda: {})
    g.start_slow()
    rust.push(_edit(g.uid(g.src1)))
    python.push(_edit(g.uid(g.src1)))
    assert _until(lambda: not rust.in_macro, 1.0), "the other chain is not this edit's cascade"
    assert python.in_macro, "the Python manager still waits on the whole fence"
    g.release()
    assert _until(lambda: not python.in_macro)


@needs_rust
def test_an_edit_upstream_of_the_compute_still_waits_for_it(qapp):
    g = _Graph()
    um = rust_undo_manager.RustUndoManager(g.canvas, lambda: {})
    g.start_slow()
    um.push(_edit(g.uid(g.src2)))
    _events(300)
    assert um.in_macro, "slow2 is downstream of src2: its cascade"
    g.release()
    assert _until(lambda: not um.in_macro)
    assert len(um._undo_stack) == 1


@needs_rust
def test_a_blocked_downstream_node_waits_for_what_blocks_it(qapp):
    g = _Graph()
    um = rust_undo_manager.RustUndoManager(g.canvas, lambda: {})
    g.start_slow()
    g.t2.set_dirty("test")                   # blocked at its barrier on slow2
    um.push(_edit(g.uid(g.t2)))
    _events(300)
    assert um.in_macro, "t2's evaluation waits on slow2, so the edit does too"
    g.release()
    assert _until(lambda: not um.in_macro)


@needs_rust
def test_an_undo_settles_while_an_unrelated_compute_runs(qapp):
    g = _Graph()
    um = rust_undo_manager.RustUndoManager(g.canvas, lambda: {})
    um.push(_edit(g.uid(g.a1)))
    assert _until(lambda: not um.in_macro)
    g.start_slow()
    assert um.undo()
    assert _until(lambda: not um._restoring, 1.0), "the restore does not wait for slow2"
    g.release()


@needs_rust
def test_unknown_scope_and_anonymous_tokens_still_wait(qapp):
    g = _Graph()
    um = rust_undo_manager.RustUndoManager(g.canvas, lambda: {})
    g.start_slow()
    um.push(_edit())                         # dataflow, names no node
    _events(300)
    assert um.in_macro, "unknown scope: the whole fence"
    g.release()
    assert _until(lambda: not um.in_macro)

    g.ctx.acquire()                          # anonymous: nothing known about it
    um.push(_edit(g.uid(g.src1)))
    _events(300)
    assert um.in_macro
    g.ctx.release()
    assert _until(lambda: not um.in_macro)


@needs_rust
def test_scoping_can_be_switched_off(qapp, monkeypatch):
    g = _Graph()
    monkeypatch.setenv("WEAVE_UNDO_SCOPED_FENCE", "0")
    um = rust_undo_manager.RustUndoManager(g.canvas, lambda: {})
    assert um.scoped_fence is False
    g.start_slow()
    um.push(_edit(g.uid(g.src1)))
    _events(300)
    assert um.in_macro, "whole fence, as the Python manager"
    g.release()
    assert _until(lambda: not um.in_macro)


# ── the same in weave_core, for the Rust document ────────────────────

@needs_rust
def test_the_rust_engine_scopes_its_fence_the_same_way(qapp):
    import weave_rs
    eng = weave_rs.Engine()
    a = eng.add_node("weave.core.constant")
    b = eng.add_node("weave.core.constant")
    m = eng.add_node("weave.math.arithmetic")
    eng.connect(b, "out", m, "A")
    ua, ub, um = eng.uid(a), eng.uid(b), eng.uid(m)
    assert eng.cascade_of([ub]) == sorted([ub, um])
    eng.set_dirty(m)
    job = eng.prepare(m)                     # m computing
    assert eng.fence_count_for([ua]) == 0, "a's edit does not wait for m"
    assert eng.fence_count_for([ub]) == 1, "b feeds m"
    with eng.hold_fence("subprocess"):
        assert eng.fence_count_for([ua]) == 1, "host tokens always count"
    del job
