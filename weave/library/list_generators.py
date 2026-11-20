# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

list_generators.py
------------------
Range List Generator nodes (Int and Float versions).

Declarative nodes (``docs/DECLARATIVE_NODES.md``): this module imports
no Qt.  The canvas renders the controls; the same definitions run
headless via ``weave.spec.headless``.
"""
from __future__ import annotations

from typing import Any, ClassVar, Dict, List, Optional

import numpy as np

from weave.engine.enums import VerticalSizePolicy
from weave.logger import get_logger
from weave.registry import register_node
from weave.spec import (ComputeContext, Execution, Float, Input, Int, NodeDef,
                        Output)

log = get_logger("AdvancedListGen")


@register_node
class IntRangeListNode(NodeDef):
    """Generates integer lists using Python's built-in range()."""

    node_class:           ClassVar[str]                 = "Basic"
    node_subclass:        ClassVar[str]                 = "Generator"
    node_name:            ClassVar[Optional[str]]       = "Int Range List"
    node_description:     ClassVar[Optional[str]]       = "Generates integer lists via range(start, stop, step)"
    node_tags:            ClassVar[Optional[List[str]]] = ["list", "range", "generator", "int", "integer"]
    node_icon:            ClassVar[Optional[str]]       = "list-numbers"
    vertical_size_policy: ClassVar[VerticalSizePolicy]  = VerticalSizePolicy.FIT

    execution = Execution.THREADED
    inputs = (Input("start", "int"), Input("stop", "int"), Input("step", "int"))
    outputs = (Output("list", "list"),)
    # Each backs the input of its name while that input is unconnected.
    controls = (
        Int("start", "Start", default=0, minimum=-999_999, maximum=999_999),
        Int("stop", "Stop", default=10, minimum=-999_999, maximum=999_999),
        Int("step", "Step", default=1, minimum=1, maximum=999_999),
    )

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        try:
            start = int(inputs.get("start", 0))
            stop = int(inputs.get("stop", 10))
            step = int(inputs.get("step", 1)) or 1
            if ctx.is_cancelled():
                return {"list": []}
            return {"list": list(range(start, stop, step))}
        except Exception as e:
            log.error(f"Exception in IntRangeListNode.compute: {e}")
            return {"list": []}


@register_node
class FloatRangeListNode(NodeDef):
    """Generates float lists using NumPy's arange()."""

    node_class:           ClassVar[str]                 = "Basic"
    node_subclass:        ClassVar[str]                 = "Generator"
    node_name:            ClassVar[Optional[str]]       = "Float Range List"
    node_description:     ClassVar[Optional[str]]       = "Generates float lists via np.arange(start, stop, step)"
    node_tags:            ClassVar[Optional[List[str]]] = ["list", "range", "generator", "float", "numpy"]
    node_icon:            ClassVar[Optional[str]]       = "list-numbers"
    vertical_size_policy: ClassVar[VerticalSizePolicy]  = VerticalSizePolicy.FIT

    execution = Execution.THREADED
    inputs = (Input("start", "float"), Input("stop", "float"), Input("step", "float"))
    outputs = (Output("list", "list"),)
    # Each backs the input of its name while that input is unconnected.
    controls = (
        Float("start", "Start", default=0.0, minimum=-1e9, maximum=1e9, decimals=3),
        Float("stop", "Stop", default=10.0, minimum=-1e9, maximum=1e9, decimals=3),
        Float("step", "Step", default=1.0, minimum=0.001, maximum=1e9, decimals=3),
    )

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        try:
            start = float(inputs.get("start", 0.0))
            stop = float(inputs.get("stop", 10.0))
            step = float(inputs.get("step", 1.0)) or 1.0
            if ctx.is_cancelled():
                return {"list": []}
            return {"list": np.arange(start, stop, step).tolist()}
        except Exception as e:
            log.error(f"Exception in FloatRangeListNode.compute: {e}")
            return {"list": []}
