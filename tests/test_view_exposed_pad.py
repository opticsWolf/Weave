# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

CanvasView grows the exposed region of each paint event, so items that
clip their painting to it (text, proxy widgets) also paint the edge row a
fractional device-pixel ratio rounds into the dirty region."""

from PySide6.QtCore import QRect
from PySide6.QtGui import QPaintEvent, QRegion
from PySide6.QtWidgets import QApplication, QGraphicsScene, QGraphicsView

from weave.canvas import view as view_module
from weave.canvas.view import EXPOSED_PAD, CanvasView

app = QApplication.instance() or QApplication([])


def test_paint_event_region_is_grown(monkeypatch):
    seen = []
    monkeypatch.setattr(QGraphicsView, "paintEvent",
                        lambda self, event: seen.append(event.region()))
    view = CanvasView(QGraphicsScene())
    region = QRegion(QRect(10, 10, 20, 20)) + QRegion(QRect(100, 50, 5, 5))
    view.paintEvent(QPaintEvent(region))

    assert len(seen) == 1
    pad = EXPOSED_PAD
    assert pad >= 1
    assert seen[0].contains(QRect(10 - pad, 10 - pad, 20 + 2 * pad, 20 + 2 * pad))
    assert seen[0].contains(QRect(100 - pad, 50 - pad, 5 + 2 * pad, 5 + 2 * pad))
    # Grown per rect, not to one bounding box.
    assert not seen[0].contains(QRect(60, 30, 1, 1))


def test_pad_is_small():
    # The painter stays clipped to the real dirty region; the pad only
    # widens item selection, so it must stay a few logical pixels.
    assert 1 <= view_module.EXPOSED_PAD <= 4
