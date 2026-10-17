# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

Tables edited in place, through item delegates.

**Mirrors** (any bound item view).  A panel shows a node's table on the
same model, but its clone used to copy only selection and sorting flags:

* edit triggers fell back to Qt's default (any key press edits), so a
  node table that is read-only (``NoEditTriggers``) or edits on
  double-click only was editable by typing in the panel;
* item delegates were not copied, so a cell the node edits through a
  combo box or a bounded spin box took free text in the panel -- written
  into the shared model unvalidated;
* column sizes and hidden columns were lost.

Now every mirror gets its own copy of each delegate (Qt warns against
sharing one between views) or, when a delegate cannot be copied, a
read-only stand-in plus a warning.

**Value** (``weave.widgets.editable_table.EditableTableView``).  A cell
edit changes only the model, so a bare view's edits were not undoable,
triggered no compute and were not saved.  The editable view's rows are
its port value, one ``value_changed`` per event-loop turn.
"""
from __future__ import annotations

import logging

import pytest

pytest.importorskip("PySide6.QtWidgets", reason="Qt required")

from PySide6.QtCore import QDeadlineTimer, QEventLoop, Qt  # noqa: E402
from PySide6.QtWidgets import (  # noqa: E402
    QAbstractItemView, QApplication, QFormLayout, QStyledItemDelegate,
    QTableWidget, QTableWidgetItem,
)

from weave.canvas import Canvas  # noqa: E402
from weave.dockadapter import NodeDockAdapter  # noqa: E402
from weave.node.base import ActiveNode  # noqa: E402
from weave.panel import mirror_contracts  # noqa: E402
from weave.widgetcore import PortRole, WidgetCore  # noqa: E402
from weave.widgets.editable_table import (  # noqa: E402
    ChoiceDelegate, EditableTableView, NumberDelegate,
)

_EDIT = Qt.ItemDataRole.EditRole


@pytest.fixture(scope="module")
def qapp() -> QApplication:
    return QApplication.instance() or QApplication([])


def _settle(ms=60):
    app = QApplication.instance()
    deadline = QDeadlineTimer(ms)
    while not deadline.hasExpired():
        app.processEvents(QEventLoop.ProcessEventsFlag.AllEvents, 10)


class _TableNode(ActiveNode):  # noqa: WV101 -- a test fixture, not a library node
    node_class = "Test"
    node_subclass = "Test"
    node_name = "Table Node"
    computes = 0

    def __init__(self, table, **kw):
        super().__init__(title="Table Node", **kw)
        form = QFormLayout()
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)
        self.table = table
        form.addRow(table)
        self._widget_core.register_widget(
            "table", table, role=PortRole.INTERNAL, datatype="list",
            add_to_layout=False)
        self.set_content_widget(self._widget_core)

    def compute(self, inputs):
        _TableNode.computes += 1
        return {}


_made: list = []


@pytest.fixture(autouse=True)
def _cleanup(qapp):
    yield
    from PySide6.QtCore import QCoreApplication, QEvent
    while _made:
        obj = _made.pop()
        obj.deleteLater()
        QCoreApplication.sendPostedEvents(None, QEvent.Type.DeferredDelete)


def _mirror_of(node):
    dock = NodeDockAdapter.create_static("P", node)
    _made.append(node)
    _made.append(dock)
    return dock.panel._mirrors["table"]


def _table_widget():
    t = QTableWidget(2, 2)
    for r in range(2):
        for c in range(2):
            t.setItem(r, c, QTableWidgetItem(f"{r}{c}"))
    return t


class _ArgDelegate(QStyledItemDelegate):
    """A delegate with a required constructor argument and no clone_for."""

    def __init__(self, choices, parent=None):
        super().__init__(parent)
        self.choices = choices


class _PlainDelegate(QStyledItemDelegate):
    """Constructible without arguments; configured through attributes."""

    def __init__(self, parent=None):
        super().__init__(parent)
        self.limit = 0


# ======================================================================
# Mirrors edit as their source does
# ======================================================================

def test_a_read_only_table_stays_read_only_in_the_panel(qapp):
    t = _table_widget()
    t.setEditTriggers(QAbstractItemView.EditTrigger.NoEditTriggers)
    mirror = _mirror_of(_TableNode(t))
    assert mirror.model() is t.model()
    assert mirror.editTriggers() == QAbstractItemView.EditTrigger.NoEditTriggers


def test_delegates_are_copied_one_per_view(qapp):
    t = _table_widget()
    t.setItemDelegateForColumn(1, ChoiceDelegate(["low", "high"], t))
    plain = _PlainDelegate(t)
    plain.limit = 7
    t.setItemDelegateForRow(0, plain)
    mirror = _mirror_of(_TableNode(t))

    column = mirror.itemDelegateForColumn(1)
    assert isinstance(column, ChoiceDelegate) and column is not t.itemDelegateForColumn(1)
    assert column.choices == ["low", "high"] and column.parent() is mirror
    row = mirror.itemDelegateForRow(0)
    assert isinstance(row, _PlainDelegate) and row is not plain and row.limit == 7


def test_an_uncopyable_delegate_leaves_its_cells_read_only(qapp, caplog):
    t = _table_widget()
    t.setItemDelegateForColumn(0, _ArgDelegate(["a"], t))
    mirror_contracts._UNCLONABLE_REPORTED.discard(_ArgDelegate)
    with caplog.at_level(logging.WARNING, logger="MirrorContract"):
        mirror = _mirror_of(_TableNode(t))
    stand_in = mirror.itemDelegateForColumn(0)
    assert isinstance(stand_in, mirror_contracts._ReadOnlyDelegate)
    assert stand_in.createEditor(mirror.viewport(), None, mirror.model().index(0, 0)) is None
    assert any("_ArgDelegate" in r.getMessage() and "read-only" in r.getMessage()
               for r in caplog.records)


def test_column_layout_reaches_the_panel(qapp):
    t = _table_widget()
    t.setColumnWidth(0, 37)
    t.setColumnHidden(1, True)
    t.verticalHeader().hide()
    mirror = _mirror_of(_TableNode(t))
    assert mirror.columnWidth(0) == 37
    assert mirror.isColumnHidden(1)
    assert mirror.verticalHeader().isHidden()


# ======================================================================
# EditableTableView: cell edits are port values
# ======================================================================

def _rig():
    table = EditableTableView(["n", "level"], [[1, "low"], [2, "high"]])
    table.setItemDelegateForColumn(0, NumberDelegate(0, 10, decimals=0, parent=table))
    table.setItemDelegateForColumn(1, ChoiceDelegate(["low", "high"], table))
    node = _TableNode(table)
    canvas = Canvas()
    canvas.add_node(node, (0, 0))
    manager = canvas.undo_manager
    _settle(120)
    manager.clear()
    manager._wire_node(node)
    _settle()
    return canvas, node, manager


def _commit(manager):
    _settle()
    manager._force_close_macro()
    manager._close_merge_window()
    _settle()


def test_the_rows_are_the_value(qapp):
    _canvas, node, manager = _rig()
    wc = node._widget_core
    assert wc.get_port_value("table") == [[1, "low"], [2, "high"]]
    wc.apply_port_value("table", [[3, "high"]])                 # load / undo path
    assert node.table.rows() == [[3, "high"]]
    wc.apply_port_value("table", [[3, "high"], [4, "low"], [5, "low"]])
    assert node.table.model().rowCount() == 3
    manager.clear()


def test_a_cell_edit_is_one_undoable_entry(qapp):
    _canvas, node, manager = _rig()
    model = node.table.model()
    before = _TableNode.computes
    model.setData(model.index(0, 1), "high", _EDIT)           # a delegate's commit
    _commit(manager)
    assert node._widget_core.get_port_value("table") == [[1, "high"], [2, "high"]]
    assert len(manager._undo_stack) == 1
    assert _TableNode.computes > before, "an edit recomputes the node"

    manager.undo()
    _settle(120)
    assert node.table.rows() == [[1, "low"], [2, "high"]]
    manager.clear()


def test_a_paste_is_one_entry(qapp):
    _canvas, node, manager = _rig()
    model = node.table.model()
    for r, value in enumerate((7, 8)):
        model.setData(model.index(r, 0), value, _EDIT)
    _commit(manager)
    assert len(manager._undo_stack) == 1
    manager.clear()


def test_an_edit_in_the_panel_reaches_the_node_once(qapp):
    _canvas, node, manager = _rig()
    mirror = _mirror_of(node)
    assert type(mirror).__name__ == "QTableView" and mirror.model() is node.table.model()
    assert isinstance(mirror.itemDelegateForColumn(0), NumberDelegate)
    mirror.model().setData(mirror.model().index(1, 0), 9, _EDIT)
    _commit(manager)
    assert node._widget_core.get_port_value("table")[1][0] == 9
    assert len(manager._undo_stack) == 1
    manager.clear()


def test_number_delegate_bounds_the_editor(qapp):
    view = EditableTableView(["n"], [[5]])
    delegate = NumberDelegate(0, 10, decimals=0, parent=view)
    editor = delegate.createEditor(view.viewport(), None, view.model().index(0, 0))
    assert (editor.minimum(), editor.maximum()) == (0, 10)
    delegate.setEditorData(editor, view.model().index(0, 0))
    editor.setValue(99)                                        # clamped to 10
    delegate.setModelData(editor, view.model(), view.model().index(0, 0))
    assert view.rows() == [[10]]
    view.deleteLater()
