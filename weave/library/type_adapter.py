# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

type_adapter.py
---------------
Passthrough whose output port takes the type of whatever arrives.

Declarative dynamic node (``docs/DECLARATIVE_NODES.md``).  The output is
*retyped in place*: a downstream wire survives a type change whenever the
new type can still feed it (the hand-written node removed and re-added
the port, dropping the wire on every change).
"""
from __future__ import annotations

from typing import Any, ClassVar, Dict, List, Optional

from weave.engine.enums import VerticalSizePolicy
from weave.registry import register_node
from weave.spec import (ComputeContext, Display, Execution, Input, NodeDef,
                        Output, Structure)


def detect_type(value: Any) -> str:
    """Port datatype for *value* (as the hand-written node mapped it).

    Note the order: ``bool`` is tested after ``(int, float)``, so a bool
    reports ``"float"`` — kept as is to preserve existing graphs.
    """
    if value is None:
        return "any"
    if isinstance(value, (int, float)):
        return "float"
    if isinstance(value, bool):
        return "bool"
    if isinstance(value, str):
        return "string"
    if isinstance(value, (list, tuple)):
        return "list"
    if isinstance(value, dict):
        return "json"
    return "any"


@register_node
class TypeAdapterNode(NodeDef):
    """Passthrough that adapts its output port type to the incoming value."""

    node_class:       ClassVar[str]            = "Basic"
    node_subclass:    ClassVar[str]            = "Utility"
    node_name:        ClassVar[Optional[str]]  = "Type Adapter"
    node_description: ClassVar[Optional[str]]  = (
        "Adapts output port type to match connected input type"
    )
    node_tags: ClassVar[Optional[List[str]]] = [
        "demo", "adapter", "type", "dynamic", "passthrough",
    ]
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    execution = Execution.ACTIVE
    inputs = (Input("data_in", "any"),)
    controls = (Display("type", "Type", default="any"),)
    structure_keys = ("data_in",)

    def facts(self, values: Dict[str, Any]) -> Dict[str, Any]:
        return {"type": detect_type(values.get("data_in"))}

    def structure(self, facts: Dict[str, Any]) -> Structure:
        return Structure(outputs=[Output("data_out", facts["type"])])

    def legacy_facts(self, state: Dict[str, Any]) -> Optional[Dict[str, Any]]:
        saved = (state.get("type_adapter") or {}).get("current_out_type")
        return None if saved is None else {"type": saved}

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        value = inputs.get("data_in")
        ctx.display("type", detect_type(value))
        return {"data_out": value}
