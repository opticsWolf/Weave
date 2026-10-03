# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

Panel and static-dock lifetimes.

Two holes, one theme -- something outliving what it points at:

* **A panel dying before its node.**  The panel's own connections are
  safe: they are bound methods of the panel, and PySide cuts those when
  the panel dies (the tests below hold it to that).  What fired into
  the corpse were two deferred ``QTimer.singleShot`` calls, a panel
  debounce lambda and WidgetCore's proxy setup, queued without a
  context object -- ``Internal C++ object (NodePanel) already
  deleted``.
* **A static dock re-shown stale.**  ``cmd_mirror_node`` re-showed any
  registered dock without looking at it, so a dock deleted underneath,
  unbound, or built with no mirrors came back empty and silent -- and a
  deleted one poisoned every later mirror via ``_next_dock_title``.
"""

from __future__ import annotations

import logging
import sys

import pytest

QT = pytest.importorskip("PySide6.QtWidgets", reason="Qt required")

from PySide6.QtCore import (  # noqa: E402
    SIGNAL, QCoreApplication, QEvent, QMetaMethod,
)
from PySide6.QtWidgets import (  # noqa: E402
    QApplication, QFormLayout, QLineEdit, QMainWindow,
)

from lace import DockManager, DockWidget, DockWidgetArea  # noqa: E402

import weave.library  # noqa: E402,F401 -- populate the node registry
from weave.canvas import Canvas  # noqa: E402
from weave.canvas.view import CanvasView  # noqa: E402
from weave.dockadapter import NodeDockAdapter  # noqa: E402
from weave.node.base import ActiveNode, Node  # noqa: E402
from weave.widgetcore import PortRole, WidgetCore  # noqa: E402

shiboken6 = pytest.importorskip("shiboken6")


@pytest.fixture(scope="module")
def qapp() -> QApplication:
    return QApplication.instance() or QApplication([])


@pytest.fixture
def slot_errors(monkeypatch):
    """Exceptions raised inside Qt slots during the test."""
    caught: list[BaseException] = []
    monkeypatch.setattr(sys, "excepthook",
                        lambda _t, exc, _tb: caught.append(exc))
    return caught


def _receivers(obj, name: str) -> int:
    """Connections on *obj*'s signal *name* (first overload)."""
    meta = obj.metaObject()
    for i in range(meta.methodCount()):
        method = meta.method(i)
        if (method.methodType() == QMetaMethod.MethodType.Signal
                and bytes(method.name()).decode() == name):
            signature = bytes(method.methodSignature()).decode()
            return obj.receivers(SIGNAL(signature))
    raise LookupError(name)


def _drain(app) -> None:
    QCoreApplication.sendPostedEvents(None, QEvent.Type.DeferredDelete)
    app.processEvents()


class _TextNode(ActiveNode):  # noqa: WV101 -- a test fixture, not a library node
    node_class = "Test"
    node_subclass = "Test"
    node_name = "Text Node"

    def __init__(self, title="Text Node", **kw):
        super().__init__(title=title, **kw)
        self.add_output("out", datatype="string")
        form = QFormLayout()
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)
        self._edit = QLineEdit("hello")
        form.addRow("Text:", self._edit)
        self._widget_core.register_widget(
            "text", self._edit, role=PortRole.INPUT,
            datatype="str", add_to_layout=False,
        )
        self.set_content_widget(self._widget_core)

    def compute(self, inputs):
        return {"out": inputs.get("text", "")}


def _build_host():
    """Window + Lace manager + canvas; returns (window, commands, canvas)."""
    window = QMainWindow()
    manager = DockManager(window)
    window.setCentralWidget(manager._root)
    window.dock_manager = manager

    canvas = Canvas()
    view = CanvasView(canvas)
    canvas_dock = DockWidget("Canvas", window)
    canvas_dock.set_widget(view)
    manager.add_dock_widget(DockWidgetArea.center, canvas_dock)
    return window, canvas._context_menu_provider, canvas


# ======================================================================
# A panel dying before its node
# ======================================================================

def test_a_node_outliving_its_static_panel_dies_quietly(qapp, slot_errors,
                                                        delete_dock):
    node = _TextNode()
    dock = NodeDockAdapter.create_static("P", node)

    delete_dock(dock)
    shiboken6.delete(node)
    _drain(qapp)

    assert slot_errors == []


def test_a_dead_panel_is_cut_from_the_node_signals(qapp, slot_errors, delete_dock):
    """PySide's auto-disconnect of bound methods, which the panel relies on.

    Wrapping a slot in a plain function (a lambda, a relay) would lose
    it -- and a bound method of a dead QObject cannot be disconnected
    by hand afterwards (PySide raises SystemError).
    """
    node = _TextNode()
    wc = node._widget_core
    base = {name: _receivers(wc, name)
            for name in ("value_changed", "widget_registered")}
    dock = NodeDockAdapter.create_static("P", node)
    assert _receivers(wc, "value_changed") > base["value_changed"]

    delete_dock(dock)

    for name, count in base.items():
        assert _receivers(wc, name) == count, name
    node._edit.setText("changed")         # would reach the dead panel
    assert slot_errors == []


def test_a_dead_panel_leaves_the_scene_signal_too(qapp, slot_errors, delete_dock):
    _win, commands, canvas = _build_host()
    node = _TextNode()
    canvas.addItem(node)
    base = _receivers(canvas, "node_removed")
    dock = NodeDockAdapter.create_static("P", node)
    assert _receivers(canvas, "node_removed") == base + 1

    delete_dock(dock)

    assert _receivers(canvas, "node_removed") == base
    assert slot_errors == []


def test_unbinding_still_disconnects_everything(qapp):
    node = _TextNode()
    wc = node._widget_core
    base = _receivers(wc, "value_changed")
    dock = NodeDockAdapter.create_static("P", node)

    dock.panel.unbind()

    assert _receivers(wc, "value_changed") == base


def test_node_death_still_releases_a_live_static_panel(qapp, slot_errors):
    node = _TextNode()
    dock = NodeDockAdapter.create_static("P", node)
    lost = []
    dock.panel.linked_node_lost.connect(lambda: lost.append(1))

    shiboken6.delete(node)
    _drain(qapp)

    assert lost == [1]
    assert dock.panel._node is None
    assert slot_errors == []


# ======================================================================
# Static docks re-shown stale
# ======================================================================

def test_a_healthy_static_dock_is_reused(qapp):
    _win, commands, canvas = _build_host()
    node = _TextNode()
    canvas.addItem(node)

    commands.cmd_mirror_node(node)
    first = commands._static_docks[node.get_uuid_string()]
    commands.cmd_mirror_node(node)

    assert commands._static_docks[node.get_uuid_string()] is first


def test_a_deleted_static_dock_is_forgotten(qapp):
    """``destroyed`` drops it; a later mirror of any node still works."""
    _win, commands, canvas = _build_host()
    node, other = _TextNode(), _TextNode("Other")
    canvas.addItem(node)
    canvas.addItem(other)
    commands.cmd_mirror_node(node)
    node_id = node.get_uuid_string()

    shiboken6.delete(commands._static_docks[node_id])

    assert node_id not in commands._static_docks
    commands.cmd_mirror_node(other)       # _next_dock_title walks the rest
    assert other.get_uuid_string() in commands._static_docks


def test_an_unbound_static_dock_is_rebuilt_with_a_warning(qapp, caplog):
    _win, commands, canvas = _build_host()
    node = _TextNode()
    canvas.addItem(node)
    commands.cmd_mirror_node(node)
    node_id = node.get_uuid_string()
    stale = commands._static_docks[node_id]
    stale.panel.unbind()

    with caplog.at_level(logging.WARNING):
        commands.cmd_mirror_node(node)

    fresh = commands._static_docks[node_id]
    assert fresh is not stale
    assert fresh.panel._node is node
    assert fresh.panel._mirrors
    assert any("no longer bound" in r.getMessage() for r in caplog.records)


def test_a_static_dock_without_mirrors_is_rebuilt(qapp, caplog):
    """The report's "empty static dock": bindings, but nothing mirrored."""
    _win, commands, canvas = _build_host()
    node = _TextNode()
    canvas.addItem(node)
    commands.cmd_mirror_node(node)
    node_id = node.get_uuid_string()
    stale = commands._static_docks[node_id]
    stale.panel._mirrors.clear()

    with caplog.at_level(logging.WARNING):
        commands.cmd_mirror_node(node)

    assert commands._static_docks[node_id] is not stale
    assert any("mirrors none" in r.getMessage() for r in caplog.records)


def test_a_node_without_bindings_keeps_its_empty_dock(qapp, caplog):
    """No bindings means nothing to mirror -- empty is healthy there."""
    _win, commands, canvas = _build_host()
    node = Node("Plain")
    canvas.addItem(node)
    commands.cmd_mirror_node(node)
    first = commands._static_docks[node.get_uuid_string()]

    with caplog.at_level(logging.WARNING):
        commands.cmd_mirror_node(node)

    assert commands._static_docks[node.get_uuid_string()] is first
    assert not any("rebuilding" in r.getMessage() for r in caplog.records)


# ======================================================================
# The placeholder
# ======================================================================

def test_the_parked_placeholder_belongs_to_the_panel(qapp):
    """Parked on nothing it was Python's alone, free to die first.

    At shutdown the panel's attributes went before the panel, taking the
    placeholder with them; the node's death then ran teardown into a
    dead QLabel.
    """
    node = _TextNode()
    dock = NodeDockAdapter.create_static("P", node)
    panel = dock.panel

    assert panel._placeholder.isHidden()
    assert panel._placeholder.parent() is panel
    assert not shiboken6.ownedByPython(panel._placeholder)

    panel.unbind()                        # teardown re-seats it in the body
    assert panel._placeholder.parent() is panel._body
    assert not shiboken6.ownedByPython(panel._placeholder)
