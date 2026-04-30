# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf
SPDX-License-Identifier: Apache-2.0
path_input_nodes.py
------------------
Source nodes for file and folder paths, utilizing a custom composite widget
that integrates native OS dialogs via a browse button.

Provided Nodes
--------------
``FilePathInputNode``
    Source node emitting a ``Path`` object with a built-in file browser.
``FolderPathInputNode``
    Source node emitting a ``Path`` object with a built-in folder browser.

Design Notes
------------
* Both nodes inherit from ``ActiveNode`` for low-latency, auto-triggered evaluation.
* Construction strictly follows the canonical 6-step recipe (§4).
* Widget roles use ``PortRole.OUTPUT``; datatypes are lowercase strings ("filepath", "dirpath").
* ``compute()`` reads exclusively from ``inputs`` per §9.2 and returns ``pathlib.Path`` objects.
* Custom signals are emitted in ``on_evaluate_finished()`` to ensure graph consistency (§12.1).
"""

from __future__ import annotations

import os
from pathlib import Path
from typing import Any, ClassVar, Dict, List, Optional

from PySide6.QtCore import Signal, Slot
from PySide6.QtWidgets import QFormLayout

from weave.basenode import ActiveNode
from weave.widgetcore import WidgetCore, PortRole
from weave.noderegistry import register_node
from weave.logger import get_logger
from weave.node import VerticalSizePolicy
from weave.custome_widgets.pathpickerwidget import PathPickerWidget  # Import the custom composite widget
from weave.panel.mirror_factories import register_mirror_factory

log = get_logger("PathInputNodes")


# ══════════════════════════════════════════════════════════════════════════════
# FilePathInputNode
# ══════════════════════════════════════════════════════════════════════════════
@register_node
class FilePathInputNode(ActiveNode):
    """Source node that emits a file path via an editable ``QLineEdit`` with a browse button."""

    path_changed = Signal(Path)

    node_class:        ClassVar[str]                 = "Basic"
    node_subclass:     ClassVar[str]                 = "Input"
    node_name:         ClassVar[Optional[str]]       = "File Path"
    node_description:  ClassVar[Optional[str]]       = "Single file path source with native browse dialog"
    node_tags:         ClassVar[Optional[List[str]]] = ["path", "file", "input", "primitive"]
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(self, title: str = "File Path", initial_path: str = "", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        # Step 1: Add ports using the dedicated filepath type
        self.add_output("path", datatype="filepath")

        # Step 2: Build layout + WidgetCore
        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        # Step 3: Create widgets, place in layout, register with WidgetCore
        self.path_picker = PathPickerWidget(mode="file")
        
        # Use the widget's public API for safe initialization
        if initial_path:
            self.path_picker.set_path(initial_path)
            
        form.addRow("Path:", self.path_picker)

        # Explicitly wire signals & accessors for deterministic WidgetCore integration
        self._widget_core.register_widget(
            "path", 
            self.path_picker, 
            role=PortRole.OUTPUT, 
            datatype="filepath",  
            default=str(initial_path),
            getter=self.path_picker.get_path,   # Guarantees reliable reads
            setter=self.path_picker.set_path,   # Guarantees reliable writes
            change_signal_name="path_changed",  # Wires user edits to WidgetCore's pipeline
            add_to_layout=False,                # Already added to `form` above
        )

        # Step 4: Wire signals
        self._widget_core.value_changed.connect(self._on_value_changed)
        self._widget_core.port_value_written.connect(self._on_port_value_written)

        # Step 5 + 6: Mount & patch proxy
        self.set_content_widget(self._widget_core)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()

    @Slot(str)
    def _on_value_changed(self, port: str) -> None:
        try:
            # Mark dirty to trigger re-evaluation
            self.on_ui_change()
        except Exception as exc:
            log.error(f"Exception in {self.__class__.__name__}._on_value_changed: {exc}")

    @Slot(str, object)
    def _on_port_value_written(self, port: str, value: Any) -> None:
        # Structural sync hook for undo-replay. No structural changes here.
        pass

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        try:
            val = inputs.get("path")
            return {"path": Path(val) if val is not None else Path("")}
        except Exception as exc:
            log.error(f"Exception in {self.__class__.__name__}.compute: {exc}")
            return {"path": Path("")}

    def on_evaluate_finished(self) -> None:
        # Emit custom signal only after graph cache is updated (§12.1)
        val = self._get_cached_value("path")
        if val is not None:
            self.path_changed.emit(val)
        super().on_evaluate_finished()

    def cleanup(self) -> None:
        super().cleanup()


# ══════════════════════════════════════════════════════════════════════════════
# FolderPathInputNode
# ══════════════════════════════════════════════════════════════════════════════
@register_node
class FolderPathInputNode(ActiveNode):
    """Source node that emits a directory path via an editable ``QLineEdit`` with a browse button."""

    path_changed = Signal(Path)

    node_class:        ClassVar[str]                 = "Basic"
    node_subclass:     ClassVar[str]                 = "Input"
    node_name:         ClassVar[Optional[str]]       = "Folder Path"
    node_description:  ClassVar[Optional[str]]       = "Single directory path source with native browse dialog"
    node_tags:         ClassVar[Optional[List[str]]] = ["path", "folder", "directory", "input", "primitive"]
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Folder Path", initial_path: str = "", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        # Step 1: Add ports using the dedicated dirpath type
        self.add_output("path", datatype="dirpath")

        # Step 2: Build layout + WidgetCore
        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        # Step 3: Create widgets, place in layout, register with WidgetCore
        self.path_picker = PathPickerWidget(mode="folder")
        
        # Use the widget's public API for safe initialization
        if initial_path:
            self.path_picker.set_path(initial_path)
            
        form.addRow("Path:", self.path_picker)

        # Explicitly wire signals & accessors for deterministic WidgetCore integration
        self._widget_core.register_widget(
            "path", 
            self.path_picker, 
            role=PortRole.OUTPUT, 
            datatype="dirpath",  
            default=str(initial_path),
            getter=self.path_picker.get_path,   # Guarantees reliable reads
            setter=self.path_picker.set_path,   # Guarantees reliable writes
            change_signal_name="path_changed",  # Wires user edits to WidgetCore's pipeline
            add_to_layout=False,                # Already added to `form` above
        )

        # Step 4: Wire signals
        self._widget_core.value_changed.connect(self._on_value_changed)
        self._widget_core.port_value_written.connect(self._on_port_value_written)

        # Step 5 + 6: Mount & patch proxy
        self.set_content_widget(self._widget_core)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()

    @Slot(str)
    def _on_value_changed(self, port: str) -> None:
        try:
            # Mark dirty to trigger re-evaluation
            self.on_ui_change()
        except Exception as exc:
            log.error(f"Exception in {self.__class__.__name__}._on_value_changed: {exc}")

    @Slot(str, object)
    def _on_port_value_written(self, port: str, value: Any) -> None:
        # Structural sync hook for undo-replay. No structural changes here.
        pass

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        try:
            val = inputs.get("path")
            return {"path": Path(val) if val is not None else Path("")}
        except Exception as exc:
            log.error(f"Exception in {self.__class__.__name__}.compute: {exc}")
            return {"path": Path("")}

    def on_evaluate_finished(self) -> None:
        # Emit custom signal only after graph cache is updated (§12.1)
        val = self._get_cached_value("path")
        if val is not None:
            self.path_changed.emit(val)
        super().on_evaluate_finished()

    def cleanup(self) -> None:
        super().cleanup()