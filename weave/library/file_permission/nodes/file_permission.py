# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Permission Downselect node.

Takes the ``file_permissions`` output of the Select Files node, shows
the granted paths in the same tree with three-state access boxes, and
emits a further-restricted ``file_permissions`` structure: per path the
mode may be kept, downgraded to read, or blocked -- never upgraded past
what the input granted.

Declarative node (``docs/DECLARATIVE_NODES.md``): this module imports no
Qt. The tree is a ``PermissionTree`` control; the node shows it the
upstream roots, with the upstream rules as its ceiling, through
``ctx.display("ui_state", scope)``.
"""

from __future__ import annotations

from typing import Any, ClassVar, Dict, List, Optional

# Registers the file_permissions port type.
import weave.library.file_ports  # noqa: F401
from weave.engine.enums import VerticalSizePolicy
from weave.library.file_access import downselect, entries_of, scope
from weave.registry import register_node
from weave.spec import ComputeContext, Execution, Input, NodeDef, Output, PermissionTree


@register_node
class FilePermissionNode(NodeDef):
    """An upstream grant, narrowed per path."""

    node_class: ClassVar[str] = "IO"
    node_subclass: ClassVar[str] = "Files"
    node_name: ClassVar[Optional[str]] = "Permission Downselect"
    node_description: ClassVar[Optional[str]] = (
        "Further restricts an incoming file-permission structure: "
        "per path keep, downgrade to read, or block — never upgrade."
    )
    node_tags: ClassVar[Optional[List[str]]] = [
        "files", "permissions", "sandbox", "downselect",
    ]
    node_icon: ClassVar[Optional[str]] = "switch-2"
    node_title: ClassVar[Optional[str]] = "Set Permissions"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.GROW_ONLY

    execution = Execution.THREADED
    inputs = (Input("permissions", "file_permissions"),)
    outputs = (Output("permissions", "file_permissions"), Output("selected_paths", "list"))
    controls = (
        PermissionTree("ui_state", "Access",
                       description="Keep a path's grant, lower it to read, or block it."),
    )

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        if ctx.is_cancelled():
            return {"permissions": None, "selected_paths": []}
        incoming = inputs.get("permissions")
        if not isinstance(incoming, dict):
            ctx.display("ui_state", scope([], ceiling=[]))
            return {"permissions": None, "selected_paths": []}

        root = str(incoming.get("root") or "")
        roots = [str(r) for r in (incoming.get("roots") or ()) if r] or ([root] if root else [])
        granted = [e for e in (incoming.get("entries") or [])
                   if isinstance(e, dict) and e.get("path")]
        ctx.display("ui_state", scope(roots, ceiling=granted))

        # The grant is the ceiling; the tree's value is the decisions. The
        # output is the grant overlaid with them, each capped at its
        # path's grant. Longest-prefix resolution downstream makes a folder
        # downgrade cascade and a rule on a file win.
        merged = downselect(granted, inputs.get("ui_state"))
        return {
            "permissions": {"root": root, "roots": roots, "entries": entries_of(merged)},
            "selected_paths": [p for p, m in sorted(merged.items()) if m != "blocked"],
        }
