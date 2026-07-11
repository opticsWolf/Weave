# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

PathPickerWidget — composite path picker with native dialog integration.
=========================================================================

Builds on :class:`CompositeValueWidget`, so the USER property,
signal-blocking on programmatic writes, change-signal dedup, and
Qt-meta integration are inherited.  Only the constructor and the three
subclass hooks are local code.
"""

from __future__ import annotations

from pathlib import Path
from typing import Any, List, Literal, Optional

from PySide6.QtCore import QObject
from PySide6.QtWidgets import (
    QFileDialog, QHBoxLayout, QLineEdit, QWidget,
)

from weave.default_widgets.composite_value import CompositeValueWidget
from weave.default_widgets.sync_button import SyncButton
from weave.logger import get_logger
from weave.panel.mirror_contracts import MirrorContract

log = get_logger("PathPicker")


class PathPickerWidget(CompositeValueWidget):
    """Composite widget for selecting file/folder paths via native dialogs.

    Modes
    -----
    ``file``        Open existing file.
    ``folder``      Choose existing directory.
    ``save_file``   Save dialog (returns path, file may not exist yet).
    ``new_folder``  Choose parent + suggest a new folder name (caller
                    can call :meth:`create_path` to materialise it).
    """

    def __init__(
        self,
        parent: Optional[QWidget] = None,
        mode: Literal["file", "folder", "save_file", "new_folder"] = "file",
        filters: Optional[List[str]] = None,
    ) -> None:
        if mode not in ("file", "folder", "save_file", "new_folder"):
            raise ValueError("mode must be 'file', 'folder', 'save_file', or 'new_folder'.")

        super().__init__(parent)
        self._mode = mode
        self._filters = list(filters) if filters is not None else []

        layout = QHBoxLayout(self)
        layout.setContentsMargins(0, 0, 0, 0)
        layout.setSpacing(4)

        self.line_edit = QLineEdit()

        # Map modes to semantic SyncButton labels and distinct tooltips
        mode_action_map = {
            "file": "Import",         # Triggers "folder-open" icon
            "folder": "Open",       # Triggers "folder-open" icon
            "save_file": "Save",    # Triggers "device-floppy" icon (Green)
            "new_folder": "Open"    # Triggers "folder-open" icon
        }

        mode_tooltip_map = {
            "file": "Select File...",
            "folder": "Select Folder...",
            "save_file": "Save File As...",
            "new_folder": "Create New Folder..."
        }

        action_label = mode_action_map.get(self._mode, "Open")
        tooltip_text = mode_tooltip_map.get(self._mode, "Browse...")

        # Initialize SyncButton using the mapped action but hiding the label
        self.btn_browse = SyncButton(initial_text=action_label, show_label=False)
        self.btn_browse.set_tooltip(tooltip_text)
        self.btn_browse.setFixedWidth(30)

        layout.addWidget(self.line_edit)
        layout.addWidget(self.btn_browse)

        # Inner-widget change signal → CompositeValueWidget notify path.
        self.line_edit.textChanged.connect(self._notify_value_changed)
        self.btn_browse.clicked.connect(self._open_dialog)

    # ── CompositeValueWidget hooks ─────────────────────────────────

    def _read(self) -> str:
        return self.line_edit.text()

    def _write(self, value: Any) -> None:
        self.line_edit.setText(str(value) if value is not None else "")

    def _internal_signal_sources(self) -> List[QObject]:
        return [self.line_edit]

    # ── Convenience aliases (preserved from prior API) ─────────────

    def get_path(self) -> str:
        return self._read()

    def set_path(self, path: Any) -> None:
        self.set_value(path)

    # ── Native dialogs ─────────────────────────────────────────────

    def _open_dialog(self) -> None:
        selected_path = ""

        if self._mode == "file":
            filter_str = ";;".join(self._filters) if self._filters else "All Files (*)"
            path, _ = QFileDialog.getOpenFileName(None, "Select File", "", filter_str)
            selected_path = path

        elif self._mode == "folder":
            # FIX: Change 'self' to 'None' to prevent the QGraphicsProxyWidget ghost window
            selected_path = QFileDialog.getExistingDirectory(None, "Select Folder", "")

        elif self._mode == "save_file":
            filter_str = ";;".join(self._filters) if self._filters else "All Files (*)"
            path, _ = QFileDialog.getSaveFileName(None, "Save File", "", filter_str)
            selected_path = path

        elif self._mode == "new_folder":
            parent_dir = QFileDialog.getExistingDirectory(None, "Select Parent Directory", "")

            suggested = Path(parent_dir) / "NewFolder"
            try:
                rel = suggested.relative_to(Path.cwd(), walk_up=True)
                self.set_path(str(rel))
            except (ValueError, TypeError):
                self.set_path(str(suggested))

            self.line_edit.selectAll()
            self.line_edit.setFocus()
            return

        if selected_path:
            p = Path(selected_path)
            try:
                rel = p.relative_to(Path.cwd(), walk_up=True)
                self.set_path(str(rel))
            except (ValueError, TypeError):
                self.set_path(str(p))

    # ── Filesystem materialisation ─────────────────────────────────

    def create_path(self, path: Optional[str] = None) -> bool:
        """Create the file or folder at *path* (or the line edit value)."""
        target = path if path is not None else self.get_path()
        if not target:
            return False

        p = Path(target)
        if not p.is_absolute():
            return False

        try:
            if p.is_dir():
                p.mkdir(parents=True, exist_ok=True)
            elif p.is_file():
                p.touch(exist_ok=True)
            else:
                ext = p.suffix.lower()
                if ext in (".txt", ".json", ".csv", ".py", ".xml", ".yaml", ".yml", ".log"):
                    p.parent.mkdir(parents=True, exist_ok=True)
                    p.touch(exist_ok=True)
                else:
                    p.mkdir(parents=True, exist_ok=True)
            return True
        except OSError as e:
            log.warning("Failed to create path '%s': %s", target, e)
            return False

    # ── Mirror contract: clone constructor state only ──────────────
    #
    # Value sync flows through the inherited USER property.

    __mirror__ = MirrorContract(
        clone=lambda src, _b: PathPickerWidget(
            mode=src._mode, filters=list(src._filters),
        ),
    )
