# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Small fixes around groups: grouping enables its members, title edits
keep their keys, and member widgets sit at the top of their pane."""

from __future__ import annotations

import pytest

pytest.importorskip("PySide6.QtWidgets", reason="Qt required")

from interaction_harness import pump  # noqa: E402
from PySide6.QtCore import QEvent, Qt  # noqa: E402
from PySide6.QtGui import QKeyEvent  # noqa: E402
from PySide6.QtWidgets import QLabel, QSizePolicy, QTextEdit, QWidget  # noqa: E402
from test_group_ops import _quiet, rig  # noqa: E402,F401

from weave.engine.enums import NodeState  # noqa: E402
from weave.group.body import MemberPane  # noqa: E402
from weave.group.ops import find_group  # noqa: E402


# ── Grouping enables its members ────────────────────────────────────

def test_grouping_enables_every_member_and_undo_restores(rig):  # noqa: F811
    canvas, _view, src, dbl, _sink, _inner, _outer = rig
    manager = canvas.undo_manager
    src.set_state(NodeState.DISABLED)
    dbl.set_state(NodeState.PASSTHROUGH)
    _quiet(canvas)
    manager.clear()

    src.setSelected(True)
    dbl.setSelected(True)
    group = canvas._context_menu_provider.cmd_group_selected()
    _quiet(canvas)
    assert src.state == dbl.state == group.state == NodeState.NORMAL
    assert len(manager._undo_stack) == 1           # one step: enable + group

    uuid = group.unique_id
    assert manager.undo()
    _quiet(canvas)
    assert find_group(canvas, uuid) is None
    assert src.state == NodeState.DISABLED and dbl.state == NodeState.PASSTHROUGH

    assert manager.redo()
    _quiet(canvas)
    assert find_group(canvas, uuid) is not None
    assert src.state == dbl.state == NodeState.NORMAL


# ── Title edits keep Backspace and Delete ──────────────────────────

def _key(canvas, key) -> None:
    canvas.keyPressEvent(QKeyEvent(QEvent.Type.KeyPress, key, Qt.KeyboardModifier.NoModifier))
    pump(10)


def test_backspace_edits_a_title_instead_of_disconnecting(rig):  # noqa: F811
    canvas, view, src, dbl, _sink, inner, _outer = rig
    view.activateWindow()
    view.setFocus()
    pump(20)
    src.setSelected(True)
    title = src.header._title
    title.unlock_interaction()
    pump(10)
    assert canvas.focusItem() is title
    assert canvas.interaction_router.is_text_editing()

    before = title.toPlainText()
    cursor = title.textCursor()
    cursor.clearSelection()
    cursor.movePosition(cursor.MoveOperation.End)
    title.setTextCursor(cursor)
    _key(canvas, Qt.Key.Key_Backspace)
    assert title.toPlainText() == before[:-1]
    _key(canvas, Qt.Key.Key_Delete)
    assert src.scene() is canvas                   # Delete didn't delete the node
    assert inner.scene() is canvas                 # Backspace didn't disconnect
    title.clearFocus()
    pump(10)
    assert not canvas.interaction_router.is_text_editing()


# ── Member widgets sit at the top ───────────────────────────────────

def _host(pane: MemberPane) -> QWidget:
    pane.resize(200, 400)
    pane.show()
    pump(10)
    return pane


def test_a_fixed_height_widget_sits_at_the_top_of_its_pane():
    pane = MemberPane("m", "Member")
    label = QLabel("value")
    pane.adopt([label])
    _host(pane)
    assert label.y() < pane.caption.geometry().bottom() + 10
    assert label.height() < 100                    # not stretched to fill


def test_an_expanding_widget_fills_its_pane():
    pane = MemberPane("m", "Member")
    label = QLabel("value")
    editor = QTextEdit()
    editor.setSizePolicy(QSizePolicy.Policy.Expanding, QSizePolicy.Policy.Expanding)
    pane.adopt([label, editor])
    _host(pane)
    assert editor.geometry().bottom() > 350


def test_release_drops_the_stretch():
    pane = MemberPane("m", "Member")
    label = QLabel("value")
    pane.adopt([label])
    assert pane.release() == [label]
    assert pane.layout().count() == 1              # just the caption
    pane.adopt([label])
    assert pane.layout().count() == 3              # caption, label, stretch
