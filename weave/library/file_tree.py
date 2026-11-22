# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf
SPDX-License-Identifier: AGPL-3.0-only

Checkable folder tree with per-path access modes.

Every path carries one of three access modes, cycled by clicking its
three-state box:

    unchecked          blocked      (invisible to consumers)
    partially checked  read         (read-only access)
    checked            read_write   (full access)

The node emits a ``file_permissions`` structure that keeps the hierarchy
intact: ``{"root": <first_root>, "roots": [...], "entries": [{"path",
"mode"}, ...]}`` with blocked paths simply absent.

Roots come either from the folder field (which remembers the last twelve
folders) or from an upstream ``dirpath_list`` (e.g. the Folder List node,
or the Silk ToolBox's ``root_paths`` output); then the folder field is
disabled. With several roots, each shows as a top-level row and the
choices accumulate across all of them.

Declarative node (``docs/DECLARATIVE_NODES.md``): this module imports no
Qt. The tree is a ``PermissionTree`` control; the node shows it the roots
with ``ctx.display("path_modes", scope)``. The access rules themselves are
in :mod:`weave.library.file_access` (re-exported here).
"""

from __future__ import annotations

from typing import Any, ClassVar, Dict, List, Optional

# Registers the file_permissions / dirpath_list port types.
import weave.library.file_ports  # noqa: F401
from weave.engine.enums import VerticalSizePolicy
from weave.library.file_access import (  # noqa: F401 - re-exported
    MODE_LEGEND, MODE_ORDER, covers, inherited_mode, min_mode, modes_of, next_mode,
    resolve_mode, resolve_mode_or_none, scope,
)
from weave.node.port_registry import coerce_path_list
from weave.registry import register_node
from weave.spec import (ComputeContext, Execution, Input, NodeDef, NodeUI, Output, Path,
                        PermissionTree)

#: Folders the folder field remembers.
PATH_HISTORY: int = 12


@register_node
class FileSelectorNode(NodeDef):
    """Paths under one or more folders, each with an access mode."""

    node_class: ClassVar[str] = "IO"
    node_subclass: ClassVar[str] = "Files"
    node_name: ClassVar[Optional[str]] = "Checkable Folder Tree"
    node_description: ClassVar[Optional[str]] = (
        "Selects paths under one or more roots with per-path access modes "
        "(blocked / read / read + write); root dropdown remembers "
        "recent folders."
    )
    node_tags: ClassVar[Optional[List[str]]] = [
        "files", "folder", "permissions", "sandbox", "select",
    ]
    node_icon: ClassVar[Optional[str]] = "folder-open"
    node_title: ClassVar[Optional[str]] = "Select Files"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.GROW_ONLY
    node_state_api = 1

    execution = Execution.THREADED
    # One input for both shapes: a plain dirpath arrives wrapped, through
    # the dirpath -> dirpath_list cast.
    inputs = (Input("root_paths", "dirpath_list"),)
    outputs = (Output("permissions", "file_permissions"), Output("selected_files", "list"))
    controls = (
        Path("root_path", "Folder", mode="folder", history=PATH_HISTORY,
             description="The folder to browse (when no folder list is wired in)."),
        PermissionTree("path_modes", "Access",
                       description="Click a box to cycle blocked → read → read + write."),
    )

    def __init__(self) -> None:
        self._upstream = False

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        if ctx.is_cancelled():
            return {"permissions": None, "selected_files": []}
        # A wired folder list wins over the folder field. coerce_path_list
        # still earns its place: a dirpath_list upstream is the same type,
        # so nothing converts its Path objects to text.
        upstream = coerce_path_list(inputs.get("root_paths"))
        if upstream:
            roots = [str(r) for r in upstream]
        else:
            single = str(inputs.get("root_path") or "").strip()
            roots = [single] if single else []
        self._upstream = bool(upstream)
        ctx.display("path_modes", scope(roots))

        entries = [e for e in (inputs.get("path_modes") or [])
                   if isinstance(e, dict) and e.get("path")]
        permissions = ({"root": roots[0], "roots": roots, "entries": entries}
                       if roots else None)
        return {
            "permissions": permissions,
            # Explicit "blocked" rules ride along in `permissions` (the
            # sandbox needs them) but are not selected files.
            "selected_files": [e["path"] for e in entries if e.get("mode") != "blocked"],
        }

    def on_finished(self, ui: NodeUI) -> None:
        ui.set_enabled("root_path", not self._upstream)
