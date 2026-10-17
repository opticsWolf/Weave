# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

An open panel follows its node's shape, in the node's order.

A widget registered after the panel opened used to be appended at the
panel's end, and captions, headings and separators that came with it
were never mirrored at all, so a reshaped node (a slicer meeting data,
an n-port node changing its count) showed a scrambled panel until it was
reopened.  ``weave/panel/mirror_reconcile.py`` re-syncs in one coalesced
pass per event-loop turn, reusing every mirror that still stands for
something.
"""
from __future__ import annotations

import pytest

pytest.importorskip("PySide6.QtWidgets", reason="Qt required")

from PySide6.QtWidgets import (  # noqa: E402
    QApplication, QFormLayout, QFrame, QGroupBox, QHBoxLayout, QLabel,
    QLineEdit, QSplitter, QVBoxLayout, QWidget,
)

from weave.dockadapter import NodeDockAdapter  # noqa: E402
from weave.node.base import ActiveNode  # noqa: E402
from weave.panel import mirror_reconcile  # noqa: E402
from weave.widgetcore import PortRole, WidgetCore  # noqa: E402


@pytest.fixture(scope="module")
def qapp() -> QApplication:
    return QApplication.instance() or QApplication([])


def _pump(ms: int = 20) -> None:
    from PySide6.QtCore import QEventLoop, QTimer
    loop = QEventLoop()
    QTimer.singleShot(ms, loop.quit)
    loop.exec()


class _FormNode(ActiveNode):  # noqa: WV101 -- a test fixture, not a library node
    node_class = "Test"
    node_subclass = "Test"
    node_name = "Form Node"

    def __init__(self, build, **kw):
        super().__init__(title="Probe", **kw)
        self.form = QFormLayout()
        self._widget_core = WidgetCore(layout=self.form)
        self._widget_core.set_node(self)
        build(self._widget_core, self.form)
        self.set_content_widget(self._widget_core)

    def compute(self, inputs):
        return {}


def _bind(wc, port, widget):
    wc.register_widget(port, widget, role=PortRole.INPUT,
                       datatype="str", add_to_layout=False)


def _separator() -> QFrame:
    line = QFrame()
    line.setFrameShape(QFrame.Shape.HLine)
    return line


def _describe(layout: QFormLayout, panel) -> list:
    """Each panel row as ``caption:port``, ``sep`` or ``label=<text>``."""
    port_of = {id(m): p for p, m in panel._mirrors.items()}
    out = []
    for row in range(layout.rowCount()):
        span = layout.itemAt(row, QFormLayout.ItemRole.SpanningRole)
        field = span or layout.itemAt(row, QFormLayout.ItemRole.FieldRole)
        w = field.widget()
        if id(w) in port_of:
            label = layout.itemAt(row, QFormLayout.ItemRole.LabelRole)
            caption = label.widget().text() if label is not None else ""
            out.append(f"{caption}{port_of[id(w)]}")
        elif isinstance(w, QLabel):
            out.append(f"label={w.text()}")
        elif isinstance(w, QFrame) and w.frameShape() == QFrame.Shape.HLine:
            out.append("sep")
        else:
            out.append(type(w).__name__)
    return out


_made: list = []


@pytest.fixture(autouse=True)
def _cleanup(qapp):
    """Delete each dock before its node, so no linked-node-lost close runs
    on a half-destroyed unmanaged dock at garbage collection."""
    yield
    from PySide6.QtCore import QCoreApplication, QEvent
    while _made:
        node, dock = _made.pop()
        dock.deleteLater()
        QCoreApplication.sendPostedEvents(None, QEvent.Type.DeferredDelete)
        node.deleteLater()
        QCoreApplication.sendPostedEvents(None, QEvent.Type.DeferredDelete)


def _panel(build):
    node = _FormNode(build)
    dock = NodeDockAdapter.create_static("P", node)
    _made.append((node, dock))
    return node, dock.panel, dock


def _base(wc, form):
    a, b = QLineEdit("a"), QLineEdit("b")
    form.addRow(QLabel("Heading"))
    form.addRow("A:", a)
    form.addRow(_separator())
    form.addRow("B:", b)
    _bind(wc, "a", a)
    _bind(wc, "b", b)


# ======================================================================
# Order after late registration
# ======================================================================

def test_a_late_row_lands_where_the_node_has_it(qapp):
    node, panel, _dock = _panel(_base)
    body = panel._body.layout()
    assert _describe(body, panel) == ["label=Heading", "A:a", "sep", "B:b"]
    mirror_a = panel._mirrors["a"]

    # The node grows a captioned row and a separator *between* a and b.
    mid = QLineEdit("mid")
    node.form.insertRow(2, "Mid:", mid)
    node.form.insertRow(3, _separator())
    _bind(node._widget_core, "mid", mid)
    _pump()

    assert _describe(panel._body.layout(), panel) == \
        ["label=Heading", "A:a", "Mid:mid", "sep", "sep", "B:b"]
    assert panel._mirrors["a"] is mirror_a, "existing mirrors are reused"


def test_an_unregistered_row_and_its_decorations_go(qapp):
    node, panel, _dock = _panel(_base)
    wc = node._widget_core
    b = wc.get_binding("b").widget
    wc.unregister_widget("b")
    node.form.removeRow(3)          # "B:" row
    node.form.removeRow(2)          # separator
    wc.notify_structure_changed()
    _pump()
    assert "b" not in panel._mirrors
    assert "b" not in panel._mirror_labels
    assert _describe(panel._body.layout(), panel) == ["label=Heading", "A:a"]
    del b


def test_a_reorder_without_registration_follows_structure_changed(qapp):
    node, panel, _dock = _panel(_base)
    mirror_b = panel._mirrors["b"]
    # Move "B:" above the heading: no (un)registration, only a signal.
    row = node.form.takeRow(3)
    node.form.insertRow(0, row.labelItem.widget(), row.fieldItem.widget())
    node._widget_core.notify_structure_changed()
    _pump()
    assert _describe(panel._body.layout(), panel) == ["B:b", "label=Heading", "A:a", "sep"]
    assert panel._mirrors["b"] is mirror_b


def test_a_burst_is_one_pass(qapp, monkeypatch):
    node, panel, _dock = _panel(_base)
    runs = []
    real = mirror_reconcile.MirrorReconciler.run
    monkeypatch.setattr(mirror_reconcile.MirrorReconciler, "run",
                        lambda self: (runs.append(1), real(self)))
    for i in range(5):
        edit = QLineEdit(str(i))
        node.form.addRow(f"N{i}:", edit)
        _bind(node._widget_core, f"n{i}", edit)
    node._widget_core.notify_structure_changed()
    _pump()
    assert len(runs) == 1
    assert _describe(panel._body.layout(), panel)[-5:] == [f"N{i}:n{i}" for i in range(5)]


def test_an_unchanged_pass_moves_nothing(qapp):
    _node, panel, _dock = _panel(_base)
    body = panel._body.layout()
    before = [body.itemAt(i).widget() for i in range(body.count())]
    panel._run_mirror_reconcile()
    assert panel._body.layout() is body
    assert [body.itemAt(i).widget() for i in range(body.count())] == before


def test_no_window_flashes(qapp):
    """New mirrors never become (visible) top-level windows on the way."""
    node, panel, dock = _panel(_base)
    dock.show()
    before = {id(w) for w in qapp.topLevelWidgets() if w.isVisible()}
    for i in range(3):
        edit = QLineEdit(str(i))
        node.form.insertRow(1, f"N{i}:", edit)
        _bind(node._widget_core, f"n{i}", edit)
    node.form.insertRow(0, _separator())
    node._widget_core.notify_structure_changed()
    _pump()
    after = {id(w) for w in qapp.topLevelWidgets() if w.isVisible()}
    assert after <= before
    assert all(m.window() is dock.window() for m in panel._mirrors.values())
    dock.hide()


# ======================================================================
# Containers
# ======================================================================

def test_a_splitter_with_bound_panes_is_mirrored(qapp):
    def build(wc, form):
        splitter = QSplitter()
        left, right = QLineEdit("L"), QLineEdit("R")
        splitter.addWidget(left)
        splitter.addWidget(QLabel("middle"))
        splitter.addWidget(right)
        form.addRow(splitter)
        _bind(wc, "left", left)
        _bind(wc, "right", right)

    node, panel, _dock = _panel(build)
    body = panel._body.layout()
    clone = body.itemAt(0, QFormLayout.ItemRole.SpanningRole).widget()
    assert isinstance(clone, QSplitter)
    assert [clone.widget(i) for i in (0, 2)] == [panel._mirrors["left"], panel._mirrors["right"]]
    assert isinstance(clone.widget(1), QLabel) and clone.widget(1).text() == "middle"

    # Edits on a mirrored pane reach the node.
    panel._mirrors["right"].setText("changed")
    panel._mirrors["right"].editingFinished.emit()
    _pump()
    assert node._widget_core.get_port_value("right") == "changed"


def test_group_boxes_and_nested_layouts_keep_their_shape(qapp):
    def build(wc, form):
        box = QGroupBox("Options")
        inner = QVBoxLayout(box)
        x = QLineEdit("x")
        inner.addWidget(x)
        row = QHBoxLayout()
        y, z = QLineEdit("y"), QLineEdit("z")
        row.addWidget(y)
        row.addWidget(z)
        form.addRow(box)
        form.addRow("Pair:", row)
        for name, w in (("x", x), ("y", y), ("z", z)):
            _bind(wc, name, w)

    _node, panel, _dock = _panel(build)
    body = panel._body.layout()
    box = body.itemAt(0, QFormLayout.ItemRole.SpanningRole).widget()
    assert isinstance(box, QGroupBox) and box.title() == "Options"
    assert box.isAncestorOf(panel._mirrors["x"])
    holder = body.itemAt(1, QFormLayout.ItemRole.FieldRole).widget()
    assert body.itemAt(1, QFormLayout.ItemRole.LabelRole).widget().text() == "Pair:"
    assert isinstance(holder.layout(), QHBoxLayout)
    assert [holder.layout().itemAt(i).widget() for i in range(2)] == \
        [panel._mirrors["y"], panel._mirrors["z"]]


def test_a_widget_moving_between_levels_stays_visible(qapp):
    def build(wc, form):
        holder = QWidget()
        inner = QVBoxLayout(holder)
        a = QLineEdit("a")
        inner.addWidget(a)
        form.addRow(holder)
        _bind(wc, "a", a)

    node, panel, _dock = _panel(build)
    mirror = panel._mirrors["a"]
    a = node._widget_core.get_binding("a").widget
    # Move "a" out of its container to the root form.
    a.parentWidget().layout().removeWidget(a)
    node.form.insertRow(0, "A:", a)
    node._widget_core.notify_structure_changed()
    _pump()
    body = panel._body.layout()
    assert body.itemAt(0, QFormLayout.ItemRole.FieldRole).widget() is mirror
    assert not mirror.isHidden()
