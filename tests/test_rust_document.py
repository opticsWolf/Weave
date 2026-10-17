# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

Undo history, document and mirror core on the Rust engine
(``weave.engine.rust_document``, ``docs/RUST_UNTANGLE_PLAN.md`` R3/R4).

* **Document.** Edits as engine operations with inverses: a build is one
  step, removed Python and native nodes come back with params, wires,
  layout and uid.
* **History.** Macros close on an idle fence, value edits merge in the
  window, runs coalesce, echoes during an undo are dropped and structure
  deferred, the clean mark follows undo.
* **Fence.** Held by engine jobs and by host tokens; released by drop.
* **Bindings.** A write reaches the other surfaces only; undo reaches
  all; displays fan out; actions are forwarded; removal closes.
* **Parity.** The same edit scripts through the Python ``UndoManager``
  (offscreen Qt) and the Rust history end in the same stacks, revisions
  and dirty flags.

Skipped when the extension is not built (``rust/crates/weave-py``).
"""
from __future__ import annotations

import gc
import time
from typing import ClassVar

import pytest

weave_rs = pytest.importorskip("weave_rs")
if not hasattr(weave_rs, "Document"):  # pragma: no cover - an older build
    pytest.skip("weave_rs without Document", allow_module_level=True)

from weave.engine.rust_document import RustBindings, RustDocument  # noqa: E402
from weave.library.python_math import PythonArithmeticNode  # noqa: E402
from weave.spec import Display, Execution, Float, Input, NodeDef, Output  # noqa: E402


class _Scale(NodeDef):
    """y = x * k with a status display: a Python kernel."""

    execution = Execution.ACTIVE
    inputs = (Input("x", "float"),)
    outputs = (Output("y", "float"),)
    controls = (Float("k", "k", default=2.0), Display("status", default=""))
    runs: ClassVar[int] = 0

    def compute(self, inputs, ctx):
        type(self).runs += 1
        x = inputs.get("x")
        ctx.display("status", f"x={x}")
        return {"y": None if x is None else x * inputs["k"]}


class Clock:
    def __init__(self) -> None:
        self.t = 1000.0

    def __call__(self) -> float:
        return self.t

    def advance(self, ms: float) -> None:
        self.t += ms / 1000.0


@pytest.fixture
def clock() -> Clock:
    return Clock()


@pytest.fixture
def doc(clock) -> RustDocument:
    return RustDocument(clock=clock)


def _graph(doc: RustDocument):
    a = doc.add("weave.core.constant")
    s = doc.add(_Scale, pos=(200, 0))
    doc.set_param(a, "value", 21.0)
    doc.connect(a, "out", s, "x")
    doc.settle()
    return a, s


# ── document ────────────────────────────────────────────────────────────

def test_a_build_is_one_step_and_undo_redo_round_trips(doc):
    a = doc.add("weave.core.constant")
    m = doc.add(PythonArithmeticNode, pos=(200, 0))
    doc.set_param(a, "value", 21.0)
    doc.set_param(m, "op", "Multiply (A * B)")
    doc.set_param(m, "B", 2.0)
    doc.connect(a, "out", m, "A")
    doc.settle()
    assert doc.request(m, "result") == 42.0
    assert doc.undo_depth == 1 and doc.next_undo_label == "Auto: Add Constant"
    assert doc.undo()
    doc.settle()
    assert doc.node_count() == 0
    assert doc.redo()
    doc.settle()
    assert doc.request(m, "result") == 42.0


def test_a_removed_python_node_comes_back_whole(doc):
    a, s = _graph(doc)
    doc.set_param(s, "k", 3.0)
    doc.move({s: (40.0, 50.0)})
    doc.settle()
    old_handle = doc.node_id(s)
    doc.remove(s)
    doc.settle()
    assert doc.node_count() == 1
    doc.undo()
    doc.settle()
    assert doc.node_id(s) != old_handle, "a new engine handle, the same uid"
    assert doc.param(s, "k") == 3.0
    assert doc.meta(s)[0] == (40.0, 50.0)
    assert doc.request(s, "y") == 63.0


def test_layout_and_state_edits_undo(doc):
    a, s = _graph(doc)
    doc.set_title(s, "Triple")
    doc.resize(s, (300.0, 120.0))
    doc.set_minimized(s, True)
    doc.set_state(s, "DISABLED")
    doc.settle()
    assert (doc.title(s), doc.state(s)) == ("Triple", "DISABLED")
    doc.undo()
    doc.settle()
    assert doc.state(s) == "NORMAL" and doc.meta(s) == ((200.0, 0.0), None, False)


# ── history ─────────────────────────────────────────────────────────────

def test_a_slider_drag_merges_inside_the_window(doc, clock):
    a, s = _graph(doc)
    for k in (3.0, 4.0, 5.0):
        clock.advance(100)
        doc.set_param(s, "k", k)
        doc.settle()
    assert doc.undo_depth == 2
    doc.undo()
    doc.settle()
    assert doc.param(s, "k") == 2.0
    clock.advance(1000)
    doc.redo()
    doc.settle()
    doc.set_param(s, "k", 9.0)
    doc.settle()
    assert doc.undo_depth == 3, "outside the window: a new step"


def test_a_coalescing_run_folds_however_slowly(doc, clock):
    a, s = _graph(doc)
    for k in (3.0, 4.0, 5.0):
        clock.advance(10_000)
        doc.set_param(s, "k", k, coalesce="run")
        doc.settle()
    assert doc.undo_depth == 2


def test_a_held_fence_keeps_the_macro_open(doc):
    a, s = _graph(doc)
    token = doc.engine.hold_fence()
    assert doc.engine.fence_count() == 1
    doc.set_title(s, "busy")
    doc.settle()
    assert doc.in_macro
    doc.set_param(s, "k", 7.0)   # the cascade of the running compute
    token.release()
    doc.settle()
    assert not doc.in_macro and doc.undo_depth == 2
    with doc.engine.hold_fence():
        assert doc.engine.fence_count() == 1
    assert doc.engine.fence_count() == 0


def test_a_dropped_job_releases_the_fence(doc):
    a, s = _graph(doc)
    eng = doc.engine
    eng.set_dirty(doc.node_id(s))
    job = eng.prepare(doc.node_id(s))
    assert job is not None and eng.fence_count() == 1
    del job
    gc.collect()
    assert eng.fence_count() == 0, "no token leaks with the job"


def test_echoes_during_undo_are_dropped_and_structure_is_deferred(doc):
    a, s = _graph(doc)
    doc.set_param(s, "k", 4.0)
    doc.settle()
    held = doc.engine.hold_fence()      # the undo triggers a compute
    doc.undo()
    assert doc.restoring
    assert doc.set_param(s, "k", 4.5) == "dropped"
    b = doc.add("weave.core.constant")  # the user keeps working
    doc.settle()
    assert doc.restoring
    held.release()
    doc.settle()
    assert not doc.restoring
    assert ("restore_settled", 1, False) in doc.take_events()
    doc.settle()
    assert doc.next_undo_label == "Add Constant" and not doc.can_redo
    assert doc.node_id(b) is not None


def test_clean_mark_follows_undo(doc):
    a, s = _graph(doc)
    doc.mark_clean()
    assert not doc.is_dirty
    doc.set_param(s, "k", 4.0)
    doc.settle()
    assert doc.is_dirty
    doc.undo()
    doc.settle()
    assert not doc.is_dirty


# ── bindings (the mirror core) ──────────────────────────────────────────

def test_mirror_writes_reach_the_node_and_undo_reaches_both(doc):
    a, s = _graph(doc)
    b = RustBindings(doc)
    node_events, mirror_events = [], []
    node = b.open(s, "node", node_events.append)
    mirror = b.open(s, "mirror", mirror_events.append)
    assert set(node.params) >= {"k", "status"}
    mirror.write("k", 5.0)
    assert mirror_events == [], "the writer is not echoed"
    assert node_events[-1]["type"] == "value" and node.value("k") == 5.0
    assert doc.request(s, "y") == 105.0
    doc.settle()
    doc.undo()
    doc.settle()
    b.refresh()
    assert node.value("k") == 2.0 and mirror.value("k") == 2.0


def test_displays_fan_out_and_are_read_only(doc):
    a, s = _graph(doc)
    doc.engine.record_events(True)
    b = RustBindings(doc)
    node = b.open(s, "node")
    mirror = b.open(s, "mirror")
    doc.request(s, "y")
    b.refresh()
    assert node.value("status") == "x=21.0" and mirror.value("status") == "x=21.0"
    with pytest.raises(ValueError, match="read-only"):
        mirror.write("status", "hacked")


def test_actions_are_forwarded_and_disabled_controls_refuse(doc):
    a, s = _graph(doc)
    pressed = []
    b = RustBindings(doc, on_action=lambda uid, name, origin: pressed.append((uid, name)))
    mirror = b.open(s, "mirror")
    mirror.invoke("reset")
    assert pressed == [(s, "reset")]
    b.set_ui(s, "k", visible=True, enabled=False)
    assert mirror.params["k"]["enabled"] is False
    with pytest.raises(ValueError, match="disabled"):
        mirror.write("k", 1.0)


def test_removing_a_node_closes_its_mirrors(doc):
    a, s = _graph(doc)
    b = RustBindings(doc)
    mirror = b.open(s, "mirror")
    doc.remove(s)
    doc.settle()
    b.refresh()
    assert mirror.closed


# ── parity with the Python UndoManager ──────────────────────────────────

@pytest.fixture(scope="module")
def qapp():
    import os
    os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
    from PySide6.QtWidgets import QApplication
    return QApplication.instance() or QApplication([])


class _PyHarness:
    """The Python UndoManager on a bare scene, driven by the event loop."""

    def __init__(self) -> None:
        from PySide6.QtWidgets import QGraphicsScene
        from weave.canvas.undo_manager import UndoManager
        from weave.evalcontext import ensure_eval_context
        self.scene = QGraphicsScene()
        self.ctx = ensure_eval_context(self.scene)
        self.um = UndoManager(self.scene, lambda: {})
        self.values = {}

    def value(self, key, v, run=False):
        from weave.canvas.undo_commands import WidgetValueCommand
        old = self.values.get(key, 0)
        self.values[key] = v
        self.um.push(WidgetValueCommand("n", key, old, v, coalesce=run))

    def struct(self):
        from weave.canvas.undo_commands import AddConnectionCommand
        self.um.push(AddConnectionCommand(("a", "out", "b", "in")))

    def fence(self, up):
        self.ctx.acquire() if up else self.ctx.release()

    def settle(self):
        from PySide6.QtCore import QCoreApplication
        deadline = time.monotonic() + 3.0
        while time.monotonic() < deadline:
            QCoreApplication.processEvents()
            if not self.um.in_macro and not self.um._restoring \
                    and not self.um._quiescence_pending:
                for _ in range(5):
                    QCoreApplication.processEvents()
                if not self.um.in_macro:
                    return
            time.sleep(0.002)

    def undo(self):
        self.um.undo()

    def redo(self):
        self.um.redo()

    def clean(self):
        self.um.mark_clean()

    def state(self):
        from weave.canvas.undo_commands import CompoundCommand
        top = self.um._undo_stack[-1] if self.um._undo_stack else None
        size = len(top.children) if isinstance(top, CompoundCommand) else (1 if top else 0)
        return (len(self.um._undo_stack), len(self.um._redo_stack), self.um.revision,
                self.um.is_dirty, size)


class _RustHarness:
    """The same script on the Rust history, with real engine edits."""

    KEYS = ("x", "y", "z", "k")

    def __init__(self) -> None:
        self.clock = Clock()
        eng = weave_rs.Engine()
        self.doc = RustDocument(eng, clock=self.clock)
        # Nodes created outside the history: the script starts empty.
        self.params = {}
        for key in self.KEYS:
            nid = eng.add_node("weave.core.constant")
            self.params[key] = eng.uid(nid)
        a = eng.add_node("weave.core.constant")
        b = eng.add_node("weave.math.arithmetic")
        self.wire = (eng.uid(a), eng.uid(b))
        self.connected = False
        self.token = None

    def value(self, key, v, run=False):
        self.clock.advance(5)
        self.doc.set_param(self.params[key], "value", float(v), "run" if run else "window")

    def struct(self):
        self.clock.advance(5)
        a, b = self.wire
        if self.connected:
            self.doc.disconnect(b, "A")
        else:
            self.doc.connect(a, "out", b, "A")
        self.connected = not self.connected

    def fence(self, up):
        if up:
            self.token = self.doc.engine.hold_fence()
        else:
            self.token.release()

    def settle(self):
        self.clock.advance(5)
        self.doc.settle()

    def undo(self):
        self.doc.undo()

    def redo(self):
        self.doc.redo()

    def clean(self):
        self.doc.mark_clean()

    def state(self):
        d = self.doc._doc
        return (d.undo_depth, d.redo_depth, d.revision, d.is_dirty, d.top_size)


SCRIPTS = {
    "drag_merges": [("value", "x", 1), ("settle",), ("value", "x", 2), ("value", "x", 3),
                    ("settle",), ("value", "y", 4), ("settle",)],
    "macro_collects": [("struct",), ("value", "x", 1), ("settle",), ("struct",), ("settle",)],
    "fence_holds": [("fence", True), ("struct",), ("settle",), ("value", "y", 5),
                    ("settle",), ("fence", False), ("settle",)],
    "undo_to_clean": [("struct",), ("settle",), ("clean",), ("struct",), ("settle",),
                      ("undo",), ("settle",)],
    "restore_defers": [("struct",), ("settle",), ("value", "x", 7), ("settle",),
                       ("fence", True), ("undo",), ("value", "z", 9), ("struct",),
                       ("fence", False), ("settle",), ("settle",)],
    "run_folds": [("value", "k", 1, True), ("settle",), ("value", "k", 2, True), ("settle",),
                  ("value", "k", 3, True), ("settle",), ("struct",), ("settle",),
                  ("value", "k", 4, True), ("settle",)],
    "redo_cleared": [("struct",), ("settle",), ("struct",), ("settle",), ("undo",),
                     ("settle",), ("value", "y", 3), ("settle",)],
}


def _run(h, script):
    for step in script:
        op, *args = step
        getattr(h, op)(*args)
    return h.state()


@pytest.mark.parametrize("name", sorted(SCRIPTS))
def test_parity_with_the_python_undo_manager(qapp, name):
    py = _run(_PyHarness(), SCRIPTS[name])
    rs = _run(_RustHarness(), SCRIPTS[name])
    # undo depth, redo depth, revision, dirty flag, size of the top entry
    assert py == rs, (name, py, rs)


# ── the Qt side: one timer ──────────────────────────────────────────────

def test_the_qt_pump_closes_macros_from_the_event_loop(qapp):
    from PySide6.QtCore import QCoreApplication
    from weave.canvas.rust_history_pump import HistoryPump
    doc = RustDocument()
    pump = HistoryPump(doc, idle_ms=5)
    pump.start()
    a = doc.add("weave.core.constant")
    doc.set_param(a, "value", 1.0)
    pump.poke()
    deadline = time.monotonic() + 2.0
    while doc.in_macro and time.monotonic() < deadline:
        QCoreApplication.processEvents()
        time.sleep(0.001)
    pump.stop()
    assert not doc.in_macro and doc.undo_depth == 1 and pump.ticks >= 2


def test_the_qt_pump_counts_canvas_workers(qapp):
    from PySide6.QtCore import QCoreApplication
    from PySide6.QtWidgets import QGraphicsScene
    from weave.canvas.rust_history_pump import HistoryPump
    from weave.evalcontext import ensure_eval_context
    scene = QGraphicsScene()
    ctx = ensure_eval_context(scene)
    doc = RustDocument()
    pump = HistoryPump.for_canvas(doc, scene, idle_ms=5)
    ctx.acquire()                       # a Qt ThreadedNode worker is running
    pump.start()
    doc.add("weave.core.constant")
    for _ in range(50):
        QCoreApplication.processEvents()
        time.sleep(0.001)
    assert doc.in_macro, "the canvas fence holds the macro"
    ctx.release()
    deadline = time.monotonic() + 2.0
    while doc.in_macro and time.monotonic() < deadline:
        QCoreApplication.processEvents()
        time.sleep(0.001)
    pump.stop()
    assert not doc.in_macro
