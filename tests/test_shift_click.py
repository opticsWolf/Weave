# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Shift+left click selects like Ctrl+left click (canvas/view.py).

It adds a node to the selection, or takes a selected one out; a plain
click still selects only the node clicked.
"""

from __future__ import annotations

import pytest

pytest.importorskip("PySide6.QtWidgets", reason="Qt required")

from PySide6.QtCore import QPointF, Qt  # noqa: E402
from PySide6.QtTest import QTest  # noqa: E402

from interaction_harness import pump  # noqa: E402
from test_group_ops import rig  # noqa: E402,F401

SHIFT = Qt.KeyboardModifier.ShiftModifier
NONE = Qt.KeyboardModifier.NoModifier


def _click(view, node, modifiers=NONE) -> None:
    """Left click on *node*'s header, through the view."""
    local = QPointF(node._width / 2, node.header.get_height() / 2)
    point = view.mapFromScene(node.mapToScene(local))
    QTest.mouseClick(view.viewport(), Qt.MouseButton.LeftButton, modifiers, point)
    pump(20)


def _selected(canvas, *nodes) -> list:
    return [node.isSelected() for node in nodes]


def test_shift_click_adds_to_the_selection(rig):  # noqa: F811
    canvas, view, src, dbl, sink, _i, _o = rig
    _click(view, src)
    assert _selected(canvas, src, dbl, sink) == [True, False, False]
    _click(view, dbl, SHIFT)
    assert _selected(canvas, src, dbl, sink) == [True, True, False]
    _click(view, sink, SHIFT)
    assert _selected(canvas, src, dbl, sink) == [True, True, True]


def test_shift_click_on_a_selected_node_takes_it_out(rig):  # noqa: F811
    canvas, view, src, dbl, sink, _i, _o = rig
    _click(view, src)
    _click(view, dbl, SHIFT)
    _click(view, src, SHIFT)
    assert _selected(canvas, src, dbl, sink) == [False, True, False]


def test_a_plain_click_still_selects_one_node(rig):  # noqa: F811
    canvas, view, src, dbl, sink, _i, _o = rig
    _click(view, src)
    _click(view, dbl, SHIFT)
    _click(view, sink)
    assert _selected(canvas, src, dbl, sink) == [False, False, True]
