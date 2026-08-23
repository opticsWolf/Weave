# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

PathHistoryPicker — path picker whose text field is an editable dropdown
remembering the last selected paths (MRU, capped). Modes: ``folder`` and
``file``. Value = current path string; the history is exposed via
:meth:`history` / :meth:`set_history` so hosting nodes can persist it in
their state.
"""

from __future__ import annotations

from typing import Any, List, Literal, Optional

from PySide6.QtCore import QObject
from PySide6.QtWidgets import QComboBox, QFileDialog, QHBoxLayout, QWidget

from weave.widgets.composite_value import CompositeValueWidget
from weave.widgets.sync_button import SyncButton
from weave.panel.mirror_contracts import MirrorContract


class PathHistoryPicker(CompositeValueWidget):
    """Editable dropdown of recent paths plus a native picker dialog."""

    MAX_HISTORY = 12

    def __init__(
        self,
        parent: Optional[QWidget] = None,
        mode: Literal["folder", "file"] = "folder",
        filters: Optional[List[str]] = None,
    ) -> None:
        if mode not in ("folder", "file"):
            raise ValueError("mode must be 'folder' or 'file'.")
        super().__init__(parent)
        self._mode = mode
        self._filters = list(filters) if filters is not None else []

        layout = QHBoxLayout(self)
        layout.setContentsMargins(0, 0, 0, 0)
        layout.setSpacing(4)

        self._combo = QComboBox()
        self._combo.setEditable(True)
        self._combo.setInsertPolicy(QComboBox.InsertPolicy.NoInsert)
        self._combo.setToolTip("Recent selections are kept in the dropdown.")
        layout.addWidget(self._combo, stretch=1)

        action = "Open" if mode == "folder" else "Import"
        self.btn_browse = SyncButton(initial_text=action, show_label=False)
        self.btn_browse.set_tooltip(
            "Select Folder..." if mode == "folder" else "Select File..."
        )
        self.btn_browse.setFixedWidth(30)
        layout.addWidget(self.btn_browse)

        self._combo.lineEdit().textChanged.connect(self._notify_value_changed)
        self._combo.lineEdit().editingFinished.connect(self._commit_current)
        self._combo.activated.connect(self._on_activated)
        self.btn_browse.clicked.connect(self._open_dialog)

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
        if self._mode == "folder":
            selected = QFileDialog.getExistingDirectory(None, "Select Folder", "")
        else:
            filter_str = ";;".join(self._filters) if self._filters else "All Files (*)"
            selected, _ = QFileDialog.getOpenFileName(
                None, "Select File", "", filter_str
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
            mode=src._mode, filters=list(src._filters),
        )
    )
