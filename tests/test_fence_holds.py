# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

The evaluation fence as self-releasing, attributed holds.

Every node evaluation used to raise and lower ``EvaluationContext`` by
hand (``_increment_eval_fence`` / ``_decrement_eval_fence``) and mirror the
count on the node's ``_fence_token``; a path that missed a decrement leaked
a token, and a path that decremented twice released someone else's. Now an
evaluation takes a ``FenceHold``: released once, by whoever owns it, by a
``with`` block, by removing its node, or -- as a safety net -- when it is
collected. Each hold says who holds it, for what, and since when.
"""
from __future__ import annotations

import gc
import logging
import os
import sys
import time

import pytest

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))


@pytest.fixture(scope="module")
def qapp():
    os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
    from PySide6.QtWidgets import QApplication
    return QApplication.instance() or QApplication([])


@pytest.fixture
def ctx(qapp):
    from PySide6.QtWidgets import QGraphicsScene
    from weave.evalcontext import ensure_eval_context
    scene = QGraphicsScene()
    yield ensure_eval_context(scene)
    scene.deleteLater()


def _events(ms=30):
    from PySide6.QtCore import QCoreApplication
    deadline = time.monotonic() + ms / 1000.0
    while time.monotonic() < deadline:
        QCoreApplication.processEvents()
        time.sleep(0.002)


class _Owner:
    title = "Fetch"

    def get_uuid_string(self):
        return "a3f2c1d0-0000"


def test_a_hold_releases_once(ctx):
    a = ctx.hold(_Owner(), "worker")
    b = ctx.hold(None, "host")
    assert ctx.count == 2 and a.held
    assert a.release() is True
    assert a.release() is False, "a second release is a no-op"
    assert ctx.count == 1, "and cannot take b's token with it"
    with ctx.hold(None) as c:
        assert ctx.count == 2 and c.held
    assert ctx.count == 1
    b.release()
    assert ctx.is_idle


def test_released_fires_on_every_release_and_idle_at_zero(ctx):
    seen = []
    ctx.released.connect(lambda: seen.append("released"))
    ctx.idle.connect(lambda: seen.append("idle"))
    a, b = ctx.hold(None), ctx.hold(None)
    a.release()
    b.release()
    assert seen == ["released", "released", "idle"]


def test_holders_say_who_for_what_and_how_long(ctx):
    owner = _Owner()
    h = ctx.hold(owner, "worker")
    time.sleep(0.02)
    ctx.hold(None, "subprocess")  # noqa: keep it held
    ctx.acquire()
    holders = ctx.holders()
    assert holders[0]["owner"] == "Fetch (a3f2c1d0)"
    assert holders[0]["label"] == "worker" and holders[0]["held_for"] >= 0.02
    assert holders[-1]["owner"] is None and "1 anonymous" in holders[-1]["label"]
    text = ctx.describe_holders()
    assert text.startswith("Fetch (a3f2c1d0) worker") and "anonymous" in text
    assert ctx.held_by(owner) == 1
    h.release()
    ctx.force_reset("test")


def test_a_hold_nobody_releases_is_released_when_collected(ctx, caplog):
    def leak():
        ctx.hold(_Owner(), "forgotten")      # the hold object is dropped at once
    with caplog.at_level(logging.WARNING):
        leak()
        gc.collect()
    assert ctx.is_idle
    assert any("released by collection" in r.getMessage() for r in caplog.records)


def test_a_hold_whose_owner_died_is_reported(ctx):
    owner = _Owner()
    h = ctx.hold(owner, "worker")
    del owner
    gc.collect()
    assert ctx.holders()[0]["owner_alive"] is False
    assert "owner gone" in ctx.describe_holders()
    h.release()


def test_force_reset_then_a_late_release_is_harmless(ctx, caplog):
    h = ctx.hold(None, "stuck")
    ctx.force_reset("breaker")
    assert ctx.is_idle
    with caplog.at_level(logging.WARNING):
        assert h.release() is False
    assert ctx.is_idle and not any("imbalance" in r.getMessage() for r in caplog.records)


def test_nodes_hold_and_removal_releases_whoever_keeps_the_hold(qapp):
    from weave.canvas.core import Canvas
    from weave.node.base import ActiveNode
    canvas = Canvas()
    node = ActiveNode("Fetch")
    canvas.add_node(node, (0, 0))
    _events()
    ctx = canvas.eval_context
    kept_by_a_worker = node._hold_eval_fence("worker")
    with node._hold_eval_fence("evaluate"):
        assert node._fence_token == 2
        assert ctx.describe_holders().startswith("Fetch (")
    assert node._fence_token == 1
    node._release_all_eval_fences()          # what removing the node does
    assert node._fence_token == 0 and ctx.is_idle
    assert kept_by_a_worker.release() is False, "the worker's late release is a no-op"
    assert ctx.is_idle


def test_the_legacy_pair_still_balances(qapp):
    from weave.canvas.core import Canvas
    from weave.node.base import ActiveNode
    canvas = Canvas()
    node = ActiveNode("Old")
    canvas.add_node(node, (0, 0))
    _events()
    node._increment_eval_fence()
    node._increment_eval_fence()
    assert canvas.eval_context.count == 2
    node._decrement_eval_fence()
    node._decrement_eval_fence()
    node._decrement_eval_fence()             # one too many: nothing happens
    assert canvas.eval_context.is_idle


def test_a_threaded_worker_holds_a_named_hold_until_it_finishes(qapp):
    from weave.canvas.core import Canvas
    from weave.node.threaded import ThreadedNode

    class Slow(ThreadedNode):
        def __init__(self):
            super().__init__("Slow")
            self.add_output("out", datatype="any")

        def compute(self, inputs):
            time.sleep(0.15)
            return {"out": 1}

    canvas = Canvas()
    node = Slow()
    canvas.add_node(node, (0, 0))
    node.set_dirty("test")
    deadline = time.monotonic() + 2.0
    seen = ""
    while time.monotonic() < deadline and not seen:
        _events(10)
        seen = canvas.eval_context.describe_holders() if canvas.eval_context.count else ""
    assert seen.startswith("Slow (") and "worker" in seen
    deadline = time.monotonic() + 3.0
    while time.monotonic() < deadline and canvas.eval_context.count:
        _events(20)
    assert canvas.eval_context.is_idle and node._worker_fence_token is None


# ── the Rust history on these holds ───────────────────────────────────

rust = pytest.importorskip("weave.canvas.rust_undo_manager")


@pytest.mark.skipif(not rust.available(), reason="weave_rs.History is not built")
def test_a_progressing_cascade_is_not_cut_off_by_the_budget(ctx):
    """Budget 500 ms, a cascade that runs 1.5 s but finishes one
    evaluation every 150 ms: the macro waits for all of it."""
    from weave.canvas.undo_commands import UndoCommand
    um = rust.RustUndoManager(ctx.parent(), lambda: {})
    um._max_fence_retries = 1                # 500 ms without progress
    holds = [ctx.hold(None, f"step {i}") for i in range(10)]

    class Edit(UndoCommand):
        def undo(self, canvas):
            pass

        def redo(self, canvas):
            pass

    um.push(Edit())
    for h in holds:
        _events(150)
        assert um.in_macro, "the cascade is still making progress"
        h.release()                          # wakes the history at once
    _events(60)
    assert not um.in_macro and len(um._undo_stack) == 1


@pytest.mark.skipif(not rust.available(), reason="weave_rs.History is not built")
def test_a_stuck_fence_is_named_when_the_budget_runs_out(ctx, caplog):
    from weave.canvas.undo_commands import UndoCommand
    um = rust.RustUndoManager(ctx.parent(), lambda: {})
    um._max_fence_retries = 1
    owner = _Owner()
    stuck = ctx.hold(owner, "worker")

    class Edit(UndoCommand):
        def undo(self, canvas):
            pass

        def redo(self, canvas):
            pass

    with caplog.at_level(logging.WARNING):
        um.push(Edit())
        deadline = time.monotonic() + 4.0
        while um.in_macro and time.monotonic() < deadline:
            _events(50)
    assert not um.in_macro
    messages = " ".join(r.getMessage() for r in caplog.records)
    assert "held by Fetch (a3f2c1d0) worker" in messages
    assert stuck.held, "a live owner's hold is not reclaimed (a long compute is not a leak)"
    stuck.release()


@pytest.mark.skipif(not rust.available(), reason="weave_rs.History is not built")
def test_a_release_wakes_the_history_between_polls(ctx):
    from weave.canvas.undo_commands import UndoCommand
    um = rust.RustUndoManager(ctx.parent(), lambda: {})
    a, b = ctx.hold(None), ctx.hold(None)

    class Edit(UndoCommand):
        def undo(self, canvas):
            pass

        def redo(self, canvas):
            pass

    um.push(Edit())
    _events(50)
    before = um.ticks
    a.release()                              # 2 -> 1: not idle, but progress
    _events(20)
    assert um.ticks > before, "the release stepped the history before the 500 ms poll"
    b.release()
    _events(30)
    assert not um.in_macro


def test_a_reclaim_releases_exactly_the_stranded_tokens(qapp):
    """Anonymous tokens, holds of dead owners and of nodes that left the
    scene go; a live node's hold stays (a long compute is not a leak)."""
    from weave.canvas.core import Canvas
    from weave.node.base import ActiveNode
    canvas = Canvas()
    live, gone = ActiveNode("Live"), ActiveNode("Gone")
    canvas.add_node(live, (0, 0))
    canvas.add_node(gone, (200, 0))
    _events()
    ctx = canvas.eval_context
    keep = live._hold_eval_fence("worker")
    stranded = gone._hold_eval_fence("worker")
    canvas.removeItem(gone)                  # left without releasing
    dead_owner = _Owner()
    orphan = ctx.hold(dead_owner, "worker")  # noqa: F841 - kept: not collected
    del dead_owner
    gc.collect()
    ctx.acquire()
    assert ctx.count == 4
    assert ctx.reclaim_leaks(canvas, "test") == 3
    assert ctx.count == 1 and keep.held and not stranded.held
    keep.release()
    assert ctx.is_idle
