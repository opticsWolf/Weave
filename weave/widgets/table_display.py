# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

TableDisplayWidget — a read-only, virtual table.
================================================

The Qt renderer of ``Display(format="table")``. Its value is what the node
displayed: rows, a ``{"columns", "rows"}`` dict, or the data itself (an
array). It keeps that value as given and reads it through a
:class:`~weave.widgets.table_source.TableSource`: the view asks for the
cells it is about to paint, so a million-row array costs what is on
screen, not one item per cell. (The editable ``table`` control is
:class:`~weave.widgets.table_value.TableValueWidget`.)
"""
from __future__ import annotations

from typing import Any, List, Optional, Sequence

from PySide6.QtCore import QAbstractTableModel, QModelIndex, QObject, Qt
from PySide6.QtWidgets import QAbstractItemView, QTableView, QVBoxLayout, QWidget

from weave.panel.mirror_contracts import MirrorContract
from weave.widgets.composite_value import CompositeValueWidget
from weave.widgets.table_source import RowsSource, TableSource, table_source

__all__ = ["TableDisplayWidget", "TableSourceModel"]


class TableSourceModel(QAbstractTableModel):
    """A Qt table model over a :class:`TableSource`: cells are formatted
    when the view asks for them."""

    def __init__(self, parent: Optional[QObject] = None) -> None:
        super().__init__(parent)
        self._source: TableSource = RowsSource([], [])
        self._headers: List[str] = []

    def source(self) -> TableSource:
        return self._source

    def set_source(self, source: TableSource) -> None:
        self.beginResetModel()
        self._source = source
        self._headers = []
        self.endResetModel()

    def rowCount(self, parent: QModelIndex = QModelIndex()) -> int:  # noqa: B008 - Qt's signature
        return 0 if parent.isValid() else self._source.rows

    def columnCount(self, parent: QModelIndex = QModelIndex()) -> int:  # noqa: B008
        return 0 if parent.isValid() else self._source.cols

    def data(self, index: QModelIndex, role: int = Qt.ItemDataRole.DisplayRole) -> Any:
        if role == Qt.ItemDataRole.DisplayRole and index.isValid():
            return self._source.cell(index.row(), index.column())
        return None

    def headerData(self, section: int, orientation: Qt.Orientation,
                   role: int = Qt.ItemDataRole.DisplayRole) -> Any:
        if role != Qt.ItemDataRole.DisplayRole:
            return None
        if orientation == Qt.Orientation.Horizontal:
            if not self._headers:
                self._headers = self._source.columns()
            return self._headers[section] if section < len(self._headers) else ""
        return str(section)

    def flags(self, index: QModelIndex) -> Qt.ItemFlag:
        return Qt.ItemFlag.ItemIsEnabled | Qt.ItemFlag.ItemIsSelectable


class TableDisplayWidget(CompositeValueWidget):
    """A ``QTableView`` over the displayed value; never editable."""

    def __init__(self, parent: Optional[QWidget] = None, columns: Sequence[str] = ()) -> None:
        super().__init__(parent)
        self._columns = [str(c) for c in columns]
        self._value: Any = []
        layout = QVBoxLayout(self)
        layout.setContentsMargins(0, 0, 0, 0)
        self.model = TableSourceModel(self)
        self.table = QTableView()
        self.table.setModel(self.model)
        self.table.setEditTriggers(QAbstractItemView.EditTrigger.NoEditTriggers)
        self.table.setMinimumHeight(150)
        self.table.verticalHeader().setDefaultSectionSize(
            self.table.verticalHeader().minimumSectionSize() + 6)
        layout.addWidget(self.table)

    # ── CompositeValueWidget hooks ─────────────────────────────────

    def _read(self) -> Any:
        return self._value

    def _write(self, value: Any) -> None:
        self._value = value
        self.model.set_source(table_source(value, self._columns))

    def _values_equal(self, current: Any, value: Any) -> bool:
        # A new display is drawn again; comparing two arrays (or a dict
        # holding one) cell by cell would cost what the view saves.
        return current is value

    def _internal_signal_sources(self) -> List[QObject]:
        return [self.table]

    def source(self) -> TableSource:
        return self.model.source()

    def columns(self) -> List[str]:
        """The headers shown now."""
        return self.model.source().columns()

    def editable(self) -> bool:
        return False

    __mirror__ = MirrorContract(
        clone=lambda src, _b: TableDisplayWidget(columns=src._columns),
        default_datatype="list",
        suppress_on_write=True,
    )
