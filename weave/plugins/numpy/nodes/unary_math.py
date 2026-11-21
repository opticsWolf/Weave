# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

unary_math.py
-------------
Element-wise continuous mathematical operations for NumPy arrays.

Declarative node (``docs/DECLARATIVE_NODES.md``): no Qt imports.
"""

from __future__ import annotations

from typing import Any, ClassVar, Dict, List, Optional
import numpy as np

from weave.engine.enums import VerticalSizePolicy
from weave.registry import register_node
from weave.spec import (ComputeContext, Choice, Display, Execution, Input, NodeDef,
                        Output, Separator)


def _safe_angle_deg(a: Any) -> np.ndarray:
    """Helper to return complex angle in degrees."""
    return np.degrees(np.angle(a))


# Operation mapping
_OPS = {
    # Trigonometric
    "Sin": np.sin, "Cos": np.cos, "Tan": np.tan,
    "Arcsin": np.arcsin, "Arccos": np.arccos, "Arctan": np.arctan,
    "Sinh": np.sinh, "Cosh": np.cosh, "Tanh": np.tanh,
    "Arcsinh": np.arcsinh, "Arccosh": np.arccosh, "Arctanh": np.arctanh,
    "Deg → Rad": np.deg2rad, "Rad → Deg": np.rad2deg,
    # Exponential & Log
    "Exp (eˣ)": np.exp, "Exp2 (2ˣ)": np.exp2, "Expm1 (eˣ − 1)": np.expm1,
    "Log (ln)": np.log, "Log2": np.log2, "Log10": np.log10, "Log1p (ln(1+x))": np.log1p,
    # Rounding
    "Floor (⌊x⌋)": np.floor, "Ceil (⌈x⌉)": np.ceil, "Trunc (→ 0)": np.trunc,
    "Rint (round int)": np.rint, "Fix (→ 0 int)": np.fix, "Round (nearest)": np.round,
    # Sign & Magnitude
    "Abs (|x|)": np.abs, "Sign": np.sign, "Negative": np.negative, "Positive": np.positive,
    "Reciprocal": np.reciprocal, "Cube Root": np.cbrt, "Square": np.square, "Sqrt": np.sqrt,
    # Complex
    "Real Part": np.real, "Imaginary Part": np.imag, "Conjugate": np.conj,
    "Angle (rad)": np.angle, "Angle (deg)": _safe_angle_deg,
}

_DTYPES = ["Auto", "float64", "float32", "int64", "int32", "complex128", "bool"]


@register_node
class NumpyUnaryMathNode(NodeDef):
    """Element-wise unary continuous math node for NumPy arrays (threaded)."""

    node_class:        ClassVar[str]                 = "NumPy"
    node_subclass:     ClassVar[str]                 = "Math"
    node_name:         ClassVar[Optional[str]]       = "Array Unary Math"
    node_title:        ClassVar[Optional[str]]       = "Numpy Unary Math"
    node_description:  ClassVar[Optional[str]]       = "Trig, Exp, Log, Rounding, and Complex math on an array"
    node_tags:         ClassVar[Optional[List[str]]] = ["numpy", "math", "unary", "trig", "exp", "log", "round", "array"]
    node_icon:         ClassVar[str]                 = "math-cos"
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
