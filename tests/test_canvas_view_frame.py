# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

The canvas view runs edge to edge.

QFrame's default StyledPanel kept a 1 px margin round the view.  Lace
draws no frame round dock content ("the card is its frame"), so the
margin showed the view's Base fill: a white ring on the light themes.
"""

from __future__ import annotations

import pytest

pytest.importorskip("PySide6.QtWidgets", reason="Qt required")

from interaction_harness import pump  # noqa: E402
from lace import DockManager, DockWidget, DockWidgetArea  # noqa: E402
from PySide6.QtWidgets import QApplication, QMainWindow  # noqa: E402

from weave.canvas import Canvas  # noqa: E402
from weave.canvas.grid import GridType  # noqa: E402
from weave.canvas.view import CanvasView  # noqa: E402


@pytest.fixture
def docked_view():
    QApplication.instance() or QApplication([])
    win = QMainWindow()
    manager = DockManager(win)
    win.setCentralWidget(manager._root)
    canvas = Canvas()
    canvas._cached_grid_type = GridType.NONE    # plain background edges
    view = CanvasView(canvas)
    dock = DockWidget("Canvas", win)
    dock.set_widget(view)
    manager.add_dock_widget(DockWidgetArea.center, dock)
    win.resize(600, 400)
    win.show()
    pump(100)
    yield view
    win.close()
    pump(10)


def test_the_view_has_no_frame(docked_view):
    assert docked_view.frameWidth() == 0


def test_the_edge_pixels_are_the_canvas_background(docked_view):
    view = docked_view
    background = view.scene().backgroundBrush().color().name()
    img = view.grab().toImage()
    w, h = img.width(), img.height()
    edges = {
        "left": img.pixelColor(0, h // 2),
        "right": img.pixelColor(w - 1, h // 2),
        "top": img.pixelColor(w // 2, 0),
        "bottom": img.pixelColor(w // 2, h - 1),
    }
    assert {side: c.name() for side, c in edges.items()} == dict.fromkeys(edges, background)
