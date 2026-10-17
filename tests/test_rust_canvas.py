# -*- coding: utf-8 -*-
"""The canvas on the Rust engine (R5c, ``WEAVE_RUST_CANVAS=1``).

Linked nodes keep their results in the engine and run every compute --
synchronous or on a ``ThreadedNode`` worker -- as an engine job, whose
fence token is part of the canvas fence. The Python path is unchanged for
nodes that are not linked, and mixed graphs work.
"""
from __future__ import annotations

import gc
import logging
import os
import sys
import threading
import time

import pytest

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from weave.canvas import rust_canvas  # noqa: E402

pytestmark = pytest.mark.skipif(not rust_canvas.available(), reason="weave_rs is not built")


@pytest.fixture(scope="module")
def qapp():
    os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
    from PySide6.QtWidgets import QApplication
    return QApplication.instance() or QApplication([])


@pytest.fixture
def canvas(qapp, monkeypatch):
    monkeypatch.setenv("WEAVE_RUST_CANVAS", "1")
    from weave.canvas.core import Canvas
    c = Canvas()
    assert c.canvas_engine is not None
    return c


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


def _classes(gate=None, seen=None):
    from weave.node.base import BaseControlNode
    from weave.node.threaded import ThreadedNode

    class Src(BaseControlNode):
        def __init__(self, value=21):
            super().__init__("Src")
            self.add_output("out", datatype="any")
            self.value = value

        def compute(self, inputs):
            if seen is not None:
                seen.append(self.scene().eval_context.describe_holders())
            if self.value == "boom":
                raise ValueError("boom")
            return {"out": self.value}

    class Double(ThreadedNode):
        def __init__(self):
            super().__init__("Double")
            self.add_input("in", datatype="any")
            self.add_output("out", datatype="any")

        def compute(self, inputs):
            if gate is not None:
                gate.wait(10.0)
            return {"out": (inputs.get("in") or 0) * 2}

    class Custom(BaseControlNode):
        """Overrides evaluate: stays on the Python path."""

        def __init__(self):
            super().__init__("Custom")
            self.add_input("in", datatype="any")
            self.add_output("out", datatype="any")

        def compute(self, inputs):
            return {"out": (inputs.get("in") or 0) + 1}

        def evaluate(self, visited=None):
            super().evaluate(visited)

    return Src, Double, Custom


def _wire(canvas, *pairs):
    from weave.node.port_utils import ConnectionFactory
    for a, b in pairs:
        assert ConnectionFactory.create(canvas, a.outputs[0], b.inputs[0])


def _add(canvas, *nodes):
    for i, n in enumerate(nodes):
        canvas.add_node(n, (i * 180, 0))


# ── what is linked ───────────────────────────────────────────────────

def test_the_flag_attaches_an_engine_and_links_eligible_nodes(canvas):
    Src, Double, Custom = _classes()
    s, d, c = Src(), Double(), Custom()
    _add(canvas, s, d, c)
    assert s._engine_link is not None and d._engine_link is not None
    assert c._engine_link is None, "a class with its own evaluate keeps the Python path"
    assert canvas.canvas_engine.linked == 2


def test_without_the_flag_nothing_changes(qapp, monkeypatch):
    monkeypatch.delenv("WEAVE_RUST_CANVAS", raising=False)
    from weave.canvas.core import Canvas
    Src, _D, _C = _classes()
    c = Canvas()
    s = Src()
    c.add_node(s, (0, 0))
    assert c.canvas_engine is None and s._engine_link is None
    assert isinstance(s._cached_values, dict)


def test_multiprocess_nodes_are_not_linked(canvas):
    from weave.node.multiprocess import MultiprocessingNode

    class Blur(MultiprocessingNode):
        def __init__(self):
            super().__init__("Blur")
            self.add_output("out", datatype="any")

        @staticmethod
        def compute(inputs):
            return {"out": 1}

    b = Blur()
    canvas.add_node(b, (0, 0))
    assert b._engine_link is None


# ── results and jobs ─────────────────────────────────────────────────

def test_results_live_in_the_engine(canvas):
    from weave.engine.engine_link import EngineCache
    Src, Double, _C = _classes()
    s, d = Src(), Double()
    _add(canvas, s, d)
    _wire(canvas, (s, d))
    assert _until(lambda: d.request_data("out") == 42 and canvas.eval_context.is_idle)
    eng = canvas.canvas_engine.engine
    assert eng.cache_entries(d._engine_link.id) == [("out", 42, True)]
    assert isinstance(d._cached_values, EngineCache)
    assert d._cached_values["out"].value == 42


def test_a_synchronous_compute_runs_as_an_engine_job(canvas):
    seen = []
    Src, _D, _C = _classes(seen=seen)
    s = Src()
    _add(canvas, s)
    assert _until(lambda: s.request_data("out") == 21)
    assert any("Src (" in h and "evaluate" in h for h in seen), seen
    assert canvas.canvas_engine.engine.fence_count() == 0


def test_a_threaded_compute_runs_as_an_engine_job_on_its_worker(canvas):
    from weave.engine.engine_link import JobHold
    gate = threading.Event()
    Src, Double, _C = _classes(gate=gate)
    s, d = Src(), Double()
    _add(canvas, s, d)
    _wire(canvas, (s, d))
    assert _until(lambda: d._is_computing)
    eng = canvas.canvas_engine.engine
    assert isinstance(d._worker_fence_token, JobHold)
    assert [t[2] for t in [(u, o, 0) for u, o, _ in eng.fence_tokens()]] and \
        any(label == "worker" for _u, label, _t in eng.fence_tokens())
    assert canvas.eval_context.count >= 1
    assert "Double (" in canvas.eval_context.describe_holders()
    assert d._fence_token >= 1, "the leak audit sees the engine token as the node's"
    gate.set()
    assert _until(lambda: not d._is_computing and canvas.eval_context.is_idle)
    assert d._worker_fence_token is None and eng.fence_count() == 0
    assert d.request_data("out") == 42


def test_a_failed_compute_is_recorded_and_recovers(canvas):
    Src, _D, _C = _classes()
    s = Src("boom")
    _add(canvas, s)
    assert _until(lambda: s.last_error is not None)
    from weave.engine.enums import NodeState
    assert isinstance(s.last_error[0], ValueError)
    assert s._state == NodeState.ERROR
    s.value = 5
    s.set_dirty("fixed")
    assert _until(lambda: s.request_data("out") == 5)
    assert s.last_error is None and s._state != NodeState.ERROR


def test_a_cancelled_worker_releases_its_job_and_reruns(canvas):
    gate = threading.Event()
    Src, Double, _C = _classes(gate=gate)
    s, d = Src(), Double()
    _add(canvas, s, d)
    _wire(canvas, (s, d))
    assert _until(lambda: d._is_computing)
    s.value = 50
    s.set_dirty("changed")                  # cancels the running worker
    gate.set()
    assert _until(lambda: d.request_data("out") == 100 and canvas.eval_context.is_idle, 5.0)
    assert canvas.canvas_engine.engine.fence_count() == 0


def test_state_changes_reach_the_engine_cache(canvas):
    from weave.engine.enums import DisabledBehavior, NodeState
    Src, _D, Custom = _classes()
    s, c = Src(), Custom()
    _add(canvas, s, c)
    _wire(canvas, (s, c))
    assert _until(lambda: c.request_data("out") == 22)
    s.set_disabled_behavior(DisabledBehavior.USE_LAST_VALID)
    s.set_state(NodeState.DISABLED)
    _events(60)
    assert s.request_data("out") == 21, "last valid served while disabled"
    s.set_state(NodeState.PASSTHROUGH)
    _events(60)
    assert canvas.canvas_engine.engine.cache_entries(s._engine_link.id) == [("out", None, True)], \
        "passthrough cleared the cache and forwarded (no inputs: None)"


# ── leaving and rejoining, mixed graphs ──────────────────────────────

def test_unlinking_takes_the_cache_back_and_relinking_restores_it(canvas):
    Src, _D, _C = _classes()
    s = Src()
    _add(canvas, s)
    assert _until(lambda: s.request_data("out") == 21)
    ce = canvas.canvas_engine
    assert ce.detach(s)
    assert s._engine_link is None and ce.linked == 0
    assert s._cached_values["out"].value == 21, "the cache came back into Python"
    assert ce.attach(s)
    assert s._cached_values["out"].value == 21, "and back into the engine"
    assert ce.engine.cache_entries(s._engine_link.id) == [("out", 21, True)]


def test_removing_a_node_unlinks_it_and_drops_its_engine_node(canvas):
    Src, _D, _C = _classes()
    s = Src()
    _add(canvas, s)
    node_id = s._engine_link.id
    canvas.remove_node(s)
    assert s._engine_link is None and canvas.canvas_engine.linked == 0
    assert node_id not in canvas.canvas_engine.engine.node_ids()


def test_a_mixed_graph_flows_both_ways(canvas):
    Src, Double, Custom = _classes()
    s, c, d = Src(), Custom(), Double()
    _add(canvas, s, c, d)
    _wire(canvas, (s, c), (c, d))           # linked -> python -> linked
    assert _until(lambda: d.request_data("out") == 44 and canvas.eval_context.is_idle)
    assert c._engine_link is None and d._engine_link is not None


def test_a_job_whose_hold_is_dropped_is_still_given_back(canvas):
    Src, _D, _C = _classes()
    s = Src()
    _add(canvas, s)
    link = s._engine_link
    hold = link.begin({}, "worker")
    assert canvas.canvas_engine.engine.fence_count() == 1
    del hold
    gc.collect()
    assert canvas.canvas_engine.engine.fence_count() == 0
    assert link.run({}) == {"out": 21}, "the node is not stuck 'computing'"


# ── the undo history on engine tokens ────────────────────────────────

def test_the_python_leak_audit_leaves_engine_jobs_alone(canvas, caplog):
    from weave.canvas.undo_manager import UndoManager
    gate = threading.Event()
    Src, Double, _C = _classes(gate=gate)
    s, d = Src(), Double()
    _add(canvas, s, d)
    _wire(canvas, (s, d))
    assert _until(lambda: d._is_computing)
    um = UndoManager.__new__(UndoManager)
    um._canvas = canvas
    with caplog.at_level(logging.WARNING):
        um._audit_fence_holders(canvas.eval_context.count, "test")
    assert not any("force_reset" in r.getMessage() for r in caplog.records)
    assert canvas.eval_context.count >= 1, "a running job is not a leak"
    gate.set()
    assert _until(lambda: canvas.eval_context.is_idle)


def test_scoped_undo_waits_see_engine_jobs(canvas):
    pytest.importorskip("weave.canvas.rust_undo_manager")
    from weave.canvas import rust_undo_manager
    if not rust_undo_manager.available():
        pytest.skip("weave_rs.History is not built")
    from weave.canvas.undo_commands import UndoCommand
    gate = threading.Event()
    Src, Double, _C = _classes(gate=gate)
    a, s, d = Src(), Src(), Double()
    _add(canvas, a, s, d)
    _wire(canvas, (s, d))
    assert _until(lambda: d._is_computing)

    def edit(uid):
        class Edit(UndoCommand):
            def get_affected_node_uuids(self):
                return {uid}

            def undo(self, c):
                pass

            def redo(self, c):
                pass
        return Edit()

    um = rust_undo_manager.RustUndoManager(canvas, lambda: {})
    um.push(edit(a.get_uuid_string()))
    assert _until(lambda: not um.in_macro, 1.0), "an unrelated engine job does not hold it"
    um.push(edit(s.get_uuid_string()))
    _events(300)
    assert um.in_macro, "the job downstream of the edit does"
    gate.set()
    assert _until(lambda: not um.in_macro)
