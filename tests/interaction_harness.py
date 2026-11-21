# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Shared synthetic-input harness for canvas/widget interaction tests.

Drives the canvas the way the app does — real ``QGraphicsSceneMouseEvent``s
dispatched to the scene (so the state machine, the interaction router, and
Qt's own item grab/forward logic all run) — instead of calling handlers
directly. Consolidates the idioms proven in ``tests/perf/perf_canvas.py``
(``scene_mouse``) and ``tests/test_trace_following.py`` (scene node moves).

Used by ``test_widget_interaction.py`` (and available to
``test_trace_following.py`` if it migrates).

The QApplication is created on import. Set ``QT_QPA_PLATFORM=offscreen`` in
the environment for headless/CI runs (the caller decides — a real display
gives real paint/grab behaviour, offscreen is fine for the grab/forward
logic these tests assert).
"""

from __future__ import annotations

import os
import sys
from typing import Optional, Tuple

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from PySide6.QtCore import QEvent, QEventLoop, QPointF, Qt, QTimer
from PySide6.QtGui import QMouseEvent
from PySide6.QtWidgets import QApplication, QGraphicsSceneMouseEvent

# Windows cp1252 console crashes on non-latin1 glyphs when stdout is
# redirected; degrade gracefully (same fix as weave_lint / perf_canvas).
try:
    sys.stdout.reconfigure(errors="replace")  # type: ignore[union-attr]
except (AttributeError, ValueError):
    pass

app = QApplication.instance() or QApplication(sys.argv)


def pump(ms: int = 50) -> None:
    """Spin the event loop for *ms* milliseconds (lets timers/geometry settle)."""
    loop = QEventLoop()
    QTimer.singleShot(ms, loop.quit)
    loop.exec()


# ── synthetic scene mouse events ─────────────────────────────────────────

def scene_mouse(
    canvas,
    etype: QEvent.Type,
    pos: QPointF,
    *,
    last: Optional[QPointF] = None,
    button: Qt.MouseButton = Qt.MouseButton.LeftButton,
    buttons: Qt.MouseButton = Qt.MouseButton.LeftButton,
    down: Optional[QPointF] = None,
    modifiers: Qt.KeyboardModifier = Qt.KeyboardModifier.NoModifier,
) -> QGraphicsSceneMouseEvent:
    """Build and dispatch one ``QGraphicsSceneMouseEvent`` to *canvas*.

    Returns the event (so callers can inspect ``isAccepted()``).
    """
    ev = QGraphicsSceneMouseEvent(etype)
    ev.setScenePos(pos)
    ev.setLastScenePos(last if last is not None else pos)
    if down is not None:
        ev.setButtonDownScenePos(button, down)
    ev.setButton(button)
    ev.setButtons(buttons)
    ev.setModifiers(modifiers)
    QApplication.sendEvent(canvas, ev)
    return ev


def press(canvas, pos, *, button=Qt.MouseButton.LeftButton,
          modifiers=Qt.KeyboardModifier.NoModifier):
    return scene_mouse(
        canvas, QEvent.Type.GraphicsSceneMousePress, pos,
        down=pos, button=button, buttons=button, modifiers=modifiers,
    )


def move(canvas, pos, last, *, button=Qt.MouseButton.LeftButton,
         down=None, modifiers=Qt.KeyboardModifier.NoModifier):
    return scene_mouse(
        canvas, QEvent.Type.GraphicsSceneMouseMove, pos,
        last=last, button=button, buttons=button,
        down=down if down is not None else last, modifiers=modifiers,
    )


def release(canvas, pos, last, *, button=Qt.MouseButton.LeftButton,
            down=None, modifiers=Qt.KeyboardModifier.NoModifier):
    return scene_mouse(
        canvas, QEvent.Type.GraphicsSceneMouseRelease, pos,
        last=last, button=button, buttons=Qt.MouseButton.NoButton,
        down=down if down is not None else pos, modifiers=modifiers,
    )


def drag(canvas, start: QPointF, end: QPointF, *, steps: int = 8,
         button=Qt.MouseButton.LeftButton,
         modifiers=Qt.KeyboardModifier.NoModifier):
    """Full press → N moves → release gesture from *start* to *end* (scene coords)."""
    press(canvas, start, button=button, modifiers=modifiers)
    pump(10)
    last = start
    for i in range(1, steps + 1):
        t = i / steps
        cur = QPointF(start.x() + (end.x() - start.x()) * t,
                      start.y() + (end.y() - start.y()) * t)
        move(canvas, cur, last, button=button, down=start, modifiers=modifiers)
        app.processEvents()
        last = cur
    release(canvas, end, last, button=button, down=start, modifiers=modifiers)
    pump(10)


def view_mouse(
    view,
    etype: QEvent.Type,
    scene_pos: QPointF,
    *,
    button: Qt.MouseButton = Qt.MouseButton.LeftButton,
    buttons: Qt.MouseButton = Qt.MouseButton.LeftButton,
    modifiers: Qt.KeyboardModifier = Qt.KeyboardModifier.NoModifier,
) -> QMouseEvent:
    """Dispatch one real ``QMouseEvent`` to *view*'s viewport.

    Scene-level events (``scene_mouse``) bypass ``CanvasView``; use this for
    gestures the *view* owns — middle-button panning, rubber band, wheel —
    so the view's own handlers and Qt's view→scene forwarding both run.
    *scene_pos* is mapped to viewport coordinates for you.
    """
    pos = QPointF(view.mapFromScene(scene_pos))
    ev = QMouseEvent(etype, pos, pos, button, buttons, modifiers)
    QApplication.sendEvent(view.viewport(), ev)
    return ev


# ── scene builders ───────────────────────────────────────────────────────

def make_canvas_and_view(width: int = 1000, height: int = 700):
    """Fresh Canvas + shown CanvasView (proxies need a laid-out, shown view)."""
    from weave.canvas.core import Canvas
    from weave.canvas.view import CanvasView

    canvas = Canvas()
    view = CanvasView(canvas)
    view.resize(width, height)
    view.show()
    pump(50)
    return canvas, view


def add_plot_node(canvas, pos: Tuple[float, float] = (0.0, 0.0)):
    """Add a PyQtPlotNode and return it (skips caller if pyqtgraph missing)."""
    from weave.library.pyqt_theme_plot import PyQtPlotNode
    from weave.spec.registration import canvas_class
    node = canvas_class(PyQtPlotNode)()
    canvas.add_node(node, pos)
    pump(100)
    return node


# ── accessors ────────────────────────────────────────────────────────────

def plot_widget(plot_node):
    """The ``ThemeAwarePlotWidget`` of a PyQtPlotNode's plot display."""
    return plot_node._widget_core.get_binding("plot_data").widget


def plot_viewbox(plot_node):
    """The pyqtgraph ViewBox behind a PyQtPlotNode's plot widget."""
    return plot_widget(plot_node).getPlotItem().getViewBox()


def viewrange(plot_node):
    """Current [[x0,x1],[y0,y1]] view range (list-copied so callers can diff)."""
    return [list(axis) for axis in plot_viewbox(plot_node).viewRange()]


def is_movable(node) -> bool:
    from PySide6.QtWidgets import QGraphicsItem
    return bool(node.flags() & QGraphicsItem.GraphicsItemFlag.ItemIsMovable)


def grabber(canvas):
    """Scene mouse-grabber item, or None."""
    return canvas.mouseGrabberItem()


def widget_center_scenepos(node, widget=None) -> QPointF:
    """Scene position of the centre of *widget* (default: the node's proxy root)."""
    core = getattr(node, "_widget_core", None)
    proxy = core.get_proxy() if core is not None else None
    if proxy is None:
        return node.scenePos()
    if widget is None:
        rect = proxy.boundingRect()
        return proxy.mapToScene(rect.center())
    # widget-local centre → proxy → scene
    root = proxy.widget()
    local_center = widget.rect().center()
    proxy_pt = widget.mapTo(root, local_center)
    return proxy.mapToScene(QPointF(proxy_pt))
