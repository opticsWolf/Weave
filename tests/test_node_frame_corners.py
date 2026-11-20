# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

A framed scroll area in a node (a text edit) shows the node body through
its rounded corners, not black, in every state.

Lace rounds the frame by masking the viewport and painting its fill beneath,
so the corners are whatever lies behind the text edit.  In a node that is the
body under its state overlay -- as long as nothing between them fills in an
untinted colour, which is why registered widgets do not autofill.
"""

import os

os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")

import pytest  # noqa: E402
from PySide6.QtCore import QPoint  # noqa: E402
from PySide6.QtWidgets import QTextEdit  # noqa: E402

from interaction_harness import make_canvas_and_view, pump  # noqa: E402
from weave.engine.enums import NodeState  # noqa: E402
from weave.library.basic import TextBoxInputNode  # noqa: E402
from weave.spec.registration import canvas_class  # noqa: E402
from weave.themes.styles import StyleManager  # noqa: E402


@pytest.fixture
def scene():
    from PySide6.QtWidgets import QApplication
    from weave.themes.theme_bridge import AppThemeBridge

    app = QApplication.instance()
    old_style = app.style().name()
    # As the app runs: LaceStyle app-wide, which is what rounds the frame.
    bridge = AppThemeBridge(app)
    sm = StyleManager.instance()
    previous = sm.current_theme
    canvas, view = make_canvas_and_view(400, 320)
    node = canvas_class(TextBoxInputNode)()
    canvas.add_node(node, (0, 0))
    pump(100)
    view.centerOn(node)
    pump(50)
    yield node, view
    view.close()
    sm.apply_theme(previous)
    if hasattr(bridge, "cleanup"):
        bridge.cleanup()
    app.setStyle(old_style)


def _corner_and_body(node, view):
    """The editor's outermost corner pixel and a body pixel beside it."""
    edit = node._widget_core.findChild(QTextEdit)
    root = edit.window()
    at = view.mapFromScene(root.graphicsProxyWidget().mapToScene(
        edit.mapTo(root, QPoint(0, 0))))
    img = view.viewport().grab().toImage()
    rgb = lambda c: (c.red(), c.green(), c.blue())  # noqa: E731
    return rgb(img.pixelColor(at)), rgb(img.pixelColor(at.x() - 3, at.y() - 3))


def _close(a, b, tol=3):
    return all(abs(x - y) <= tol for x, y in zip(a, b, strict=False))


@pytest.mark.parametrize("theme", ["light", "dark", "slate"])
def test_corners_take_the_body_colour(scene, theme):
    node, view = scene
    StyleManager.instance().apply_theme(theme)
    pump(80)
    corner, body = _corner_and_body(node, view)
    assert corner != (0, 0, 0)
    assert _close(corner, body), (corner, body)


def test_corners_follow_selection(scene):
    node, view = scene
    node.setSelected(True)
    pump(80)
    corner, body = _corner_and_body(node, view)
    assert _close(corner, body), (corner, body)


@pytest.mark.parametrize("state", [NodeState.ERROR, NodeState.DISABLED, NodeState.PASSTHROUGH])
def test_corners_follow_the_state_tint(scene, state):
    # The tinted (and, for DISABLED / PASSTHROUGH, faded) body shows behind
    # the widgets too: the body pixel beside the editor changes with the
    # state, and the corner matches it.
    node, view = scene
    _, plain = _corner_and_body(node, view)
    node.set_state(state)
    pump(80)
    corner, body = _corner_and_body(node, view)
    assert not _close(body, plain), (body, plain)
    assert _close(corner, body), (corner, body)
