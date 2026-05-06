# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis 
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

numpy_table_widget.py
---------------------
Custom composite widget pairing a QTableView with a QAbstractTableModel 
for high-performance NumPy array visualization.
"""

from typing import Any, List, Optional
import numpy as np

from PySide6.QtCore import Qt, QAbstractTableModel, QModelIndex, QObject
from PySide6.QtWidgets import QTableView, QVBoxLayout, QWidget, QHeaderView

from weave.default_widgets.composite_value_widget import CompositeValueWidget
from weave.panel import MirrorContract


class NumpyTableModel(QAbstractTableModel):
    """Basic readonly TableModel that adapts a NumPy array for Qt Views."""
    
    def __init__(self, parent: Optional[QObject] = None) -> None:
        super().__init__(parent)
        self._data: np.ndarray = np.array([[]])

    def set_data(self, data: Any) -> None:
        self.beginResetModel()
        if data is None:
            self._data = np.array([[]])
        else:
            arr = np.asarray(data)
            
            # Coerce arbitrary data into a clean 2D representation for the spreadsheet
            if arr.ndim == 0:
                self._data = np.array([[arr]])
            elif arr.ndim == 1:
                self._data = arr.reshape(-1, 1)  # 1D as a vertical column is usually preferred
            elif arr.ndim == 2:
                self._data = arr
            else:
                # For >2D arrays, flatten excess dimensions to fit a 2D grid
                self._data = arr.reshape(arr.shape[0], -1)
                
        self.endResetModel()

    def rowCount(self, parent: QModelIndex = QModelIndex()) -> int:
        return self._data.shape[0]

    def columnCount(self, parent: QModelIndex = QModelIndex()) -> int:
        return self._data.shape[1]

    def data(self, index: QModelIndex, role: int = Qt.ItemDataRole.DisplayRole) -> Any:
        if not index.isValid():
            return None
            
        if role == Qt.ItemDataRole.DisplayRole:
            val = self._data[index.row(), index.column()]
            # Format floating point numbers to stay readable
            if isinstance(val, (float, np.floating)):
                return f"{val:.6g}"
            return str(val)
            
        return None

    def headerData(self, section: int, orientation: Qt.Orientation, role: int = Qt.ItemDataRole.DisplayRole) -> Any:
        if role == Qt.ItemDataRole.DisplayRole:
            return str(section)
        return None


class NumpyTableWidget(CompositeValueWidget):
    """
    A V2-compliant display widget for 2D data arrays.
    As a read-only widget, it does not generate internal change signals.
    """
    
    # Declare MirrorContract for zero-copy sync (V6 Rule 15)
    # The clone lambda now passes the primary widget's model to the mirror
    __mirror__ = MirrorContract(
        clone=lambda src, _b: NumpyTableWidget(model=src.model), 
        shared_model=True
    )
    
    def __init__(self, parent: Optional[QWidget] = None, model: Optional[NumpyTableModel] = None) -> None:
        super().__init__(parent)
        
        layout = QVBoxLayout(self)
        layout.setContentsMargins(0, 0, 0, 0)
        layout.setSpacing(0)

        self.table_view = QTableView()
        
        # Use the injected model if it exists, otherwise create a new one
        self.model = model if model is not None else NumpyTableModel()
        self.table_view.setModel(self.model)
        
        # UI Optimizations for better spreadsheet UX
        self.table_view.horizontalHeader().setSectionResizeMode(QHeaderView.ResizeMode.Interactive)
        self.table_view.verticalHeader().setSectionResizeMode(QHeaderView.ResizeMode.Fixed)
        self.table_view.verticalHeader().setDefaultSectionSize(24)
        self.table_view.setAlternatingRowColors(True)
        self.table_view.setEditTriggers(QTableView.EditTrigger.NoEditTriggers)

        layout.addWidget(self.table_view)

        # Base dimensions to ensure it renders nicely inside the node canvas
        self.setMinimumHeight(200)
        self.setMinimumWidth(250)

    # --- CompositeValueWidget Contract ---

    def _read(self) -> Any:
        return self.model._data

    def _write(self, value: Any) -> None:
        self.model.set_data(value)

    def _internal_signal_sources(self) -> List[QObject]:
        # Empty since the user cannot edit values directly in this read-only viewer
        return []

    def set_value(self, value: Any) -> None:
        """
        Bypass the base class scalar equality check which crashes when evaluating
        NumPy arrays.
        """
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