# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Bindings that ask for it (``coalesce_undo=True``) fold a run of
consecutive changes into one undo entry, however slowly it happens.

The case is a selection bound to a port: every click in a material
table pushed its own "Change 'pick' widget value", and the 600 ms merge
window only caught fast clicking -- browsing ten rows left ten steps to
undo before reaching the edit before them.  A run ends at anything else
on the stack, at undo or redo, and at save.

A binding can pass a rule instead of ``True``: a change the rule turns
down (switching the library the table shows) gets its own entry, and
the browsing after it joins that entry.
"""

from __future__ import annotations

import logging

import pytest

QT = pytest.importorskip("PySide6.QtWidgets", reason="Qt required")

from PySide6.QtCore import QDeadlineTimer, QEventLoop  # noqa: E402
from PySide6.QtWidgets import QApplication, QFormLayout, QLineEdit  # noqa: E402

from weave.canvas import Canvas  # noqa: E402
from weave.canvas.undo_commands import (  # noqa: E402
    CompoundCommand, UndoCommand, WidgetValueCommand, get_node_uid,
)
from weave.node.base import ActiveNode  # noqa: E402
from weave.widgetcore import PortRole, WidgetCore  # noqa: E402


@pytest.fixture(scope="module")
def qapp() -> QApplication:
    return QApplication.instance() or QApplication([])


class _PickNode(ActiveNode):  # noqa: WV101 -- a test fixture, not a library node
    node_class = "Test"
    node_subclass = "Test"
    node_name = "Pick Node"

    def __init__(self, coalesce=True, **kw):
        super().__init__(title="Pick Node", **kw)
        form = QFormLayout()
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)
        self.pick = QLineEdit("a")
        self.other = QLineEdit("x")
        form.addRow("Pick:", self.pick)
        form.addRow("Other:", self.other)
        self._widget_core.register_widget(
            "pick", self.pick, role=PortRole.INTERNAL, datatype="str",
            add_to_layout=False, coalesce_undo=coalesce,
        )
        self._widget_core.register_widget(
            "other", self.other, role=PortRole.INTERNAL, datatype="str",
            add_to_layout=False,
        )
        self.set_content_widget(self._widget_core)

    def compute(self, inputs):
        return {}


class _Cmd(UndoCommand):
    """Some other edit, doing nothing."""

    affects_dataflow = False

    @property
    def description(self):
        return "other edit"

    def undo(self, canvas):
        pass

    def redo(self, canvas):
        pass


def _settle(ms=50):
    app = QApplication.instance()
    deadline = QDeadlineTimer(ms)
    while not deadline.hasExpired():
        app.processEvents(QEventLoop.ProcessEventsFlag.AllEvents, 10)


def _quiet(manager, limit_ms=3000):
    """Let an undo/redo finish restoring."""
    deadline = QDeadlineTimer(limit_ms)
    while ((manager._restoring or manager._quiescence_pending)
           and not deadline.hasExpired()):
        _settle(20)
    assert not manager._restoring


@pytest.fixture
def rig(qapp):
    canvas = Canvas()
    node = _PickNode()
    canvas.add_node(node)
    manager = canvas.undo_manager
    _settle()
    manager.clear()                       # forget the add; keep a baseline
    manager._wire_node(node)
    _settle()
    yield canvas, node, manager
    manager.clear()


def _set(manager, widget, text):
    """One user change, committed, with the merge window long shut."""
    widget.setText(text)
    _settle()
    manager._force_close_macro()
    manager._close_merge_window()


def _commit(manager, cmd):
    manager.push(cmd)
    manager._force_close_macro()


# ======================================================================
# A run collapses
# ======================================================================

def test_a_slow_run_of_picks_is_one_entry(rig):
    canvas, node, manager = rig
    for text in "bcde":
        _set(manager, node.pick, text)

    assert len(manager._undo_stack) == 1
    top = manager._undo_stack[-1]
    assert (top.old_value, top.new_value) == ("a", "e")

    manager.undo()
    _quiet(manager)
    assert node.pick.text() == "a"
    assert not manager._undo_stack


def test_an_unflagged_port_keeps_one_entry_per_change(rig):
    _canvas, node, manager = rig
    for text in "yz":
        _set(manager, node.other, text)

    assert len(manager._undo_stack) == 2


def test_a_run_absorbs_entries_that_carry_a_cascade(rig):
    """A pick whose macro also caught a cascade still joins the run."""
    canvas, node, manager = rig
    uid = get_node_uid(node)
    _set(manager, node.pick, "b")

    manager.push(WidgetValueCommand(uid, "pick", "b", "c", coalesce=True))
    manager.push(_Cmd())
    manager._force_close_macro()
    _set(manager, node.pick, "d")

    assert len(manager._undo_stack) == 1
    top = manager._undo_stack[-1]
    assert isinstance(top, CompoundCommand)
    assert len(top.children) == 4

    manager.undo()
    _quiet(manager)
    assert node.pick.text() == "a"


# ======================================================================
# What ends a run
# ======================================================================

def test_another_entry_ends_the_run(rig):
    _canvas, node, manager = rig
    _set(manager, node.pick, "b")
    _commit(manager, _Cmd())
    _set(manager, node.pick, "c")

    assert len(manager._undo_stack) == 3


def test_undo_ends_the_run(rig):
    """Undoing back onto a pick entry must not reopen it."""
    _canvas, node, manager = rig
    _set(manager, node.pick, "b")
    _set(manager, node.other, "y")
    manager.undo()
    _quiet(manager)

    _set(manager, node.pick, "c")

    assert len(manager._undo_stack) == 2
    assert not manager._redo_stack


def test_saving_ends_the_run(rig):
    """The entry the file matches is never rewritten by a later pick."""
    _canvas, node, manager = rig
    _set(manager, node.pick, "b")
    manager.mark_clean()

    _set(manager, node.pick, "c")

    assert len(manager._undo_stack) == 2
    manager.undo()
    _quiet(manager)
    assert manager.is_dirty is False


def test_undoing_onto_the_saved_entry_does_not_reopen_it(rig):
    """Pick, save, pick, undo: the next pick is a new step, not a rewrite."""
    _canvas, node, manager = rig
    _set(manager, node.pick, "b")
    manager.mark_clean()
    _set(manager, node.pick, "c")
    manager.undo()
    _quiet(manager)
    assert manager.is_dirty is False

    _set(manager, node.pick, "d")

    assert len(manager._undo_stack) == 2
    manager.undo()
    _quiet(manager)
    assert manager.is_dirty is False
    assert node.pick.text() == "b"


# ======================================================================
# A rule decides what continues the run
# ======================================================================

def _same_library(before, after):
    """Values are "<library><row>"; the first letter is the library."""
    return before[:1] == after[:1]


@pytest.fixture
def ruled(qapp):
    canvas = Canvas()
    node = _PickNode(coalesce=_same_library)
    canvas.add_node(node)
    manager = canvas.undo_manager
    _settle()
    manager.clear()
    manager._wire_node(node)
    _settle()
    yield canvas, node, manager
    manager.clear()


def test_a_library_switch_is_its_own_step(ruled):
    """Browse A, switch to B, browse B: two steps, each landing somewhere real."""
    _canvas, node, manager = ruled
    for text in ("a1", "a2", "b1", "b2"):
        _set(manager, node.pick, text)

    assert [(c.old_value, c.new_value) for c in manager._undo_stack] == [
        ("a", "a2"), ("a2", "b2")]

    manager.undo()
    _quiet(manager)
    assert node.pick.text() == "a2"
    manager.undo()
    _quiet(manager)
    assert node.pick.text() == "a"


def test_a_quick_switch_is_not_swept_in_by_the_merge_window(ruled):
    _canvas, node, manager = ruled
    for text in ("a1", "b1"):
        node.pick.setText(text)
        _settle()
        manager._force_close_macro()          # the window stays open

    assert len(manager._undo_stack) == 2


def test_a_rule_that_raises_starts_a_new_entry(qapp, caplog):
    def _broken(_before, _after):
        raise ValueError("no")

    canvas = Canvas()
    node = _PickNode(coalesce=_broken)
    canvas.add_node(node)
    manager = canvas.undo_manager
    _settle()
    manager.clear()
    manager._wire_node(node)
    _settle()

    with caplog.at_level(logging.WARNING):
        for text in ("b", "c"):
            _set(manager, node.pick, text)

    assert len(manager._undo_stack) == 2
    assert any("coalesce_undo rule for 'pick'" in r.getMessage()
               for r in caplog.records)
    manager.clear()
