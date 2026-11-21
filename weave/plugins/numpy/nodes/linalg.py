# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

linalg.py
---------
Dot, matrix, outer, cross and tensor products of two NumPy arrays.

Declarative node (``docs/DECLARATIVE_NODES.md``): no Qt imports.
"""
from __future__ import annotations

import numpy as np
from typing import Any, ClassVar, Dict, List, Optional, Tuple

from weave.engine.enums import VerticalSizePolicy
from weave.logger import get_logger
from weave.registry import register_node
from weave.spec import (ComputeContext, Choice, Display, Execution, Input, NodeDef,
                        Output, Separator)

log = get_logger("NumpyLinalgNode")


def _safe_tensordot(a: Any, b: Any) -> np.ndarray:
    """Convenience wrapper for axes=1 tensordot."""
    return np.tensordot(a, b, axes=1)


_OPS: Tuple[Tuple[str, Any], ...] = (
    ("Dot Product",             np.dot),
    ("Matrix Multiply (A @ B)", np.matmul),
    ("Outer Product",           np.outer),
    ("Cross Product",           np.cross),
    ("Tensordot (axes=1)",      _safe_tensordot),
)

_DTYPES = ["Auto", "float64", "float32", "int64", "int32", "complex128"]


@register_node
class NumpyLinalgNode(NodeDef):
    """Linear algebra node for NumPy arrays (threaded)."""

    node_class:           ClassVar[str]                 = "NumPy"
    node_subclass:        ClassVar[str]                 = "Math"
    node_name:            ClassVar[Optional[str]]       = "Linear Algebra"
    node_title:           ClassVar[Optional[str]]       = "Numpy Linear Algebra"
    node_description:     ClassVar[Optional[str]]       = "Dot, Matmul, and Cross products on NumPy arrays"
    node_tags:            ClassVar[Optional[List[str]]] = ["numpy", "linalg", "matrix", "dot", "matmul", "array"]
    node_icon:            ClassVar[str]                 = "circle-x"
    vertical_size_policy: ClassVar[VerticalSizePolicy]  = VerticalSizePolicy.FIT

    execution = Execution.THREADED
    inputs = (Input("A", "ndarray"), Input("B", "ndarray"))
    outputs = (Output("result", "ndarray"),)
    controls = (
        Choice("op", "Op", options=[name for name, _ in _OPS]),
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
            B_raw = inputs.get("B")
            if A_raw is None or B_raw is None:
                ctx.display("status", "Waiting for A and B")
                return {"result": _EMPTY}

            A = np.asarray(A_raw)
            B = np.asarray(B_raw)
            op_name = inputs.get("op", _OPS[0][0])
            op_func = next((func for name, func in _OPS if name == op_name), None)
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
            log.error(f"NumpyLinalgNode compute error: {exc}")
            ctx.display("status", f"Error: {exc}")
            return {"result": _EMPTY}
