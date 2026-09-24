# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

What a mirror panel leaves out, it says.

* **A binding without a mirror contract** was skipped at debug level:
  the dock simply lacked the node's control, with nothing in the log.
  Bindings are structural, so it warns now, like a failed clone.
* **A decorative widget with children** (a ``QSplitter`` and whatever
  it holds) was dropped whole and silently by the layout walk.  Leaves
  -- labels, separators -- stay quiet; containers warn, naming any
  bound ports that went with them.

Neither fires anywhere in the Weave, Silk or Veil suites or across the
registered library nodes (counted before raising the level), so the
warnings stay signal, not noise.
"""

from __future__ import annotations

import logging

import pytest

QT = pytest.importorskip("PySide6.QtWidgets", reason="Qt required")

from PySide6.QtWidgets import (  # noqa: E402
    QApplication, QFormLayout, QLabel, QLineEdit, QSplitter, QWidget,
)

from weave.dockadapter import NodeDockAdapter  # noqa: E402
from weave.node.base import ActiveNode  # noqa: E402
from weave.widgetcore import PortRole, WidgetCore  # noqa: E402


@pytest.fixture(scope="module")
def qapp() -> QApplication:
    return QApplication.instance() or QApplication([])


class _Opaque(QWidget):
    """A widget type no mirror contract resolves for."""


class _FormNode(ActiveNode):  # noqa: WV101 -- a test fixture, not a library node
    """A node whose form holds whatever the test builds into it."""

    node_class = "Test"
    node_subclass = "Test"
    node_name = "Form Node"

    def __init__(self, build, title="Form Node", **kw):
        super().__init__(title=title, **kw)
        form = QFormLayout()
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)
        build(self._widget_core, form)
        self.set_content_widget(self._widget_core)

    def compute(self, inputs):
        return {}


def _bind(wc, port, widget):
    wc.register_widget(port, widget, role=PortRole.INPUT,
                       datatype="str", add_to_layout=False)


def _mirror(caplog, build):
    node = _FormNode(build, title="Probe")
    with caplog.at_level(logging.WARNING, logger="NodePanel"):
        dock = NodeDockAdapter.create_static("P", node)
    return dock, [r.getMessage() for r in caplog.records]


# ======================================================================
# Bindings without a contract
# ======================================================================

def test_a_binding_without_a_contract_is_reported(qapp, caplog):
    def build(wc, form):
        opaque = _Opaque()
        form.addRow("Opaque:", opaque)
        _bind(wc, "opaque", opaque)

    dock, messages = _mirror(caplog, build)

    assert "opaque" not in dock.panel._mirrors
    assert any("No mirror contract for widget type _Opaque" in m
               and "'opaque'" in m and "'Probe'" in m for m in messages)


def test_contracted_bindings_stay_quiet(qapp, caplog):
    def build(wc, form):
        edit = QLineEdit("x")
        form.addRow("Text:", edit)
        _bind(wc, "text", edit)

    dock, messages = _mirror(caplog, build)

    assert "text" in dock.panel._mirrors
    assert messages == []


# ======================================================================
# Dropped decorative widgets
# ======================================================================

def test_a_dropped_container_is_reported_with_its_bound_ports(qapp,
                                                              caplog):
    def build(wc, form):
        splitter = QSplitter()
        edit = QLineEdit("inside")
        splitter.addWidget(QLabel("left"))
        splitter.addWidget(edit)
        form.addRow(splitter)
        _bind(wc, "inside", edit)

    _dock, messages = _mirror(caplog, build)

    assert any("No mirror for QSplitter" in m
               and "including bound port(s) inside" in m
               for m in messages), messages


def test_a_dropped_container_without_bindings_still_warns(qapp, caplog):
    def build(_wc, form):
        box = QSplitter()
        box.addWidget(QLabel("a"))
        box.addWidget(QLabel("b"))
        form.addRow(box)

    _dock, messages = _mirror(caplog, build)

    assert any("No mirror for QSplitter" in m and "bound port" not in m
               for m in messages), messages


def test_a_dropped_leaf_stays_quiet(qapp, caplog):
    """A childless widget without a clone is decoration nobody misses."""
    def build(_wc, form):
        form.addRow(_Opaque())

    _dock, messages = _mirror(caplog, build)

    assert messages == []
