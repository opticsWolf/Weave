# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf
SPDX-License-Identifier: LGPL-3.0-only

range.py
--------
1D and 2D range generators (``arange`` / ``linspace``).

Declarative nodes (``docs/DECLARATIVE_NODES.md``): no Qt imports.  The
``show_when`` declarations replace ``bind_visibility``: *step* shows in
arange mode, *num* in linspace mode.
"""
from __future__ import annotations

import numpy as np
from typing import Any, ClassVar, Dict, List, Optional, Tuple

from weave.engine.enums import VerticalSizePolicy
from weave.registry import register_node
from weave.spec import (ComputeContext, Choice, Display, Execution, Float,
                        Heading, Input, Int, NodeDef, Output, Separator)

# ── Module-level constants ─────────────────────────────────────────────────

_GEN_MODES: Tuple[Tuple[str, str], ...] = (
    ("Arange", "arange"),
    ("Linspace", "linspace")
)

_DTYPE_OPTIONS: Tuple[Tuple[str, str], ...] = (
    ("float64", "float64"),
    ("float32", "float32"),
    ("int64", "int64"),
    ("int32", "int32"),
    ("complex128", "complex128"),
)

_RESULT_MODES: Tuple[Tuple[str, str], ...] = (
    ("Meshgrid X", "meshgrid_x"),
    ("Meshgrid Y", "meshgrid_y"),
    ("Meshgrid Stack", "meshgrid_stack"),
    ("Outer Product", "outer"),
    ("Column Stack", "column_stack"),
)

def _build_1d(start: float, stop: float, step: float, num: int,
              mode: str, dtype: np.dtype) -> np.ndarray:
    if mode == "arange":
        return np.arange(start, stop, step or 1.0, dtype=dtype)
    return np.linspace(start, stop, max(2, int(num)), dtype=dtype)


# ══════════════════════════════════════════════════════════════════════════════
# NumpyRange1DNode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class NumpyRange1DNode(NodeDef):
    """1D numpy array generator (arange or linspace)."""

    node_class:           ClassVar[str]                 = "NumPy"
    node_subclass:        ClassVar[str]                 = "Generator"
    node_name:            ClassVar[Optional[str]]       = "Numpy Range 1D"
    node_description:     ClassVar[Optional[str]]       = "Generates 1D numpy arrays using arange or linspace."
    node_tags:            ClassVar[Optional[List[str]]] = ["numpy", "array", "1d", "range"]
    node_icon:            ClassVar[str]                 = "grid-dots"
    vertical_size_policy: ClassVar[VerticalSizePolicy]  = VerticalSizePolicy.FIT

    execution = Execution.THREADED
    inputs = (
        Input("start", "float"), Input("stop", "float"),
        Input("step", "float"), Input("num", "int"),
    )
    outputs = (Output("array", "ndarray"),)
    controls = (
        Choice("mode", "Mode", options=_GEN_MODES),
        Choice("dtype", "Dtype", options=_DTYPE_OPTIONS),
        Separator(),
        Float("start", "Start", default=0.0, decimals=2),
        Float("stop", "Stop", default=10.0, decimals=2),
        Float("step", "Step", default=1.0, minimum=1e-9, decimals=2,
              show_when=("mode", "arange")),
        Int("num", "Num", default=50, minimum=2, maximum=1_000_000,
            show_when=("mode", "linspace")),
        Separator(),
        Display("status", default="Idle"),
    )

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        if ctx.is_cancelled():
            return {"array": np.empty(0)}

        arr = _build_1d(
            float(inputs.get("start", 0.0)), float(inputs.get("stop", 10.0)),
            float(inputs.get("step", 1.0)), int(inputs.get("num", 50)),
            inputs.get("mode", "arange"), np.dtype(inputs.get("dtype", "float64")),
        )
        shape_str = "×".join(str(d) for d in arr.shape)
        ctx.display("status", f"Shape: ({shape_str})\nDtype: {arr.dtype}")
        return {"array": arr}


# ══════════════════════════════════════════════════════════════════════════════
# NumpyRange2DNode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class NumpyRange2DNode(NodeDef):
    """2D numpy array generator: meshgrid, outer product or column stack."""

    node_class:           ClassVar[str]                 = "NumPy"
    node_subclass:        ClassVar[str]                 = "Generator"
    node_name:            ClassVar[Optional[str]]       = "Numpy Range 2D"
    node_description:     ClassVar[Optional[str]]       = "Generates 2D arrays via meshgrid, outer product, or column stack."
    node_tags:            ClassVar[Optional[List[str]]] = ["numpy", "array", "2d", "range"]
    node_icon:            ClassVar[str]                 = "grid-dots"
    vertical_size_policy: ClassVar[VerticalSizePolicy]  = VerticalSizePolicy.FIT

    execution = Execution.THREADED
    inputs = (
        Input("start_0", "float"), Input("stop_0", "float"),
        Input("step_0", "float"), Input("num_0", "int"),
        Input("start_1", "float"), Input("stop_1", "float"),
        Input("step_1", "float"), Input("num_1", "int"),
    )
    outputs = (Output("array", "ndarray"),)
    controls = (
        Choice("mode", "Mode", options=_GEN_MODES),
        Choice("result_mode", "Result", options=_RESULT_MODES),
        Choice("dtype", "Dtype", options=_DTYPE_OPTIONS),

        Separator(),
        Heading("Axis 0"),
        Float("start_0", "Start 0", default=0.0, decimals=2),
        Float("stop_0", "Stop 0", default=10.0, decimals=2),
        Float("step_0", "Step 0", default=1.0, minimum=1e-9, decimals=2,
              show_when=("mode", "arange")),
        Int("num_0", "Num 0", default=50, minimum=2, maximum=1_000_000,
            show_when=("mode", "linspace")),

        Separator(),
        Heading("Axis 1"),
        Float("start_1", "Start 1", default=0.0, decimals=2),
        Float("stop_1", "Stop 1", default=10.0, decimals=2),
        Float("step_1", "Step 1", default=1.0, minimum=1e-9, decimals=2,
              show_when=("mode", "arange")),
        Int("num_1", "Num 1", default=50, minimum=2, maximum=1_000_000,
            show_when=("mode", "linspace")),

        Separator(),
        Display("status", default="Idle"),
    )

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        if ctx.is_cancelled():
            return {"array": np.empty(0)}

        dtype       = np.dtype(inputs.get("dtype", "float64"))
        mode        = inputs.get("mode", "arange")
        result_mode = inputs.get("result_mode", "meshgrid_x")

        a0, a1 = (
            _build_1d(float(inputs.get(f"start_{ax}", 0.0)),
                      float(inputs.get(f"stop_{ax}", 10.0)),
                      float(inputs.get(f"step_{ax}", 1.0)),
                      int(inputs.get(f"num_{ax}", 50)), mode, dtype)
            for ax in (0, 1)
        )

        if result_mode in ("meshgrid_x", "meshgrid_y", "meshgrid_stack"):
            X, Y = np.meshgrid(a0, a1, indexing="ij")
            if   result_mode == "meshgrid_x": arr = X
            elif result_mode == "meshgrid_y": arr = Y
            else:                             arr = np.stack([X, Y])
        elif result_mode == "column_stack":
            n = min(len(a0), len(a1))
            arr = np.column_stack([a0[:n], a1[:n]])
        else:
            arr = np.outer(a0, a1)

        shape_str = "×".join(str(d) for d in arr.shape)
        ctx.display("status", f"Shape: ({shape_str})\nDtype: {arr.dtype}")
        return {"array": arr}
