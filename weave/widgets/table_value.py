# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

TableValueWidget — rows of values under named columns.
======================================================

The Qt renderer of the declared ``table`` control kind
(:class:`weave.spec.fields.Table`) and of ``Display(format="table")``.

The value is a list of rows, each a list with one value per column.
An edited cell keeps the type the cell had (an int stays an int when
the text parses as one; otherwise it becomes text). As a display
(``editable=False``) it also takes ``{"columns": [...], "rows": [...]}``,
whose columns replace the declared ones.
"""
from __future__ import annotations

from typing import Any, List, Optional, Sequence

from PySide6.QtCore import QObject, Qt
from PySide6.QtWidgets import QAbstractItemView, QTableWidget, QTableWidgetItem, QVBoxLayout, QWidget

from weave.panel.mirror_contracts import MirrorContract
from weave.widgets.composite_value import CompositeValueWidget

__all__ = ["TableValueWidget", "table_parts", "parse_like"]

_VALUE = Qt.ItemDataRole.UserRole


def table_parts(value: Any, columns: Sequence[str]) -> tuple[list[str], list[list[Any]]]:
    """``(columns, rows)`` of a table value: bare rows under *columns*, or
    a ``{"columns", "rows"}`` dict whose columns win."""
    if isinstance(value, dict):
        cols = [str(c) for c in (value.get("columns") or columns)]
        rows = value.get("rows") or []
    else:
        cols, rows = [str(c) for c in columns], value or []
    rows = [list(r) if isinstance(r, (list, tuple)) else [r] for r in rows]
    return cols, rows


def parse_like(old: Any, text: str) -> Any:
    """*text* as a value of *old*'s type, if it parses as one (else text)."""
    if isinstance(old, bool):
        low = text.strip().lower()
        if low in ("true", "1", "yes", "on"):
            return True
        if low in ("false", "0", "no", "off", ""):
            return False
        return text
    if isinstance(old, int):
        try:
            return int(text.strip())
        except ValueError:
            return text
    if isinstance(old, float):
        try:
            return float(text.strip())
        except ValueError:
            return text
    return text


def _shown(value: Any) -> str:
    if value is None:
        return ""
    if isinstance(value, bool):
        return "true" if value else "false"
    return str(value)


class TableValueWidget(CompositeValueWidget):
    """A ``QTableWidget`` whose value is its rows."""

    def __init__(self, parent: Optional[QWidget] = None, columns: Sequence[str] = (),
                 editable: bool = True) -> None:
        super().__init__(parent)
        self._columns = [str(c) for c in columns]
        self._editable = bool(editable)
        self._rows: List[List[Any]] = []
        layout = QVBoxLayout(self)
        layout.setContentsMargins(0, 0, 0, 0)
        self.table = QTableWidget(0, len(self._columns))
        self.table.setHorizontalHeaderLabels(self._columns)
        self.table.setMinimumHeight(150)
        if not self._editable:
            self.table.setEditTriggers(QAbstractItemView.EditTrigger.NoEditTriggers)
        layout.addWidget(self.table)
        self.table.itemChanged.connect(self._on_item_changed)

    def _on_item_changed(self, item: QTableWidgetItem) -> None:
        r, c = item.row(), item.column()
        if r < len(self._rows) and c < len(self._rows[r]):
            self._rows[r][c] = parse_like(self._rows[r][c], item.text())
        self._notify_value_changed()

    # ── CompositeValueWidget hooks ─────────────────────────────────

    def _read(self) -> Any:
        return [list(r) for r in self._rows]

    def _write(self, value: Any) -> None:
        cols, rows = table_parts(value, self._columns)
        width = max([len(cols)] + [len(r) for r in rows])
        self._rows = [r + [None] * (width - len(r)) for r in rows]
        self.table.setColumnCount(width)
        self.table.setHorizontalHeaderLabels(cols + [""] * (width - len(cols)))
        self.table.setRowCount(len(self._rows))
        for r, row in enumerate(self._rows):
            for c, cell in enumerate(row):
                self.table.setItem(r, c, QTableWidgetItem(_shown(cell)))

    def _values_equal(self, current: Any, value: Any) -> bool:
        # A display's dict value may change its columns with the same rows.
        return not isinstance(value, dict) and super()._values_equal(current, value)

    def _internal_signal_sources(self) -> List[QObject]:
        return [self.table]

    def columns(self) -> List[str]:
        """The headers shown now."""
        return [self.table.horizontalHeaderItem(c).text() if self.table.horizontalHeaderItem(c) else ""
                for c in range(self.table.columnCount())]

    def editable(self) -> bool:
        return self._editable

    __mirror__ = MirrorContract(
        clone=lambda src, _b: TableValueWidget(columns=src._columns, editable=src.editable()),
        default_datatype="list",
        suppress_on_write=True,
    )
