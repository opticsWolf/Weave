# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

What a mirror panel leaves out, it says.

* **A binding without a mirror contract** was skipped at debug level:
  the dock simply lacked the node's control, with nothing in the log.
  Bindings are structural, so it warns now, like a failed clone.
* **A decorative widget with children** was dropped whole and silently
  by the layout walk.  Splitters, group boxes and plain containers are
  mirrored now (``weave/panel/mirror_reconcile.py``); what is left -- a
  tab widget, a scroll area -- warns, naming any bound ports, which are
  shown at the end of the panel instead of being lost.  Leaves -- labels,
  separators -- stay quiet.

Neither fires anywhere in the Weave, Silk or Veil suites or across the
registered library nodes (counted before raising the level), so the
warnings stay signal, not noise.
"""

from __future__ import annotations

import logging

import pytest

QT = pytest.importorskip("PySide6.QtWidgets", reason="Qt required")

from PySide6.QtWidgets import (  # noqa: E402
    QApplication, QFormLayout, QLabel, QLineEdit, QTabWidget, QWidget,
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
        tabs = QTabWidget()
        edit = QLineEdit("inside")
        tabs.addTab(QLabel("left"), "A")
        tabs.addTab(edit, "B")
        form.addRow(tabs)
        _bind(wc, "inside", edit)

    dock, messages = _mirror(caplog, build)

    assert any("No mirror for QTabWidget" in m
               and "bound port(s) inside are shown at its end" in m
               for m in messages), messages
    # ... and the bound port is not lost: it is appended to the panel.
    assert "inside" in dock.panel._mirrors
    assert dock.panel._body.layout().indexOf(dock.panel._mirrors["inside"]) >= 0


def test_a_dropped_container_without_bindings_still_warns(qapp, caplog):
    def build(_wc, form):
        tabs = QTabWidget()
        tabs.addTab(QLabel("a"), "A")
        tabs.addTab(QLabel("b"), "B")
        form.addRow(tabs)

    _dock, messages = _mirror(caplog, build)

    assert any("No mirror for QTabWidget" in m and "bound port" not in m
               for m in messages), messages


def test_a_dropped_container_warns_once(qapp, caplog):
    """A re-sync (after a reshape) does not repeat the warning."""
    def build(_wc, form):
        tabs = QTabWidget()
        tabs.addTab(QLabel("a"), "A")
        form.addRow(tabs)

    dock, messages = _mirror(caplog, build)
    assert len([m for m in messages if "QTabWidget" in m]) == 1
    caplog.clear()
    with caplog.at_level(logging.WARNING, logger="NodePanel"):
        dock.panel._run_mirror_reconcile()
    assert caplog.records == []


def test_a_dropped_leaf_stays_quiet(qapp, caplog):
    """A childless widget without a clone is decoration nobody misses."""
    def build(_wc, form):
        form.addRow(_Opaque())

    _dock, messages = _mirror(caplog, build)

    assert messages == []
