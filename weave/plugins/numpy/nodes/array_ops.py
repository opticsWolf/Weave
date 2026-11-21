# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

array_ops.py
------------
Sorting, flipping, cumulative sums and boolean state checks on NumPy arrays.

Declarative node (``docs/DECLARATIVE_NODES.md``): no Qt imports.
"""

from __future__ import annotations

from typing import Any, ClassVar, Dict, List, Optional
import numpy as np

from weave.engine.enums import VerticalSizePolicy
from weave.registry import register_node
from weave.spec import (ComputeContext, Choice, Display, Execution, Input, NodeDef,
                        Output, Separator)

_OPS = {
    # Structural Ops
    "Sort (axis=-1)": lambda a: np.sort(a, axis=-1),
    "Argsort (axis=-1)": lambda a: np.argsort(a, axis=-1),
    "Flip (all axes)": np.flip,
    "Flip Left-Right": np.fliplr,
    "Flip Up-Down": np.flipud,
    "Cumsum": np.cumsum,
    "Cumprod": np.cumprod,
    # Logic / Inspections
    "Bitwise NOT": np.bitwise_not,
    "Is NaN": np.isnan,
    "Is Inf": np.isinf,
    "Is Finite": np.isfinite,
    "Is Neg Inf": np.isneginf,
    "Is Pos Inf": np.isposinf,
}

_DTYPES = ["Auto", "float64", "float32", "int64", "int32", "complex128", "bool"]


@register_node
class NumpyArrayOpsNode(NodeDef):
    """Array transformation and inspection node for NumPy arrays (threaded)."""

    node_class:        ClassVar[str]                 = "NumPy"
    node_subclass:     ClassVar[str]                 = "Math"
    node_name:         ClassVar[Optional[str]]       = "Array Ops & Logic"
    node_title:        ClassVar[Optional[str]]       = "Numpy Array Ops"
    node_description:  ClassVar[Optional[str]]       = "Sorting, Flipping, Cumsums, and Boolean state checks"
    node_tags:         ClassVar[Optional[List[str]]] = ["numpy", "sort", "flip", "cumsum", "logic", "isnan", "array"]
    node_icon:         ClassVar[Optional[str]]       = "mobiledata-off"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    execution = Execution.THREADED
    inputs = (Input("A", "ndarray"),)
    outputs = (Output("result", "ndarray"),)
    controls = (
        Choice("op", "Op", options=list(_OPS)),
        Choice("dtype", "Out Dtype", options=_DTYPES, default="Auto"),
        Separator(),
        Display("status", default="Idle"),
    )

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        _EMPTY = np.array([], dtype=np.float64)
        if ctx.is_cancelled():
            return {"result": _EMPTY}
        try:
            A_raw = inputs.get("A")
            if A_raw is None:
                ctx.display("status", "Waiting for A")
                return {"result": _EMPTY}

            A = np.asarray(A_raw)
            op_name = inputs.get("op", list(_OPS.keys())[0])
            op_func = _OPS.get(op_name)
            if not op_func:
                raise ValueError(f"Unknown operation: {op_name}")

            arr = op_func(A)
            if ctx.is_cancelled():
                return {"result": _EMPTY}

            out_dtype = inputs.get("dtype", "Auto")
            if out_dtype != "Auto":
                arr = arr.astype(out_dtype, copy=False)

            shape_str = "×".join(str(d) for d in arr.shape) or "scalar"
            ctx.display("status", f"Shape: ({shape_str})\nDtype: {arr.dtype}")
            return {"result": arr}
        except Exception as exc:
            ctx.display("status", f"Error: {exc}")
            return {"result": _EMPTY}
