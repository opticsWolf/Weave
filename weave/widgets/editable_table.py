# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

EditableTableView — a table whose cells are a port value.
=========================================================

A bare ``QTableView`` bound to a port has no value: a cell edited through
its delegate changes the *model* and nothing else, so the edit is not
undoable, triggers no compute and is not saved with the node.  This view
makes the table's contents its value:

* **Value** -- the rows, each a list of the cells' ``EditRole`` data
  (``[[1, "low"], [2, "high"]]``), exposed as a USER property; writing a
  value with another row count inserts or removes rows.
* **Change signal** -- ``value_changed``, emitted once per event-loop
  turn after the model changed (an edit committed by a delegate, rows
  added or removed, a paste of many cells), so one user action is one
  undo entry.  Programmatic writes (undo, load) emit nothing.
* **Mirroring** -- a panel shows a plain ``QTableView`` on the *same*
  model: no copy of the data, and an edit made in the panel reaches the
  node through the model, by the same path as one made on the canvas.
  Edit triggers, delegates (one copy per view) and header layout are
  copied by :func:`weave.panel.mirror_contracts.wire_view_setup`.

Delegates define how cells are edited.  :class:`ChoiceDelegate` and
:class:`NumberDelegate` are ready-made; a custom delegate that takes
constructor arguments should define ``clone_for(view)`` so a panel can
get its own copy (see :func:`~weave.panel.mirror_contracts.clone_delegate`).

The value is a full snapshot, and so is each undo entry: meant for
parameter tables (tens to hundreds of rows), not for bulk data -- show
those read-only (``weave.plugins.numpy.widgets.numpy_table``).
"""
from __future__ import annotations

from typing import Any, List, Optional, Sequence

from PySide6.QtCore import QAbstractItemModel, Property, Qt, QTimer, Signal
from PySide6.QtGui import QStandardItemModel
from PySide6.QtWidgets import (QAbstractItemView, QComboBox, QDoubleSpinBox,
                               QSpinBox, QStyledItemDelegate, QTableView, QWidget)

from weave.panel.mirror_contracts import MirrorContract

__all__ = ["EditableTableView", "ChoiceDelegate", "NumberDelegate",
           "read_rows", "write_rows"]

_EDIT = Qt.ItemDataRole.EditRole


def read_rows(model: Optional[QAbstractItemModel]) -> List[List[Any]]:
    """The model's cells as rows of ``EditRole`` data."""
    if model is None:
        return []
    columns = model.columnCount()
    return [[model.data(model.index(r, c), _EDIT) for c in range(columns)]
            for r in range(model.rowCount())]


def write_rows(model: Optional[QAbstractItemModel], rows: Any) -> None:
    """Make the model hold *rows*: rows added or removed at the end, and
    only the cells that differ written (each write is a ``dataChanged``)."""
    if model is None:
        return
    rows = [list(r) for r in (rows or [])]
    have = model.rowCount()
    if len(rows) > have:
        model.insertRows(have, len(rows) - have)
    elif len(rows) < have:
        model.removeRows(len(rows), have - len(rows))
    columns = model.columnCount()
    for r, row in enumerate(rows):
        for c in range(min(columns, len(row))):
            index = model.index(r, c)
            if model.data(index, _EDIT) != row[c]:
                model.setData(index, row[c], _EDIT)


def _clone_mirror(src: "EditableTableView", _binding: Any) -> QTableView:
    view = QTableView()
    view.setSelectionBehavior(src.selectionBehavior())
    view.setSelectionMode(src.selectionMode())
    view.setAlternatingRowColors(src.alternatingRowColors())
    return view


def _write_value(widget: QWidget, value: Any) -> None:
    # A mirror shares the source's model: the source's write shows there.
    if isinstance(widget, EditableTableView):
        widget.set_rows(value)


class EditableTableView(QTableView):
    """A table view whose rows are its value (see the module docstring)."""

    value_changed = Signal(object)

    def __init__(self, headers: Sequence[str] = (), rows: Any = None,
                 parent: Optional[QWidget] = None,
                 model: Optional[QAbstractItemModel] = None) -> None:
        super().__init__(parent)
        self._writing = False
        self._pending = False
        if model is None:
            standard = QStandardItemModel(0, len(headers), self)
            if headers:
                standard.setHorizontalHeaderLabels(list(headers))
            model = standard
        # The model is fixed for the view's life: a panel's selection sync
        # holds on to the selection model of the model it found, so refill
        # this one in place (``set_rows``, or begin/endResetModel) instead
        # of swapping it.
        self.setModel(model)
        for signal in self._model_signals(model):
            signal.connect(self._on_model_changed)
        if rows:
            self.set_rows(rows)             # the initial content is no change
        self.setEditTriggers(QAbstractItemView.EditTrigger.DoubleClicked
                             | QAbstractItemView.EditTrigger.EditKeyPressed
                             | QAbstractItemView.EditTrigger.SelectedClicked)
        self.horizontalHeader().setStretchLastSection(True)

    # ── model watching ──────────────────────────────────────────────

    @staticmethod
    def _model_signals(model: QAbstractItemModel) -> list:
        return [model.dataChanged, model.rowsInserted, model.rowsRemoved,
                model.rowsMoved, model.columnsInserted, model.columnsRemoved,
                model.modelReset, model.layoutChanged]

    def _on_model_changed(self, *_args: Any) -> None:
        if self._writing or self._pending:
            return
        self._pending = True
        QTimer.singleShot(0, self, self._emit_value)

    def _emit_value(self) -> None:
        self._pending = False
        self.value_changed.emit(self.rows())

    # ── value ───────────────────────────────────────────────────────

    def rows(self) -> List[List[Any]]:
        return read_rows(self.model())

    def set_rows(self, rows: Any) -> None:
        """Write *rows* without emitting ``value_changed``."""
        self._writing = True
        try:
            write_rows(self.model(), rows)
        finally:
            self._writing = False

    value = Property(object, rows, set_rows, notify=value_changed, user=True)

    __mirror__ = MirrorContract(
        clone=_clone_mirror,
        read_value=lambda w: read_rows(w.model()),
        write_value=_write_value,
        value_signal="value_changed",
        shared_model=True,
        sync_selection=True,
        view_state_sync=("horizontalScrollBar", "verticalScrollBar", "headerDataChanged"),
        default_datatype="list",
    )


# ══════════════════════════════════════════════════════════════════════
# Ready-made delegates (each copyable for a panel through clone_for)
# ══════════════════════════════════════════════════════════════════════

class ChoiceDelegate(QStyledItemDelegate):
    """Edit a cell by picking one of *choices* from a combo box."""

    def __init__(self, choices: Sequence[Any], parent: Optional[QWidget] = None) -> None:
        super().__init__(parent)
        self.choices = list(choices)

    def clone_for(self, view: QAbstractItemView) -> "ChoiceDelegate":
        return ChoiceDelegate(self.choices, view)

    def createEditor(self, parent, option, index):  # noqa: N802 -- Qt override
        combo = QComboBox(parent)
        for choice in self.choices:
            combo.addItem(str(choice), choice)
        return combo

    def setEditorData(self, editor, index):  # noqa: N802 -- Qt override
        current = index.data(_EDIT)
        position = editor.findData(current)
        editor.setCurrentIndex(position if position >= 0 else 0)

    def setModelData(self, editor, model, index):  # noqa: N802 -- Qt override
        model.setData(index, editor.currentData(), _EDIT)


class NumberDelegate(QStyledItemDelegate):
    """Edit a cell with a bounded spin box (``decimals=0``: integers)."""

    def __init__(self, minimum: float = -1e9, maximum: float = 1e9,
                 decimals: int = 3, step: float = 1.0,
                 parent: Optional[QWidget] = None) -> None:
        super().__init__(parent)
        self.minimum, self.maximum = minimum, maximum
        self.decimals, self.step = decimals, step

    def clone_for(self, view: QAbstractItemView) -> "NumberDelegate":
        return NumberDelegate(self.minimum, self.maximum, self.decimals, self.step, view)

    def createEditor(self, parent, option, index):  # noqa: N802 -- Qt override
        if self.decimals == 0:
            box: Any = QSpinBox(parent)
            box.setRange(int(self.minimum), int(self.maximum))
            box.setSingleStep(max(1, int(self.step)))
        else:
            box = QDoubleSpinBox(parent)
            box.setRange(self.minimum, self.maximum)
            box.setDecimals(self.decimals)
            box.setSingleStep(self.step)
        return box

    def setEditorData(self, editor, index):  # noqa: N802 -- Qt override
        value = index.data(_EDIT)
        try:
            editor.setValue(int(value) if self.decimals == 0 else float(value))
        except (TypeError, ValueError):
            editor.setValue(editor.minimum() if editor.minimum() > 0 else 0)

    def setModelData(self, editor, model, index):  # noqa: N802 -- Qt override
        editor.interpretText()
        model.setData(index, editor.value(), _EDIT)
