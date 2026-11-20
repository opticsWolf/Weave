# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

A node removed from the canvas is deleted at once (``Canvas.remove_node``).

Left to the garbage collector, a removed node's widget tree was torn
down in no particular order, and a splitter in a node body died in a
pure virtual call.  The listeners of ``node_removed`` still get a live
node; after them, its C++ side is gone.  Undo builds a new node from its
snapshot, so nothing needs the old one back.
"""

from __future__ import annotations

import pytest

QT = pytest.importorskip("PySide6.QtWidgets", reason="Qt required")

import shiboken6  # noqa: E402
from PySide6.QtWidgets import QApplication, QLabel, QVBoxLayout  # noqa: E402

from weave.canvas import Canvas  # noqa: E402
from weave.node.base import ActiveNode  # noqa: E402
from weave.widgetcore import WidgetCore  # noqa: E402
from weave.widgets.weave_splitter import WeaveSplitter  # noqa: E402


@pytest.fixture(scope="module")
def qapp() -> QApplication:
    return QApplication.instance() or QApplication([])


class _SplitNode(ActiveNode):  # noqa: WV101 -- a test fixture, not a library node
    """A node whose body is a splitter, as in Silk's split forms."""

    node_class = "Test"
    node_subclass = "Test"
    node_name = "Split Node"

    def __init__(self, **kw):
        super().__init__(title="Split Node", **kw)
        layout = QVBoxLayout()
        self._widget_core = WidgetCore(layout=layout)
        self._widget_core.set_node(self)
        self.splitter = WeaveSplitter(restack=True)
        self.splitter.addWidget(QLabel("left"))
        self.splitter.addWidget(QLabel("right"))
        layout.addWidget(self.splitter)
        self.set_content_widget(self._widget_core)

    def compute(self, inputs):
        return {}


def test_a_removed_node_is_deleted_after_its_listeners(qapp):
    canvas = Canvas()
    node = _SplitNode()
    canvas.add_node(node, (0, 0))
    seen = []
    canvas.node_removed.connect(lambda n: seen.append(shiboken6.isValid(n)))
    splitter = node.splitter

    canvas.remove_node(node)

    assert seen == [True], "node_removed hands over a live node"
    assert not shiboken6.isValid(node)
    assert not shiboken6.isValid(splitter), "its widget tree went with it"
    assert node not in canvas.items()

