# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

statistics.py
-------------
Basic and advanced statistical evaluation nodes for NumPy arrays.
Includes NaN-handling checkboxes and an axis ranged to the input.

Declarative nodes (``docs/DECLARATIVE_NODES.md``): no Qt imports.  The
advanced node is dynamic on its input: the fact is the array's ``ndim``.
"""

from __future__ import annotations
import numpy as np
from typing import Any, ClassVar, Dict, List, Optional

from weave.engine.enums import VerticalSizePolicy
from weave.registry import register_node
from weave.plugins.numpy.axis_facts import AxisFollowsInput
from weave.spec import (Bool, Choice, ComputeContext, Display, Dynamic, Execution,
                        Float, Input, NodeDef, Output, Separator)

# ── Module-level constants ─────────────────────────────────────────────────

_STAT_OPS: List[str] = [
    "Mean",
    "Median",
    "Variance",
    "Standard Deviation",
    "Min",
    "Max",
    "Sum",
    "Product",
    "Percentile",
]

# Mapping standard ops to their NaN-safe counterparts
_NAN_MAP: Dict[str, str] = {
    "Mean": "nanmean",
    "Median": "nanmedian",
    "Variance": "nanvar",
    "Standard Deviation": "nanstd",
    "Min": "nanmin",
    "Max": "nanmax",
    "Sum": "nansum",
    "Product": "nanprod",
    "Percentile": "nanpercentile",
}


def _status_shape(arr: np.ndarray) -> str:
    return "×".join(str(d) for d in arr.shape) or "scalar"


def _resolve(op_name: str, ignore_nans: bool):
    """The NumPy function for *op_name*, NaN-safe if *ignore_nans*."""
    if ignore_nans:
        return getattr(np, _NAN_MAP.get(op_name, op_name.lower().replace(" ", "")))
    if op_name == "Standard Deviation":
        return np.std
    return getattr(np, op_name.lower().replace(" ", ""))


# ══════════════════════════════════════════════════════════════════════════════
# NumpyBasicStatisticsNode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class NumpyBasicStatisticsNode(NodeDef):
    """Basic statistical node for NumPy arrays. Operates on the flattened array."""

    node_class:        ClassVar[str]                 = "NumPy"
    node_subclass:     ClassVar[str]                 = "Statistics"
    node_name:         ClassVar[Optional[str]]       = "Basic Statistics"
    node_description:  ClassVar[Optional[str]]       = "Evaluates basic statistical metrics over the entire flattened array."
    node_tags:         ClassVar[Optional[List[str]]] = ["numpy", "statistics", "mean", "median", "nan"]
    node_icon:         ClassVar[Optional[str]]       = "chart-covariate"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    execution = Execution.THREADED
    inputs = (Input("A", "ndarray"),)
    outputs = (Output("result", "ndarray"),)
    controls = (
        Choice("op", "Op", options=_STAT_OPS, default="Mean"),
        Separator(),
        Bool("ignore_nan", None, default=True, text="Ignore NaNs"),
        Float("percentile", "Percentile", default=50.0, minimum=0.0, maximum=100.0,
              decimals=2, show_when=("op", "Percentile")),
        Separator(),
        Display("status", default="--"),
    )

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        _EMPTY = np.array([], dtype=np.float64)
        if ctx.is_cancelled():
            return {"result": _EMPTY}
        try:
            A_raw = inputs.get("A")
            if A_raw is None:
                ctx.display("status", "Waiting for input A")
                return {"result": _EMPTY}

            A = np.asarray(A_raw)
            op_name = inputs.get("op", "Mean")
            func = _resolve(op_name, bool(inputs.get("ignore_nan", True)))
            if op_name == "Percentile":
                arr = func(A, float(inputs.get("percentile", 50.0)))
            else:
                arr = func(A)
            arr = np.asarray(arr)

            value = arr.item() if arr.size == 1 else "array"
            ctx.display("status", f"elements: {arr.size}\ndtype: {arr.dtype}\nvalue: {value}")
            return {"result": arr}
        except Exception as exc:
            ctx.display("status", f"error: {exc}")
            return {"result": _EMPTY}


# ══════════════════════════════════════════════════════════════════════════════
# NumpyAdvancedStatisticsNode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class NumpyAdvancedStatisticsNode(AxisFollowsInput, NodeDef):
    """Advanced statistical node with NaN toggles and an axis sized to the input."""

    node_class:        ClassVar[str]                 = "NumPy"
    node_subclass:     ClassVar[str]                 = "Statistics"
    node_name:         ClassVar[Optional[str]]       = "Advanced Statistics"
    node_description:  ClassVar[Optional[str]]       = "Evaluates metrics along a specific axis with NaN safety toggles."
    node_tags:         ClassVar[Optional[List[str]]] = ["numpy", "statistics", "axis", "nan", "dimension"]
    node_icon:         ClassVar[Optional[str]]       = "chart-covariate"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    execution = Execution.THREADED
    inputs = (Input("A", "ndarray"),)
    outputs = (Output("result", "ndarray"),)
    controls = (
        Choice("op", "Op", options=_STAT_OPS, default="Mean"),
        Separator(),
        Bool("ignore_nan", None, default=True, text="Ignore NaNs"),
        Dynamic(),                       # the axis, ranged to the input's dimensions
        Choice("keepdims", "Keep Dims", options=["False", "True"], default="False"),
        Float("percentile", "Percentile", default=50.0, minimum=0.0, maximum=100.0,
              decimals=2, show_when=("op", "Percentile")),
        Separator(),
        Display("status", default="--"),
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
            op_name = inputs.get("op", "Mean")
            func = _resolve(op_name, bool(inputs.get("ignore_nan", True)))
            axis_val = int(inputs.get("axis", -1))
            keepdims = inputs.get("keepdims", "False") == "True"
            axis = None if A.ndim == 0 or axis_val == -1 else min(axis_val, A.ndim - 1)

            if op_name == "Percentile":
                arr = func(A, float(inputs.get("percentile", 50.0)), axis=axis, keepdims=keepdims)
            else:
                arr = func(A, axis=axis, keepdims=keepdims)
            arr = np.asarray(arr)

            ctx.display("status", f"shape: ({_status_shape(arr)})\nelements: {arr.size}\ndtype: {arr.dtype}")
            return {"result": arr}
        except Exception as exc:
            ctx.display("status", f"error: {exc}")
            return {"result": _EMPTY}
