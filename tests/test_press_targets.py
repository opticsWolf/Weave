# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Presses that used to land on the wrong target.

A press near a node's resize grip resizes it rather than dragging the
node, even just inside the arc, just past the node's outline, or with
the canvas zoomed out.  A press on a node's widget area that misses the
widgets leaves keyboard focus on the canvas, so Delete removes the node.
"""

from __future__ import annotations

import math

import pytest

pytest.importorskip("PySide6.QtWidgets", reason="Qt required")

import shiboken6  # noqa: E402

from interaction_harness import make_canvas_and_view, move, press, pump, release  # noqa: E402
from PySide6.QtCore import QEvent, QPointF, Qt  # noqa: E402
from PySide6.QtGui import QKeyEvent  # noqa: E402
from PySide6.QtWidgets import QApplication, QGraphicsProxyWidget  # noqa: E402
from test_group_ops import _Double, _quiet  # noqa: E402


@pytest.fixture
def rig():
    canvas, view = make_canvas_and_view()
    # These tests are about which target a press lands on, not grid
    # snapping: with snapping on, a resize rounds to the grid and the
    # width depends on the theme's spacing and the node's start width.
    canvas._cached_snapping_enabled = False
    node = _Double()
    canvas.add_node(node, (0, 0))
    pump(150)
    _quiet(canvas)
    canvas.undo_manager.clear()
    view.centerOn(node)
    pump(20)
    yield canvas, view, node
    canvas.undo_manager.clear()
    view.close()


def _grip_point(node, radial: float) -> QPointF:
    """Scene point on the grip's diagonal, *radial* scene units from
    the arc (negative: inside it, toward the node)."""
    cfg = node._config
    shift = cfg['resize_handle_offset'] / math.sqrt(2)
    d = (cfg['resize_handle_radius'] + radial) / math.sqrt(2)
    return node.handle.mapToScene(QPointF(shift + d, shift + d))


def _drag_by(canvas, start: QPointF, dx: float, dy: float) -> None:
    end = QPointF(start.x() + dx, start.y() + dy)
    press(canvas, start)
    pump(10)
    last = start
    for i in range(1, 5):
        cur = QPointF(start.x() + dx * i / 4, start.y() + dy * i / 4)
        move(canvas, cur, last, down=start)
        last = cur
    release(canvas, end, last, down=start)
    pump(30)
    _quiet(canvas)


@pytest.mark.parametrize("inside", [0.0, 0.8])
def test_a_press_on_or_just_inside_the_grip_resizes(rig, inside):
    canvas, _view, node = rig
    pos0, w0 = QPointF(node.pos()), node._width
    radial = -inside * node._config['resize_handle_radius']
    _drag_by(canvas, _grip_point(node, radial), 60, 40)
    assert node.pos() == pos0
    assert node._width == pytest.approx(w0 + 60, abs=1.0)


def test_the_grip_stays_wide_enough_when_zoomed_out(rig):
    canvas, view, node = rig
    view.resetTransform()
    view.scale(0.3, 0.3)
    view.centerOn(node)
    pump(20)
    pos0, w0 = QPointF(node.pos()), node._width
    # 12 scene units past the arc, outside the node: ~4 px on screen.
    _drag_by(canvas, _grip_point(node, 12.0), 60, 40)
    assert node.pos() == pos0
    assert node._width == pytest.approx(w0 + 60, abs=1.0)


def test_a_press_on_the_body_still_drags(rig):
    canvas, _view, node = rig
    pos0 = QPointF(node.pos())
    _drag_by(canvas, node.mapToScene(QPointF(30, node.header.get_height() / 2)), 60, 40)
    assert node.pos() == pos0 + QPointF(60, 40)


def _key(canvas, key) -> None:
    for etype in (QEvent.Type.KeyPress, QEvent.Type.KeyRelease):
        QApplication.sendEvent(canvas, QKeyEvent(etype, key, Qt.KeyboardModifier.NoModifier))
    pump(30)


def test_delete_after_clicking_a_widget_label_removes_the_node(rig):
    canvas, _view, node = rig
    rect = node.widget_host.boundingRect()
    label = node.mapToScene(QPointF(rect.left() + 12,
                                    node.header.get_height() + rect.center().y()))
    press(canvas, label)
    pump(10)
    release(canvas, label, label)
    pump(10)
    assert node.isSelected()
    assert not isinstance(canvas.focusItem(), QGraphicsProxyWidget)
    _key(canvas, Qt.Key.Key_Delete)
    # A deleted node may be destroyed outright, not only taken off the scene.
    assert not shiboken6.isValid(node) or node.scene() is None
