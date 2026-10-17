# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

A widget registered after its node was wired for undo is undoable from
its first edit.

The undo manager records a value per widget when it wires a node and
pushes "old -> new" on each change.  A widget registered later -- a
dynamic port count, a slicer meeting data, a declarative reshape -- had
no recorded value, so its first edit only *stored* one and pushed
nothing: that edit could not be undone.  The manager now follows
``widget_registered`` / ``widget_unregistered``.

A declarative node that brings back a parked value (a control removed
by a reshape and returned by the next) restores it *before* registering,
so the recorded value is the restored one, not the control's default.
"""

from __future__ import annotations

import pytest

QT = pytest.importorskip("PySide6.QtWidgets", reason="Qt required")

from PySide6.QtCore import QDeadlineTimer, QEventLoop  # noqa: E402
from PySide6.QtWidgets import QApplication, QFormLayout, QLineEdit  # noqa: E402

from weave.canvas import Canvas  # noqa: E402
from weave.node.base import ActiveNode  # noqa: E402
from weave.widgetcore import PortRole, WidgetCore  # noqa: E402


@pytest.fixture(scope="module")
def qapp() -> QApplication:
    return QApplication.instance() or QApplication([])


class _GrowNode(ActiveNode):  # noqa: WV101 -- a test fixture, not a library node
    """A hand-written node that adds a field on demand."""

    node_class = "Test"
    node_subclass = "Test"
    node_name = "Grow Node"

    def __init__(self, **kw):
        super().__init__(title="Grow Node", **kw)
        self.form = QFormLayout()
        self._widget_core = WidgetCore(layout=self.form)
        self._widget_core.set_node(self)
        first = QLineEdit("a")
        self.form.addRow("First:", first)
        self._widget_core.register_widget(
            "first", first, role=PortRole.INTERNAL, datatype="str",
            add_to_layout=False)
        self.set_content_widget(self._widget_core)

    def grow(self, name, text):
        edit = QLineEdit(text)
        self.form.addRow(f"{name}:", edit)
        self._widget_core.register_widget(
            name, edit, role=PortRole.INTERNAL, datatype="str",
            add_to_layout=False)
        return edit

    def shrink(self, name):
        widget = self._widget_core.get_widget(name)
        self._widget_core.unregister_widget(name)
        self.form.removeRow(widget)

    def compute(self, inputs):
        return {}


def _settle(ms=60):
    app = QApplication.instance()
    deadline = QDeadlineTimer(ms)
    while not deadline.hasExpired():
        app.processEvents(QEventLoop.ProcessEventsFlag.AllEvents, 10)


def _quiet(manager, limit_ms=3000):
    deadline = QDeadlineTimer(limit_ms)
    while ((manager._in_macro or manager._restoring or manager._quiescence_pending)
           and not deadline.hasExpired()):
        _settle(20)
    assert not manager._restoring


def _commit(manager):
    _settle()
    manager._force_close_macro()
    manager._close_merge_window()
    _quiet(manager)


def _rig(node):
    canvas = Canvas()
    canvas.add_node(node, (0, 0))
    manager = canvas.undo_manager
    _settle(120)
    _quiet(manager)
    manager.clear()
    manager._wire_node(node)
    _settle()
    return canvas, manager


def test_a_late_widgets_first_edit_is_undoable(qapp):
    node = _GrowNode()
    _canvas, manager = _rig(node)
    late = node.grow("late", "x")
    _settle()

    late.setText("y")
    late.editingFinished.emit()
    _commit(manager)
    assert len(manager._undo_stack) == 1
    top = manager._undo_stack[-1]
    assert (top.old_value, top.new_value) == ("x", "y")

    manager.undo()
    _quiet(manager)
    assert node._widget_core.get_port_value("late") == "x"
    manager.clear()


def test_an_unregistered_widget_forgets_its_baseline(qapp):
    node = _GrowNode()
    _canvas, manager = _rig(node)
    node.grow("late", "x")
    _settle()
    uid = next(u for (u, p) in manager._widget_baselines if p == "first")
    assert (uid, "late") in manager._widget_baselines
    node.shrink("late")
    assert (uid, "late") not in manager._widget_baselines
    manager.clear()


def test_a_removed_node_stops_following_registrations(qapp):
    node = _GrowNode()
    canvas, manager = _rig(node)
    assert id(node) in manager._registration_slots
    canvas.remove_node(node)
    _settle()
    assert id(node) not in manager._registration_slots
    manager.clear()


def test_a_declarative_reshape_is_undoable_from_the_first_edit(qapp):
    from weave.library.multi_output import MultiFloatOutputNode
    from weave.spec.registration import canvas_class

    node = canvas_class(MultiFloatOutputNode)()
    _canvas, manager = _rig(node)
    wc = node._widget_core

    wc.get_widget("count").setValue(3)                     # count edit: one entry
    _commit(manager)
    _settle(120)
    default = wc.get_port_value("internal_float_2")
    wc.get_widget("internal_float_2").setValue(7.0)        # the new control
    _commit(manager)
    assert (manager._undo_stack[-1].old_value, manager._undo_stack[-1].new_value) \
        == (default, 7.0)
    manager.undo()
    _quiet(manager)
    _settle(120)
    assert wc.get_port_value("internal_float_2") == default
    manager.clear()


def test_a_parked_value_is_the_baseline_when_it_returns(qapp):
    from weave.library.multi_output import MultiFloatOutputNode
    from weave.spec.registration import canvas_class

    node = canvas_class(MultiFloatOutputNode)()
    _canvas, manager = _rig(node)
    wc = node._widget_core

    wc.get_widget("count").setValue(3)
    _commit(manager)
    wc.get_widget("internal_float_2").setValue(5.0)
    _commit(manager)
    wc.get_widget("count").setValue(1)                     # parks float_2 = 5
    _commit(manager)
    _settle(120)
    assert not wc.has_binding("internal_float_2")
    wc.get_widget("count").setValue(3)                     # brings it back
    _commit(manager)
    _settle(120)
    assert wc.get_port_value("internal_float_2") == 5.0

    wc.get_widget("internal_float_2").setValue(9.0)
    _commit(manager)
    top = manager._undo_stack[-1]
    assert (top.old_value, top.new_value) == (5.0, 9.0)
    manager.clear()
