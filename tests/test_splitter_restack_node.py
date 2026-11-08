# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

A restacking splitter inside a node body.

Narrowing the node restacks the splitter; the taller stack reaches the
node through WidgetCore's content-change path, and the node grows to
fit, with nothing wired by the node itself.
"""

from __future__ import annotations

import pytest

QT = pytest.importorskip("PySide6.QtWidgets", reason="Qt required")

from PySide6.QtCore import QDeadlineTimer, QEventLoop, QSize, Qt  # noqa: E402
from PySide6.QtWidgets import QApplication, QVBoxLayout, QWidget  # noqa: E402

from weave.canvas import Canvas  # noqa: E402
from weave.node.base import ActiveNode  # noqa: E402
from weave.widgetcore import WidgetCore  # noqa: E402
from weave.widgets.weave_splitter import WeaveSplitter  # noqa: E402


@pytest.fixture(scope="module")
def qapp() -> QApplication:
    return QApplication.instance() or QApplication([])


class _Pane(QWidget):
    def sizeHint(self):  # noqa: N802
        return QSize(150, 120)

    def minimumSizeHint(self):  # noqa: N802
        return QSize(60, 100)


class _SplitNode(ActiveNode):  # noqa: WV101 -- a test fixture, not a library node
    node_class = "Test"
    node_subclass = "Test"
    node_name = "Split Node"

    def __init__(self, **kw):
        super().__init__(title="Split Node", **kw)
        form = QVBoxLayout()
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)
        self.splitter = WeaveSplitter(Qt.Orientation.Horizontal,
                                      restack=True)
        for _ in range(3):
            self.splitter.addWidget(_Pane())
        form.addWidget(self.splitter)
        self.set_content_widget(self._widget_core)

    def compute(self, inputs):
        return {}


def _settle(app, ms=150):
    deadline = QDeadlineTimer(ms)
    while not deadline.hasExpired():
        app.processEvents(QEventLoop.ProcessEventsFlag.AllEvents, 10)


def test_narrowing_a_node_restacks_and_grows_it(qapp):
    canvas = Canvas()
    node = _SplitNode()
    canvas.add_node(node)
    node.apply_resize(800, node._total_height)
    _settle(qapp)
    assert node.splitter.orientation() == Qt.Orientation.Horizontal
    wide_height = node._total_height

    node.apply_resize(300, wide_height)
    _settle(qapp)

    assert node.splitter.is_restacked()
    # Three panes at 100 px minimum, stacked, plus two gutters.
    assert node._total_height > wide_height
    assert node.splitter.height() >= 3 * 100 + 2 * node.splitter.handleWidth()

    node.apply_resize(800, node._total_height)
    _settle(qapp)
    assert node.splitter.orientation() == Qt.Orientation.Horizontal
