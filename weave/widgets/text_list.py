# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

TextListWidget — an ordered list of text items.
===============================================

The Qt renderer of the declared ``list`` control kind
(:class:`weave.spec.fields.TextList`). The value is the list of strings.

Editable (the default): the field below the list adds an item (Enter or
``+``), ``−`` removes the current item, the arrows move it, and a
double-click edits it in place. Not editable: the list is read-only.
With a ``mode`` of ``"folder"`` or ``"file"``, ``…`` adds the path picked
in that dialog, unless it is listed already.
"""
from __future__ import annotations

from pathlib import Path
from typing import Any, List, Optional

from PySide6.QtCore import QObject, Qt
from PySide6.QtWidgets import (QFileDialog, QHBoxLayout, QLineEdit, QListWidget, QListWidgetItem,
                               QToolButton, QVBoxLayout, QWidget)

from weave.panel.mirror_contracts import MirrorContract
from weave.widgets.composite_value import CompositeValueWidget

__all__ = ["TextListWidget"]


class TextListWidget(CompositeValueWidget):
    """A ``QListWidget`` whose value is its items' text, in order."""

    def __init__(self, parent: Optional[QWidget] = None, placeholder: str = "",
                 editable: bool = True, mode: str = "") -> None:
        super().__init__(parent)
        self._editable = bool(editable)
        self._mode = mode or ""
        layout = QVBoxLayout(self)
        layout.setContentsMargins(0, 0, 0, 0)
        layout.setSpacing(2)
        self.list = QListWidget()
        self.list.setMinimumHeight(120)
        layout.addWidget(self.list)
        self.entry = QLineEdit()
        self.entry.setPlaceholderText(placeholder)
        self._buttons: List[QToolButton] = []
        if self._editable:
            row = QHBoxLayout()
            row.setContentsMargins(0, 0, 0, 0)
            row.addWidget(self.entry, 1)
            for text, tip, slot in (("+", "Add", self.add_entry), ("−", "Remove", self.remove_current),
                                    ("↑", "Move up", lambda: self.move_current(-1)),
                                    ("↓", "Move down", lambda: self.move_current(1))):
                b = QToolButton()
                b.setText(text)
                b.setToolTip(tip)
                b.clicked.connect(slot)
                row.addWidget(b)
                self._buttons.append(b)
            if self._mode:
                b = QToolButton()
                b.setText("…")
                b.setToolTip("Select Folder..." if self._mode == "folder" else "Select File...")
                b.clicked.connect(self.browse)
                row.addWidget(b)
                self._buttons.append(b)
            layout.addLayout(row)
            self.entry.returnPressed.connect(self.add_entry)
        else:
            self.entry.hide()
        self.list.itemChanged.connect(self._notify_value_changed)

    def _item(self, text: str) -> QListWidgetItem:
        item = QListWidgetItem(text)
        if self._editable:
            item.setFlags(item.flags() | Qt.ItemFlag.ItemIsEditable)
        return item

    # ── editing ─────────────────────────────────────────────────────

    def add_entry(self) -> None:
        """Append the field's text as an item (blank text adds nothing)."""
        text = self.entry.text().strip()
        if not text or not self._editable:
            return
        self.list.addItem(self._item(text))
        self.entry.clear()
        self._notify_value_changed()

    def browse(self) -> None:
        """Pick a folder or file (the ``mode``) and add its path."""
        # Parent None: inside a QGraphicsProxyWidget a widget parent would
        # spawn a ghost window (as in PathPickerWidget).
        if self._mode == "folder":
            picked = QFileDialog.getExistingDirectory(None, "Select Folder", "")
        else:
            picked, _ = QFileDialog.getOpenFileName(None, "Select File", "")
        if picked:
            self.add_path(picked)

    def add_path(self, path: str) -> None:
        """Append *path* (with forward slashes) unless it is listed already."""
        text = Path(path).as_posix() if path.strip() else ""
        if not text or not self._editable or text in self._read():
            return
        self.list.addItem(self._item(text))
        self.list.setCurrentRow(self.list.count() - 1)
        self._notify_value_changed()

    def remove_current(self) -> None:
        row = self.list.currentRow()
        if row < 0 or not self._editable:
            return
        self.list.takeItem(row)
        self._notify_value_changed()

    def move_current(self, step: int) -> None:
        row = self.list.currentRow()
        to = row + step
        if row < 0 or not 0 <= to < self.list.count() or not self._editable:
            return
        item = self.list.takeItem(row)
        self.list.insertItem(to, item)
        self.list.setCurrentRow(to)
        self._notify_value_changed()

    # ── CompositeValueWidget hooks ─────────────────────────────────

    def _read(self) -> Any:
        return [self.list.item(i).text() for i in range(self.list.count())]

    def _write(self, value: Any) -> None:
        items = value if isinstance(value, (list, tuple)) else ([] if value is None else [value])
        self.list.clear()
        for v in items:
            self.list.addItem(self._item("" if v is None else str(v)))

    def _internal_signal_sources(self) -> List[QObject]:
        return [self.list]

    def placeholder(self) -> str:
        return self.entry.placeholderText()

    def editable(self) -> bool:
        return self._editable

    def mode(self) -> str:
        return self._mode

    __mirror__ = MirrorContract(
        clone=lambda src, _b: TextListWidget(placeholder=src.placeholder(), editable=src.editable(),
                                             mode=src.mode()),
        default_datatype="list",
        suppress_on_write=True,
    )
