# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

logic.py
--------
Element-wise comparisons, logical and bitwise operations on NumPy arrays.

Declarative node (``docs/DECLARATIVE_NODES.md``): no Qt imports.
"""

from __future__ import annotations

from typing import Any, ClassVar, Dict, List, Optional
import numpy as np

from weave.engine.enums import VerticalSizePolicy
from weave.logger import get_logger
from weave.registry import register_node
from weave.spec import (ComputeContext, Choice, Display, Execution, Float, Input,
                        NodeDef, Output, Separator)

log = get_logger("NumpyLogicNode")

_OPS = {
    "Equal (A == B)": np.equal,
    "Not Equal (A != B)": np.not_equal,
    "Less (A < B)": np.less,
    "Less or Equal (A <= B)": np.less_equal,
    "Greater (A > B)": np.greater,
    "Greater or Equal (A >= B)": np.greater_equal,
    "Logical AND": np.logical_and,
    "Logical OR": np.logical_or,
    "Logical XOR": np.logical_xor,
    "Bitwise AND": np.bitwise_and,
    "Bitwise OR": np.bitwise_or,
    "Bitwise XOR": np.bitwise_xor,
    "Left Shift (A << B)": np.left_shift,
    "Right Shift (A >> B)": np.right_shift,
}

_DTYPES = ["Auto", "float64", "float32", "int64", "int32", "complex128", "bool"]


@register_node
class NumpyLogicNode(NodeDef):
    """Comparison and boolean logic node for NumPy arrays (threaded)."""

    node_class:        ClassVar[str]                 = "NumPy"
    node_subclass:     ClassVar[str]                 = "Math"
    node_name:         ClassVar[Optional[str]]       = "Logic & Compare"
    node_title:        ClassVar[Optional[str]]       = "Numpy Logic & Compare"
    node_description:  ClassVar[Optional[str]]       = "Comparisons, bitwise, and logical math on two NumPy arrays"
    node_tags:         ClassVar[Optional[List[str]]] = ["numpy", "logic", "compare", "boolean", "array"]
    node_icon:         ClassVar[Optional[str]]       = "git-compare"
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
        _EMPTY = np.array([], dtype=np.bool_)
        if ctx.is_cancelled():
            return {"result": _EMPTY}
        try:
            A_raw = inputs.get("A")
            if A_raw is None:
                ctx.display("status", "Waiting for input A")
                return {"result": _EMPTY}

            A = np.asarray(A_raw)
            # Graph array wins; falls back to the Scalar B control.
            B = np.asarray(inputs.get("B", 1.0))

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
            ctx.display("status", f"Shape: ({shape_str})\nDtype: {arr.dtype}")
            return {"result": arr}
        except Exception as exc:
            log.error(f"NumpyLogicNode error: {exc}")
            ctx.display("status", f"Error: {exc}")
            return {"result": _EMPTY}
