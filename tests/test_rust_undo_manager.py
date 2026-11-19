# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

The canvas undo manager on the Rust history (R5a, ``WEAVE_RUST_UNDO=1``).

``RustUndoManager`` keeps the Python manager's wiring and its commands
and hands the state machine to ``weave_rs.History``. These tests run the
same edit scripts through both managers on a bare scene and compare
what a user would see -- stack depths, revision, dirty flag, the shape
of the top entry -- and what the canvas would see: which commands were
undone and redone, in which order, with which values.

The existing suites run against it with the flag set:
``WEAVE_RUST_UNDO=1 pytest tests``.
"""
from __future__ import annotations

import os
import sys
import time

import pytest

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from weave.canvas import rust_undo_manager  # noqa: E402

pytestmark = pytest.mark.skipif(not rust_undo_manager.available(),
                                reason="weave_rs.History is not built")


@pytest.fixture(scope="module")
def qapp():
    os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
    from PySide6.QtWidgets import QApplication
    return QApplication.instance() or QApplication([])


def _commands(log):
    """Commands that record what undo/redo did to the canvas."""
    from weave.canvas.undo_commands import UndoCommand, WidgetValueCommand

    class Value(WidgetValueCommand):
        def undo(self, canvas):
            log.append(("undo", self.port_name, self.old_value))

        def redo(self, canvas):
            log.append(("redo", self.port_name, self.new_value))

    class Struct(UndoCommand):
        def __init__(self, n, ui=False):
            super().__init__()
            self.n = n
            if ui:
                self.affects_dataflow = False

        @property
        def description(self):
            return f"struct {self.n}"

        def undo(self, canvas):
            log.append(("undo", "struct", self.n))

        def redo(self, canvas):
            log.append(("redo", "struct", self.n))

    return Value, Struct


class _Harness:
    def __init__(self, manager_cls) -> None:
        from PySide6.QtWidgets import QGraphicsScene
        from weave.evalcontext import ensure_eval_context
        self.scene = QGraphicsScene()
        self.ctx = ensure_eval_context(self.scene)
        self.um = manager_cls(self.scene, lambda: {})
        self.log = []
        self.Value, self.Struct = _commands(self.log)
        self.values = {}
        self.n = 0

    def value(self, key, v, run=False):
        old = self.values.get(key, 0)
        self.values[key] = v
        self.um.push(self.Value("n", key, old, v, coalesce=run))

    def rule(self, key, v):
        """A coalescing binding whose rule keeps runs below 10 together."""
        old = self.values.get(key, 0)
        self.values[key] = v
        self.um.push(self.Value("n", key, old, v,
                                coalesce=lambda a, b: (a < 10) == (b < 10)))

    def struct(self, ui=False):
        self.n += 1
        self.um.push(self.Struct(self.n, ui))

    def fence(self, up):
        self.ctx.acquire() if up else self.ctx.release()

    def macro(self, label):
        self.um.begin_macro(label)

    def end(self):
        self.um.end_macro()

    def settle(self):
        from PySide6.QtCore import QCoreApplication
        deadline = time.monotonic() + 3.0
        while time.monotonic() < deadline:
            QCoreApplication.processEvents()
            if not self.um.in_macro and not self.um._restoring:
                for _ in range(5):
                    QCoreApplication.processEvents()
                if not self.um.in_macro and not self.um._restoring:
                    return
            time.sleep(0.002)

    def wait(self, ms):
        from PySide6.QtCore import QCoreApplication
        deadline = time.monotonic() + ms / 1000.0
        while time.monotonic() < deadline:
            QCoreApplication.processEvents()
            time.sleep(0.002)

    def undo(self):
        self.um.undo()

    def redo(self):
        self.um.redo()

    def clean(self):
        self.um.mark_clean()

    def state(self):
        from weave.canvas.undo_commands import CompoundCommand
        um = self.um
        top = um._undo_stack[-1] if um._undo_stack else None
        if isinstance(top, CompoundCommand):
            shape = ("compound", top.description, len(top.children))
        elif top is not None:
            shape = (type(top).__name__, getattr(top, "old_value", None),
                     getattr(top, "new_value", None))
        else:
            shape = None
        return (len(um._undo_stack), len(um._redo_stack), um.revision, um.is_dirty,
                um.next_undo_description, shape, list(self.log))


SCRIPTS = {
    "drag_merges_then_round_trips": [
        ("value", "x", 1), ("settle",), ("value", "x", 2), ("value", "x", 3), ("settle",),
        ("undo",), ("settle",), ("redo",), ("settle",)],
    "window_expires": [
        ("value", "x", 1), ("settle",), ("wait", 700), ("value", "x", 2), ("settle",)],
    "macro_collects_and_undoes_in_reverse": [
        ("struct",), ("value", "x", 1), ("settle",), ("undo",), ("settle",),
        ("redo",), ("settle",)],
    "fence_holds_the_macro": [
        ("fence", True), ("struct",), ("settle",), ("value", "y", 5), ("wait", 100),
        ("fence", False), ("settle",)],
    "undo_to_clean": [
        ("struct",), ("settle",), ("clean",), ("struct",), ("settle",), ("undo",),
        ("settle",)],
    "restore_drops_values_defers_structure": [
        ("struct",), ("settle",), ("value", "x", 7), ("settle",), ("fence", True),
        ("undo",), ("value", "z", 9), ("struct",), ("fence", False), ("settle",),
        ("settle",)],
    "ui_undo_skips_a_busy_fence": [
        ("struct", True), ("settle",), ("fence", True), ("undo",), ("wait", 80),
        ("value", "x", 1), ("fence", False), ("settle",)],
    "runs_fold_until_broken": [
        ("value", "k", 1, True), ("settle",), ("value", "k", 2, True), ("settle",),
        ("struct",), ("settle",), ("value", "k", 3, True), ("settle",),
        ("value", "k", 4, True), ("settle",), ("undo",), ("settle",)],
    "a_rule_breaks_a_run": [
        ("rule", "k", 1), ("settle",), ("rule", "k", 5), ("settle",), ("rule", "k", 12),
        ("settle",), ("rule", "k", 15), ("settle",), ("undo",), ("settle",)],
    "explicit_macro": [
        ("macro", "Paste"), ("struct",), ("struct",), ("end",), ("settle",), ("undo",),
        ("settle",)],
    "redo_cleared_by_a_new_edit": [
        ("struct",), ("settle",), ("struct",), ("settle",), ("undo",), ("settle",),
        ("value", "y", 3), ("settle",)],
}


def _run(h, script):
    for op, *args in script:
        getattr(h, op)(*args)
    return h.state()


@pytest.mark.parametrize("name", sorted(SCRIPTS))
def test_the_rust_manager_matches_the_python_manager(qapp, name):
    from weave.canvas.undo_manager import UndoManager
    py = _run(_Harness(UndoManager), SCRIPTS[name])
    rs = _run(_Harness(rust_undo_manager.RustUndoManager), SCRIPTS[name])
    # depths, revision, dirty, label, top entry, and every undo/redo applied
    assert py == rs, (name, py, rs)


def test_the_flag_selects_the_manager(qapp, monkeypatch):
    from PySide6.QtWidgets import QGraphicsScene
    from weave.canvas.undo_manager import UndoManager, create_undo_manager
    scene = QGraphicsScene()
    monkeypatch.setenv("WEAVE_RUST_UNDO", "0")
    assert type(create_undo_manager(scene, lambda: {})) is UndoManager
    monkeypatch.setenv("WEAVE_RUST_UNDO", "1")
    um = create_undo_manager(scene, lambda: {})
    assert isinstance(um, rust_undo_manager.RustUndoManager)
    assert isinstance(um, UndoManager), "callers that check the type keep working"
    # Unset: the Rust history whenever it is built (RUST_APP_PLAN M1) ...
    monkeypatch.delenv("WEAVE_RUST_UNDO", raising=False)
    assert isinstance(create_undo_manager(scene, lambda: {}), rust_undo_manager.RustUndoManager)
    # ... and quietly the Python one when it is not.
    monkeypatch.setattr(rust_undo_manager, "available", lambda: False)
    assert type(create_undo_manager(scene, lambda: {})) is UndoManager


def test_an_open_explicit_macro_does_not_spin_the_timer(qapp):
    """An interactive drag holds a macro open for seconds; nothing can
    close it until end_macro, so the history is not ticked meanwhile."""
    h = _Harness(rust_undo_manager.RustUndoManager)
    h.macro("Drag")
    h.struct()
    h.wait(150)
    assert h.um.in_macro and h.um.ticks <= 2
    h.end()
    h.settle()
    assert not h.um.in_macro and len(h.um._undo_stack) == 1


def test_a_busy_fence_is_polled_not_spun(qapp):
    h = _Harness(rust_undo_manager.RustUndoManager)
    h.fence(True)
    h.struct()
    h.wait(300)
    assert h.um.in_macro
    assert h.um.ticks <= 3, f"{h.um.ticks} ticks in 300 ms with the fence held"
    h.fence(False)          # EvaluationContext.idle wakes the history at once
    h.wait(30)
    assert not h.um.in_macro


def test_the_change_listener_hears_every_revision_move(qapp):
    from weave.canvas.undo_manager import UndoManager
    seen = {}
    for cls in (UndoManager, rust_undo_manager.RustUndoManager):
        h = _Harness(cls)
        revisions = []
        h.um.add_change_listener(lambda um, revisions=revisions: revisions.append((um.revision, um.is_dirty)))
        _run(h, [("struct",), ("settle",), ("clean",), ("value", "x", 1), ("settle",),
                 ("undo",), ("settle",), ("undo",), ("settle",)])
        seen[cls.__name__] = revisions
    assert seen["UndoManager"] == seen["RustUndoManager"]


def test_a_failed_undo_keeps_its_entry(qapp):
    """Deliberate difference: Python drops a command whose undo raised."""
    from weave.canvas.undo_commands import UndoCommand

    class Broken(UndoCommand):
        def undo(self, canvas):
            raise RuntimeError("item already deleted")

        def redo(self, canvas):
            pass

    h = _Harness(rust_undo_manager.RustUndoManager)
    h.um.push(Broken())
    h.settle()
    assert h.um.undo() is False
    assert len(h.um._undo_stack) == 1 and h.um.revision == 1 and not h.um._restoring


def test_the_manager_is_inert_once_its_scene_is_gone(qapp):
    import shiboken6
    from PySide6.QtCore import QCoreApplication
    h = _Harness(rust_undo_manager.RustUndoManager)
    h.struct()
    shiboken6.delete(h.scene)
    for _ in range(5):
        QCoreApplication.processEvents()
    h.um._step()            # a stale timer firing: must not touch the scene
    assert h.um._canvas_alive() is False


# ── R5d: the canvas history is the canvas engine's document history ──

def _settle(um, ms=400):
    from PySide6.QtCore import QCoreApplication
    deadline = time.monotonic() + ms / 1000.0
    while time.monotonic() < deadline:
        QCoreApplication.processEvents()
        time.sleep(0.005)


@pytest.fixture
def engine_canvas(qapp, monkeypatch):
    monkeypatch.setenv("WEAVE_RUST_UNDO", "1")
    monkeypatch.setenv("WEAVE_RUST_CANVAS", "1")
    from weave.canvas import rust_canvas
    if not rust_canvas.available():
        pytest.skip("weave_rs is not built")
    from weave.canvas.core import Canvas
    return Canvas()


def test_on_an_engine_canvas_the_history_is_the_documents(engine_canvas):
    um = engine_canvas.undo_manager
    assert isinstance(um, rust_undo_manager.RustUndoManager)
    assert um._h.on_document


def test_native_ops_and_host_commands_share_one_history(engine_canvas):
    """A native op (a title on the engine node) and a host command in one
    macro: undo applies both -- the op through the history, the command
    through its own undo -- and redo brings both back."""
    import weave_rs
    from weave.canvas.undo_commands import UndoCommand
    from weave.node.base import BaseControlNode
    canvas, um = engine_canvas, engine_canvas.undo_manager
    node = BaseControlNode("Old title")
    node.add_output("out", datatype="any")
    canvas.add_node(node, (0, 0))
    _settle(um)
    uid, eng = node._engine_state.uid, canvas.canvas_engine.engine
    eid = node._engine_state.id
    calls = []

    class Host(UndoCommand):
        def undo(self, canvas):
            calls.append("undo")

        def redo(self, canvas):
            calls.append("redo")

    um.begin_macro("rename and more")
    assert um._h.edit([weave_rs.DocOp.set_title(uid, "New title")], "Rename") == "collected"
    um.push(Host())
    um.end_macro()
    _settle(um)
    assert eng.title(eid) == "New title"
    entry = um._undo_stack[-1]
    children = getattr(entry, "_children", [entry])
    assert [type(c).__name__ for c in children] == ["NodeTitleCommand", "Host"]
    assert children[0]._native and children[0].new_title == "New title"
    assert uid in entry.get_affected_node_uuids()
    assert um.undo()
    assert eng.title(eid) == "Old title" and calls == ["undo"]
    _settle(um)
    assert um.redo()
    assert eng.title(eid) == "New title" and calls == ["undo", "redo"]


def test_a_native_op_that_cannot_apply_records_nothing(engine_canvas):
    import weave_rs
    um = engine_canvas.undo_manager
    with pytest.raises(KeyError):
        um._h.edit([weave_rs.DocOp.set_title("no-such-node", "x")], "Rename")
    assert not um.can_undo


# ── R5d-2: widget values as SetParam ops ─────────────────────────────

def _until_true(cond, timeout=5.0):
    from PySide6.QtCore import QCoreApplication
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        QCoreApplication.processEvents()
        if cond():
            return True
        time.sleep(0.005)
    return cond()


def _arith(canvas):
    """21 -> A of an arithmetic node; ``op`` and ``B`` are its widgets."""
    from weave.library.python_math import PythonArithmeticNode
    from weave.node.base import BaseControlNode
    from weave.node.port_utils import ConnectionFactory
    from weave.spec.registration import canvas_class

    class TwentyOne(BaseControlNode):
        def __init__(self):
            super().__init__("21")
            self.add_output("out", datatype="float")

        def compute(self, inputs):
            return {"out": 21.0}

    src, node = TwentyOne(), canvas_class(PythonArithmeticNode)()
    canvas.add_node(src, (0, 0))
    canvas.add_node(node, (200, 0))
    a_port = next(p for p in node.inputs if p.name == "A")
    assert ConnectionFactory.create(canvas, src.outputs[0], a_port)
    wc = node._widget_core
    wc.apply_port_value("op", "Multiply (A * B)")
    # A user's edit: the manager's baseline for B is then 2.0.
    wc.apply_port_value("B", 2.0, user_edit=True)
    assert _until_true(lambda: node.request_data("result") == 42.0
                       and canvas.eval_context.is_idle and not canvas.undo_manager.in_macro)
    canvas.undo_manager._h.close_merge_window()   # the test's edits start a new entry
    return node, wc


def test_a_widget_edit_is_a_set_param_op_and_undo_moves_the_widget(engine_canvas):
    canvas, um = engine_canvas, engine_canvas.undo_manager
    node, wc = _arith(canvas)
    eng, eid = canvas.canvas_engine.engine, node._engine_link.id
    depth = len(um._undo_stack)
    wc.apply_port_value("B", 3.0, user_edit=True)           # what a user's edit emits
    assert _until_true(lambda: len(um._undo_stack) == depth + 1 and not um.in_macro
                       and node.request_data("result") == 63.0)
    top = um._undo_stack[-1]
    _label, pairs = um._h.entries()[-1]
    assert [op.kind for op in pairs[0][1]] == ["set_param"], "recorded as an op"
    assert type(top).__name__ == "WidgetValueCommand" and top._native, type(top)
    assert (top.port_name, top.old_value, top.new_value) == ("B", 2.0, 3.0)
    assert eng.param(eid, "B") == 3.0
    assert um.undo()
    assert eng.param(eid, "B") == 2.0, "the op set the engine parameter"
    assert _until_true(lambda: wc.get_port_value("B") == 2.0
                       and node.request_data("result") == 42.0 and canvas.eval_context.is_idle), \
        "the widget followed the engine and the node evaluated again"
    assert um.redo()
    assert _until_true(lambda: wc.get_port_value("B") == 3.0
                       and node.request_data("result") == 63.0 and canvas.eval_context.is_idle)


def test_a_drag_of_edits_is_one_undo_step(engine_canvas):
    """Edits while the macro is open (each one sets off an evaluation)
    collect as changes of one entry -- one SetParam change each, as the
    command path makes one WidgetValueCommand each -- and undo as one."""
    canvas, um = engine_canvas, engine_canvas.undo_manager
    node, wc = _arith(canvas)
    depth = len(um._undo_stack)
    for value in (3.0, 4.0, 5.0):
        wc.apply_port_value("B", value, user_edit=True)
        _until_true(lambda: False, 0.03)
    assert _until_true(lambda: len(um._undo_stack) == depth + 1 and not um.in_macro
                       and node.request_data("result") == 105.0)
    top = um._undo_stack[-1]
    changes = getattr(top, "_children", [top])
    assert all(getattr(c, "_native", False) for c in changes)
    assert (changes[0].old_value, changes[-1].new_value) == (2.0, 5.0)
    assert um.undo()
    assert _until_true(lambda: wc.get_port_value("B") == 2.0 and node.request_data("result") == 42.0)


# ── R5d-3: connections as Connect / Disconnect ops ───────────────────

def _pair(canvas):
    from weave.node.base import BaseControlNode

    class Src(BaseControlNode):
        def __init__(self):
            super().__init__("Src")
            self.add_output("out", datatype="any")

        def compute(self, inputs):
            return {"out": 7}

    class Sink(BaseControlNode):
        def __init__(self):
            super().__init__("Sink")
            self.add_input("in", datatype="any")
            self.add_output("out", datatype="any")

        def compute(self, inputs):
            return {"out": inputs.get("in")}

    src, sink = Src(), Sink()
    canvas.add_node(src, (0, 0))
    canvas.add_node(sink, (200, 0))
    assert _until_true(lambda: canvas.eval_context.is_idle and not canvas.undo_manager.in_macro)
    return src, sink


def _trace_source(port):
    traces = port.connected_traces
    return (traces[0].source.node, traces[0].source.name) if traces else None


def test_a_new_connection_is_a_connect_op_and_undo_removes_the_trace(engine_canvas):
    canvas, um = engine_canvas, engine_canvas.undo_manager
    src, sink = _pair(canvas)
    eng = canvas.canvas_engine.engine
    sid, kid = src._engine_state.id, sink._engine_state.id
    assert canvas._create_connection(src.outputs[0], sink.inputs[0])
    assert _until_true(lambda: not um.in_macro and sink.request_data("out") == 7)
    top = um._undo_stack[-1]
    assert type(top).__name__ == "AddConnectionCommand" and top._native
    assert um.undo()
    assert eng.source_of(kid, "in") is None and _trace_source(sink.inputs[0]) is None, \
        "the op cut the wire and the scene followed"
    assert _until_true(lambda: sink.request_data("out") is None and canvas.eval_context.is_idle)
    assert um.redo()
    assert eng.source_of(kid, "in") == (sid, "out")
    assert _trace_source(sink.inputs[0]) == (src, "out")
    assert _until_true(lambda: sink.request_data("out") == 7 and canvas.eval_context.is_idle)


def test_a_wire_dragged_from_its_input_records_output_first(engine_canvas):
    canvas, um = engine_canvas, engine_canvas.undo_manager
    src, sink = _pair(canvas)
    eng = canvas.canvas_engine.engine
    kid = sink._engine_state.id
    # Dragged input -> output: the record used to keep that order, so the
    # op named the output as an input, failed, and undo looked for the
    # wire from the wrong end.
    assert canvas._create_connection(sink.inputs[0], src.outputs[0])
    assert _until_true(lambda: not um.in_macro and sink.request_data("out") == 7)
    top = um._undo_stack[-1]
    assert type(top).__name__ == "AddConnectionCommand" and top._native, \
        "recorded as a connect op, not the fallback command"
    assert um.undo()
    assert eng.source_of(kid, "in") is None and _trace_source(sink.inputs[0]) is None
    assert um.redo()
    assert _trace_source(sink.inputs[0]) == (src, "out")


@pytest.mark.parametrize("on_engine", [False, True], ids=["python", "engine"])
def test_a_wire_dropped_on_an_occupied_input_replaces_it_and_undo_brings_it_back(qapp, monkeypatch, on_engine):
    """An input takes one wire: a new one replaces the old (``NodePort.add_trace``),
    and one undo puts the old wire back, not an empty input."""
    flag = "1" if on_engine else "0"
    monkeypatch.setenv("WEAVE_RUST_UNDO", flag)
    monkeypatch.setenv("WEAVE_RUST_CANVAS", flag)
    from weave.canvas import rust_canvas
    if on_engine and not rust_canvas.available():
        pytest.skip("weave_rs is not built")
    from weave.canvas.core import Canvas
    canvas = Canvas()
    um = canvas.undo_manager
    a, sink = _pair(canvas)
    b = type(a)()
    canvas.add_node(b, (0, 150))
    assert _until_true(lambda: canvas.eval_context.is_idle and not um.in_macro)
    assert canvas._create_connection(a.outputs[0], sink.inputs[0])
    assert _until_true(lambda: not um.in_macro and canvas.eval_context.is_idle)
    assert canvas._create_connection(b.outputs[0], sink.inputs[0])
    assert _until_true(lambda: not um.in_macro and canvas.eval_context.is_idle)
    assert _trace_source(sink.inputs[0]) == (b, "out") and len(sink.inputs[0].connected_traces) == 1
    assert um.undo()
    assert _until_true(lambda: not um.in_macro and canvas.eval_context.is_idle)
    assert _trace_source(sink.inputs[0]) == (a, "out"), "undo brings the replaced wire back"
    assert um.redo()
    assert _until_true(lambda: not um.in_macro and canvas.eval_context.is_idle)
    assert _trace_source(sink.inputs[0]) == (b, "out") and len(sink.inputs[0].connected_traces) == 1


def test_removed_connections_come_back_on_undo(engine_canvas):
    from weave.canvas.undo_commands import RemoveConnectionsCommand, get_node_uid
    from weave.node.port_utils import ConnectionFactory
    canvas, um = engine_canvas, engine_canvas.undo_manager
    src, sink = _pair(canvas)
    assert canvas._create_connection(src.outputs[0], sink.inputs[0])
    assert _until_true(lambda: not um.in_macro and sink.request_data("out") == 7)
    trace = sink.inputs[0].connected_traces[0]
    ConnectionFactory.remove(trace, trigger_compute=True)       # what a delete does
    um.push(RemoveConnectionsCommand([(get_node_uid(src), "out", get_node_uid(sink), "in")]))
    assert _until_true(lambda: not um.in_macro)
    top = um._undo_stack[-1]
    assert type(top).__name__ == "RemoveConnectionsCommand" and top._native
    assert top._connections == [(src.get_uuid_string(), "out", sink.get_uuid_string(), "in")]
    assert canvas.canvas_engine.engine.source_of(sink._engine_state.id, "in") is None
    assert um.undo()
    assert _trace_source(sink.inputs[0]) == (src, "out")
    assert _until_true(lambda: sink.request_data("out") == 7 and canvas.eval_context.is_idle)
    assert um.redo()
    assert _trace_source(sink.inputs[0]) is None


# ── R5d-4: title, state and layout as SetTitle / SetState / SetMeta ──

def _one(canvas):
    from weave.node.base import BaseControlNode

    class Box(BaseControlNode):
        def __init__(self):
            super().__init__("Box")
            self.add_input("in", datatype="any")
            self.add_output("out", datatype="any")

        def compute(self, inputs):
            return {"out": 1}

    node = Box()
    canvas.add_node(node, (10, 20))
    assert _until_true(lambda: canvas.eval_context.is_idle and not canvas.undo_manager.in_macro)
    canvas.undo_manager._h.close_merge_window()
    return node


_VIEW_OF = {"set_title": "NodeTitleCommand", "set_state": "NodePropertyCommand",
            "set_meta": ("MoveNodesCommand", "ResizeNodeCommand", "ToggleMinimizeCommand")}


def _top_change(um, kind):
    """The top entry is a native change of *kind*, shown as its command."""
    assert _until_true(lambda: not um.in_macro), "the entry closes"
    _label, pairs = um._h.entries()[-1]
    assert isinstance(pairs[0][1], list) and pairs[0][1][0].kind == kind, pairs
    top = um._undo_stack[-1]
    assert getattr(top, "_native", False) and type(top).__name__ in _VIEW_OF[kind], type(top)
    return top


def test_a_rename_is_a_set_title_op(engine_canvas):
    from weave.canvas.undo_commands import NodeTitleCommand
    canvas, um = engine_canvas, engine_canvas.undo_manager
    node = _one(canvas)
    uid, eid = node.get_uuid_string(), node._engine_state.id
    old = node._get_title_text()
    # What the title editor does: the header shows the new name, then it records.
    NodeTitleCommand(uid, old, "Renamed")._apply_title(canvas, "Renamed")
    um.push(NodeTitleCommand(uid, old, "Renamed"))
    assert _until_true(lambda: not um.in_macro)
    _top_change(um, "set_title")
    assert um.undo()
    assert node._get_title_text() == old and canvas.canvas_engine.engine.title(eid) == old
    _until_true(lambda: not um.in_macro, 1.0)
    assert um.redo()
    assert node._get_title_text() == "Renamed"


def test_a_state_change_is_a_set_state_op_run_by_the_node(engine_canvas):
    from weave.canvas.undo_commands import NodePropertyCommand
    from weave.engine.enums import NodeState
    canvas, um = engine_canvas, engine_canvas.undo_manager
    node = _one(canvas)
    uid = node.get_uuid_string()
    node.set_state(NodeState.DISABLED)                          # what cycling the state does
    um.push(NodePropertyCommand([(uid, NodeState.NORMAL, NodeState.DISABLED)], "set_state",
                                "Cycle state"))
    assert node._state is NodeState.DISABLED, "the engine was put back at the new state"
    assert _until_true(lambda: not um.in_macro and canvas.eval_context.is_idle)
    _top_change(um, "set_state")
    seen = []
    node.state_changed.connect(lambda *a: seen.append(a))
    assert um.undo()
    assert node._state is NodeState.NORMAL
    assert seen, "the node's own state change ran (visuals, state_changed)"
    assert _until_true(lambda: not um.in_macro and canvas.eval_context.is_idle)
    assert um.redo()
    assert node._state is NodeState.DISABLED


def test_a_move_a_resize_and_a_minimize_are_set_meta_ops(engine_canvas):
    from PySide6.QtCore import QPointF
    from weave.canvas.undo_commands import (
        MoveNodesCommand, ResizeNodeCommand, ToggleMinimizeCommand,
    )
    canvas, um = engine_canvas, engine_canvas.undo_manager
    node = _one(canvas)
    uid = node.get_uuid_string()
    old_pos = node.pos()
    node.setPos(QPointF(300, 40))
    um.push(MoveNodesCommand({uid: (old_pos, node.pos())}))
    _top_change(um, "set_meta")
    _until_true(lambda: not um.in_macro, 1.0)
    um._h.close_merge_window()
    old_size = (node._width, node._total_height)
    node.apply_resize(old_size[0] + 80, old_size[1] + 40)
    new_size = (node._width, node._total_height)
    um.push(ResizeNodeCommand(uid, *old_size, *new_size))
    _top_change(um, "set_meta")
    _until_true(lambda: not um.in_macro, 1.0)
    um._h.close_merge_window()
    node.toggle_minimize()
    um.push(ToggleMinimizeCommand([(uid, node.is_minimized)]))
    _top_change(um, "set_meta")
    _until_true(lambda: not um.in_macro, 1.0)
    assert node.is_minimized
    assert um.undo()
    assert not node.is_minimized, "un-minimized"
    assert um.undo()
    assert abs(node._width - old_size[0]) < 0.5, "the old size back"
    assert um.undo()
    assert node.pos() == old_pos, "the old position back"
    assert um.redo() and node.pos() == QPointF(300, 40)


# ── R5d-5: ports as AddPort / RemovePort ops ─────────────────────────

def test_removing_a_port_and_undoing_brings_it_back_with_its_wire(engine_canvas):
    from weave.canvas.undo_commands import RemovePortCommand
    canvas, um = engine_canvas, engine_canvas.undo_manager
    src, sink = _pair(canvas)
    assert canvas._create_connection(src.outputs[0], sink.inputs[0])
    assert _until_true(lambda: not um.in_macro and sink.request_data("out") == 7)
    um._h.close_merge_window()
    port = sink.inputs[0]
    cmd = RemovePortCommand(sink, port)               # made before the removal, as the
    sink.remove_port("in", is_output=False)           # command captures the port's wires
    um.push(cmd)
    assert _until_true(lambda: not um.in_macro)
    _label, pairs = um._h.entries()[-1]
    assert [op.kind for op in pairs[0][1]] == ["remove_port"]
    eng, kid = canvas.canvas_engine.engine, sink._engine_state.id
    assert not any(name == "in" for name, _t in eng.inputs(kid))
    assert um.undo()
    assert [p.name for p in sink.inputs] == ["in"], "the scene port is back"
    assert _trace_source(sink.inputs[0]) == (src, "out"), "with its wire"
    assert eng.source_of(kid, "in") == (src._engine_state.id, "out")
    assert _until_true(lambda: sink.request_data("out") == 7 and canvas.eval_context.is_idle)
    _until_true(lambda: not um.in_macro, 1.0)
    assert um.redo()
    assert [p.name for p in sink.inputs] == []


def test_adding_a_port_is_undone_by_removing_it(engine_canvas):
    from weave.canvas.undo_commands import AddPortCommand
    canvas, um = engine_canvas, engine_canvas.undo_manager
    src, sink = _pair(canvas)
    sink.add_input("extra", "any", "")
    um.push(AddPortCommand(sink, "extra", "any", is_output=False))
    assert _until_true(lambda: not um.in_macro)
    _label, pairs = um._h.entries()[-1]
    assert [op.kind for op in pairs[0][1]] == ["add_port"]
    assert um.undo()
    assert [p.name for p in sink.inputs] == ["in"]
    _until_true(lambda: not um.in_macro, 1.0)
    assert um.redo()
    assert [p.name for p in sink.inputs] == ["in", "extra"]


# ── R5d-6: nodes as AddNode / RemoveNode ops ─────────────────────────

def _node_classes():
    from weave.node.base import BaseControlNode

    class R5dSource(BaseControlNode):
        def __init__(self):
            super().__init__("R5dSource")
            self.add_output("out", datatype="any")

        def compute(self, inputs):
            return {"out": 5}

    class R5dSink(BaseControlNode):
        def __init__(self):
            super().__init__("R5dSink")
            self.add_input("in", datatype="any")
            self.add_output("out", datatype="any")

        def compute(self, inputs):
            return {"out": (inputs.get("in") or 0) * 10}

    return R5dSource, R5dSink


@pytest.fixture
def node_canvas(engine_canvas):
    Source, Sink = _node_classes()
    um = engine_canvas.undo_manager
    um._get_registry_map = lambda: {"R5dSource": Source, "R5dSink": Sink}
    return engine_canvas, Source, Sink


def _entry_kinds(um):
    _label, pairs = um._h.entries()[-1]
    return [op.kind for pair in pairs if isinstance(pair[1], list) for op in pair[1]]


def test_a_spawned_node_is_an_add_node_op_and_undo_removes_it(node_canvas):
    from PySide6.QtCore import QPointF
    from weave.canvas.undo_commands import resolve_node_by_uuid
    canvas, Source, _Sink = node_canvas
    um, eng = canvas.undo_manager, canvas.canvas_engine.engine
    canvas.spawn_node(Source, QPointF(40, 60))
    assert _until_true(lambda: not um.in_macro and canvas.eval_context.is_idle)
    assert _entry_kinds(um) == ["add_node"]
    top = um._undo_stack[-1]
    assert type(top).__name__ == "AddNodeCommand" and top._native
    uid = top._uid
    assert resolve_node_by_uuid(canvas, uid) is not None and eng.find_uid(uid) is not None
    assert um.undo()
    assert resolve_node_by_uuid(canvas, uid) is None, "the canvas node is gone"
    assert eng.find_uid(uid) is None, "and so is its engine node"
    assert _until_true(lambda: not um.in_macro and canvas.eval_context.is_idle)
    assert um.redo()
    node = resolve_node_by_uuid(canvas, uid)
    assert node is not None and (node.pos().x(), node.pos().y()) == (40.0, 60.0)
    assert node._engine_state.id == eng.find_uid(uid), "bound to the node the document made"
    assert not eng.is_opaque(node._engine_state.id)
    assert _until_true(lambda: node.request_data("out") == 5 and canvas.eval_context.is_idle)


def test_deleted_nodes_and_their_wires_come_back_on_undo(node_canvas):
    from weave.canvas.undo_commands import (
        RemoveNodesCommand, capture_node_connections, capture_node_snapshot,
        resolve_node_by_uuid,
    )
    canvas, Source, Sink = node_canvas
    um, eng = canvas.undo_manager, canvas.canvas_engine.engine
    src, sink = Source(), Sink()
    canvas.add_node(src, (0, 0))
    canvas.add_node(sink, (200, 0))
    assert canvas._create_connection(src.outputs[0], sink.inputs[0])
    assert _until_true(lambda: not um.in_macro and sink.request_data("out") == 50)
    um._h.close_merge_window()
    sink_uid, src_uid = sink.get_uuid_string(), src.get_uuid_string()
    # What the delete command does: snapshot, remove, then record.
    snapshots = [capture_node_snapshot(sink)]
    connections = capture_node_connections(canvas, sink)
    canvas.remove_node(sink)
    um.push(RemoveNodesCommand(snapshots, connections, um._get_registry_map()))
    assert _until_true(lambda: not um.in_macro)
    assert _entry_kinds(um) == ["remove_node"]
    view = um._undo_stack[-1]
    assert type(view).__name__ == "RemoveNodesCommand" and view._native
    assert view._connections == [(src_uid, "out", sink_uid, "in")]
    assert um.undo()
    back = resolve_node_by_uuid(canvas, sink_uid)
    assert back is not None, "the node is back"
    assert back._engine_state.id == eng.find_uid(sink_uid)
    assert eng.source_of(back._engine_state.id, "in") == (src._engine_state.id, "out")
    assert back.inputs[0].connected_traces, "with its trace"
    assert _until_true(lambda: back.request_data("out") == 50 and canvas.eval_context.is_idle)
    assert um.redo()
    assert resolve_node_by_uuid(canvas, sink_uid) is None and eng.find_uid(sink_uid) is None
    assert _until_true(lambda: not um.in_macro and canvas.eval_context.is_idle)
    assert um.undo()
    assert resolve_node_by_uuid(canvas, sink_uid) is not None, "and back again"
