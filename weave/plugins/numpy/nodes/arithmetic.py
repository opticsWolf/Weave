# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf
SPDX-License-Identifier: LGPL-3.0-only
arithmetic.py
-------------
Element-wise arithmetic on NumPy arrays.

Declarative node (``docs/DECLARATIVE_NODES.md``): no Qt imports.
"""
from __future__ import annotations

from typing import Any, ClassVar, Dict, List, Optional
import numpy as np

from weave.engine.enums import VerticalSizePolicy
from weave.registry import register_node
from weave.spec import (ComputeContext, Choice, Display, Execution, Float,
                        Input, NodeDef, Output, Separator)


def _safe_gcd(a: Any, b: Any) -> np.ndarray:
    """Helper for GCD to handle type casting safely."""
    return np.gcd(np.asarray(a).astype(np.int64), np.asarray(b).astype(np.int64))

def _safe_lcm(a: Any, b: Any) -> np.ndarray:
    """Helper for LCM to handle type casting safely."""
    return np.lcm(np.asarray(a).astype(np.int64), np.asarray(b).astype(np.int64))


# Operation mapping
_OPS = {
    "Add (A + B)": np.add,
    "Subtract (A - B)": np.subtract,
    "Multiply (A * B)": np.multiply,
    "True Divide (A / B)": np.true_divide,
    "Floor Divide (A // B)": np.floor_divide,
    "Modulo (A % B)": np.mod,
    "Power (A ** B)": np.power,
    "Minimum (elem-wise)": np.minimum,
    "Maximum (elem-wise)": np.maximum,
    "Arctan2 (y=A, x=B)": np.arctan2,
    "Hypot (√(A²+B²))": np.hypot,
    "Copysign (|A|·sgn B)": np.copysign,
    "Fmod (C fmod)": np.fmod,
    "GCD (integer)": _safe_gcd,
    "LCM (integer)": _safe_lcm,
}

# Data type options
_DTYPES = ["Auto", "float64", "float32", "int64", "int32", "complex128", "bool"]


@register_node
class NumpyArithmeticNode(NodeDef):
    """Binary arithmetic node for NumPy arrays (threaded)."""

    node_class:        ClassVar[str]                 = "NumPy"
    node_subclass:     ClassVar[str]                 = "Math"
    node_name:         ClassVar[Optional[str]]       = "Array Arithmetic"
    node_title:        ClassVar[Optional[str]]       = "Numpy Arithmetic"
    node_description:  ClassVar[Optional[str]]       = "Element-wise arithmetic math on two NumPy arrays"
    node_tags:         ClassVar[Optional[List[str]]] = ["numpy", "math", "arithmetic", "add", "multiply", "array"]
    node_icon:         ClassVar[Optional[str]]       = "math-symbols"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    execution = Execution.THREADED
    inputs = (Input("A", "ndarray"), Input("B", "ndarray"))
    outputs = (Output("result", "ndarray"),)
    controls = (
        Choice("op", "Op", options=list(_OPS)),
        Choice("dtype", "Out Dtype", options=_DTYPES, default="Auto"),
        Separator(),
        # Backs input B while it is unconnected: a scalar broadcast.
        Float("B", "Scalar B", default=1.0, minimum=-1e12, maximum=1e12, decimals=6),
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
            # Graph array wins; falls back to the Scalar B control.
            B = np.asarray(inputs["B"])

            op_name = inputs.get("op", list(_OPS.keys())[0])
            op_func = _OPS.get(op_name)
            if not op_func:
                raise ValueError(f"Unknown operation: {op_name}")

            arr = op_func(A, B)
            if ctx.is_cancelled():
                return {"result": _EMPTY}

            out_dtype = inputs.get("dtype", "Auto")
            if out_dtype != "Auto":
                arr = arr.astype(out_dtype, copy=False)

            shape_str = "×".join(str(d) for d in arr.shape) or "scalar"
            ctx.display("status", f"shape: ({shape_str})\ndtype: {arr.dtype}")
            return {"result": arr}
        except Exception as exc:
            ctx.display("status", f"error: {exc}")
            return {"result": _EMPTY}
