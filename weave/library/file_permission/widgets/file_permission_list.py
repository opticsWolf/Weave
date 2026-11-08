# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Hierarchical permission downselect widget.

Shows the paths of an incoming ``file_permissions`` structure in the
same tree-like view as the Select Files node, with a tri-state checkbox
per path (☐ blocked, ◧ read, ☑ read + write). The incoming mode is a
hard ceiling: cycling a path never exceeds what the upstream node
granted — this widget can only downgrade.
"""

from typing import Any, Dict, List, Optional

from pathlib import Path
from PySide6.QtCore import Qt, QFileInfo, QObject, Signal
from PySide6.QtGui import QAction
from PySide6.QtWidgets import (
    QTreeWidget, QTreeWidgetItem, QVBoxLayout, QLabel,
    QFileIconProvider, QHeaderView, QMenu
)

from weave.widgets.composite_value import CompositeValueWidget
from weave.panel.mirror_contracts import MirrorContract
from weave.library.file_tree import MODE_LEGEND, MODE_ORDER

_PATH_ROLE = Qt.ItemDataRole.UserRole        # full path (str) — entry rows only
_CAP_ROLE = Qt.ItemDataRole.UserRole + 1     # upstream ceiling mode (str)
_MODE_ROLE = Qt.ItemDataRole.UserRole + 2    # current mode (str)

_MODE_TO_STATE = {
    "blocked": Qt.CheckState.Unchecked,
    "read": Qt.CheckState.PartiallyChecked,
    "read_write": Qt.CheckState.Checked,
}

_MODE_LABEL = {"blocked": "blocked", "read": "read", "read_write": "read + write"}


def _mode_index(mode: str) -> int:
    try:
        return MODE_ORDER.index(mode)
    except ValueError:
        return 0


def clamp_mode(mode: str, cap: str) -> str:
    """Never exceed the upstream ceiling."""
    return MODE_ORDER[min(_mode_index(mode), _mode_index(cap))]


def cycle_mode(mode: str, cap: str) -> str:
    """Cycle within [blocked .. cap]; a cap of 'blocked' pins the path."""
    limit = _mode_index(cap)
    if limit == 0:
        return "blocked"
    return MODE_ORDER[(_mode_index(mode) + 1) % (limit + 1)]


class PermissionDownselectTreeWidget(CompositeValueWidget):
    """
    Tree of incoming paths with capped tri-state access checkboxes.
    Value = full decision list ``[{"path", "mode"}]`` including blocked
    entries (so downgrades survive save/restore); the node filters
    blocked paths out of its output.
    """

    #: Display-state notify for panel mirroring (roots + upstream caps).
    available_changed = Signal()

    def __init__(self, parent=None):
        super().__init__(parent)

        self.setLayout(QVBoxLayout())
        self.layout().setContentsMargins(0, 0, 0, 0)
        self.layout().setSpacing(2)

        self._tree = QTreeWidget()
        self._tree.setHeaderLabels(["Path", "Access"])
        self._tree.setAlternatingRowColors(True)
        self._tree.setMinimumHeight(160)
        self._tree.header().setSectionResizeMode(0, QHeaderView.ResizeMode.Stretch)
        self._tree.header().setSectionResizeMode(
            1, QHeaderView.ResizeMode.ResizeToContents
        )

        self._tree.setContextMenuPolicy(Qt.ContextMenuPolicy.CustomContextMenu)
        self._tree.customContextMenuRequested.connect(self._show_context_menu)

        self.layout().addWidget(self._tree)

        legend = QLabel(MODE_LEGEND)
        legend.setStyleSheet("color: #888; font-size: 10px;")
        self.layout().addWidget(legend)

        self._tree.itemChanged.connect(self._on_item_changed)
        self._icon_provider = QFileIconProvider()

        # path → chosen mode; kept independent of the tree so decisions
        # survive rebuilds when the upstream path list changes.
        self._decisions: Dict[str, str] = {}
        self._roots: List[str] = []
        self._caps: Dict[str, str] = {}

    # -- context menu ----------------------------------------------------

    def _show_context_menu(self, _position):
        # Open at the physical cursor: inside a QGraphicsProxyWidget,
        # mapToGlobal ignores the view transform and drifts with zoom.
        from PySide6.QtGui import QCursor
        menu = self._create_base_menu()
        menu.exec(QCursor.pos())

    def _create_base_menu(self) -> QMenu:
        from weave.widgetcore import menus as widget_menus

        # Parentless: a QMenu parented to a proxy-embedded widget gets
        # repositioned through the scene transform (zoom drift).
        menu = QMenu()

        grant_all = QAction("Allow All (up to ceiling)", menu)
        if ic := widget_menus._icon("square-check"):
            grant_all.setIcon(ic)
        grant_all.triggered.connect(lambda: self._bulk_set("max"))
        menu.addAction(grant_all)

        read_all = QAction("Downgrade All to Read", menu)
        if ic := widget_menus._icon("eye"):
            read_all.setIcon(ic)
        read_all.triggered.connect(lambda: self._bulk_set("read"))
        menu.addAction(read_all)

        block_all = QAction("Block All", menu)
        if ic := widget_menus._icon("square"):
            block_all.setIcon(ic)
        block_all.triggered.connect(lambda: self._bulk_set("blocked"))
        menu.addAction(block_all)

        return menu

    def _bulk_set(self, target: str):
        for path, cap in self._caps.items():
            mode = cap if target == "max" else clamp_mode(target, cap)
            self._decisions[path] = mode
        self._rebuild()
        self._notify_value_changed()

    # -- population ------------------------------------------------------

    def set_available(self, roots: Any, entries: List[dict]) -> None:
        """Rebuild from an upstream permission structure, keeping any
        still-valid downgrade decisions. *roots* is a list of root
        directories (a single string is accepted for convenience)."""
        value_before = self._read()
        if isinstance(roots, str):
            roots = [roots] if roots else []
        self._roots = [str(r) for r in (roots or []) if str(r)]
        self._caps = {
            e["path"]: e.get("mode", "read")
            for e in (entries or [])
            if isinstance(e, dict) and e.get("path")
        }
        # Drop decisions for vanished paths; clamp survivors to new caps.
        self._decisions = {
            path: clamp_mode(mode, self._caps[path])
            for path, mode in self._decisions.items()
            if path in self._caps
        }
        self._rebuild()
        self.available_changed.emit()
        # set_available runs on every upstream evaluation — only notify
        # when the logical value really changed, or the node re-dirties
        # itself in a loop.
        if self._read() != value_before:
            self._notify_value_changed()

    # -- display-state accessors (panel mirroring) -----------------------

    def availableGrants(self) -> Dict[str, Any]:  # noqa: N802
        return {
            "roots": list(self._roots),
            "entries": [
                {"path": path, "mode": cap}
                for path, cap in sorted(self._caps.items())
            ],
        }

    def setAvailableGrants(self, payload: Any) -> None:  # noqa: N802
        if not isinstance(payload, dict):
            payload = {}
        self.set_available(
            payload.get("roots") or [], payload.get("entries") or []
        )

    def _rebuild(self) -> None:
        self._tree.blockSignals(True)
        self._tree.clear()

        roots = [Path(r) for r in self._roots]
        multi_root = len(roots) > 1
        # Parent-first order so directories exist before their children.
        items: Dict[str, QTreeWidgetItem] = {}

        # With several roots each gets a labelled top-level branch so the
        # hierarchy stays unambiguous.
        root_items: Dict[str, QTreeWidgetItem] = {}
        if multi_root:
            for rp in roots:
                top = QTreeWidgetItem(self._tree)
                top.setText(0, str(rp))
                top.setIcon(0, self._icon_provider.icon(QFileInfo(str(rp))))
                root_items[rp.as_posix()] = top

        def containing_root(pure: Path) -> Optional[Path]:
            for rp in roots:
                try:
                    pure.relative_to(rp)
                    return rp
                except ValueError:
                    continue
            return None

        def ensure_branch(pure: Path) -> Optional[QTreeWidgetItem]:
            """Create (or fetch) the tree item chain for a path's parents."""
            key = pure.as_posix()
            if key in items:
                return items[key]
            root_path = containing_root(pure)
            if root_path is None:
                return None
            if pure == root_path:
                return root_items.get(root_path.as_posix())
            parent_item = ensure_branch(pure.parent)
            node = QTreeWidgetItem(parent_item or self._tree)
            node.setText(0, pure.name)
            node.setIcon(0, self._icon_provider.icon(QFileInfo(str(pure))))
            items[key] = node
            return node

        for path_str in sorted(self._caps):
            pure = Path(path_str)
            item = ensure_branch(pure)
            if item is None:  # path outside root — show flat
                item = QTreeWidgetItem(self._tree)
                item.setText(0, path_str)
                item.setIcon(0, self._icon_provider.icon(QFileInfo(path_str)))
                items[pure.as_posix()] = item

            cap = self._caps[path_str]
            mode = self._decisions.get(path_str, cap)
            item.setData(0, _PATH_ROLE, path_str)
            item.setData(0, _CAP_ROLE, cap)
            item.setFlags(item.flags() | Qt.ItemFlag.ItemIsUserCheckable)
            self._paint_item(item, mode, cap)

        self._tree.expandAll()
        self._tree.blockSignals(False)

    def _paint_item(self, item: QTreeWidgetItem, mode: str, cap: str) -> None:
        item.setData(0, _MODE_ROLE, mode)
        item.setCheckState(0, _MODE_TO_STATE[mode])
        suffix = "" if mode == cap else f"  (max: {_MODE_LABEL[cap]})"
        item.setText(1, f"{_MODE_LABEL[mode]}{suffix}")
        item.setToolTip(
            0, f"{item.data(0, _PATH_ROLE)}\nUpstream grants: {_MODE_LABEL[cap]}"
        )

    # -- interaction -----------------------------------------------------

    def _on_item_changed(self, item: QTreeWidgetItem, column: int):
        if column != 0:
            return
        path = item.data(0, _PATH_ROLE)
        if not path:
            return
        cap = item.data(0, _CAP_ROLE) or "read"
        mode = cycle_mode(item.data(0, _MODE_ROLE) or cap, cap)

        self._tree.blockSignals(True)
        try:
            self._decisions[path] = mode
            self._paint_item(item, mode, cap)
            # A directory decision cascades to every entry beneath it
            # (each clamped to its own ceiling).
            prefix = Path(path).as_posix() + "/"
            for child_path, child_cap in self._caps.items():
                if child_path.startswith(prefix):
                    child_mode = clamp_mode(mode, child_cap)
                    self._decisions[child_path] = child_mode
            self._repaint_all()
        finally:
            self._tree.blockSignals(False)

        self._notify_value_changed()

    def _repaint_all(self) -> None:
        def walk(item: QTreeWidgetItem):
            path = item.data(0, _PATH_ROLE)
            if path:
                cap = item.data(0, _CAP_ROLE) or "read"
                self._paint_item(item, self._decisions.get(path, cap), cap)
            for i in range(item.childCount()):
                walk(item.child(i))
        for i in range(self._tree.topLevelItemCount()):
            walk(self._tree.topLevelItem(i))

    # -- CompositeValueWidget contract -----------------------------------

    def _read(self) -> List[dict]:
        return [
            {"path": path, "mode": self._decisions.get(path, cap)}
            for path, cap in sorted(self._caps.items())
        ]

    def _write(self, value: Any) -> None:
        if not isinstance(value, list):
            return
        self._decisions = {
            item["path"]: item.get("mode", "read")
            for item in value
            if isinstance(item, dict) and item.get("path")
        }
        self._rebuild()

    def _internal_signal_sources(self) -> List[QObject]:
        return [self._tree]

    __mirror__ = MirrorContract(
        clone=lambda src, _b: PermissionDownselectTreeWidget(),
        # Roots + upstream ceilings are display state outside the value —
        # without them a mirror has no rows to show its decisions on.
        display_properties=(("availableGrants", "available_changed"),),
    )


# ── Canvas Context Menu Registration ──

def _build_permission_menu(widget: PermissionDownselectTreeWidget, binding, canvas) -> QMenu:
    """Canvas builder: same bulk actions as the local right-click menu."""
    return widget._create_base_menu()


from weave.widgetcore import menus as _widget_menus  # noqa: E402
_widget_menus.register(PermissionDownselectTreeWidget, _build_permission_menu)
