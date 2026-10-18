# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

Panel mirrors as surfaces of ``weave_core::bindings`` (R5e).

On a canvas on the engine (``WEAVE_RUST_CANVAS=1 WEAVE_RUST_UNDO=1``) a
panel's mirrors render one surface: the core admits each edit, shows it on
every other surface, forwards button presses, and carries the node's own
changes (values, flags, displays, reshapes) to every panel. Elsewhere the
panel keeps its direct path.
"""
from __future__ import annotations

import os
import time

import pytest

pytest.importorskip("PySide6.QtWidgets", reason="Qt required")

from weave.canvas import rust_bindings  # noqa: E402

pytestmark = pytest.mark.skipif(not rust_bindings.available(),
                                reason="weave_rs.Bindings with admit is not built")


@pytest.fixture(scope="module")
def qapp():
    os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
    from PySide6.QtWidgets import QApplication
    return QApplication.instance() or QApplication([])


def _until(cond, timeout=5.0):
    from PySide6.QtCore import QCoreApplication
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        QCoreApplication.processEvents()
        if cond():
            return True
        time.sleep(0.005)
    return cond()


def _pump(ms=60):
    _until(lambda: False, ms / 1000.0)


_made: list = []


@pytest.fixture
def engine_canvas(qapp, monkeypatch):
    monkeypatch.setenv("WEAVE_RUST_UNDO", "1")
    monkeypatch.setenv("WEAVE_RUST_CANVAS", "1")
    from weave.canvas import rust_canvas
    if not rust_canvas.available():
        pytest.skip("weave_rs is not built")
    from weave.canvas.core import Canvas
    canvas = Canvas()
    yield canvas
    from PySide6.QtCore import QCoreApplication, QEvent
    while _made:
        _made.pop().deleteLater()
        QCoreApplication.sendPostedEvents(None, QEvent.Type.DeferredDelete)
    canvas.undo_manager.clear()


def _dock(node, title="P"):
    from weave.dockadapter import NodeDockAdapter
    dock = NodeDockAdapter.create_static(title, node)
    _made.append(dock)
    _pump()
    return dock.panel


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
    wc.apply_port_value("B", 2.0, user_edit=True)
    um = canvas.undo_manager
    assert _until(lambda: node.request_data("result") == 42.0
                  and canvas.eval_context.is_idle and not um.in_macro)
    um._h.close_merge_window()
    return node, wc


def _edit(mirror, value):
    """A user's edit in a spin box mirror (its value signal fires)."""
    mirror.setValue(value)


def test_a_panel_on_an_engine_canvas_renders_a_surface(engine_canvas):
    node, _wc = _arith(engine_canvas)
    panel = _dock(node)
    assert panel._surface is not None, "the mirrors are a bindings surface"
    assert panel._wc_wired is False, "the panel no longer follows the WidgetCore itself"
    bindings = rust_bindings.for_node(node)
    assert bindings is engine_canvas._canvas_bindings
    assert bindings.surface_count(node._engine_state.uid) == 1


def test_a_mirror_edit_is_recorded_and_undo_reaches_the_mirror(engine_canvas):
    canvas, um = engine_canvas, engine_canvas.undo_manager
    node, wc = _arith(canvas)
    panel = _dock(node)
    mirror = panel._mirrors["B"]
    depth = len(um._undo_stack)
    _edit(mirror, 3.0)
    assert _until(lambda: len(um._undo_stack) == depth + 1 and not um.in_macro
                  and node.request_data("result") == 63.0)
    top = um._undo_stack[-1]
    assert type(top).__name__ == "WidgetValueCommand" and top._native, \
        "a mirror edit is the node's widget edit: a SetParam op"
    assert (top.old_value, top.new_value) == (2.0, 3.0)
    assert um.undo()
    assert _until(lambda: wc.get_port_value("B") == 2.0 and mirror.value() == 2.0
                  and node.request_data("result") == 42.0), \
        "undo moved the engine parameter, the node's widget and, through the core, the mirror"


def test_an_edit_in_one_panel_shows_in_the_other_at_once(engine_canvas):
    node, wc = _arith(engine_canvas)
    first, second = _dock(node, "A"), _dock(node, "B")
    assert rust_bindings.for_node(node).surface_count(node._engine_state.uid) == 2
    _edit(first._mirrors["B"], 5.0)
    # Before the node's own (deferred) value signal: the core fanned it out.
    assert second._mirrors["B"].value() == 5.0
    assert _until(lambda: wc.get_port_value("B") == 5.0 and node.request_data("result") == 105.0)


def test_the_nodes_own_change_reaches_every_panel(engine_canvas):
    node, wc = _arith(engine_canvas)
    first, second = _dock(node, "A"), _dock(node, "B")
    wc.apply_port_value("B", 4.0)            # the node writes its own widget
    assert _until(lambda: first._mirrors["B"].value() == 4.0
                  and second._mirrors["B"].value() == 4.0)


def test_a_disabled_control_refuses_the_edit_and_the_mirror_reverts(engine_canvas):
    canvas, um = engine_canvas, engine_canvas.undo_manager
    node, wc = _arith(canvas)
    panel = _dock(node)
    mirror = panel._mirrors["B"]
    wc.set_port_enabled("B", False)
    assert _until(lambda: not mirror.isEnabled()), "the flag came through the core"
    uid = node._engine_state.uid
    assert tuple(rust_bindings.for_node(node)._b.ui(uid, "B")) == (True, False)
    depth = len(um._undo_stack)
    mirror.setEnabled(True)                 # a stale view still lets the user type
    _edit(mirror, 9.0)
    _pump(150)
    assert wc.get_port_value("B") == 2.0, "the core refused the write"
    assert mirror.value() == 2.0, "the mirror shows the node's value again"
    assert len(um._undo_stack) == depth


def test_a_late_control_appears_through_a_rebuild(engine_canvas):
    from PySide6.QtWidgets import QSpinBox
    from weave.widgetcore import PortRole
    node, wc = _arith(engine_canvas)
    panel = _dock(node)
    extra = QSpinBox()
    wc.register_widget("extra", extra, role=PortRole.INTERNAL, datatype="int")
    assert _until(lambda: "extra" in panel._mirrors)
    wc.unregister_widget("extra")
    assert _until(lambda: "extra" not in panel._mirrors)


def test_closing_the_last_panel_stops_watching_the_node(engine_canvas):
    node, _wc = _arith(engine_canvas)
    panel = _dock(node)
    bindings, uid = rust_bindings.for_node(node), node._engine_state.uid
    assert uid in bindings._watches
    panel.unbind()
    assert bindings.surface_count(uid) == 0
    assert uid not in bindings._watches
    assert panel._surface is None


def test_a_press_in_a_mirror_runs_on_the_node_through_the_core(engine_canvas):
    from PySide6.QtWidgets import QFormLayout, QPushButton
    from weave.node.base import ActiveNode
    from weave.widgetcore import WidgetCore

    class Pressable(ActiveNode):  # noqa: WV101 -- a test fixture, not a library node
        node_class = "Test"
        node_subclass = "Test"
        node_name = "Pressable"

        def __init__(self):
            super().__init__(title="Pressable")
            self.presses = 0
            form = QFormLayout()
            self._widget_core = WidgetCore(layout=form)
            self._widget_core.set_node(self)
            self.button = QPushButton("Go")
            self.button.clicked.connect(self._pressed)
            self._widget_core.register_widget("go", self.button)
            self.set_content_widget(self._widget_core)

        def _pressed(self, *_):
            self.presses += 1

        def compute(self, inputs):
            return {}

    node = Pressable()
    engine_canvas.add_node(node, (0, 0))
    _pump()
    assert node._engine_state is not None
    panel = _dock(node)
    assert panel._surface is not None
    panel._mirrors["go"].click()
    assert _until(lambda: node.presses == 1), "the core forwarded the press to the node's button"
    node._widget_core.set_port_enabled("go", False)
    assert _until(lambda: not panel._mirrors["go"].isEnabled())
    panel._surface.invoke("go")             # a press on a stale view
    _pump()
    assert node.presses == 1, "a disabled button refuses the press"


def test_without_an_engine_canvas_the_panel_follows_the_node_directly(qapp, monkeypatch):
    monkeypatch.setenv("WEAVE_RUST_CANVAS", "0")
    from weave.canvas.core import Canvas
    from weave.library.python_math import PythonArithmeticNode
    from weave.spec.registration import canvas_class
    canvas = Canvas()
    node = canvas_class(PythonArithmeticNode)()
    canvas.add_node(node, (0, 0))
    panel = _dock(node)
    try:
        assert panel._surface is None and panel._wc_wired is True
        panel._mirrors["B"].setValue(6.0)
        assert _until(lambda: node._widget_core.get_port_value("B") == 6.0)
    finally:
        from PySide6.QtCore import QCoreApplication, QEvent
        while _made:
            _made.pop().deleteLater()
            QCoreApplication.sendPostedEvents(None, QEvent.Type.DeferredDelete)
        canvas.undo_manager.clear()
