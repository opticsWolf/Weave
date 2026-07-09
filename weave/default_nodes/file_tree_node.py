# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf
SPDX-License-Identifier: Apache-2.0
"""

from typing import Any, Dict, List, ClassVar, Optional
from pathlib import Path
from PySide6.QtCore import Qt, Signal, QObject, QModelIndex
from PySide6.QtGui import QAction
from PySide6.QtWidgets import QTreeView, QVBoxLayout, QFileSystemModel, QMenu, QApplication

# Weave Framework Imports
from weave.basenode import VerticalSizePolicy
from weave.threadednodes import ThreadedNode
from weave.noderegistry import register_node
from weave.widgetcore import WidgetCore, PortRole
from weave.widgetcore.binding_policy import debounced

# Widgets and Contracts
from weave.default_widgets.composite_value_widget import CompositeValueWidget
from weave.panel.mirror_contracts import MirrorContract
from weave.default_widgets.pathpicker_widget import PathPickerWidget

# Menu Registration Imports
from weave.widgetcore import widget_menus


# ==========================================
# 1. Custom File System Model
# ==========================================
class CheckableFileSystemModel(QFileSystemModel):
    """
    Extends QFileSystemModel to support checkboxes. 
    Maintains a set of checked paths independent of the UI state.
    """
    paths_changed = Signal()

    def __init__(self, parent=None):
        super().__init__(parent)
        self._checked_paths = set()

    def flags(self, index):
        default_flags = super().flags(index)
        if index.isValid() and index.column() == 0:
            return default_flags | Qt.ItemFlag.ItemIsUserCheckable
        return default_flags

    def data(self, index, role=Qt.ItemDataRole.DisplayRole):
        if role == Qt.ItemDataRole.CheckStateRole and index.column() == 0:
            path = Path(self.filePath(index)).as_posix()
            if path in self._checked_paths:
                return Qt.CheckState.Checked
            
            # Check if partially checked (if any child path is in _checked_paths)
            if self.isDir(index):
                prefix = path + "/"
                for cp in self._checked_paths:
                    if cp.startswith(prefix):
                        return Qt.CheckState.PartiallyChecked
                        
            return Qt.CheckState.Unchecked
        return super().data(index, role)

    def setData(self, index, value, role=Qt.ItemDataRole.EditRole):
        if role == Qt.ItemDataRole.CheckStateRole and index.column() == 0:
            path_str = Path(self.filePath(index)).as_posix()
            is_checked = value in (Qt.CheckState.Checked.value, Qt.CheckState.Checked)
            
            if is_checked:
                self._checked_paths.add(path_str)
            else:
                self._checked_paths.discard(path_str)
                # Uncheck parent folders to ensure they dynamically downgrade to PartiallyChecked
                for parent in Path(path_str).parents:
                    self._checked_paths.discard(parent.as_posix())
            
            if self.isDir(index):
                root_path = Path(path_str)
                try:
                    for child in root_path.rglob('*'):
                        p = child.as_posix()
                        if is_checked:
                            self._checked_paths.add(p)
                        else:
                            self._checked_paths.discard(p)
                except (PermissionError, OSError):
                    pass
                
            self.dataChanged.emit(index, index, [role])
            self.paths_changed.emit()  
            return True
        return super().setData(index, value, role)

    def get_checked_paths(self) -> List[str]:
        return list(self._checked_paths)

    # Model — keep set_checked_paths simple again
    def set_checked_paths(self, paths: List[str]):
        self._checked_paths = {Path(p).as_posix() for p in paths if p}
        self.paths_changed.emit()


# ==========================================
# 2. Weave Composite Value Widget
# ==========================================
class CheckableFileTreeWidget(CompositeValueWidget):
    """
    The Weave integration layer. Translates the TreeView/Model logic 
    into a single list of strings representing checked paths (files & folders).
    """
    def __init__(self, parent=None, root_path: str = ""):
        super().__init__(parent)
        self._root_path = root_path
        
        self.setLayout(QVBoxLayout())
        self.layout().setContentsMargins(0, 0, 0, 0)
        
        self._tree = QTreeView()
        self._model = CheckableFileSystemModel()
        self._tree.setModel(self._model)
        self._tree.setColumnWidth(0, 250)
        self._tree.setMinimumHeight(200)
        
        # Local context menu for when used as a standalone widget
        self._tree.setContextMenuPolicy(Qt.ContextMenuPolicy.CustomContextMenu)
        self._tree.customContextMenuRequested.connect(self._show_context_menu)
        
        self.set_root_path(self._root_path)
        self.layout().addWidget(self._tree)
        self._model.paths_changed.connect(self._on_paths_changed)

    # Widget — walk the loaded tree and update every visible row
    def _on_paths_changed(self):
        def refresh_subtree(parent_idx):
            rows = self._model.rowCount(parent_idx)
            for row in range(rows):
                idx = self._model.index(row, 0, parent_idx)
                self._tree.update(idx)             # schedule repaint of this row
                if self._tree.isExpanded(idx):
                    refresh_subtree(idx)
        refresh_subtree(self._tree.rootIndex())
        self._tree.viewport().update()             # belt-and-suspenders
        self._notify_value_changed()

    def _show_context_menu(self, position):
        """Internal menu handler for local right-clicks."""
        menu = self._create_base_menu()
        menu.exec(self._tree.viewport().mapToGlobal(position))

    def _create_base_menu(self) -> QMenu:
        """Helper to construct the shared menu logic."""
        menu = QMenu(self)
        
        select_all_action = QAction("Select All", menu)
        if ic := widget_menus._icon("check-square"):
            select_all_action.setIcon(ic)
        select_all_action.triggered.connect(self.select_all)
        menu.addAction(select_all_action)
        
        deselect_all_action = QAction("Deselect All", menu)
        if ic := widget_menus._icon("square"):
            deselect_all_action.setIcon(ic)
        deselect_all_action.triggered.connect(self.deselect_all)
        menu.addAction(deselect_all_action)
        
        menu.addSeparator()
        
        invert_action = QAction("Invert Selection", menu)
        if ic := widget_menus._icon("refresh-cw"):
            invert_action.setIcon(ic)
        invert_action.triggered.connect(self.invert_selection)
        menu.addAction(invert_action)
        
        # Add "Copy Filepath" for the selected item at the end
        indexes = self._tree.selectedIndexes()
        if indexes:
            menu.addSeparator()
            path = self._model.filePath(indexes[0])
            copy_action = QAction("Copy Selected Filepath", menu)
            if ic := widget_menus._icon("copy"):
                copy_action.setIcon(ic)
            copy_action.triggered.connect(lambda _, p=path: QApplication.clipboard().setText(p))
            menu.addAction(copy_action)
            
        return menu

    def select_all(self, checked=False):
        if not self._root_path or not Path(self._root_path).exists():
            return
        root = Path(self._root_path)
        new_checked = {root.as_posix()}
        try:
            for item in root.rglob('*'):
                new_checked.add(item.as_posix())
        except (PermissionError, OSError):
            pass
        self._model.set_checked_paths(list(new_checked))

    def deselect_all(self, checked=False):
        self._model.set_checked_paths([])

    def invert_selection(self, checked=False):
        if not self._root_path or not Path(self._root_path).exists():
            return
        root = Path(self._root_path)
        current = set(self._model.get_checked_paths())
        all_items = {root.as_posix()}
        try:
            for item in root.rglob('*'):
                all_items.add(item.as_posix())
        except (PermissionError, OSError):
            pass
        
        new_checked = all_items - current
        
        # If an item was inverted "out", its parent directories must not remain fully checked
        for missing in current:
            for parent in Path(missing).parents:
                new_checked.discard(parent.as_posix())
                
        self._model.set_checked_paths(list(new_checked))

    def set_root_path(self, path: Any) -> None:
        path_str = str(path).strip() if path else ""
        if self._root_path == path_str:
            return
        self._root_path = path_str
        # IMPORTANT: clear old checks so the output list never contains stale paths
        self._model.set_checked_paths([])
        if path_str:
            self._model.setRootPath(path_str)
            self._tree.setRootIndex(self._model.index(path_str))
        else:
            self._model.setRootPath("")
            self._tree.setRootIndex(self._model.index(""))

    def _read(self) -> Any:
        return self._model.get_checked_paths()

    def _write(self, value: Any) -> None:
        if not isinstance(value, (list, tuple, set)):
            value = []
        self._model.set_checked_paths(list(value))

    def _internal_signal_sources(self) -> List[QObject]:
        return [self._model]

    __mirror__ = MirrorContract(
        clone=lambda src, _b: CheckableFileTreeWidget(root_path=src._root_path)
    )

# ── Canvas Context Menu Registration ──

def _build_file_tree_menu(widget: CheckableFileTreeWidget, binding, canvas) -> QMenu:
    """Builder function for the Weave canvas context menu system."""
    menu = widget._create_base_menu()
    # Intentionally omitted `widget_menus._add_copy_paste` 
    # to completely remove the default "Copy Value" and "Paste Value".
    return menu

# Register the widget type with the menu system
widget_menus.register(CheckableFileTreeWidget, _build_file_tree_menu)


# ==========================================
# 3. Example Node Implementation
# ==========================================
@register_node
class FileSelectorNode(ThreadedNode):
    node_class:           ClassVar[str] = "IO"
    node_subclass:        ClassVar[str] = "Files"
    node_name:            ClassVar[Optional[str]] = "Checkable Folder Tree"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.GROW_ONLY

    def __init__(self, title: str = "Select Files", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        self.add_input("root_path", datatype="dirpath")
        self.add_output("selected_files", datatype="list")

        layout = QVBoxLayout()
        layout.setContentsMargins(6, 6, 6, 6)
        self._widget_core = WidgetCore(layout=layout)
        self._widget_core.set_node(self)

        self._root_input = PathPickerWidget(mode="folder")
        layout.addWidget(self._root_input)

        self._tree_widget = CheckableFileTreeWidget(root_path="") 
        layout.addWidget(self._tree_widget)
        
        self._widget_core.register_widget(
            "root_path",
            self._root_input,
            role=PortRole.INPUT,
            datatype="dirpath",
            policy=debounced(300),
            add_to_layout=False
        )

        self._widget_core.register_widget(
            "file_paths", 
            self._tree_widget, 
            role=PortRole.INTERNAL, 
            datatype="list",
            default=[],
            add_to_layout=False
        )

        self._root_input.value_changed.connect(self._tree_widget.set_root_path)
        self.set_content_widget(self._widget_core)
        
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()
        if hasattr(self._widget_core, 'refresh_widget_palettes'):
            self._widget_core.refresh_widget_palettes()
        self.on_ui_change()

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        if self.is_compute_cancelled():
            return {"selected_files": []}

        path_val = inputs.get("root_path")
        self._sync_root_path = str(path_val).strip() if path_val else ""
        selected_paths = inputs.get("file_paths", [])
        
        return {"selected_files": selected_paths}

    def on_evaluate_finished(self) -> None:
        super().on_evaluate_finished()
        if hasattr(self, "_sync_root_path"):
            path_str = self._sync_root_path
            self._tree_widget.set_root_path(path_str)
            current_ui_path = str(self._widget_core.get_port_value("root_path") or "").strip()
            if path_str != current_ui_path:
                with self._widget_core.suppress_signals():
                    self._widget_core.apply_port_value("root_path", path_str)

    def cleanup(self) -> None:
        self.cancel_compute()
        super().cleanup()