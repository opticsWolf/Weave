# -*- coding: utf-8 -*-
"""A framed scroll area in a node (a text edit) gets its corners capped in
the node body's colour, not black.

Lace rounds a text edit's frame by painting the backdrop over the square
viewport's corners.  It finds the backdrop by walking up the ancestors, and
in a node that walk ends at the proxy root -- a translucent window -- which
reads as "nothing behind": the corners were cleared to transparent, and the
scene showed them black.  The proxy root names the node body through Lace's
``chrome_fill`` hook.
"""

import os

os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")

import pytest  # noqa: E402
from PySide6.QtCore import QPoint  # noqa: E402
from PySide6.QtWidgets import QTextEdit  # noqa: E402

from interaction_harness import make_canvas_and_view, pump  # noqa: E402
from weave.engine.enums import NodeState  # noqa: E402
from weave.library.basic import TextBoxInputNode  # noqa: E402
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
    node = TextBoxInputNode()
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
    return all(abs(x - y) <= tol for x, y in zip(a, b))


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


def test_corners_follow_the_state_tint(scene):
    # ERROR: a tint at full opacity.  DISABLED / PASSTHROUGH also fade the
    # node, and a solid cap painted at that opacity cannot match a body
    # that has the canvas blended in -- close, not exact, so not pinned.
    node, view = scene
    node.set_state(NodeState.ERROR)
    pump(80)
    corner, body = _corner_and_body(node, view)
    assert _close(corner, body), (corner, body)
