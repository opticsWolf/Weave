# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

Permission Downselect node.

Takes the ``file_permissions`` output of the Select Files node, shows
the granted paths in the same tree-like view with tri-state access
checkboxes, and emits a further-restricted ``file_permissions``
structure: per path the mode may be kept, downgraded to read, or
blocked — never upgraded past what the input granted.
"""

from PySide6.QtWidgets import QVBoxLayout

from typing import ClassVar, Optional, Any, Dict, List
from weave.node.threaded import ThreadedNode
from weave.registry import register_node
from weave.widgetcore import WidgetCore, PortRole
from weave.node.base import VerticalSizePolicy

# The Permission node reuses the same browsable tree as the Select Files node,
# constrained by a per-path ceiling (the upstream grant) so it can only
# downgrade. Importing file_tree also registers the "file_permissions" port.
from weave.library.file_tree import (
    PermissionFileTreeWidget,
    resolve_mode,
    min_mode,
)


@register_node
class FilePermissionNode(ThreadedNode):
    node_class:           ClassVar[str] = "IO"
    node_subclass:        ClassVar[str] = "Files"
    node_name:            ClassVar[Optional[str]] = "Permission Downselect"
    node_description:     ClassVar[Optional[str]] = (
        "Further restricts an incoming file-permission structure: "
        "per path keep, downgrade to read, or block — never upgrade."
    )
    node_tags:            ClassVar[Optional[List[str]]] = [
        "files", "permissions", "sandbox", "downselect",
    ]
    node_icon:            ClassVar[Optional[str]] = "switch-2"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.GROW_ONLY

    def __init__(self, title: str = "Set Permissions", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        # 1. Ports
        self.add_input("permissions", datatype="file_permissions")
        self.add_output("permissions", datatype="file_permissions")
        self.add_output("selected_paths", datatype="list")

        # 2. UI Layout
        layout = QVBoxLayout()
        layout.setContentsMargins(6, 6, 6, 6)
        self._widget_core = WidgetCore(layout=layout)
        self._widget_core.set_node(self)

        self._tree_widget = PermissionFileTreeWidget()
        layout.addWidget(self._tree_widget)

        self._widget_core.register_widget(
            "ui_state",
            self._tree_widget,
            role=PortRole.INTERNAL,
            datatype="list",
            default=[],
            add_to_layout=False
        )

        self.set_content_widget(self._widget_core)

        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()
        if hasattr(self._widget_core, 'refresh_widget_palettes'):
            self._widget_core.refresh_widget_palettes()
        self.on_ui_change()

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        if self.is_compute_cancelled():
            return {"permissions": None, "selected_paths": []}

        incoming = inputs.get("permissions")
        if not isinstance(incoming, dict):
            self._sync_roots: List[str] = []
            self._sync_entries: List[dict] = []
            return {"permissions": None, "selected_paths": []}

        root = str(incoming.get("root") or "")
        roots = [str(r) for r in (incoming.get("roots") or ()) if r] or (
            [root] if root else []
        )
        in_entries = [
            e for e in (incoming.get("entries") or [])
            if isinstance(e, dict) and e.get("path")
        ]
        self._sync_roots = roots
        self._sync_entries = in_entries

        # The incoming grant is the ceiling; the tree's value is the set of
        # per-path decisions (already clamped to the ceiling by the widget).
        # Effective output = ceiling overlaid with the decisions, each capped
        # at its resolved ceiling. Longest-prefix resolution downstream makes
        # a folder-level downgrade cascade and a per-file override win.
        ceiling = {e["path"]: e.get("mode", "read") for e in in_entries}
        decisions = {
            item["path"]: item.get("mode", "read")
            for item in (inputs.get("ui_state") or [])
            if isinstance(item, dict) and item.get("path")
        }
        merged = dict(ceiling)
        for path, mode in decisions.items():
            merged[path] = min_mode(mode, resolve_mode(ceiling, path))

        out_entries = [{"path": p, "mode": m} for p, m in sorted(merged.items())]
        return {
            "permissions": {"root": root, "roots": roots, "entries": out_entries},
            "selected_paths": [
                p for p, m in sorted(merged.items()) if m != "blocked"
            ],
        }

    def on_evaluate_finished(self) -> None:
        """Runs on the Main Thread after compute() completes."""
        super().on_evaluate_finished()

        if hasattr(self, "_sync_entries"):
            self._tree_widget.set_available(self._sync_roots, self._sync_entries)
