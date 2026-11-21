# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

PathHistoryPicker — path picker whose text field is an editable dropdown
remembering the last selected paths (MRU, capped). Modes: ``folder``,
``file`` and ``save_file`` (a file that may not exist yet -- the dialog
never asks to overwrite, picking is naming, not writing). Value =
current path string; the history is exposed via
:meth:`history` / :meth:`set_history` so hosting nodes can persist it in
their state.
"""

from __future__ import annotations

from typing import Any, List, Literal, Optional

from PySide6.QtCore import QObject
from PySide6.QtWidgets import QComboBox, QFileDialog, QHBoxLayout, QLineEdit, QWidget

from weave.widgets.composite_value import CompositeValueWidget
from weave.widgets.sync_button import SyncButton
from weave.panel.mirror_contracts import MirrorContract


class PathHistoryPicker(CompositeValueWidget):
    """Editable dropdown of recent paths plus a native picker dialog."""

    MAX_HISTORY = 12

    def __init__(
        self,
        parent: Optional[QWidget] = None,
        mode: Literal["folder", "file", "save_file"] = "folder",
        filters: Optional[List[str]] = None,
        keep: Optional[int] = None,
    ) -> None:
        if mode not in ("folder", "file", "save_file"):
            raise ValueError("mode must be 'folder', 'file' or 'save_file'.")
        super().__init__(parent)
        self._mode = mode
        self._filters = list(filters) if filters is not None else []
        if keep is not None:
            self.MAX_HISTORY = int(keep)

        layout = QHBoxLayout(self)
        layout.setContentsMargins(0, 0, 0, 0)
        layout.setSpacing(4)

        self._combo = QComboBox()
        self._combo.setEditable(True)
        self._combo.setInsertPolicy(QComboBox.InsertPolicy.NoInsert)
        self._combo.setToolTip("Recent selections are kept in the dropdown.")
        layout.addWidget(self._combo, stretch=1)

        action = {"folder": "Open", "file": "Import", "save_file": "Save"}[mode]
        self.btn_browse = SyncButton(initial_text=action, show_label=False)
        self.btn_browse.set_tooltip({
            "folder": "Select Folder...",
            "file": "Select File...",
            "save_file": "Choose or Name a File...",
        }[mode])
        self.btn_browse.setFixedWidth(30)
        layout.addWidget(self.btn_browse)

        self._combo.lineEdit().textChanged.connect(self._notify_value_changed)
        self._combo.lineEdit().editingFinished.connect(self._commit_current)
        self._combo.activated.connect(self._on_activated)
        self.btn_browse.clicked.connect(self._open_dialog)

    @property
    def line_edit(self) -> QLineEdit:
        """The text field (as on :class:`PathPickerWidget`)."""
        return self._combo.lineEdit()

    def get_path(self) -> str:
        return self.get_value()

    def set_path(self, path: Any) -> None:
        self.set_value("" if path is None else str(path))

    # -- history ---------------------------------------------------------

    def history(self) -> List[str]:
        return [self._combo.itemText(i) for i in range(self._combo.count())]

    def set_history(self, paths: List[str]) -> None:
        current = self._combo.currentText()
        # Block the line edit too: clear()/addItem() mutate the edit text
        # and would leak intermediate values into the change signal.
        line = self._combo.lineEdit()
        self._combo.blockSignals(True)
        line.blockSignals(True)
        self._combo.clear()
        for p in list(paths or [])[: self.MAX_HISTORY]:
            self._combo.addItem(str(p))
        self._combo.setEditText(current)
        line.blockSignals(False)
        self._combo.blockSignals(False)

    def _remember(self, path: str) -> None:
        path = path.strip()
        if not path:
            return
        entries = [path] + [p for p in self.history() if p != path]
        self.set_history(entries[: self.MAX_HISTORY])

    def _commit_current(self) -> None:
        self._remember(self._combo.currentText())

    def _on_activated(self, index: int) -> None:
        self._remember(self._combo.itemText(index))
        self._notify_value_changed()

    def _open_dialog(self) -> None:
        # Parent None: inside a QGraphicsProxyWidget a widget parent
        # would spawn a ghost window (same fix as PathPickerWidget).
        start = self._combo.currentText().strip()
        if self._mode == "folder":
            selected = QFileDialog.getExistingDirectory(None, "Select Folder", start)
        else:
            filter_str = ";;".join(self._filters) if self._filters else "All Files (*)"
            if self._mode == "save_file":
                selected, _ = QFileDialog.getSaveFileName(
                    None, "Choose File", start, filter_str,
                    options=QFileDialog.Option.DontConfirmOverwrite,
                )
            else:
                selected, _ = QFileDialog.getOpenFileName(
                    None, "Select File", start, filter_str
                )
        if selected:
            self.set_value(selected)
            self._remember(selected)

    # -- CompositeValueWidget contract -----------------------------------

    def _read(self) -> str:
        return self._combo.currentText()

    def _write(self, value: Any) -> None:
        text = str(value) if value is not None else ""
        self._combo.setEditText(text)

    def _internal_signal_sources(self) -> List[QObject]:
        return [self._combo, self._combo.lineEdit()]

    __mirror__ = MirrorContract(
        clone=lambda src, _b: PathHistoryPicker(
            mode=src._mode, filters=list(src._filters), keep=src.MAX_HISTORY,
        )
    )
