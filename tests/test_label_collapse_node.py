# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

Collapsing button labels in a node body.

A node is born wide enough for its button labels, but its minimum is
the buttons' icons: dragging it narrower drops the labels, and the node
then keeps the width the user chose -- a content change grows it only
to the icon floor, not back to the labels.
"""

from __future__ import annotations

import pytest

QT = pytest.importorskip("PySide6.QtWidgets", reason="Qt required")

from PySide6.QtCore import QDeadlineTimer, QEventLoop  # noqa: E402
from PySide6.QtWidgets import (  # noqa: E402
    QApplication, QHBoxLayout, QLabel, QVBoxLayout,
)

from weave.canvas import Canvas  # noqa: E402
from weave.node.base import ActiveNode  # noqa: E402
from weave.widgetcore import WidgetCore  # noqa: E402
from weave.widgets.sync_button import SyncButton  # noqa: E402

LABELS = ("Add", "Duplicate", "Edit", "Delete")


@pytest.fixture(scope="module")
def qapp() -> QApplication:
    return QApplication.instance() or QApplication([])


class _BarNode(ActiveNode):  # noqa: WV101,WV103 -- a test fixture, not a library node
    node_class = "Test"
    node_subclass = "Test"
    node_name = "Bar Node"

    def __init__(self, **kw):
        super().__init__(title="Bar", **kw)
        form = QVBoxLayout()
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)
        bar = QHBoxLayout()
        self.buttons = [SyncButton(initial_text=label) for label in LABELS]
        for button in self.buttons:
            bar.addWidget(button)
        form.addLayout(bar)
        self.note = QLabel("")
        form.addWidget(self.note)
        self.set_content_widget(self._widget_core)

    def compute(self, inputs):
        return {}


def _settle(app, ms=150):
    deadline = QDeadlineTimer(ms)
    while not deadline.hasExpired():
        app.processEvents(QEventLoop.ProcessEventsFlag.AllEvents, 10)


def _placed(app, node=None):
    canvas = Canvas()
    node = node or _BarNode()
    canvas.add_node(node)
    _settle(app)
    return canvas, node


def _labelled_bar(node):
    return sum(b._labelled_hint().width() for b in node.buttons)


def test_a_node_is_born_with_its_labels(qapp):
    _canvas, node = _placed(qapp)
    assert not any(b.is_collapsed() for b in node.buttons)
    assert node._width >= _labelled_bar(node)


def test_it_can_be_dragged_down_to_the_icons(qapp):
    _canvas, node = _placed(qapp)
    born = node._width
    floor, _ = node.calculate_min_size()
    assert floor < born

    node.apply_resize(10, node._total_height)       # clamped to the floor
    _settle(qapp)

    assert node._width == floor
    assert all(b.is_collapsed() for b in node.buttons)

    node.apply_resize(born, node._total_height)
    _settle(qapp)
    assert not any(b.is_collapsed() for b in node.buttons)


def test_a_content_change_keeps_the_narrow_width(qapp):
    _canvas, node = _placed(qapp)
    floor, _ = node.calculate_min_size()
    node.apply_resize(floor, node._total_height)
    _settle(qapp)

    node.note.setText("status")                      # a LayoutRequest
    node.notify_content_changed()
    node.enforce_min_dimensions()
    _settle(qapp)

    assert node._width == floor
    assert all(b.is_collapsed() for b in node.buttons)


def test_a_longer_label_grows_an_unsqueezed_node(qapp):
    """The icon floor did not move; the labelled width did."""
    _canvas, node = _placed(qapp)
    born = node._width

    node.buttons[0].set_label("Add a new material to the library")
    _settle(qapp)

    assert node._width > born
    assert not any(b.is_collapsed() for b in node.buttons)


def test_a_width_the_user_set_wide_still_grows_with_the_labels(qapp):
    _canvas, node = _placed(qapp)
    node.apply_resize(node._width + 40, node._total_height)
    wide = node._width

    node.buttons[1].set_label("Duplicate the selected material twice")
    _settle(qapp)

    assert node._width > wide


def test_a_loaded_narrow_width_stays(qapp):
    _canvas, node = _placed(qapp)
    floor, _ = node.calculate_min_size()
    node.apply_resize(floor, node._total_height)
    _settle(qapp)
    state = node.get_state()

    _canvas2, fresh = _placed(qapp)
    fresh.restore_state(state)
    fresh.auto_resize()
    _settle(qapp)

    assert fresh._width == floor
    assert all(b.is_collapsed() for b in fresh.buttons)
