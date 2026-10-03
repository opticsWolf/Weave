# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

The Manage Layouts dialog (``docs/NODE_GROUPS_PLAN.md`` §9, session
layouts).

Edits a copy of the file's layout list: rename (double-click or the
button), duplicate, move up and down (the order is Ctrl+1…9) and
remove.  Nothing changes until OK; :meth:`ManageLayoutsDialog.result_entries`
then hands :meth:`LayoutCommandsMixin.edit_layouts` the new list as
``(name, source index, is copy)`` entries, applied as one undo step.
"""

from __future__ import annotations

from typing import List, Optional, Tuple

from lace.frameless_dialog import FramelessLaceDialog
from PySide6.QtCore import Qt
from PySide6.QtWidgets import (
    QDialogButtonBox, QHBoxLayout, QLabel, QListWidget, QListWidgetItem,
    QPushButton, QVBoxLayout, QWidget,
)

__all__ = ["ManageLayoutsDialog"]

#: Item data roles: the index of the layout an entry came from, its
#: name, and whether it is a duplicate.
_SOURCE = Qt.ItemDataRole.UserRole
_NAME = Qt.ItemDataRole.UserRole + 1
_COPY = Qt.ItemDataRole.UserRole + 2


class ManageLayoutsDialog(FramelessLaceDialog):
    """Rename, duplicate, reorder and remove a file's layouts.

    Args:
        names: The layouts' names, in order.
        active: The active layout's name, marked in the list.
        limit: The most layouts a file holds (duplicating stops there).
        parent: The window to centre on.
    """

    def __init__(self, names: List[str], active: Optional[str], limit: int,
                 parent: Optional[QWidget] = None) -> None:
        super().__init__(parent, resizable=True)
        self.setWindowTitle("Manage Layouts")
        self._active_source = names.index(active) if active in names else None
        self._limit = limit

        layout = self.contentLayout()
        layout.setContentsMargins(14, 12, 14, 12)
        layout.setSpacing(10)

        self.hint = QLabel(f"Ctrl+1…{limit} apply the layouts in this order.")
        layout.addWidget(self.hint)

        row = QHBoxLayout()
        self.list = QListWidget()
        self.list.setEditTriggers(QListWidget.EditTrigger.DoubleClicked
                                  | QListWidget.EditTrigger.EditKeyPressed)
        row.addWidget(self.list, 1)

        column = QVBoxLayout()
        self.rename_button = QPushButton("Rename")
        self.duplicate_button = QPushButton("Duplicate")
        self.up_button = QPushButton("Move Up")
        self.down_button = QPushButton("Move Down")
        self.remove_button = QPushButton("Remove")
        self.rename_button.clicked.connect(self._rename)
        self.duplicate_button.clicked.connect(self.duplicate)
        self.up_button.clicked.connect(lambda: self.move(-1))
        self.down_button.clicked.connect(lambda: self.move(1))
        self.remove_button.clicked.connect(self.remove)
        for button in (self.rename_button, self.duplicate_button, self.up_button,
                       self.down_button, self.remove_button):
            column.addWidget(button)
        column.addStretch(1)
        row.addLayout(column)
        layout.addLayout(row, 1)

        for index, name in enumerate(names):
            self._add_item(name, index)
        self.list.itemChanged.connect(self._on_item_changed)
        self.list.currentRowChanged.connect(self._update_buttons)

        self.buttons = QDialogButtonBox(QDialogButtonBox.StandardButton.Ok
                                        | QDialogButtonBox.StandardButton.Cancel)
        self.buttons.accepted.connect(self.accept)
        self.buttons.rejected.connect(self.reject)
        layout.addWidget(self.buttons)

        if self.list.count():
            self.list.setCurrentRow(0)
        self._update_buttons()
        self.resize(420, 320)

    # ── Result ───────────────────────────────────────────────────────────

    def result_entries(self) -> List[Tuple[str, int, bool]]:
        """The edited list: ``(name, index of the layout it came from,
        whether it is a duplicate)``."""
        entries = []
        for row in range(self.list.count()):
            item = self.list.item(row)
            entries.append((self._item_name(item), int(item.data(_SOURCE)),
                            bool(item.data(_COPY))))
        return entries

    # ── Verbs ────────────────────────────────────────────────────────────

    def rename(self, row: int, name: str) -> bool:
        """Rename the entry at *row*; False (unchanged) for an empty or
        taken name."""
        item = self.list.item(row)
        if item is None:
            return False
        name = name.strip()
        if not name or name in self._names(skip=row):
            return False
        self.list.blockSignals(True)
        item.setText(name)
        item.setData(_NAME, name)
        self.list.blockSignals(False)
        return True

    def duplicate(self) -> None:
        """Copy the current entry below it, as “<name> copy”."""
        row = self.list.currentRow()
        item = self.list.item(row)
        if item is None or self.list.count() >= self._limit:
            return
        name = self._unused(f"{self._item_name(item)} copy")
        self._add_item(name, int(item.data(_SOURCE)), row + 1, copy=True)
        self.list.setCurrentRow(row + 1)

    def move(self, step: int) -> None:
        row = self.list.currentRow()
        target = row + step
        if row < 0 or not 0 <= target < self.list.count():
            return
        item = self.list.takeItem(row)
        self.list.insertItem(target, item)
        self.list.setCurrentRow(target)

    def remove(self) -> None:
        row = self.list.currentRow()
        if row >= 0:
            self.list.takeItem(row)
        self._update_buttons()

    # ── Internals ────────────────────────────────────────────────────────

    def _add_item(self, name: str, source: int, row: Optional[int] = None,
                  copy: bool = False) -> None:
        item = QListWidgetItem()
        item.setFlags(item.flags() | Qt.ItemFlag.ItemIsEditable)
        item.setData(_SOURCE, source)
        item.setData(_NAME, name)
        item.setData(_COPY, copy)
        # The active layout's entry (not its copies) is bold.
        font = item.font()
        font.setBold(not copy and source == self._active_source)
        item.setFont(font)
        self.list.blockSignals(True)
        item.setText(name)
        if row is None:
            self.list.addItem(item)
        else:
            self.list.insertItem(row, item)
        self.list.blockSignals(False)
        self._update_buttons()

    @staticmethod
    def _item_name(item: QListWidgetItem) -> str:
        return str(item.data(_NAME))

    def _names(self, skip: int = -1) -> List[str]:
        return [self._item_name(self.list.item(r)) for r in range(self.list.count())
                if r != skip]

    def _unused(self, stem: str) -> str:
        names = set(self._names())
        if stem not in names:
            return stem
        n = 2
        while f"{stem} {n}" in names:
            n += 1
        return f"{stem} {n}"

    def _rename(self) -> None:
        item = self.list.currentItem()
        if item is not None:
            self.list.editItem(item)

    def _on_item_changed(self, item: QListWidgetItem) -> None:
        """An in-place edit: keep it if the name is free, else put the
        old name back."""
        row = self.list.row(item)
        if not self.rename(row, item.text()):
            self.list.blockSignals(True)
            item.setText(self._item_name(item))
            self.list.blockSignals(False)

    def _update_buttons(self, *_args) -> None:
        row = self.list.currentRow()
        has = row >= 0
        self.rename_button.setEnabled(has)
        self.duplicate_button.setEnabled(has and self.list.count() < self._limit)
        self.up_button.setEnabled(has and row > 0)
        self.down_button.setEnabled(has and row < self.list.count() - 1)
        self.remove_button.setEnabled(has)
