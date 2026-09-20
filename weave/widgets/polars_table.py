# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

Polars table view
=================

A read-only table view over a Polars DataFrame, built on the same
structure as the engine's numpy ``NumpyTableWidget``: a
``QAbstractTableModel`` adapts the frame for a ``QTableView``, the
widget is a ``CompositeValueWidget`` whose logical value is a
``pl.DataFrame`` (or ``None``), and the mirror contract shares the
model so dock clones show the same data zero-copy.

The model stays lazy: rows and columns map onto the frame's shape and
cell values are read on demand (``df.item``) — a large frame renders
without being materialized into Python objects upfront. ``set_value``
bypasses the base class's array-equality check (the numpy widget's
pattern) — DataFrames don't survive ``current == value`` dedup.
"""
from __future__ import annotations

from typing import Any, List, Optional

import polars as pl
from PySide6.QtCore import (
    QAbstractTableModel, QModelIndex, QObject, Qt,
)
from PySide6.QtWidgets import (
    QAbstractItemView, QHBoxLayout, QHeaderView, QLabel, QTableView,
    QVBoxLayout, QWidget,
)

from weave.logger import get_logger
from weave.panel import MirrorContract
from weave.widgets.composite_value import CompositeValueWidget

log = get_logger("PolarsTable")

# Module-level sentinel (B008): the model default index.
_INVALID_INDEX: QModelIndex = QModelIndex()

_NULL_TEXT: str = "null"


class PolarsTableModel(QAbstractTableModel):
    """A Polars DataFrame as a lazy table model (read-only).

    ``set_data`` normalizes the incoming value: a ``pl.DataFrame`` is
    adopted as-is, 1-D/2-D ndarrays and row sequences convert natively,
    bare strings/bytes refuse (polars would read them as a column of
    characters — never a table), anything else clears the view.
    """

    def __init__(self, parent: Optional[QObject] = None) -> None:
        super().__init__(parent)
        self._df: Optional[pl.DataFrame] = None

    def rowCount(self, parent: QModelIndex = _INVALID_INDEX) -> int:  # noqa: N802
        return 0 if parent.isValid() or self._df is None else self._df.height

    def columnCount(self, parent: QModelIndex = _INVALID_INDEX) -> int:  # noqa: N802
        return 0 if parent.isValid() or self._df is None else self._df.width

    def headerData(self, section: int, orientation: Qt.Orientation,  # noqa: N802
                   role: int = Qt.ItemDataRole.DisplayRole) -> Any:
        if role != Qt.ItemDataRole.DisplayRole:
            return None
        if orientation == Qt.Orientation.Horizontal \
                and self._df is not None and 0 <= section < self._df.width:
            return self._df.columns[section]
        if orientation == Qt.Orientation.Vertical:
            return str(section)
        return None

    def flags(self, index: QModelIndex) -> Qt.ItemFlag:
        return (Qt.ItemFlag.ItemIsEnabled | Qt.ItemFlag.ItemIsSelectable)

    def data(self, index: QModelIndex,
             role: int = Qt.ItemDataRole.DisplayRole) -> Any:
        if not index.isValid() or role != Qt.ItemDataRole.DisplayRole \
                or self._df is None:
            return None
        row, col = index.row(), index.column()
        if not (0 <= row < self._df.height and 0 <= col < self._df.width):
            return None
        try:
            value = self._df.item(row, col)
        except Exception as exc:  # noqa: BLE001 — a bad cell stays a cell
            log.warning(f"cell read failed ({row}, {col}): {exc}")
            return _NULL_TEXT
        if value is None:
            return _NULL_TEXT
        return str(value)

    def set_data(self, value: Any) -> None:
        """Adopt a new frame (or clear); resets the model once."""
        self.beginResetModel()
        self._df = _as_dataframe(value)
        self.endResetModel()

    @property
    def df(self) -> Optional[pl.DataFrame]:
        return self._df


def _as_dataframe(value: Any) -> Optional[pl.DataFrame]:
    """Anything shaped like a table → a DataFrame; junk → ``None``.

    Accepts a ``pl.DataFrame``, 1-D/2-D ndarrays and row sequences —
    the shapes the engine's wire cast delivers (polars converts
    ndarray shapes natively). Bare strings/bytes are refused.
    """
    if value is None:
        return None
    if isinstance(value, pl.DataFrame):
        return value
    if isinstance(value, (str, bytes)):
        # polars reads a bare string as a column of characters —
        # that is never a table (the engine's pass-through rule).
        return None
    try:
        return pl.DataFrame(value)
    except Exception as exc:  # noqa: BLE001 — junk clears, never wedges
        log.warning(f"polars table value refused: {exc}")
        return None


class PolarsTableWidget(CompositeValueWidget):
    """A Polars DataFrame as one logical value (table display).

    Structure mirrors the engine's ``NumpyTableWidget``: the model is
    injected into mirror clones and *shared* (zero-copy sync), the
    shape footer tracks the shared model's resets, and ``set_value``
    bypasses the base class's scalar-equality dedup.
    """

    # Declare MirrorContract for zero-copy sync (V6 Rule 15) —
    # the clone shares the primary widget's model.
    __mirror__ = MirrorContract(
        clone=lambda src, _b: PolarsTableWidget(model=src.model),
        shared_model=True,
    )

    def __init__(self, parent: Optional[QWidget] = None,
                 model: Optional[PolarsTableModel] = None) -> None:
        super().__init__(parent)

        layout = QVBoxLayout(self)
        layout.setContentsMargins(0, 0, 0, 0)
        layout.setSpacing(0)

        self.table_view = QTableView()

        # Use the injected model if it exists, otherwise create a new one
        self.model = model if model is not None else PolarsTableModel(self)
        self.table_view.setModel(self.model)

        # UI Optimizations for better spreadsheet UX
        self.table_view.setEditTriggers(
            QAbstractItemView.EditTrigger.NoEditTriggers)
        self.table_view.setSelectionBehavior(
            QAbstractItemView.SelectionBehavior.SelectRows)
        self.table_view.setSelectionMode(
            QAbstractItemView.SelectionMode.SingleSelection)
        self.table_view.setShowGrid(False)
        self.table_view.setWordWrap(False)
        self.table_view.verticalHeader().setDefaultSectionSize(24)
        self.table_view.horizontalHeader().setStretchLastSection(True)
        self.table_view.horizontalHeader().setSectionResizeMode(
            QHeaderView.ResizeMode.ResizeToContents)
        layout.addWidget(self.table_view)

        bottom = QHBoxLayout()
        bottom.setContentsMargins(0, 0, 0, 0)
        self._label_shape = QLabel("empty")
        self._label_shape.setEnabled(False)
        bottom.addWidget(self._label_shape)
        bottom.addStretch(1)
        layout.addLayout(bottom)

        # The footer and the value-changed signal both track the
        # (possibly shared) model's resets: mirror clones of this widget
        # share the model, so a write on the primary resets it here too
        # and _notify_value_changed re-reads the frame.
        self.model.modelReset.connect(self._on_model_reset)

        # Base dimensions to ensure it renders nicely inside the node canvas
        self.setMinimumHeight(200)
        self.setMinimumWidth(250)

    def _on_model_reset(self) -> None:
        """The shared model changed shape: update the footer and
        propagate through the standard value-change path."""
        self._update_shape_label()
        self._notify_value_changed()

    def _update_shape_label(self) -> None:
        df = self.model.df
        if df is None or df.height == 0:
            self._label_shape.setText("empty")
        else:
            self._label_shape.setText(f"{df.height} rows × {df.width} cols")

    # --- CompositeValueWidget Contract ---

    def _read(self) -> Any:
        return self.model.df

    def _write(self, value: Any) -> None:
        self.model.set_data(value)

    def _internal_signal_sources(self) -> List[QObject]:
        # Empty since the user cannot edit values directly in this
        # read-only viewer.
        return []

    def set_value(self, value: Any) -> None:
        """Bypass the base class scalar equality check which is not
        meaningful for DataFrames (and is slow/fragile on them)."""
        self._suppress_change_emission = True
        try:
            self._write(value)
        finally:
            self._suppress_change_emission = False

        # Re-read after write to ensure value is properly updated
        try:
            new_value = self._read()
        except Exception:
            new_value = value

        self.value_changed.emit(new_value)


__all__ = ["PolarsTableModel", "PolarsTableWidget"]
