# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

reduction.py
------------
Whole-array reductions (sum, mean, min, max, logical) for NumPy arrays.

Declarative node (``docs/DECLARATIVE_NODES.md``): no Qt imports.
"""

from __future__ import annotations

from typing import Any, ClassVar, Dict, List, Optional
import numpy as np

from weave.engine.enums import VerticalSizePolicy
from weave.registry import register_node
from weave.spec import (ComputeContext, Choice, Display, Execution, Input, NodeDef,
                        Output, Separator)

# Reductions wrap the original keepdims=True requirement to output a dimensioned array
_OPS = {
    "Sum": lambda a: np.sum(a, keepdims=True),
    "Prod": lambda a: np.prod(a, keepdims=True),
    "Nan Sum": lambda a: np.nansum(a, keepdims=True),
    "Nan Prod": lambda a: np.nanprod(a, keepdims=True),
    "Min": lambda a: np.min(a, keepdims=True),
    "Max": lambda a: np.max(a, keepdims=True),
    "Nan Min": lambda a: np.nanmin(a, keepdims=True),
    "Nan Max": lambda a: np.nanmax(a, keepdims=True),
    "Mean": lambda a: np.mean(a, keepdims=True),
    "Nan Mean": lambda a: np.nanmean(a, keepdims=True),
    "Std": lambda a: np.std(a, keepdims=True),
    "Nan Std": lambda a: np.nanstd(a, keepdims=True),
    "Var": lambda a: np.var(a, keepdims=True),
    "Nan Var": lambda a: np.nanvar(a, keepdims=True),
    "Norm (Frobenius)": lambda a: np.linalg.norm(a, keepdims=True),
    "Trace": lambda a: np.trace(a, keepdims=True),
    "Any": lambda a: np.any(a, keepdims=True),
    "All": lambda a: np.all(a, keepdims=True),
}

_DTYPES = ["Auto", "float64", "float32", "int64", "int32", "complex128", "bool"]


@register_node
class NumpyReductionNode(NodeDef):
    """Reduction node for NumPy arrays (threaded)."""

    node_class:        ClassVar[str]                 = "NumPy"
    node_subclass:     ClassVar[str]                 = "Math"
    node_name:         ClassVar[Optional[str]]       = "Reductions"
    node_title:        ClassVar[Optional[str]]       = "Numpy Reductions"
    node_description:  ClassVar[Optional[str]]       = "Sum, Mean, Min, Max, and logical reductions on an array"
    node_tags:         ClassVar[Optional[List[str]]] = ["numpy", "reduction", "sum", "mean", "min", "max", "array"]
    node_icon:         ClassVar[str]                 = "sum"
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
