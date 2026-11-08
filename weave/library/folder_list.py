# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf
SPDX-License-Identifier: AGPL-3.0-only

Folder List node — defines an ordered list of directories and outputs it
as a ``dirpath_list``. Primary use: feeding multiple sandbox roots into
the Silk ToolBox (which treats them as its hard ceiling) or multiple
browse roots into the Checkable Folder Tree.
"""

from typing import Any, ClassVar, Dict, List, Optional
from pathlib import Path

from PySide6.QtCore import QObject, Qt
from PySide6.QtGui import QAction
from PySide6.QtWidgets import (
    QFileDialog, QHBoxLayout, QListWidget, QListWidgetItem, QMenu,
    QVBoxLayout,
)
from weave.widgetcore import menus as widget_menus

from weave.node.base import ActiveNode, VerticalSizePolicy
from weave.registry import register_node
from weave.widgetcore import WidgetCore, PortRole

from weave.widgets.composite_value import CompositeValueWidget
from weave.panel.mirror_contracts import MirrorContract
from weave.library.sync_tool_button.widgets.sync_tool_button import SyncToolButton

# Registers the "dirpath_list" port type as an import side effect.
from weave.library.file_tree import PathHistoryPicker  # noqa: F401


class FolderListWidget(CompositeValueWidget):
    """Ordered list of folders with Add (dialog) / Remove buttons.
    Value = list of path strings."""

    def __init__(self, parent=None):
        super().__init__(parent)

        layout = QVBoxLayout(self)
        layout.setContentsMargins(0, 0, 0, 0)
        layout.setSpacing(4)

        self._list = QListWidget()
        self._list.setMinimumHeight(80)
        self._list.setToolTip("Sandbox root directories (order = display order).")
        layout.addWidget(self._list)

        buttons = QHBoxLayout()
        buttons.setSpacing(4)
        self._btn_add = SyncToolButton(
            initial_text="Add", show_label=False, dimensions=24
        )
        self._btn_add.set_tooltip("Add a folder…")
        buttons.addWidget(self._btn_add)

        self._btn_remove = SyncToolButton(
            initial_text="Remove", show_label=False, dimensions=24
        )
        self._btn_remove.set_tooltip("Remove the selected folder.")
        buttons.addWidget(self._btn_remove)
        buttons.addStretch(1)
        layout.addLayout(buttons)

        self._btn_add.clicked.connect(self._on_add)
        self._btn_remove.clicked.connect(self._on_remove)

        # The row set IS the logical value: any structural model change
        # feeds the CompositeValueWidget notify path (suppressed during
        # programmatic _write by the base class flag).
        self._list.model().rowsInserted.connect(self._notify_value_changed)
        self._list.model().rowsRemoved.connect(self._notify_value_changed)

        self._list.setContextMenuPolicy(Qt.ContextMenuPolicy.CustomContextMenu)
        self._list.customContextMenuRequested.connect(self._show_context_menu)

    # -- context menu ----------------------------------------------------

    def _show_context_menu(self, _position) -> None:
        # Open at the physical cursor: inside a QGraphicsProxyWidget,
        # mapToGlobal ignores the view transform and drifts with zoom.
        from PySide6.QtGui import QCursor
        menu = self._create_menu()
        menu.exec(QCursor.pos())

    def _create_menu(self) -> QMenu:
        # Parentless: a QMenu parented to a proxy-embedded widget gets
        # repositioned through the scene transform (zoom drift).
        menu = QMenu()

        add = QAction("Add Folder…", menu)
        if ic := widget_menus._icon("plus"):
            add.setIcon(ic)
        add.triggered.connect(self._on_add)
        menu.addAction(add)

        remove = QAction("Remove Selected", menu)
        if ic := widget_menus._icon("minus"):
            remove.setIcon(ic)
        remove.setEnabled(self._list.currentRow() >= 0)
        remove.triggered.connect(self._on_remove)
        menu.addAction(remove)

        menu.addSeparator()

        clear = QAction("Clear All", menu)
        if ic := widget_menus._icon("trash", color="#e74c3c"):
            clear.setIcon(ic)
        clear.setEnabled(self._list.count() > 0)
        clear.triggered.connect(self._on_clear)
        menu.addAction(clear)

        return menu

    def _on_clear(self) -> None:
        self._list.clear()

    # -- actions ---------------------------------------------------------

    def _on_add(self) -> None:
        # Parent None: inside a QGraphicsProxyWidget a widget parent
        # would spawn a ghost window (same fix as PathPickerWidget).
        selected = QFileDialog.getExistingDirectory(None, "Select Folder", "")
        if not selected:
            return
        path = Path(selected).as_posix()
        if path in self.paths():
            return
        item = QListWidgetItem(path)
        item.setToolTip(path)
        self._list.addItem(item)

    def _on_remove(self) -> None:
        row = self._list.currentRow()
        if row < 0:
            return
        self._list.takeItem(row)

    def paths(self) -> List[str]:
        return [self._list.item(i).text() for i in range(self._list.count())]

    # -- CompositeValueWidget contract -----------------------------------

    def _read(self) -> List[str]:
        return self.paths()

    def _write(self, value: Any) -> None:
        if not isinstance(value, (list, tuple)):
            value = []
        self._list.clear()
        for p in value:
            text = str(p)
            item = QListWidgetItem(text)
            item.setToolTip(text)
            self._list.addItem(item)

    def _internal_signal_sources(self) -> List[QObject]:
        return [self._list]

    __mirror__ = MirrorContract(
        clone=lambda src, _b: FolderListWidget()
    )


# ── Canvas Context Menu Registration ──

def _build_folder_list_menu(widget: FolderListWidget, binding, canvas) -> QMenu:
    return widget._create_menu()


widget_menus.register(FolderListWidget, _build_folder_list_menu)


@register_node
class FolderListNode(ActiveNode):
    node_class:           ClassVar[str] = "IO"
    node_subclass:        ClassVar[str] = "Files"
    node_name:            ClassVar[Optional[str]] = "Folder List"
    node_description:     ClassVar[Optional[str]] = (
        "Ordered list of directories as a dirpath_list — e.g. the sandbox "
        "roots (hard ceiling) of a Silk ToolBox."
    )
    node_tags:            ClassVar[Optional[List[str]]] = [
        "files", "folder", "roots", "sandbox", "list",
    ]
    node_icon:            ClassVar[Optional[str]] = "folder-open"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.GROW_ONLY

    def __init__(self, title: str = "Folder List", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        self.add_output("folders", datatype="dirpath_list")

        layout = QVBoxLayout()
        layout.setContentsMargins(6, 6, 6, 6)
        self._widget_core = WidgetCore(layout=layout)
        self._widget_core.set_node(self)

        self._folder_widget = FolderListWidget()
        layout.addWidget(self._folder_widget)

        self._widget_core.register_widget(
            "folder_paths",
            self._folder_widget,
            role=PortRole.INTERNAL,
            datatype="list",
            default=[],
            add_to_layout=False,
        )

        self.set_content_widget(self._widget_core)
        if hasattr(self._widget_core, "patch_proxy"):
            self._widget_core.patch_proxy()

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        folders = [
            str(p).strip() for p in (inputs.get("folder_paths") or [])
            if str(p).strip()
        ]
        return {"folders": folders}

    def cleanup(self) -> None:
        self._folder_widget._btn_add.cleanup()
        self._folder_widget._btn_remove.cleanup()
        super().cleanup()
