# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf
SPDX-License-Identifier: AGPL-3.0-only

Folder List node — defines an ordered list of directories and outputs it
as a ``dirpath_list``. Primary use: feeding multiple sandbox roots into
the Silk ToolBox (which treats them as its hard ceiling) or multiple
browse roots into the Checkable Folder Tree.

A declarative node (``docs/DECLARATIVE_NODES.md``): this module imports
no Qt.  Its folders are a ``TextList`` with ``mode="folder"``: the
browse button adds the picked folder, each folder once.
"""

from typing import Any, ClassVar, Dict, List, Optional

# Registers the "dirpath_list" port type as an import side effect.
import weave.library.file_ports  # noqa: F401
from weave.engine.enums import VerticalSizePolicy
from weave.registry import register_node
from weave.spec import Execution, NodeDef, Output, TextList


@register_node
class FolderListNode(NodeDef):
    node_class:           ClassVar[str] = "IO"
    node_subclass:        ClassVar[str] = "Files"
    node_name:            ClassVar[Optional[str]] = "Folder List"
    node_description:     ClassVar[Optional[str]] = (
        "Ordered list of directories as a dirpath_list — e.g. the sandbox "
        "roots (hard ceiling) of a Silk ToolBox."
    )
    node_tags:            ClassVar[Optional[List[str]]] = [
        "files", "folder", "roots", "sandbox", "list",
    ]
    node_icon:            ClassVar[Optional[str]] = "folder-open"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.GROW_ONLY

    execution = Execution.ACTIVE
    outputs = (Output("folders", "dirpath_list"),)
    controls = (
        TextList("folder_paths", "Folders", mode="folder", placeholder="Folder path",
                 description="Sandbox root directories (order = display order)."),
    )

    def compute(self, inputs: Dict[str, Any], ctx: Any) -> Dict[str, Any]:
        folders = [
            str(p).strip() for p in (inputs.get("folder_paths") or [])
            if str(p).strip()
        ]
        return {"folders": folders}
