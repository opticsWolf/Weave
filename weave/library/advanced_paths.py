# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

advanced_paths.py
-----------------
Join, Split, Resolve Name and Resolve Absolute in one node whose ports
follow the selected operation.

Declarative dynamic node (``docs/DECLARATIVE_NODES.md``): the port set
for each mode is a table, not a rebuild routine.
"""
from __future__ import annotations

from pathlib import Path
from typing import Any, ClassVar, Dict, List, Optional, Tuple

from weave.engine.enums import VerticalSizePolicy
from weave.logger import get_logger
from weave.registry import register_node
from weave.spec import (Choice, ComputeContext, Execution, Input, NodeDef,
                        Output, Structure)

log = get_logger("AdvancedPathNode")

#: Ports per mode: (inputs, outputs) as (name, datatype) pairs.
_MODES: Dict[str, Tuple[Tuple[Tuple[str, str], ...], Tuple[Tuple[str, str], ...]]] = {
    "Join": (
        (("folder", "pathbase"), ("filename", "string")),
        (("path_out", "filepath"),),
    ),
    "Split": (
        (("path_in", "filepath"),),
        (("folder_out", "dirpath"), ("filename_out", "string")),
    ),
    "Resolve Name": (
        (("path_in", "filepath"),),
        (("filename_out", "string"), ("stem", "string"), ("extension", "string")),
    ),
    "Resolve Absolute": (
        (("path_in", "pathbase"),),
        (("path_out", "pathbase"),),
    ),
}


@register_node
class AdvancedPathNode(NodeDef):
    """Path manipulator whose inputs and outputs follow the operation mode."""

    node_class:           ClassVar[str]                 = "Basic"
    node_subclass:        ClassVar[str]                 = "Path"
    node_name:            ClassVar[Optional[str]]       = "Advanced Path Ops"
    node_title:           ClassVar[Optional[str]]       = "Path Operations"
    node_description:     ClassVar[Optional[str]]       = "All-in-one node to join, split, and resolve file paths."
    node_tags:            ClassVar[Optional[List[str]]] = ["path", "join", "split", "resolve", "dynamic"]
    node_icon:            ClassVar[str]                 = "switch-2"
    vertical_size_policy: ClassVar[VerticalSizePolicy]  = VerticalSizePolicy.FIT

    execution = Execution.ACTIVE
    controls = (Choice("mode", "Operation", options=list(_MODES)),)
    structure_keys = ("mode",)

    def structure(self, facts: Dict[str, Any]) -> Structure:
        ins, outs = _MODES.get(facts["mode"], _MODES["Join"])
        return Structure(inputs=[Input(n, dt) for n, dt in ins],
                         outputs=[Output(n, dt) for n, dt in outs])

    def legacy_facts(self, state: Dict[str, Any]) -> Optional[Dict[str, Any]]:
        mode = state.get("mode_meta")
        return {"mode": mode} if mode in _MODES else None

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        mode = inputs.get("mode", "Join")
        try:
            if mode == "Join":
                folder = inputs.get("folder")
                fname = inputs.get("filename")
                if not folder or not fname:
                    return {"path_out": None}
                base_path = folder if isinstance(folder, Path) else Path(str(folder))
                base_dir = base_path.parent if base_path.is_file() else base_path
                return {"path_out": base_dir / str(fname)}

            if mode == "Split":
                p = inputs.get("path_in")
                if not p:
                    return {"folder_out": None, "filename_out": None}
                path_obj = p if isinstance(p, Path) else Path(str(p))
                filename = path_obj.name or (path_obj.stem if path_obj.stem else "")
                return {"folder_out": path_obj.parent, "filename_out": filename}

            if mode == "Resolve Name":
                in_val = inputs.get("path_in")
                if not in_val:
                    return {"filename_out": None, "stem": None, "extension": None}
                p = in_val if isinstance(in_val, Path) else Path(str(in_val))
                name = p.name or p.parent.name
                return {"filename_out": name, "stem": p.stem if p.stem else name,
                        "extension": p.suffix}

            if mode == "Resolve Absolute":
                in_val = inputs.get("path_in")
                if not in_val:
                    return {"path_out": None}
                p = in_val if isinstance(in_val, Path) else Path(str(in_val))
                return {"path_out": p.resolve()}

        except Exception as exc:
            log.error(f"Error executing AdvancedPathNode ({mode}): {exc}")
        return {}
