# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

The Plugin Manager — the user-facing half of hot load
(``docs/HOT_RELOAD_PLAN.md`` §3.6, Phase 2).

Lists every suite the session can see, shipped and user-supplied, and
loads one on request.  Three things it deliberately does *not* do:

* **It does not load anything on its own.**  Discovery reads the
  filesystem; import happens when a person clicks Load.  A directory a
  user (or an agent) can write to must never be executed just because a
  window was opened.
* **It does not hide a failure.**  A suite that will not import stays
  listed, with its error, because being listed is how anyone finds out
  it is broken.
* **It does not reload.**  A suite that is already imported says so;
  making a second load *mean* something is Phase 3, and pretending
  otherwise would be the more confusing answer.

Loading also rehydrates: any placeholder on the canvas whose class the
new suite provides comes back as the real node, in place, with its data
and its wires (§3.3).
"""

from __future__ import annotations

from typing import Any, Optional

from PySide6.QtCore import Qt
from PySide6.QtWidgets import (
    QAbstractItemView, QDialog, QDialogButtonBox, QHBoxLayout, QHeaderView,
    QLabel, QMessageBox, QPushButton, QTreeWidget, QTreeWidgetItem,
    QVBoxLayout,
)

from weave.engine.suite_loader import (
    SuiteInfo, SuiteReport, discover_suites, load_suite, user_plugin_dir,
)
from weave.logger import get_logger

log = get_logger("PluginManager")

__all__ = ["PluginManagerDialog", "load_suite_into_session"]


def load_suite_into_session(name: str, canvas=None, registry=None) -> SuiteReport:
    """Load the suite *name* and bring back anything waiting on it.

    The single entry point for "make this suite available now": the
    Plugin Manager calls it, and so does anything else that wants a
    suite loaded with the canvas kept consistent.
    """
    report = load_suite(name, registry)
    if not (report.ok and report.committed) or canvas is None:
        return report

    try:
        from weave.canvas.rehydrate import rehydrate_placeholders
        rehydration = rehydrate_placeholders(canvas, registry)
    except Exception as exc:  # noqa: BLE001 — a failed rehydration must
        # not undo a successful load; the placeholders still hold their data.
        log.exception("Rehydration after loading '%s' failed", name)
        report.note = f"loaded, but placeholders were not rebuilt: {exc!r}"
        return report

    report.rehydrated = tuple(rehydration.revived)
    return report


class PluginManagerDialog(QDialog):
    """Modeless list of discovered suites with a Load button."""

    def __init__(self, canvas=None, parent=None, registry=None) -> None:
        super().__init__(parent)
        self._canvas = canvas
        self._registry = registry

        self.setWindowTitle("Plugins")
        self.setMinimumSize(560, 340)

        layout = QVBoxLayout(self)

        self._tree = QTreeWidget(self)
        self._tree.setColumnCount(3)
        self._tree.setHeaderLabels(["Suite", "Origin", "Status"])
        self._tree.setRootIsDecorated(False)
        self._tree.setSelectionMode(QAbstractItemView.SelectionMode.SingleSelection)
        self._tree.setAlternatingRowColors(True)
        header = self._tree.header()
        header.setSectionResizeMode(0, QHeaderView.ResizeMode.Stretch)
        self._tree.itemSelectionChanged.connect(self._sync_buttons)
        self._tree.itemDoubleClicked.connect(lambda *_: self._load_selected())
        layout.addWidget(self._tree)

        self._hint = QLabel(self)
        self._hint.setWordWrap(True)
        self._hint.setTextFormat(Qt.TextFormat.PlainText)
        layout.addWidget(self._hint)

        buttons = QHBoxLayout()
        self._load_button = QPushButton("Load", self)
        self._load_button.clicked.connect(self._load_selected)
        buttons.addWidget(self._load_button)

        self._reload_button = QPushButton("Reload", self)
        self._reload_button.setToolTip(
            "Re-import the suite and swap every node on the canvas onto the "
            "new code, keeping position, values and connections.  One Ctrl+Z "
            "puts the session back.")
        self._reload_button.clicked.connect(self._reload_selected)
        buttons.addWidget(self._reload_button)

        refresh = QPushButton("Refresh", self)
        refresh.clicked.connect(self.refresh)
        buttons.addWidget(refresh)
        buttons.addStretch(1)

        box = QDialogButtonBox(QDialogButtonBox.StandardButton.Close, self)
        box.rejected.connect(self.reject)
        buttons.addWidget(box)
        layout.addLayout(buttons)

        self.refresh()

    # ── population ────────────────────────────────────────────────────────

    def refresh(self) -> None:
        """Re-scan the filesystem.  Imports nothing."""
        self._tree.clear()
        for info in discover_suites():
            item = QTreeWidgetItem([
                info.name,
                info.origin,
                "loaded" if info.loaded else "available",
            ])
            item.setData(0, Qt.ItemDataRole.UserRole, info)
            if info.loaded:
                item.setDisabled(False)
                item.setToolTip(2, "Imported this session — Reload picks "
                                   "up edits without a restart.")
            self._tree.addTopLevelItem(item)

        self._hint.setText(
            f"User suites are read from {user_plugin_dir()} and are loaded "
            f"only when you click Load."
        )
        self._sync_buttons()

    def _selected(self) -> Optional[SuiteInfo]:
        items = self._tree.selectedItems()
        if not items:
            return None
        return items[0].data(0, Qt.ItemDataRole.UserRole)

    def _sync_buttons(self) -> None:
        info = self._selected()
        self._load_button.setEnabled(bool(info) and not info.loaded)
        self._reload_button.setEnabled(bool(info) and info.loaded)

    # ── the verb ──────────────────────────────────────────────────────────

    def _load_selected(self) -> None:
        info = self._selected()
        if info is None or info.loaded:
            return

        report = load_suite_into_session(info.name, self._canvas, self._registry)
        self.refresh()
        self._report(report)

    def _reload_selected(self) -> None:
        info = self._selected()
        if info is None or not info.loaded:
            return

        from weave.canvas.hot_reload import reload_suite_into_session

        report = reload_suite_into_session(
            info.name, self._canvas, self._registry,
            undo_manager=self._undo_manager())
        self.refresh()
        self._report(report)

    def _undo_manager(self):
        """The canvas's undo manager, if this dialog has a canvas.

        Without one the reload still happens; it is simply not undoable,
        which is the honest behaviour for a scripted or headless caller.
        """
        for attr in ("undo_manager", "_undo_manager"):
            manager = getattr(self._canvas, attr, None)
            if manager is not None:
                return manager
        return None

    def _report(self, report: SuiteReport) -> None:
        """Say what happened, once, whether or not it worked."""
        box = QMessageBox(self)
        detail = "\n".join(report.summary_lines())
        if report.ok and report.is_reload:
            box.setIcon(QMessageBox.Icon.Information)
            box.setWindowTitle("Plugin reloaded")
            headline = (f"'{report.name}': {len(report.replaced)} node type"
                        f"{'' if len(report.replaced) == 1 else 's'} replaced, "
                        f"{len(report.added)} new, {len(report.removed)} gone.")
            if report.swapped:
                headline += (f'\n\n{report.swapped} node'
                             f"{'' if report.swapped == 1 else 's'} on the "
                             f"canvas now run the new code, with position, "
                             f"values and connections kept.  Ctrl+Z undoes it.")
            if report.dropped_connections:
                count = len(report.dropped_connections)
                headline += (f'\n\n{count} connection'
                             f"{'' if count == 1 else 's'} could not be "
                             f"reattached — see the details.")
            box.setText(headline)
        elif report.ok:
            box.setIcon(QMessageBox.Icon.Information)
            box.setWindowTitle("Plugin loaded")
            headline = (f"'{report.name}' added {len(report.classes)} node "
                        f"type{'' if len(report.classes) == 1 else 's'}."
                        if report.committed else
                        f"'{report.name}': {report.note}")
            if report.rehydrated:
                headline += (f"\n\n{len(report.rehydrated)} placeholder"
                             f"{'' if len(report.rehydrated) == 1 else 's'} "
                             f"on the canvas came back with their data and "
                             f"connections intact.")
            box.setText(headline)
        elif report.is_reload:
            box.setIcon(QMessageBox.Icon.Warning)
            box.setWindowTitle("Plugin could not be reloaded")
            box.setText(
                f"'{report.name}' was not reloaded: "
                f'{report.note or "the import failed"}.\n\nThe '
                f"session is still running the code it was running."
            )
        else:
            box.setIcon(QMessageBox.Icon.Warning)
            box.setWindowTitle("Plugin could not be loaded")
            box.setText(
                f"'{report.name}' was not loaded and nothing was "
                f"registered.\n\nThe session is exactly as it was before."
            )
        if detail:
            box.setDetailedText(detail)
        box.exec()


def show_plugin_manager(canvas=None, parent=None, registry=None) -> Any:
    """Open (or raise) the Plugin Manager."""
    dialog = PluginManagerDialog(canvas=canvas, parent=parent, registry=registry)
    dialog.setAttribute(Qt.WidgetAttribute.WA_DeleteOnClose, True)
    dialog.show()
    dialog.raise_()
    return dialog
