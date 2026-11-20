# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

basic_converter.py
------------------
Converts a float input to an integer using a user-selected method.

Declarative nodes (``docs/DECLARATIVE_NODES.md``): this module imports
no Qt.  The canvas renders the controls; the same definitions run
headless via ``weave.spec.headless``.
"""
from __future__ import annotations

import math
from typing import Any, ClassVar, Dict, List, Optional

from weave.engine.enums import VerticalSizePolicy
from weave.registry import register_node
from weave.spec import (Choice, ComputeContext, Display, Execution, Input,
                        NodeDef, Output, Separator)

# ── Conversion Methods ────────────────────────────────────────────────────────

_CONVERSION_METHODS = [
    ("Floor (⌊x⌋)", math.floor),
    ("Ceil (⌈x⌉)", math.ceil),
    ("Round (nearest)", round),
    ("Truncate (→0)", math.trunc),
]


@register_node
class FloatToIntConverterNode(NodeDef):
    """Converts a float to an integer using a specified method (threaded)."""

    node_class:           ClassVar[str]                 = "Basic"
    node_subclass:        ClassVar[str]                 = "Convert"
    node_name:            ClassVar[Optional[str]]       = "Float to Int"
    node_description:     ClassVar[Optional[str]]       = "Converts a float to an integer using a specified rounding/truncation method"
    node_tags:            ClassVar[Optional[List[str]]] = ["python", "convert", "float", "int", "math", "round"]
    node_icon:            ClassVar[str]                 = "number-123"
    vertical_size_policy: ClassVar[VerticalSizePolicy]  = VerticalSizePolicy.FIT

    execution = Execution.THREADED
    inputs = (Input("val", "float"),)
    outputs = (Output("result", "int"),)
    controls = (
        Choice("method", "Method", options=[label for label, _ in _CONVERSION_METHODS]),
        Separator(),
        Display("status", default="Waiting for input"),
    )

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        _EMPTY = 0
        if ctx.is_cancelled():
            return {"result": _EMPTY}
        try:
            val = inputs.get("val")
            if val is None:
                ctx.display("status", "Waiting for input")
                return {"result": _EMPTY}

            method_name = inputs.get("method", _CONVERSION_METHODS[0][0])
            func = next((f for n, f in _CONVERSION_METHODS if n == method_name), None)
            if not func:
                raise ValueError(f"Unknown method: {method_name}")

            res = func(float(val))
            if ctx.is_cancelled():
                return {"result": _EMPTY}
            if not math.isfinite(res):
                raise ValueError("Result is not finite (inf/nan)")

            res_int = int(res)
            ctx.display("status", f"Converted: {res_int}")
            return {"result": res_int}
        except Exception as exc:
            ctx.display("status", f"Error: {exc}")
            return {"result": _EMPTY}
