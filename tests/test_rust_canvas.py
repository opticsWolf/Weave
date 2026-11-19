# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

The canvas on the Rust engine (R5c, ``WEAVE_RUST_CANVAS=1``).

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


try:
    from weave.node.multiprocess import MultiprocessingNode as _MPBase

    class _MPTriple(_MPBase):
        """Module level: the subprocess unpickles compute by reference."""

        def __init__(self):
            super().__init__("Triple")
            self.add_input("in", datatype="any")
            self.add_output("out", datatype="any")

        @staticmethod
        def compute(inputs):
            return {"out": (inputs.get("in") or 0) * 3}
except ImportError:  # pragma: no cover
    _MPTriple = None

if _MPTriple is not None:
    from PySide6.QtCore import QObject, QRunnable, Signal

    class _MPSignals(QObject):
        finished = Signal(object)
        error = Signal(object)
        cancelled = Signal()
        progress = Signal(int)
        intermediate = Signal(object)

    class _InProcessMPWorker(QRunnable):
        """MultiprocessingWorker's interface, computing in this process."""

        gate = None

        def __init__(self, compute_fn, inputs, cancel_token):
            super().__init__()
            self.setAutoDelete(True)
            self._fn, self._inputs, self._token = compute_fn, inputs, cancel_token
            self.signals = _MPSignals()

        def run(self):
            if self.gate is not None:
                self.gate.wait(10.0)
            try:
                self.signals.finished.emit(self._fn(dict(self._inputs)))
            except Exception as exc:  # noqa: BLE001
                self.signals.error.emit((exc, ""))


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


def test_with_the_flag_off_nothing_changes(qapp, monkeypatch):
    monkeypatch.setenv("WEAVE_RUST_CANVAS", "0")
    from weave.canvas.core import Canvas
    Src, _D, _C = _classes()
    c = Canvas()
    s = Src()
    c.add_node(s, (0, 0))
    assert c.canvas_engine is None and s._engine_link is None
    assert isinstance(s._cached_values, dict)


@pytest.mark.parametrize("flag", [None, "", "auto", "AUTO"])
def test_unset_the_canvas_is_on_the_engine_when_weave_rs_is_built(qapp, monkeypatch, flag):
    if flag is None:
        monkeypatch.delenv("WEAVE_RUST_CANVAS", raising=False)
    else:
        monkeypatch.setenv("WEAVE_RUST_CANVAS", flag)
    from weave.canvas.core import Canvas
    Src, _D, _C = _classes()
    c = Canvas()
    s = Src()
    c.add_node(s, (0, 0))
    assert c.canvas_engine is not None and s._engine_link is not None


def test_unset_without_weave_rs_the_canvas_stays_in_python_and_quiet(qapp, monkeypatch, caplog):
    from weave.canvas import rust_canvas
    monkeypatch.delenv("WEAVE_RUST_CANVAS", raising=False)
    monkeypatch.setattr(rust_canvas, "available", lambda: False)
    from weave.canvas.core import Canvas
    with caplog.at_level("WARNING"):
        c = Canvas()
    assert c.canvas_engine is None
    assert "WEAVE_RUST_CANVAS" not in caplog.text, "no warning when nobody asked"


def test_a_multiprocess_node_dispatches_under_an_engine_job(canvas, monkeypatch):
    """R5c-4: linked like any other node; the engine gathers its inputs,
    its job's token is the fence hold while the worker is out, and the
    result lands in the engine.

    The subprocess is replaced by an in-process stand-in, so the job's
    lifetime can be held open and inspected deterministically; real
    subprocess runs, with and without the engine, are in
    ``tests/test_multiprocess_dispatch.py``.
    """
    if _MPTriple is None:
        pytest.skip("multiprocessing nodes unavailable")
    import weave.node.multiprocess as mp_mod
    monkeypatch.setattr(mp_mod, "MultiprocessingWorker", _InProcessMPWorker)
    gate = threading.Event()
    _InProcessMPWorker.gate = gate
    Src, _D, _C = _classes()
    s, m = Src(), _MPTriple()
    _add(canvas, s, m)
    _wire(canvas, (s, m))
    assert m._engine_link is not None and m._engine_link.gathers
    eng = canvas.canvas_engine.engine
    assert _until(lambda: m._is_computing)
    assert any(label == "subprocess" for _u, label, _t in eng.fence_tokens())
    assert m._fence_token >= 1
    gate.set()
    assert _until(lambda: m.request_data("out") == 63 and canvas.eval_context.is_idle
                  and not m._is_computing, 10.0)
    assert eng.cache_entries(m._engine_link.id) == [("out", 63, True)]
    assert m._worker_fence_token is None and eng.fence_count() == 0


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


def test_a_pulled_chain_tells_the_fence_waiters_once_not_once_per_node(canvas):
    from weave.node.base import BaseControlNode

    class Inc(BaseControlNode):
        def __init__(self):
            super().__init__("Inc")
            self.add_input("in", datatype="any")
            self.add_output("out", datatype="any")

        def compute(self, inputs):
            return {"out": (inputs.get("in") or 0) + 1}

    chain = [Inc() for _ in range(6)]
    _add(canvas, *chain)
    _wire(canvas, *zip(chain, chain[1:]))
    _events()
    ctx = canvas.eval_context
    released, idle = [], []
    ctx.released.connect(lambda: released.append(ctx.count))
    ctx.idle.connect(lambda: idle.append(1))
    for n in chain:
        n._is_dirty = True
    assert chain[-1].request_data("out") == 6
    # The five upstream jobs are told as one release, then the pulled
    # node's own: each wakes the waiters with the fence at zero.
    assert released == [0, 0], released
    assert len(idle) == 2
    assert ctx.is_idle and canvas.canvas_engine.engine.fence_count() == 0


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


# ── R5c-2: the engine gathers ────────────────────────────────────────

def _typed_source(datatype, value):
    from weave.node.base import BaseControlNode

    class Typed(BaseControlNode):
        def __init__(self):
            super().__init__("Typed")
            self.add_output("out", datatype=datatype)
            self.value = value

        def compute(self, inputs):
            return {"out": self.value}

    return Typed()


def test_the_engine_gathers_wires_casts_widget_values_and_internal_controls(canvas):
    from weave.library.python_math import PythonArithmeticNode
    from weave.spec.registration import canvas_class
    src = _typed_source("int", 21)
    arith = canvas_class(PythonArithmeticNode)()
    _add(canvas, src, arith)
    gathered = []
    arith._after_gather = lambda g: gathered.append(dict(g))  # noqa: E731 - capture only
    wc = arith._widget_core
    wc.apply_port_value("op", "Multiply (A * B)")
    wc.apply_port_value("B", 2.0)
    _wire(canvas, (src, arith))
    assert _until(lambda: arith.request_data("result") == 42.0 and canvas.eval_context.is_idle, 5.0)
    eng, link = canvas.canvas_engine.engine, arith._engine_link
    assert link.gathers
    assert eng.source_of(link.id, "A") == (src._engine_link.id, "out"), "the wire is the engine's"
    last = gathered[-1]
    assert last["A"] == 21.0 and isinstance(last["A"], float), "int -> float, cast by the engine"
    assert last["B"] == 2.0, "an unconnected input falls back to its widget"
    assert last["op"] == "Multiply (A * B)", "an INTERNAL control is gathered under its name"


def _strict_type():
    from weave.node.port_registry import PortRegistry

    def to_float(value):
        if value == "x":
            raise ValueError("not a number")
        return float(value)

    name = "R5cStrict"
    if PortRegistry.get(name).name != name:
        from weave.node.base import BaseControlNode
        BaseControlNode.register_port_type(name, casts_to={"float": to_float})
    return name


@pytest.mark.parametrize("value", ["2.5", "x"])
def test_a_cast_and_a_failed_cast_match_the_python_gather(qapp, monkeypatch, value):
    from weave.canvas.core import Canvas
    from weave.library.python_math import PythonArithmeticNode
    from weave.spec.registration import canvas_class
    strict = _strict_type()
    outcomes = {}
    for flag in ("0", "1"):
        monkeypatch.setenv("WEAVE_RUST_CANVAS", flag)
        c = Canvas()
        src, arith = _typed_source(strict, value), canvas_class(PythonArithmeticNode)()
        _add(c, src, arith)
        arith._widget_core.apply_port_value("op", "Add (A + B)")
        _wire(c, (src, arith))
        _until(lambda arith=arith, c=c: (arith.last_error is not None or arith.request_data("result") is not None)
               and c.eval_context.is_idle and not arith._is_computing, 5.0)
        err = arith.last_error
        outcomes[flag] = (arith.request_data("result"),
                          None if err is None else (type(err[0]).__name__, str(err[0])))
    assert outcomes["0"] == outcomes["1"], outcomes
    if value == "x":
        assert outcomes["1"][1][0] == "PortCastError"


@pytest.mark.parametrize("behavior, expected", [
    ("USE_DEFAULT", 14), ("USE_LAST_VALID", 42), ("USE_NONE", 0), ("PROPAGATE_DISABLED", 0),
])
def test_a_disabled_linked_source_is_read_by_the_engine(canvas, behavior, expected):
    """R5c-3: the engine holds a disabled node's state, behaviour and
    values, so the wire stays and the engine serves what Python would."""
    from weave.engine.enums import DisabledBehavior, NodeState
    Src, Double, _C = _classes()
    s, d = Src(), Double()
    _add(canvas, s, d)
    _wire(canvas, (s, d))
    assert _until(lambda: d.request_data("out") == 42 and canvas.eval_context.is_idle)
    s.set_disabled_behavior(DisabledBehavior[behavior])
    s.set_port_default("out", 7)
    s.set_state(NodeState.DISABLED)
    assert _until(lambda: d.request_data("out") == expected and not d._is_dirty
                  and canvas.eval_context.is_idle)
    eng = canvas.canvas_engine.engine
    assert eng.source_of(d._engine_link.id, "in") == (s._engine_link.id, "out")
    assert eng.state(s._engine_link.id) == "DISABLED"
    assert eng.disabled_behavior(s._engine_link.id) == behavior


# ── the engine holds the dataflow state and plans the pulls (R5c-3) ──

def test_the_dataflow_flags_are_written_through(canvas):
    from weave.engine.enums import DisabledBehavior, NodeState
    Src, _D, _C = _classes()
    s = Src()
    _add(canvas, s)
    eng, eid = canvas.canvas_engine.engine, s._engine_link.id
    assert _until(lambda: not s._is_dirty and canvas.eval_context.is_idle)

    def engine_view():
        return (eng.is_dirty(eid), eng.is_busy(eid), eng.is_manual(eid), eng.state(eid),
                eng.disabled_behavior(eid))

    def python_view():
        return (s._is_dirty, s._is_computing, s._manual_mode, s._state.name,
                s._disabled_behavior.name)

    assert engine_view() == python_view()
    s._manual_mode = True
    s._is_dirty = True
    s._disabled_behavior = DisabledBehavior.USE_LAST_VALID
    s._set_derived_state(NodeState.ERROR)
    assert engine_view() == python_view() == (True, False, True, "ERROR", "USE_LAST_VALID")
    assert not eng.is_pullable(eid), "manual"
    s._state = NodeState.PASSTHROUGH
    assert eng.is_pullable(eid), "passthrough ignores manual"
    s._is_computing = True
    assert not eng.is_pullable(eid), "busy in Python"
    s._is_computing = False


def test_last_valid_values_and_port_defaults_live_in_the_engine(canvas):
    Src, _D, _C = _classes()
    s = Src()
    s.set_port_default("out", 5)                 # before linking: kept in Python
    _add(canvas, s)
    eng, link = canvas.canvas_engine.engine, s._engine_link
    assert eng.values(link.id, "port_defaults") == [("out", 5)], "adopted on attach"
    assert _until(lambda: not s._is_dirty and canvas.eval_context.is_idle)
    assert eng.values(link.id, "last_valid") == [("out", 21)], "written by evaluate"
    s._port_defaults = {"out": 6, "extra": "x"}
    assert dict(eng.values(link.id, "port_defaults")) == {"out": 6, "extra": "x"}
    assert s._port_defaults.pop("extra") == "x"
    assert s._port_defaults.copy() == {"out": 6} and s._port_defaults == {"out": 6}
    canvas.canvas_engine.detach(s)
    assert s._port_defaults == {"out": 6} and type(s._port_defaults) is dict
    assert s._last_valid_values == {"out": 21}


def test_wires_reach_the_engine_as_they_change(canvas):
    from weave.node.port_utils import ConnectionFactory
    Src, Double, _C = _classes()
    s, d = Src(), Double()
    _add(canvas, s, d)
    eng = canvas.canvas_engine.engine
    trace = ConnectionFactory.create(canvas, s.outputs[0], d.inputs[0])
    assert trace
    # No gather has run yet: the wire is there because the canvas has it.
    assert eng.source_of(d._engine_link.id, "in") == (s._engine_link.id, "out")
    for t in list(d.inputs[0].connected_traces):
        t.remove_from_scene()
    assert eng.source_of(d._engine_link.id, "in") is None


def test_a_node_that_rejoins_brings_its_wires(canvas):
    Src, Double, _C = _classes()
    s, d = Src(), Double()
    _add(canvas, s, d)
    _wire(canvas, (s, d))
    ce, eng = canvas.canvas_engine, canvas.canvas_engine.engine
    ce.detach(s)
    assert eng.source_of(d._engine_link.id, "in") is None
    ce.attach(s)                              # an undone delete: connections kept
    assert eng.source_of(d._engine_link.id, "in") == (s._engine_link.id, "out")


def _chain_classes(order):
    from weave.node.base import BaseControlNode

    class Inc(BaseControlNode):
        def __init__(self, name):
            super().__init__(name)
            self.tag = name
            self.add_input("in", datatype="any")
            self.add_output("out", datatype="any")

        def compute(self, inputs):
            order.append(self.tag)
            return {"out": (inputs.get("in") or 0) + 1}

    class Add(BaseControlNode):
        def __init__(self, name):
            super().__init__(name)
            self.tag = name
            self.add_input("x", datatype="any")
            self.add_input("y", datatype="any")
            self.add_output("out", datatype="any")

        def compute(self, inputs):
            order.append(self.tag)
            return {"out": (inputs.get("x") or 0) + (inputs.get("y") or 0)}

    class Own(Inc):
        """Its own evaluate: not linked, pulled by Python."""

        def evaluate(self, visited=None):
            super().evaluate(visited)

    return Inc, Add, Own


def _diamond(canvas, order):
    from weave.node.port_utils import ConnectionFactory
    Inc, Add, Own = _chain_classes(order)
    a, b, c, d, e = Inc("A"), Inc("B"), Own("C"), Add("D"), Inc("E")
    _add(canvas, a, b, c, d, e)
    for src, dst, port in ((a, b, 0), (a, c, 0), (b, d, 0), (c, d, 1), (d, e, 0)):
        assert ConnectionFactory.create(canvas, src.outputs[0], dst.inputs[port])
    for n in (a, b, c, d, e):
        n._is_dirty = True
    return a, b, c, d, e


def test_a_planned_pull_evaluates_what_the_recursion_would_in_its_order(qapp, monkeypatch):
    from weave.canvas.core import Canvas
    runs = {}
    for flag in ("0", "1"):
        monkeypatch.setenv("WEAVE_RUST_CANVAS", flag)
        canvas, order = Canvas(), []
        *_rest, e = _diamond(canvas, order)
        assert (canvas.canvas_engine is not None) == (flag == "1")
        assert e.request_data("out") == 5      # ((A+1) + (A+1)) + 1, A = 1
        runs[flag] = order
    assert runs["1"] == runs["0"] == ["A", "B", "C", "D", "E"]


def test_the_plan_skips_a_manual_node(canvas):
    order = []
    a, b, c, d, e = _diamond(canvas, order)
    b._manual_mode = True
    assert e.request_data("out") == 3          # B's empty cache: 0 + (A+1)
    assert order == ["A", "C", "D", "E"]


def test_a_visited_node_the_plan_reaches_is_not_evaluated_twice(qapp, monkeypatch):
    """A fails, so it stays dirty after B pulled it; C's plan reaches A
    again, but A is in ``visited`` and serves its cache, as in Python."""
    from weave.canvas.core import Canvas
    from weave.node.port_utils import ConnectionFactory
    runs = {}
    for flag in ("0", "1"):
        monkeypatch.setenv("WEAVE_RUST_CANVAS", flag)
        canvas, order = Canvas(), []
        Inc, Add, _Own = _chain_classes(order)

        class Boom(Inc):
            boom_log = order

            def compute(self, inputs):
                self.boom_log.append(self.tag)
                raise ValueError("boom")

        a, b, c, d = Boom("A"), Inc("B"), Inc("C"), Add("D")
        _add(canvas, a, b, c, d)
        for src, dst, port in ((a, b, 0), (a, c, 0), (b, d, 0), (c, d, 1)):
            assert ConnectionFactory.create(canvas, src.outputs[0], dst.inputs[port])
        for n in (a, b, c, d):
            n._is_dirty = True
        assert d.request_data("out") == 2
        assert a._is_dirty, "a failed evaluation leaves the node dirty"
        runs[flag] = order
    assert runs["1"] == runs["0"] == ["A", "B", "C", "D"]


def test_a_long_linked_chain_is_pulled_without_recursion(canvas):
    """2 000 nodes: the Python recursion (pull, evaluate, gather, pull...)
    runs out of stack after a few hundred and the pull returns a wrong
    value; the engine's plan is a loop."""
    from weave.node.port_utils import ConnectionFactory
    order = []
    Inc, _Add, _Own = _chain_classes(order)
    nodes = [Inc(f"N{i}") for i in range(2000)]
    for i, n in enumerate(nodes):
        canvas.add_node(n, (i * 10, 0))
    for a, b in zip(nodes, nodes[1:], strict=False):
        assert ConnectionFactory.create(canvas, a.outputs[0], b.inputs[0])
    assert nodes[-1].request_data("out") == 2000
    assert len(order) == 2000 and nodes[-1].last_error is None


def test_dynamic_ports_reach_the_engine(canvas):
    Src, Double, _C = _classes()
    s, d = Src(), Double()
    _add(canvas, s, d)
    _wire(canvas, (s, d))
    assert _until(lambda: d.request_data("out") == 42 and canvas.eval_context.is_idle)
    eng, link = canvas.canvas_engine.engine, d._engine_link
    d.add_input("extra", datatype="any")
    d.set_dirty("port added")
    assert _until(lambda: not d._is_dirty and canvas.eval_context.is_idle)
    assert [name for name, _t in eng.inputs(link.id)] == ["in", "extra"]
    assert eng.source_of(link.id, "in") == (s._engine_link.id, "out"), "the old wire survived"


def test_a_canvas_with_an_engine_is_collected(qapp, monkeypatch):
    """The engine keeps its cast hook and kernels, and the collector cannot
    see inside it: nothing there may lead back to the canvas or its nodes."""
    import weakref as _weakref
    monkeypatch.setenv("WEAVE_RUST_CANVAS", "1")
    from weave.canvas.core import Canvas
    Src, Double, _C = _classes()
    c = Canvas()
    s, d = Src(), Double()
    _add(c, s, d)
    _wire(c, (s, d))
    assert _until(lambda c=c, d=d: d.request_data("out") == 42 and c.eval_context.is_idle)
    refs = [_weakref.ref(x) for x in (c, c.canvas_engine, s, d)]
    c.clear()
    del c, s, d
    # Collectable, not at once: a pool job that has just finished may hold
    # the engine for a moment longer (a busy suite is slower to let go).
    import time as _time
    deadline = _time.monotonic() + 5.0
    while True:
        _events(20)
        gc.collect()
        if all(r() is None for r in refs) or _time.monotonic() > deadline:
            break
        _time.sleep(0.02)
    assert [r() is None for r in refs] == [True] * 4


# ── the profiling pass: no engine call that changes nothing ──────────

class _CountingEngine:
    """Forwards to the engine, counting calls by name."""

    def __init__(self, engine):
        self._engine = engine
        self.calls = {}

    def __getattr__(self, name):
        attr = getattr(self._engine, name)
        if not callable(attr):
            return attr

        def counted(*args, **kwargs):
            self.calls[name] = self.calls.get(name, 0) + 1
            return attr(*args, **kwargs)
        return counted


def test_a_repeated_gather_makes_no_redundant_engine_calls(canvas):
    """Wires and ports already in place are not set again, a node with
    no widget values does not clear its (empty) parameters again, and a
    mirrored flag written with the value it has is not written through."""
    Src, _D, _C = _classes()
    order = []
    Inc, _Add, _Own = _chain_classes(order)
    s, d = Src(), Inc("D")
    _add(canvas, s, d)
    _wire(canvas, (s, d))
    assert d.request_data("out") == 22
    counting = _CountingEngine(canvas.canvas_engine.engine)
    s._engine_link.engine = d._engine_link.engine = counting
    try:
        d._is_dirty = True
        d._is_dirty = True                   # unchanged: not written again
        assert d.request_data("out") == 22
    finally:
        s._engine_link.engine = d._engine_link.engine = counting._engine
    calls = counting.calls
    # The dirty flag lives in the engine (R5c-5): each write is one call,
    # and skipping an unchanged one would cost a read, which is no cheaper.
    assert calls.get("set_dirty_flag") == 3, calls  # two writes, then evaluate's clear
    assert "set_busy" in calls and calls["set_busy"] == 2, calls  # computing on, off
    for redundant in ("set_params", "set_ports", "connect", "disconnect"):
        assert redundant not in calls, calls


# ── the engine owns the dirty flag and makes the walk (R5c-5) ────────

def _walk_classes(log):
    """Nodes that record every ``set_dirty`` call: (tag, dirty before)."""
    from weave.node.base import BaseControlNode
    from weave.node.threaded import ThreadedNode

    def recording(base):
        class Recording(base):
            def __init__(self, tag, inputs=1):
                super().__init__(tag)
                self.tag = tag
                for i in range(inputs):
                    self.add_input(f"in{i}", datatype="any")
                self.add_output("out", datatype="any")

            def compute(self, inputs):
                return {"out": sum(v or 0 for v in inputs.values()) + 1}

            def set_dirty(self, reason="value_change"):
                log.append((self.tag, self._is_dirty))
                super().set_dirty(reason)
        return Recording

    Sync = recording(BaseControlNode)
    Threaded = recording(ThreadedNode)

    class Own(Sync):
        """Its own evaluate: held by the engine as a foreign node."""

        def evaluate(self, visited=None):
            super().evaluate(visited)

    return Sync, Threaded, Own


def _walk_graph(canvas, log):
    """r -> a(sync) -> c(own, 2 inputs) -> e ;  r -> b(threaded) -> c ;
    b -> d(manual). Settled, then everything clean, log cleared."""
    from weave.node.port_utils import ConnectionFactory
    Sync, Threaded, Own = _walk_classes(log)
    r, a, b = Sync("r", 0), Sync("a"), Threaded("b")
    c, d, e = Own("c", 2), Sync("d"), Sync("e")
    d._manual_mode = True
    _add(canvas, r, a, b, c, d, e)
    for src, dst, port in ((r, a, 0), (r, b, 0), (a, c, 0), (b, c, 1), (b, d, 0), (c, e, 0)):
        assert ConnectionFactory.create(canvas, src.outputs[0], dst.inputs[port])
    _until(lambda: canvas.eval_context.is_idle and not any(
        n._is_dirty for n in (r, a, b, c, e)), 5.0)
    nodes = dict(r=r, a=a, b=b, c=c, d=d, e=e)
    for n in nodes.values():
        n._is_dirty = False
    log.clear()
    return nodes


def test_the_engine_walk_runs_every_hook_in_pythons_order(qapp, monkeypatch):
    from weave.canvas.core import Canvas
    runs = {}
    for walk in ("0", "1"):
        monkeypatch.setenv("WEAVE_RUST_CANVAS", "1")
        monkeypatch.setenv("WEAVE_ENGINE_WALK", walk)
        canvas, log = Canvas(), []
        nodes = _walk_graph(canvas, log)
        assert canvas.canvas_engine.walks == (walk == "1")
        nodes["r"].set_dirty("edit")
        dirty = sorted(tag for tag, n in nodes.items() if n._is_dirty)
        runs[walk] = (list(log), dirty)
        _until(lambda canvas=canvas: canvas.eval_context.is_idle, 5.0)
    assert runs["1"][1] == runs["0"][1] == ["a", "b", "c", "d", "e", "r"]
    assert [tag for tag, _ in runs["0"][0]] == ["r", "a", "b", "c", "d", "e"]
    # The same hooks in the same order; only what each saw differs: in the
    # engine's walk every flag is set before the first hook runs.
    assert [tag for tag, _ in runs["1"][0]] == [tag for tag, _ in runs["0"][0]]
    assert all(was for tag, was in runs["1"][0] if tag != "r")


def test_the_dirty_flag_lives_in_the_engine(canvas):
    Src, _D, Custom = _classes()
    s, c = Src(), Custom()
    _add(canvas, s, c)
    _wire(canvas, (s, c))
    assert _until(lambda: not c._is_dirty and canvas.eval_context.is_idle)
    eng = canvas.canvas_engine.engine
    cs = c._engine_state
    assert c._engine_link is None and cs.foreign, "a foreign node: wires and dirty flag only"
    assert eng.is_opaque(cs.id) and eng.source_of(cs.id, "in") == (s._engine_state.id, "out")
    eng.set_dirty_flag(cs.id, True)
    assert c._is_dirty, "read from the engine"
    c._is_dirty = False
    assert not eng.is_dirty(cs.id), "written to the engine"
    s._is_dirty = False
    s.set_dirty("edit")
    assert eng.is_dirty(cs.id), "the walk passes through the engine"
    canvas.canvas_engine.detach(c)
    assert c._engine_state is None and c.__dict__["_df_dirty"] is True


def test_a_cascade_reaches_through_a_foreign_node(canvas):
    """src -> own (foreign) -> double (linked): an edit at the source
    re-evaluates the node behind the foreign one."""
    Src, Double, Custom = _classes()
    s, c, d = Src(), Custom(), Double()
    _add(canvas, s, c, d)
    _wire(canvas, (s, c), (c, d))
    assert _until(lambda: d.request_data("out") == 44 and canvas.eval_context.is_idle)
    s.value = 1
    s.set_dirty("edit")
    assert _until(lambda: d.request_data("out") == 4 and not d._is_dirty
                  and canvas.eval_context.is_idle)


def test_a_node_the_engine_cannot_hold_keeps_the_python_walk(canvas):
    class Evaluatable:
        """Evaluatable, but not a canvas node the engine can hold."""

        def set_dirty(self, reason="value_change"):
            pass

        def request_data(self, port_name, visited=None):
            return None

        def evaluate(self, visited=None):
            pass

    ce = canvas.canvas_engine
    assert ce.walks
    stray = Evaluatable()
    assert ce.attach(stray) is False
    assert not ce.walks, "its wires are not in the engine: the engine's walk would miss it"
    ce.detach(stray)
    assert ce.walks


def test_nothing_is_marked_while_the_canvas_restores(canvas):
    Src, Double, _C = _classes()
    s, d = Src(), Double()
    _add(canvas, s, d)
    _wire(canvas, (s, d))
    assert _until(lambda: not d._is_dirty and canvas.eval_context.is_idle)
    with canvas.eval_context.restore_batch():
        s.set_dirty("restore")
        assert not s._is_dirty and not d._is_dirty


# ── every dataflow flag of a linked node lives in the engine (R5c-6a) ─

def test_a_linked_nodes_flags_are_read_from_the_engine(canvas):
    from weave.engine.enums import DisabledBehavior, NodeState
    Src, _D, _C = _classes()
    s = Src()
    s._manual_mode = True                    # before linking: kept in Python
    _add(canvas, s)
    eng, eid = canvas.canvas_engine.engine, s._engine_link.id
    assert eng.is_manual(eid) and s._manual_mode, "adopted on attach"
    eng.set_manual(eid, False)
    eng.set_busy(eid, True)
    eng.set_state_quiet(eid, "PASSTHROUGH")
    eng.set_disabled_behavior(eid, "USE_DEFAULT")
    assert (s._manual_mode, s._is_computing, s._state, s._disabled_behavior) == (
        False, True, NodeState.PASSTHROUGH, DisabledBehavior.USE_DEFAULT), "no Python copy"
    assert s._state is NodeState.PASSTHROUGH, "the enum member itself"
    eng.set_busy(eid, False)
    canvas.canvas_engine.detach(s)
    assert s._engine_link is None
    assert (s._manual_mode, s._is_computing, s._state, s._disabled_behavior) == (
        False, False, NodeState.PASSTHROUGH, DisabledBehavior.USE_DEFAULT), "handed back"
