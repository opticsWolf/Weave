# -*- coding: utf-8 -*-
"""The canvas undo manager on the Rust history (R5a, ``WEAVE_RUST_UNDO=1``).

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
    monkeypatch.delenv("WEAVE_RUST_UNDO", raising=False)
    assert type(create_undo_manager(scene, lambda: {})) is UndoManager
    monkeypatch.setenv("WEAVE_RUST_UNDO", "1")
    um = create_undo_manager(scene, lambda: {})
    assert isinstance(um, rust_undo_manager.RustUndoManager)
    assert isinstance(um, UndoManager), "callers that check the type keep working"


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
        h.um.add_change_listener(lambda um: revisions.append((um.revision, um.is_dirty)))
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
    assert [type(c).__name__ for c in children] == ["DocChange", "Host"]
    assert children[0].description == "rename and more", "a change shows its entry's label"
    assert uid in entry.get_affected_node_uuids()
    assert um.undo()
    assert eng.title(eid) == "Old title" and calls == ["undo"]
    _settle(um)
    assert um.redo()
    assert eng.title(eid) == "New title" and calls == ["undo", "redo"]


def test_a_native_op_that_cannot_apply_records_nothing(engine_canvas):
    import weave_rs
    um = engine_canvas.undo_manager
    with pytest.raises(Exception):
        um._h.edit([weave_rs.DocOp.set_title("no-such-node", "x")], "Rename")
    assert not um.can_undo
