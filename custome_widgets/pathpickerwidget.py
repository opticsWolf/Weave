# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf
SPDX-License-Identifier: Apache-2.0
pathpickerwidget.py
------------------
Custom composite widget for selecting, saving, or creating file/folder paths 
via native dialogs.

Provides a robust public API (`get_path`, `set_path`, `create_path`), an explicit Qt signal
(`path_changed`), and a `user=True` Property to ensure deterministic integration 
with Weave's WidgetCore, NodePanel sync engine, and mirror factory system.
"""

import os
from typing import Optional, List, Literal

from PySide6.QtCore import Signal, Property
from PySide6.QtWidgets import QWidget, QHBoxLayout, QLineEdit, QPushButton, QFileDialog


class PathPickerWidget(QWidget):
    """A composite widget for selecting, saving, or creating file/folder paths.

    Wraps a ``QLineEdit`` and a ``QPushButton`` in a horizontal layout.
    Clicking the button opens either an open, save, existing directory, 
    or new-folder dialog based on the configured mode. Updates the line edit 
    with the selected/typed path and emits the explicit ``path_changed`` signal.

    Attributes:
        line_edit (QLineEdit): The text field displaying the current path.
        btn_browse (QPushButton): The button that triggers the file/folder dialog.
        path_changed (Signal[str]): Emitted whenever the path value changes programmatically or via UI interaction.
    """

    # Explicit signal for deterministic WidgetCore integration
    path_changed = Signal(str)

    def __init__(
        self,
        parent: Optional[QWidget] = None,
        mode: Literal["file", "folder", "save_file", "new_folder"] = "file",
        filters: Optional[List[str]] = None,
    ) -> None:
        """Initialize the PathPickerWidget.

        Args:
            parent: The parent widget in the Qt hierarchy. Defaults to ``None``.
            mode: Dialog behavior mode. Options are:
                  - ``"file"``: Select an existing file.
                  - ``"folder"``: Select an existing directory.
                  - ``"save_file"``: Choose a path for saving/creating a new file.
                  - ``"new_folder"``: Pick a parent directory and type a name to create a new folder.
            filters: A list of filter strings for file selection (e.g., 
                     ``["Text Files (*.txt)", "All Files (*)"]``). 
                     Filters are joined with Qt's separator ``;;``. If ``None`` 
                     or empty, defaults to showing all files. Ignored in folder/new_folder modes.

        Raises:
            ValueError: If ``mode`` is not one of the supported options.
        """
        if mode not in ("file", "folder", "save_file", "new_folder"):
            raise ValueError("mode must be 'file', 'folder', 'save_file', or 'new_folder'.")

        super().__init__(parent)
        self._mode = mode
        self._filters = filters if filters is not None else []

        layout = QHBoxLayout(self)
        layout.setContentsMargins(0, 0, 0, 0)
        layout.setSpacing(4)

        self.line_edit = QLineEdit()
        self.btn_browse = QPushButton("...")
        self.btn_browse.setFixedWidth(30)

        layout.addWidget(self.line_edit)
        layout.addWidget(self.btn_browse)  # Fixed: was missing 'self.'

        # Wire internal signal to our public API for consistency.
        self.line_edit.textChanged.connect(self.path_changed.emit)
        self.btn_browse.clicked.connect(self._open_dialog)

    def _open_dialog(self) -> None:
        """Open the appropriate native dialog and update the line edit."""
        selected_path = ""

        if self._mode == "file":
            filter_str = ";;".join(self._filters) if self._filters else "All Files (*)"
            path, _ = QFileDialog.getOpenFileName(
                self, "Select File", "", filter_str
            )
            selected_path = path

        elif self._mode == "folder":
            selected_path = QFileDialog.getExistingDirectory(self, "Select Folder", "")

        elif self._mode == "save_file":
            filter_str = ";;".join(self._filters) if self._filters else "All Files (*)"
            path, _ = QFileDialog.getSaveFileName(
                self, "Save File", "", filter_str
            )
            selected_path = path

        elif self._mode == "new_folder":
            # Qt does not provide a native single-step "create folder" dialog.
            parent_dir = QFileDialog.getExistingDirectory(self, "Select Parent Directory", "")
            if not parent_dir:
                return
            suggested_name = os.path.join(parent_dir, "NewFolder")
            self.line_edit.setText(suggested_name)
            self.line_edit.selectAll()
            self.line_edit.setFocus()
            return

        if selected_path:
            self.set_path(selected_path)

    def get_path(self) -> str:
        """Returns the current path string from the line edit."""
        return self.line_edit.text()

    def set_path(self, path: str) -> None:
        """Sets the path in the line edit. The signal is emitted automatically."""
        if self.line_edit.text() != path:
            # setText() natively triggers textChanged, which is bound to path_changed.emit
            self.line_edit.setText(path)

    def create_path(self, path: Optional[str] = None) -> bool:
        """Safely creates the file or folder at the specified path.

        Args:
            path: The target path. Defaults to the current line edit value if ``None``.

        Returns:
            True if the path was created successfully, False otherwise.
        """
        target = path if path is not None else self.get_path()
        if not target or not os.path.isabs(target):
            return False

        try:
            if os.path.isdir(target):
                os.makedirs(target, exist_ok=True)
            elif os.path.isfile(target):
                with open(target, "a"):
                    pass
            else:
                ext = os.path.splitext(target)[1].lower()
                if ext in (".txt", ".json", ".csv", ".py", ".xml", ".yaml", ".yml", ".log"):
                    with open(target, "a"):
                        pass
                else:
                    os.makedirs(target, exist_ok=True)
            return True
        except OSError as e:
            print(f"[PathPickerWidget] Failed to create path '{target}': {e}")
            return False

    # ========================================================================
    # Qt Meta-Object Integration for NodePanel Sync
    # ========================================================================
    
    path_value = Property(str, fget=get_path, fset=set_path, notify=path_changed, user=True)


# ========================================================================
# Auto-Registration with Weave's Mirror Factory
# ========================================================================
from weave.panel.mirror_factories import register_mirror_factory

def _clone_path_picker(src: PathPickerWidget, binding) -> PathPickerWidget:
    """Creates a functional clone of the widget for the NodePanel."""
    w = PathPickerWidget(mode=src._mode, filters=src._filters)
    w.set_path(src.get_path())
    return w

# Execute exactly once when the module is imported. 
register_mirror_factory(
    widget_type=PathPickerWidget,
    factory=_clone_path_picker,
    signal_name="path_changed"
)
