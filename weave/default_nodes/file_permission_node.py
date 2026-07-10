# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0
"""

from PySide6.QtWidgets import (
    QVBoxLayout
)

from typing import ClassVar, Optional, Any, Dict
from weave.node.threadednodes import ThreadedNode
from weave.noderegistry import register_node
from weave.widgetcore import WidgetCore, PortRole
from weave.node.basenode import VerticalSizePolicy

from weave.default_widgets.file_permission_list import FilePermissionListWidget

@register_node
class FilePermissionNode(ThreadedNode):
    node_class:           ClassVar[str] = "IO"
    node_subclass:        ClassVar[str] = "Files"
    node_name:            ClassVar[Optional[str]] = "Permission Downselect"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.GROW_ONLY

    def __init__(self, title: str = "Set Permissions", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        # 1. Ports
        self.add_input("in_files", datatype="list")
        
        # Original structural output
        self.add_output("permissions_map", datatype="list")
        # NEW: Flat list output
        self.add_output("selected_paths", datatype="list")

        # 2. UI Layout
        layout = QVBoxLayout()
        layout.setContentsMargins(6, 6, 6, 6)
        self._widget_core = WidgetCore(layout=layout)
        self._widget_core.set_node(self)

        self._list_widget = FilePermissionListWidget()
        layout.addWidget(self._list_widget)

        self._widget_core.register_widget(
            "ui_state", 
            self._list_widget, 
            role=PortRole.INTERNAL, 
            datatype="list",
            default=[],
            add_to_layout=False
        )

        self.set_content_widget(self._widget_core)
        
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()
        if hasattr(self._widget_core, 'refresh_widget_palettes'):
            self._widget_core.refresh_widget_palettes()
        self.on_ui_change()

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        if self.is_compute_cancelled():
            return {"permissions_map": [], "selected_paths": []}

        # 1. Capture the upstream list of files
        self._sync_in_files = inputs.get("in_files", [])
        
        # 2. Extract UI state
        ui_state = inputs.get("ui_state", [])

        # 3. Clean up edge cases and separate data
        valid_paths = set(self._sync_in_files)
        
        cleaned_map = []
        flat_paths = []
        
        for item in ui_state:
            path = item.get("path")
            if path in valid_paths:
                cleaned_map.append(item)
                flat_paths.append(path)

        return {
            "permissions_map": cleaned_map,
            "selected_paths": flat_paths
        }

    def on_evaluate_finished(self) -> None:
        """Runs on the Main Thread after compute() completes."""
        super().on_evaluate_finished()
        
        if hasattr(self, "_sync_in_files"):
            self._list_widget.set_available_files(self._sync_in_files)