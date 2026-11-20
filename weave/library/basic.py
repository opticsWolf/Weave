# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

basic.py
--------
Primitive source and generator nodes: a value typed into the node and
sent out of its one output.

Declarative nodes (``docs/DECLARATIVE_NODES.md``): this module imports
no Qt.  The canvas renders the controls; the same definitions run
headless via ``weave.spec.headless``.
"""
from __future__ import annotations

from typing import Any, ClassVar, Dict, List, Optional

from weave.engine.enums import VerticalSizePolicy
from weave.registry import register_node
from weave.spec import (Choice, ComputeContext, Execution, Float, Int,
                        NodeDef, Output, Text)


@register_node
class IntInputNode(NodeDef):
    """Source node that emits an integer typed into a spin box."""

    node_class:           ClassVar[str]                 = "Basic"
    node_subclass:        ClassVar[str]                 = "Output"
    node_name:            ClassVar[Optional[str]]       = "Integer Value"
    node_description:     ClassVar[Optional[str]]       = "Integer value source"
    node_tags:            ClassVar[Optional[List[str]]] = ["int", "integer", "number", "output", "primitive"]
    node_icon:            ClassVar[Optional[str]]       = "number-123"
    vertical_size_policy: ClassVar[VerticalSizePolicy]  = VerticalSizePolicy.FIT

    execution = Execution.THREADED
    outputs = (Output("value", "int"),)
    controls = (
        Int("internal_value", "Value", default=1, minimum=-2_147_483_648, maximum=2_147_483_647),
    )

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        return {"value": int(inputs.get("internal_value", 0))}


@register_node
class FloatInputNode(NodeDef):
    """Source node that emits a float typed into a spin box."""

    node_class:           ClassVar[str]                 = "Basic"
    node_subclass:        ClassVar[str]                 = "Output"
    node_name:            ClassVar[Optional[str]]       = "Float Value"
    node_description:     ClassVar[Optional[str]]       = "Floating-point value source"
    node_tags:            ClassVar[Optional[List[str]]] = ["float", "number", "output", "primitive"]
    node_icon:            ClassVar[Optional[str]]       = "decimal"
    vertical_size_policy: ClassVar[VerticalSizePolicy]  = VerticalSizePolicy.FIT

    execution = Execution.THREADED
    outputs = (Output("value", "float"),)
    controls = (
        Float("internal_value", "Value", default=1.0, minimum=-1e9, maximum=1e9, step=0.1, decimals=4),
    )

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        return {"value": float(inputs.get("internal_value", 0.0))}


@register_node
class StringInputNode(NodeDef):
    """Source node that emits a string typed into a one-line field."""

    node_class:           ClassVar[str]                 = "Basic"
    node_subclass:        ClassVar[str]                 = "Output"
    node_name:            ClassVar[Optional[str]]       = "String Value"
    node_description:     ClassVar[Optional[str]]       = "Single-line string source"
    node_tags:            ClassVar[Optional[List[str]]] = ["string", "text", "output", "primitive"]
    node_icon:            ClassVar[Optional[str]]       = "abc"
    vertical_size_policy: ClassVar[VerticalSizePolicy]  = VerticalSizePolicy.FIT

    execution = Execution.THREADED
    outputs = (Output("text", "string"),)
    controls = (
        Text("internal_text", "Text", placeholder="Enter text…"),
    )

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        return {"text": str(inputs.get("internal_text", ""))}


@register_node
class TextBoxInputNode(NodeDef):
    """Source node that emits the text typed into a box of several lines."""

    node_class:           ClassVar[str]                 = "Basic"
    node_subclass:        ClassVar[str]                 = "Output"
    node_name:            ClassVar[Optional[str]]       = "Text Box"
    node_description:     ClassVar[Optional[str]]       = "Multi-line text editor source"
    node_tags:            ClassVar[Optional[List[str]]] = ["text", "multiline", "editor", "output", "primitive"]
    node_icon:            ClassVar[Optional[str]]       = "article"
    vertical_size_policy: ClassVar[VerticalSizePolicy]  = VerticalSizePolicy.GROW_ONLY

    execution = Execution.THREADED
    outputs = (Output("text", "string"),)
    controls = (
        Text("internal_text", multiline=True),
    )

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        return {"text": str(inputs.get("internal_text", ""))}


@register_node
class BoolInputNode(NodeDef):
    """Source node that emits a boolean picked as True or False."""

    node_class:           ClassVar[str]                 = "Basic"
    node_subclass:        ClassVar[str]                 = "Output"
    node_name:            ClassVar[Optional[str]]       = "Boolean Value"
    node_description:     ClassVar[Optional[str]]       = "Boolean value source (True/False)"
    node_tags:            ClassVar[Optional[List[str]]] = ["bool", "boolean", "output", "primitive"]
    node_icon:            ClassVar[Optional[str]]       = "number-10"
    vertical_size_policy: ClassVar[VerticalSizePolicy]  = VerticalSizePolicy.FIT

    execution = Execution.THREADED
    outputs = (Output("value", "bool"),)
    controls = (
        Choice("internal_value", "State", options=[("True", True), ("False", False)], default=False),
    )

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        return {"value": bool(inputs.get("internal_value", False))}


def _parse_lines(raw: str) -> List[str]:
    """The non-blank lines of *raw*, stripped."""
    return [line.strip() for line in raw.splitlines() if line.strip()]


@register_node
class TextListNode(NodeDef):
    """Source node that emits a list of the lines typed into a text box."""

    node_class:           ClassVar[str]                 = "Basic"
    node_subclass:        ClassVar[str]                 = "Generator"
    node_name:            ClassVar[Optional[str]]       = "Text List"
    node_description:     ClassVar[Optional[str]]       = "Builds a list from newline-separated editor text"
    node_tags:            ClassVar[Optional[List[str]]] = ["list", "generator", "text", "input", "primitive"]
    node_icon:            ClassVar[Optional[str]]       = "list-letters"
    vertical_size_policy: ClassVar[VerticalSizePolicy]  = VerticalSizePolicy.GROW_ONLY

    execution = Execution.THREADED
    outputs = (Output("list", "list"),)
    controls = (
        Text("raw_text", placeholder="One item per line…", multiline=True),
    )

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        return {"list": _parse_lines(str(inputs.get("raw_text", "")))}
