# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf
SPDX-License-Identifier: Apache-2.0

path_input_nodes — File / folder path source nodes.
====================================================

Source nodes that emit a ``Path`` via :class:`PathPickerWidget`.

The eval-trigger plumbing is owned by :class:`WidgetCore` — these
nodes just register the widget and implement ``compute()``.  No
``_on_value_changed``, no ``_on_port_value_written``, no manual
signal wiring.
"""

from __future__ import annotations

from pathlib import Path
from typing import Any, ClassVar, Dict, List, Optional

from PySide6.QtCore import Signal
from PySide6.QtWidgets import QFormLayout

from weave.node.threadednodes import ThreadedNode
from weave.node.basenode import VerticalSizePolicy
from weave.widgetcore import WidgetCore, PortRole
from weave.noderegistry import register_node
from weave.logger import get_logger
from weave.default_widgets.pathpicker_widget import PathPickerWidget

log = get_logger("PathInputNodes")


# ══════════════════════════════════════════════════════════════════════
# FilePathInputNode
# ══════════════════════════════════════════════════════════════════════
@register_node
class FilePathInputNode(ThreadedNode):
    """Source node emitting a file path via :class:`PathPickerWidget`."""

    path_changed = Signal(Path)

    node_class:        ClassVar[str]                 = "Basic"
    node_subclass:     ClassVar[str]                 = "Path"
    node_name:         ClassVar[Optional[str]]       = "File Path"
    node_description:  ClassVar[Optional[str]]       = "Single file path source with native browse dialog"
    node_tags:         ClassVar[Optional[List[str]]] = ["path", "file", "input", "primitive"]
    node_icon:         ClassVar[str]                 = "file-import"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(self, title: str = "File Path", initial_path: str = "", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        self.add_output("path", datatype="filepath")

        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        self.path_picker = PathPickerWidget(mode="file")
        if initial_path:
            self.path_picker.set_path(initial_path)
        form.addRow("Path:", self.path_picker)

        # V6 FIX: Decoupled from graph port, using INTERNAL to feed inputs safely
        self._widget_core.register_widget(
            "internal_path",
            self.path_picker,
            role=PortRole.INTERNAL,
            datatype="filepath",
            default=str(initial_path),
            add_to_layout=False,
        )

        self.set_content_widget(self._widget_core)
        
        # V6 FIX: Complete the initialization and syncing lifecycle
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()
        if hasattr(self._widget_core, 'refresh_widget_palettes'):
            self._widget_core.refresh_widget_palettes()
        self.on_ui_change()

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        try:
            # V6 FIX: Functional purity. Read from inputs, do not interrogate UI directly.
            val = inputs.get("internal_path")
            if val and str(val).strip():
                return {"path": Path(str(val))}
            return {"path": None}
        except Exception as exc:
            log.error(f"Exception in {self.__class__.__name__}.compute: {exc}")
            return {"path": None}

    def on_evaluate_finished(self) -> None:
        super().on_evaluate_finished() # V6 FIX: super() call MUST be first
        val = self._get_cached_value("path")
        if val is not None:
            self.path_changed.emit(val)

    def get_state(self) -> Dict[str, Any]:
        """R14.1: Explicitly capture path state."""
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

# ══════════════════════════════════════════════════════════════════════
# FolderPathInputNode
# ══════════════════════════════════════════════════════════════════════
@register_node
class FolderPathInputNode(ThreadedNode):
    """Source node emitting a directory path via :class:`PathPickerWidget`."""

    path_changed = Signal(Path)

    node_class:        ClassVar[str]                 = "Basic"
    node_subclass:     ClassVar[str]                 = "Path"
    node_name:         ClassVar[Optional[str]]       = "Folder Path"
    node_description:  ClassVar[Optional[str]]       = "Single directory path source with native browse dialog"
    node_tags:         ClassVar[Optional[List[str]]] = ["path", "folder", "directory", "input", "primitive"]
    node_icon:         ClassVar[str]                 = "folder-open"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Folder Path", initial_path: str = "", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        self.add_output("path", datatype="dirpath")

        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        self.path_picker = PathPickerWidget(mode="folder")
        if initial_path:
            self.path_picker.set_path(initial_path)
        form.addRow("Path:", self.path_picker)

        # V6 FIX: Decoupled from graph port, using INTERNAL to feed inputs safely
        self._widget_core.register_widget(
            "internal_path",
            self.path_picker,
            role=PortRole.INTERNAL,
            datatype="dirpath",
            default=str(initial_path),
            add_to_layout=False,
        )

        self.set_content_widget(self._widget_core)
        
        # V6 FIX: Complete the initialization and syncing lifecycle
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()
        if hasattr(self._widget_core, 'refresh_widget_palettes'):
            self._widget_core.refresh_widget_palettes()
        self.on_ui_change()

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        try:
            # V6 FIX: Functional purity. Read from inputs, do not interrogate UI directly.
            val = inputs.get("internal_path")
            if val and str(val).strip():
                return {"path": Path(str(val))}
            return {"path": None}
        except Exception as exc:
            log.error(f"Exception in {self.__class__.__name__}.compute: {exc}")
            return {"path": None}

    def on_evaluate_finished(self) -> None:
        super().on_evaluate_finished() # V6 FIX: super() call MUST be first
        val = self._get_cached_value("path")
        if val is not None:
            self.path_changed.emit(val)

    def get_state(self) -> Dict[str, Any]:
        """R14.1: Explicitly capture path state."""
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

# ══════════════════════════════════════════════════════════════════════
# PathJoinNode — Combines a folder and a filename
# ══════════════════════════════════════════════════════════════════════
@register_node
class PathJoinNode(ThreadedNode):
    """Combines a base path and a string filename into a full path."""

    node_class:        ClassVar[str]                 = "Basic"
    node_subclass:     ClassVar[str]                 = "Path"
    node_name:         ClassVar[Optional[str]]       = "Join Path"
    node_description:  ClassVar[Optional[str]]       = "Joins a base path and a file name into a new path. Automatically extracts parent folder if a file path is provided."
    node_tags:         ClassVar[List[str]]           = ["path", "join", "filename", "concat", "utility"]
    node_icon:         ClassVar[str]                 = "arrows-join"

    def __init__(self, title: str = "Join Path", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)
        # Accepts "pathbase" (type_id=120) which inherits from Generic.
        # This automatically allows connections from FilePath (121) and DirPath (122)
        # due to PortRegistry's inheritance validation.
        self.add_input("folder", datatype="pathbase")
        self.add_input("filename", datatype="string")
        self.add_output("path_out", datatype="filepath")

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        try:
            folder = inputs.get("folder")
            fname = inputs.get("filename")
            
            if not folder or not fname:
                return {"path_out": None}
                
            base_path = folder if isinstance(folder, Path) else Path(str(folder))
            
            # If the input path resolves to an existing file, strip the filename
            # to get the parent directory. Otherwise, treat it as the base folder.
            base_dir = base_path.parent if base_path.is_file() else base_path
            
            return {"path_out": base_dir / str(fname)}
        except Exception as exc:
            log.error(f"Error joining path in {self.title}: {exc}")
            return {"path_out": None}

# ══════════════════════════════════════════════════════════════════════
# PathSplitNode — Separates a path into folder and filename
# ══════════════════════════════════════════════════════════════════════
@register_node
class PathSplitNode(ThreadedNode):
    """Splits a path into its parent directory and filename components."""

    node_class:        ClassVar[str]                 = "Basic"
    node_subclass:     ClassVar[str]                 = "Path"
    node_name:         ClassVar[Optional[str]]       = "Split Path"
    node_description:  ClassVar[Optional[str]]       = "Separates a full path into its parent folder and filename components."
    node_tags:         ClassVar[List[str]]           = ["path", "split", "folder", "filename", "utility"]
    node_icon:         ClassVar[str]                 = "arrows-split"

    def __init__(self, title: str = "Split Path", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)
        self.add_input("path_in", datatype="filepath")
        self.add_output("folder", datatype="dirpath")
        self.add_output("filename", datatype="string")

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        try:
            p = inputs.get("path_in")
            if p is None:
                return {"folder": None, "filename": None}
                
            path_obj = p if isinstance(p, Path) else Path(str(p))
            
            # Extract components using standard pathlib
            folder = path_obj.parent
            filename = path_obj.name
            
            # Graceful fallback for paths ending with a separator or root paths
            if not filename:
                filename = path_obj.stem if path_obj.stem else ""

            return {"folder": folder, "filename": filename}
        except Exception as exc:
            log.error(f"Error splitting path in {self.title}: {exc}")
            return {"folder": None, "filename": None}

# ══════════════════════════════════════════════════════════════════════
# FileNameResolverNode — Extracts name components from a path
# ══════════════════════════════════════════════════════════════════════
@register_node
class FileNameResolverNode(ThreadedNode):
    """Extracts the filename, stem, and file extension from a given path."""

    node_class:        ClassVar[str]                 = "Basic"
    node_subclass:     ClassVar[str]                 = "Path"
    node_name:         ClassVar[Optional[str]]       = "File Name Resolver"
    node_description:  ClassVar[Optional[str]]       = "Parses a path into its filename, stem (no extension), and suffix components."
    node_tags:         ClassVar[List[str]]           = ["path", "filename", "resolver", "string", "utility"]
    node_icon:         ClassVar[str]                 = "file-dots"

    def __init__(self, title: str = "File Name Resolver", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)
        self.add_input("path_in", datatype="filepath")
        self.add_output("filename", datatype="string")
        self.add_output("stem", datatype="string")
        self.add_output("extension", datatype="string")

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        try:
            in_val = inputs.get("path_in")
            if in_val is None:
                return {"filename": None, "stem": None, "extension": None}

            p = in_val if isinstance(in_val, Path) else Path(str(in_val))

            # Gracefully handle trailing slashes or root paths
            name = p.name or p.parent.name
            stem = p.stem if p.stem else name
            suffix = p.suffix

            return {
                "filename": name,
                "stem": stem,
                "extension": suffix
            }
        except Exception as exc:
            log.error(f"Error resolving filename in {self.title}: {exc}")
            return {"filename": None, "stem": None, "extension": None}

# ══════════════════════════════════════════════════════════════════════
# PathResolverNode — pure utility, no widgets
# ══════════════════════════════════════════════════════════════════════
@register_node
class PathResolverNode(ThreadedNode):
    """Resolve any incoming Path to its absolute filesystem form."""

    node_class:        ClassVar[str]                 = "Basic"
    node_subclass:     ClassVar[str]                 = "Path"
    node_name:         ClassVar[Optional[str]]       = "Path Resolver"
    node_description:  ClassVar[Optional[str]]       = "Resolves relative paths to absolute paths"
    node_tags:         ClassVar[List[str]]           = ["path", "resolve", "absolute", "utility"]
    node_icon:         ClassVar[str]                 = "folder-question"

    def __init__(self, title: str = "Resolve Path", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)
        self.add_input("path_in", datatype="pathbase")
        self.add_output("path_out", datatype="pathbase")

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        # V6 Status: This node is already perfectly compliant! (Pure data transform)
        try:
            in_val = inputs.get("path_in")
            if in_val is None:
                return {"path_out": None}
            p = in_val if isinstance(in_val, Path) else Path(str(in_val))
            return {"path_out": p.resolve()}
        except Exception as exc:
            log.error(f"Error resolving path in {self.title}: {exc}")
            return {"path_out": None}