# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

file_loader_node.py
--------------------
Nodes for loading data from disk into the graph environment.
Built to Weave V6 declarative UI and strict threaded execution contracts.
"""

from __future__ import annotations

from pathlib import Path
from typing import Any, ClassVar, Dict, List, Optional

from PySide6.QtCore import Signal
from PySide6.QtWidgets import QComboBox, QFormLayout, QLabel

from weave.basenode import VerticalSizePolicy
from weave.threadednodes import ThreadedNode
from weave.noderegistry import register_node
from weave.widgetcore import WidgetCore, PortRole
from weave.logger import get_logger
from weave.default_widgets.pathpicker_widget import PathPickerWidget

log = get_logger("FileLoaderNodes")


# ══════════════════════════════════════════════════════════════════════════════
# TextFileLoaderNode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class TextFileLoaderNode(ThreadedNode):
    """Source node that loads text from a file (TXT, PY, CSV, MD, etc.)."""

    text_loaded = Signal(str)

    node_class:           ClassVar[str]                 = "IO"
    node_subclass:        ClassVar[str]                 = "File"
    node_name:            ClassVar[Optional[str]]       = "Text File Loader"
    node_description:     ClassVar[Optional[str]]       = "Loads text content from files (txt, csv, py, md)"
    node_tags:            ClassVar[Optional[List[str]]] = ["file", "load", "text", "read", "io", "csv", "md"]
    node_icon:            ClassVar[Optional[str]]       = "file-text"
    vertical_size_policy: ClassVar[VerticalSizePolicy]  = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Text File Loader", initial_path: str = "", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        self.add_output("text", datatype="string")

        # 1. Layout & Core Setup
        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        # 2. Path Picker Widget
        self.path_picker = PathPickerWidget(mode="file")
        if initial_path:
            self.path_picker.set_path(initial_path)
        form.addRow("File:", self.path_picker)

        # 3. Encoding Selector
        self._combo_encoding = QComboBox()
        self._combo_encoding.addItems(["utf-8", "latin-1", "ascii", "utf-16", "cp1252"])
        form.addRow("Encoding:", self._combo_encoding)

        # 4. Status Readout
        self._label_status = QLabel("Ready")
        self._label_status.setStyleSheet("color: gray; font-style: italic; font-size: 11px;")
        form.addRow("Status:", self._label_status)

        # 5. Register Widgets (V6: PortRole.INTERNAL prevents graph pin pollution)
        self._widget_core.register_widget(
            "internal_path",
            self.path_picker,
            role=PortRole.INTERNAL,
            datatype="filepath",
            default=str(initial_path),
            add_to_layout=False,
        )

        self._widget_core.register_widget(
            "internal_encoding",
            self._combo_encoding,
            role=PortRole.INTERNAL,
            datatype="string",
            default="utf-8",
            add_to_layout=False,
        )

        self._widget_core.register_widget(
            "status",
            self._label_status,
            role=PortRole.DISPLAY,
            datatype="string",
            default="Ready",
            add_to_layout=False,
        )

        # 6. Mount & Lifecycle
        self.set_content_widget(self._widget_core)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()
        if hasattr(self._widget_core, 'refresh_widget_palettes'):
            self._widget_core.refresh_widget_palettes()
        self.on_ui_change()
        
        # Thread sync state
        self._sync_status: str = "Ready"

    # ── Computation (Worker Thread) ──────────────────────────────────────────

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        """Reads the file safely from the background thread."""
        if self.is_compute_cancelled():
            return {"text": ""}

        path_str = inputs.get("internal_path")
        encoding = inputs.get("internal_encoding", "utf-8")

        if not path_str or not str(path_str).strip():
            self._sync_status = "No file selected."
            return {"text": ""}

        path = Path(str(path_str))
        if not path.is_file():
            self._sync_status = "File not found."
            return {"text": ""}

        try:
            content = path.read_text(encoding=encoding)
            
            if self.is_compute_cancelled():
                return {"text": ""}
                
            self._sync_status = f"Loaded {len(content):,} chars."
            return {"text": content}
            
        except UnicodeDecodeError:
            self._sync_status = f"Decode Error ({encoding}). Try another."
            log.error(f"Failed to decode {path.name} using {encoding}")
            return {"text": ""}
        except Exception as exc:
            self._sync_status = f"Read Error: {str(exc)[:20]}"
            log.error(f"Error reading file {path}: {exc}")
            return {"text": ""}

    # ── Main Thread Hooks ────────────────────────────────────────────────────

    def on_evaluate_finished(self) -> None:
        """Called on main thread when compute() returns."""
        super().on_evaluate_finished()

        # V6 FIX: Sync cosmetic UI status via push_display to bypass eval fence
        self._widget_core.push_display("status", self._sync_status)

        val = self._get_cached_value("text")
        if val is not None:
            self.text_loaded.emit(val)

    # ── State Persistence (For Custom Widgets) ───────────────────────────────

    def get_state(self) -> Dict[str, Any]:
        """R14.1: Explicitly capture path state for custom widget."""
        state = super().get_state()
        val = self._widget_core.get_port_value("internal_path")
        if not val and hasattr(self.path_picker, 'get_path'):
            val = self.path_picker.get_path()
        state["path_content"] = str(val or "")
        return state

    def restore_state(self, state: Dict[str, Any]) -> None:
        """R14.2: Restore path state silently."""
        super().restore_state(state)
        content = state.get("path_content", "")
        with self._widget_core.suppress_signals():
            self._widget_core.apply_port_value("internal_path", content)
            if hasattr(self.path_picker, 'set_path'):
                self.path_picker.set_path(content)

    def cleanup(self) -> None:
        """Release resources safely."""
        self.cancel_compute()
        super().cleanup()