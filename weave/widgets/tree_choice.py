# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

TreeChoiceWidget — a pick (or ticks) out of a tree of items.
============================================================

The Qt renderer of the declared ``tree`` control kind
(:class:`weave.spec.fields.Tree`). Items are schema rows:
``{"label", "value", "children"}``.

* Not checkable: the value is the current item's value (``None``).
* Checkable: every item has a tick box, a parent ticks its children
  (Qt's auto-tristate), and the value is the list of ticked values in
  tree order: every fully ticked item, a parent included once all its
  children are.
"""
from __future__ import annotations

from typing import Any, Dict, List, Optional

from PySide6.QtCore import QObject, Qt
from PySide6.QtWidgets import QTreeWidget, QTreeWidgetItem, QVBoxLayout, QWidget

from weave.panel.mirror_contracts import MirrorContract
from weave.widgets.composite_value import CompositeValueWidget

__all__ = ["TreeChoiceWidget"]

_VALUE = Qt.ItemDataRole.UserRole


class TreeChoiceWidget(CompositeValueWidget):
    """A ``QTreeWidget`` whose value is the picked value or the ticked values."""

    def __init__(self, parent: Optional[QWidget] = None, options: Optional[List[Dict[str, Any]]] = None,
                 checkable: bool = False) -> None:
        super().__init__(parent)
        self._options = list(options or [])
        self._checkable = bool(checkable)
        layout = QVBoxLayout(self)
        layout.setContentsMargins(0, 0, 0, 0)
        self.tree = QTreeWidget()
        self.tree.setHeaderHidden(True)
        self.tree.setMinimumHeight(150)
        layout.addWidget(self.tree)
        self._add(self.tree.invisibleRootItem(), self._options)
        self.tree.expandAll()
        if self._checkable:
            self.tree.itemChanged.connect(self._notify_value_changed)
        else:
            self.tree.currentItemChanged.connect(self._notify_value_changed)

    def _add(self, parent: QTreeWidgetItem, items: List[Dict[str, Any]]) -> None:
        for spec in items:
            item = QTreeWidgetItem(parent, [str(spec.get("label", ""))])
            item.setData(0, _VALUE, spec.get("value", spec.get("label")))
            if self._checkable:
                flags = item.flags() | Qt.ItemFlag.ItemIsUserCheckable
                if spec.get("children"):
                    flags |= Qt.ItemFlag.ItemIsAutoTristate
                item.setFlags(flags)
                item.setCheckState(0, Qt.CheckState.Unchecked)
            self._add(item, spec.get("children") or [])

    def _items(self) -> List[QTreeWidgetItem]:
        """Every item, depth first in tree order."""
        out: List[QTreeWidgetItem] = []

        def walk(item: QTreeWidgetItem) -> None:
            for i in range(item.childCount()):
                child = item.child(i)
                out.append(child)
                walk(child)
        walk(self.tree.invisibleRootItem())
        return out

    # ── CompositeValueWidget hooks ─────────────────────────────────

    def _read(self) -> Any:
        if self._checkable:
            return [it.data(0, _VALUE) for it in self._items()
                    if it.checkState(0) == Qt.CheckState.Checked]
        current = self.tree.currentItem()
        return None if current is None else current.data(0, _VALUE)

    def _write(self, value: Any) -> None:
        items = self._items()
        if self._checkable:
            ticked = list(value or [])
            # Leaves first decide; auto-tristate parents follow them.
            for it in items:
                if it.childCount() == 0:
                    it.setCheckState(0, Qt.CheckState.Checked if it.data(0, _VALUE) in ticked
                                     else Qt.CheckState.Unchecked)
            for it in items:
                if it.childCount() and it.data(0, _VALUE) in ticked:
                    it.setCheckState(0, Qt.CheckState.Checked)
            return
        match = next((it for it in items if it.data(0, _VALUE) == value), None)
        self.tree.setCurrentItem(match)
        if match is None:
            self.tree.clearSelection()

    def _internal_signal_sources(self) -> List[QObject]:
        return [self.tree]

    def options(self) -> List[Dict[str, Any]]:
        return list(self._options)

    def checkable(self) -> bool:
        return self._checkable

    __mirror__ = MirrorContract(
        clone=lambda src, _b: TreeChoiceWidget(options=src.options(), checkable=src.checkable()),
        default_datatype="any",
        suppress_on_write=True,
    )
