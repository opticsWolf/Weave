# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0
"""

from typing import Any, Dict

from pathlib import Path
from PySide6.QtCore import Qt, QFileInfo, QObject
from PySide6.QtGui import QAction
from PySide6.QtWidgets import (
    QTreeWidget, QTreeWidgetItem, QVBoxLayout, 
    QFileIconProvider, QHeaderView, QMenu
)

from weave.default_widgets.composite_value_widget import CompositeValueWidget
from weave.panel.mirror_contracts import MirrorContract

class FilePermissionListWidget(CompositeValueWidget):
    """
    A list widget that displays incoming files with their OS icons
    and provides mutually exclusive Read Only / Read & Write checkboxes.
    """
    def __init__(self, parent=None):
        super().__init__(parent)
        
        self.setLayout(QVBoxLayout())
        self.layout().setContentsMargins(0, 0, 0, 0)
        
        self._tree = QTreeWidget()
        self._tree.setHeaderLabels(["Filename", "Read Only", "Read / Write"])
        self._tree.setAlternatingRowColors(True)
        self._tree.setRootIsDecorated(False) 
        
        self._tree.header().setSectionResizeMode(0, QHeaderView.Stretch)
        self._tree.header().setSectionResizeMode(1, QHeaderView.ResizeToContents)
        self._tree.header().setSectionResizeMode(2, QHeaderView.ResizeToContents)
        
        # --- Context Menu Setup ---
        self._tree.setContextMenuPolicy(Qt.ContextMenuPolicy.CustomContextMenu)
        self._tree.customContextMenuRequested.connect(self._show_context_menu)
        
        self.layout().addWidget(self._tree)
        self._tree.itemChanged.connect(self._on_item_changed)
        self._icon_provider = QFileIconProvider()

    def _show_context_menu(self, position):
        menu = QMenu(self._tree)
        
        set_ro = QAction("Set All to Read Only", menu)
        set_ro.triggered.connect(lambda: self._bulk_set_mode("read_only"))
        menu.addAction(set_ro)
        
        set_rw = QAction("Set All to Read & Write", menu)
        set_rw.triggered.connect(lambda: self._bulk_set_mode("read_write"))
        menu.addAction(set_rw)
        
        clear = QAction("Clear All Selections", menu)
        clear.triggered.connect(lambda: self._bulk_set_mode("clear"))
        menu.addAction(clear)
        
        menu.addSeparator()
        
        invert = QAction("Invert Selections", menu)
        invert.triggered.connect(self._invert_selections)
        menu.addAction(invert)
        
        menu.exec(self._tree.viewport().mapToGlobal(position))

    def _bulk_set_mode(self, mode: str):
        self._tree.blockSignals(True)
        for i in range(self._tree.topLevelItemCount()):
            item = self._tree.topLevelItem(i)
            if mode == "read_only":
                item.setCheckState(1, Qt.Checked)
                item.setCheckState(2, Qt.Unchecked)
            elif mode == "read_write":
                item.setCheckState(1, Qt.Unchecked)
                item.setCheckState(2, Qt.Checked)
            elif mode == "clear":
                item.setCheckState(1, Qt.Unchecked)
                item.setCheckState(2, Qt.Unchecked)
        self._tree.blockSignals(False)
        self._notify_value_changed()

    def _invert_selections(self):
        """Inverts the selection. If unselected, defaults to Read Only."""
        self._tree.blockSignals(True)
        for i in range(self._tree.topLevelItemCount()):
            item = self._tree.topLevelItem(i)
            
            is_ro = item.checkState(1) == Qt.Checked
            is_rw = item.checkState(2) == Qt.Checked
            
            if is_ro or is_rw:
                # If it was selected, unselect it completely
                item.setCheckState(1, Qt.Unchecked)
                item.setCheckState(2, Qt.Unchecked)
            else:
                # If it was unselected, default to Read Only
                item.setCheckState(1, Qt.Checked)
                item.setCheckState(2, Qt.Unchecked)
                
        self._tree.blockSignals(False)
        self._notify_value_changed()

    def set_available_files(self, file_paths: list[str]) -> None:
        if not isinstance(file_paths, (list, tuple, set)):
            file_paths = []

        current_state = {item["path"]: item["mode"] for item in self._read()}
        
        self._tree.blockSignals(True)
        self._tree.clear()
        
        for path_str in file_paths:
            path_obj = Path(path_str)
            item = QTreeWidgetItem(self._tree)
            
            item.setText(0, path_obj.name)
            item.setIcon(0, self._icon_provider.icon(QFileInfo(path_str)))
            item.setData(0, Qt.UserRole, path_str) 
            
            item.setFlags(item.flags() | Qt.ItemIsUserCheckable)
            
            mode = current_state.get(path_str)
            if mode == "read_only":
                item.setCheckState(1, Qt.Checked)
                item.setCheckState(2, Qt.Unchecked)
            elif mode == "read_write":
                item.setCheckState(1, Qt.Unchecked)
                item.setCheckState(2, Qt.Checked)
            else:
                item.setCheckState(1, Qt.Unchecked)
                item.setCheckState(2, Qt.Unchecked)
                
        self._tree.blockSignals(False)
        self._notify_value_changed()

    def _on_item_changed(self, item: QTreeWidgetItem, column: int):
        if column not in (1, 2):
            return
            
        self._tree.blockSignals(True)
        try:
            if column == 1 and item.checkState(1) == Qt.Checked:
                item.setCheckState(2, Qt.Unchecked)
            elif column == 2 and item.checkState(2) == Qt.Checked:
                item.setCheckState(1, Qt.Unchecked)
        finally:
            self._tree.blockSignals(False)
            
        self._notify_value_changed()

    def _read(self) -> list[dict]:
        results = []
        for i in range(self._tree.topLevelItemCount()):
            item = self._tree.topLevelItem(i)
            path = item.data(0, Qt.UserRole)
            
            is_ro = item.checkState(1) == Qt.Checked
            is_rw = item.checkState(2) == Qt.Checked
            
            if is_ro:
                results.append({"path": path, "mode": "read_only"})
            elif is_rw:
                results.append({"path": path, "mode": "read_write"})
                
        return results

    def _write(self, value: Any) -> None:
        if not isinstance(value, list): return
        
        state_map = {item.get("path"): item.get("mode") for item in value if isinstance(item, dict)}
        
        self._tree.blockSignals(True)
        for i in range(self._tree.topLevelItemCount()):
            item = self._tree.topLevelItem(i)
            path = item.data(0, Qt.UserRole)
            mode = state_map.get(path)
            
            if mode == "read_only":
                item.setCheckState(1, Qt.Checked)
                item.setCheckState(2, Qt.Unchecked)
            elif mode == "read_write":
                item.setCheckState(1, Qt.Unchecked)
                item.setCheckState(2, Qt.Checked)
            else:
                item.setCheckState(1, Qt.Unchecked)
                item.setCheckState(2, Qt.Unchecked)
        self._tree.blockSignals(False)

    def _internal_signal_sources(self) -> list[QObject]:
        return [self._tree]

    __mirror__ = MirrorContract(
        clone=lambda src, _b: FilePermissionListWidget()
    )