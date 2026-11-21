# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

rolling.py
----------
Rolling / Windowed Statistics for NumPy arrays.
Nodes for moving averages and sliding window aggregations.

Declarative nodes (``docs/DECLARATIVE_NODES.md``): no Qt imports.  Both are
dynamic on their input through ``AxisFollowsInput``: the axis is ranged to
the array's ``ndim`` (-1 = flat).  The window is clamped to the length of
the chosen axis when computing.
"""

from __future__ import annotations
import numpy as np
from typing import Any, ClassVar, Dict, List, Optional, Tuple
from numpy.lib.stride_tricks import sliding_window_view

try:
    import scipy.signal as signal
    HAS_SCIPY = True
except ImportError:
    HAS_SCIPY = False

from weave.engine.enums import VerticalSizePolicy
from weave.plugins.numpy.axis_facts import AxisFollowsInput
from weave.registry import register_node
from weave.spec import (Choice, ComputeContext, Display, Dynamic, Execution, Input, Int,
                        NodeDef, Output, Separator)

# ── Module-level constants ─────────────────────────────────────────────────

_ROLLING_OPS = [
    "Sum",
    "Min",
    "Max",
    "Median",
    "Variance",
    "Standard Deviation",
]

_ROLLING_FUNCS = {
    "Sum": np.sum,
    "Min": np.min,
    "Max": np.max,
    "Median": np.median,
    "Variance": np.var,
    "Standard Deviation": np.std,
}

_PADDING = ["Valid (Shrinks Array)", "Same (Pads with NaNs)"]


def _prepare(A: np.ndarray, axis_val: int, window: int) -> Tuple[np.ndarray, int, int]:
    """The array to roll over, its axis, and the window clamped to that axis."""
    if axis_val == -1:
        A_proc, axis = A.ravel(), 0
    else:
        A_proc, axis = A, min(axis_val, max(0, A.ndim - 1))
    return A_proc, axis, max(1, min(window, A_proc.shape[axis]))


def _pad_front(arr: np.ndarray, axis: int, count: int) -> np.ndarray:
    """*arr* with *count* NaN rows prepended along *axis*."""
    if not np.issubdtype(arr.dtype, np.floating):
        arr = arr.astype(np.float64)
    pad_shape = list(arr.shape)
    pad_shape[axis] = count
    return np.concatenate((np.full(pad_shape, np.nan, dtype=arr.dtype), arr), axis=axis)


def _shape_str(arr: np.ndarray) -> str:
    return "×".join(str(d) for d in arr.shape) or "scalar"


# ══════════════════════════════════════════════════════════════════════════════
# NumpyMovingAverageNode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class NumpyMovingAverageNode(AxisFollowsInput, NodeDef):
    """Computes Simple and Exponential Moving Averages using sliding windows and SciPy IIR filters."""

    node_class:        ClassVar[str]                 = "NumPy"
    node_subclass:     ClassVar[str]                 = "Statistics"
    node_name:         ClassVar[Optional[str]]       = "Moving Average"
    node_description:  ClassVar[Optional[str]]       = "Computes Simple (SMA) and Exponential (EMA) moving averages"
    node_tags:         ClassVar[Optional[List[str]]] = ["numpy", "scipy", "rolling", "window", "sma", "ema", "average"]
    node_icon:         ClassVar[Optional[str]]       = "chart-line"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    execution = Execution.THREADED
    inputs = (Input("A", "ndarray"),)
    outputs = (Output("result", "ndarray"),)
    controls = (
        Choice("op", "Method", options=["SMA (Simple)", "EMA (Exponential)"], default="SMA (Simple)"),
        Separator(),
        Dynamic(),                       # the axis, ranged to the input's dimensions
        Int("window", "Window Size", default=3, minimum=1, maximum=1_000_000),
        Choice("padding", "Padding", options=_PADDING, default=_PADDING[0]),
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
                ctx.display("status", "Waiting for input A")
                return {"result": _EMPTY}

            A_proc, axis, window = _prepare(np.asarray(A_raw), int(inputs.get("axis", -1)),
                                            int(inputs.get("window", 3)))
            padding = inputs.get("padding", "Valid")
            op = inputs.get("op", "SMA")

            if "EMA" in op:
                if not HAS_SCIPY:
                    raise RuntimeError("SciPy required for EMA.")
                alpha = 2.0 / (window + 1)
                arr = signal.lfilter([alpha], [1.0, -(1.0 - alpha)], A_proc, axis=axis)
                slices = [slice(None)] * arr.ndim
                if "Valid" in padding:
                    slices[axis] = slice(window - 1, None)
                    arr = arr[tuple(slices)]
                elif "Same" in padding:
                    if not np.issubdtype(arr.dtype, np.floating):
                        arr = arr.astype(np.float64)
                    slices[axis] = slice(0, window - 1)
                    arr[tuple(slices)] = np.nan
            else:
                swv = sliding_window_view(A_proc, window_shape=window, axis=axis)
                arr = np.mean(swv, axis=-1)
                if "Same" in padding:
                    arr = _pad_front(arr, axis, window - 1)

            if ctx.is_cancelled():
                return {"result": _EMPTY}

            ctx.display("status", f"Output: ({_shape_str(arr)})\nDtype: {arr.dtype}")
            return {"result": arr}

        except Exception as exc:
            ctx.display("status", f"Error: {exc}")
            return {"result": _EMPTY}


# ══════════════════════════════════════════════════════════════════════════════
# NumpyRollingAggregationNode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class NumpyRollingAggregationNode(AxisFollowsInput, NodeDef):
    """Applies a sliding window metric (Min, Max, Sum, etc.) across a dimension."""

    node_class:        ClassVar[str]                 = "NumPy"
    node_subclass:     ClassVar[str]                 = "Statistics"
    node_name:         ClassVar[Optional[str]]       = "Rolling Aggregation"
    node_description:  ClassVar[Optional[str]]       = "Computes rolling Var, Std, Min, Max, Median, and Sum"
    node_tags:         ClassVar[Optional[List[str]]] = ["numpy", "rolling", "window", "statistics", "variance"]
    node_icon:         ClassVar[Optional[str]]       = "chart-line"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    execution = Execution.THREADED
    inputs = (Input("A", "ndarray"),)
    outputs = (Output("result", "ndarray"),)
    controls = (
        Choice("op", "Metric", options=_ROLLING_OPS, default="Sum"),
        Separator(),
        Dynamic(),                       # the axis, ranged to the input's dimensions
        Int("window", "Window Size", default=3, minimum=1, maximum=1_000_000),
        Choice("padding", "Padding", options=_PADDING, default=_PADDING[0]),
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

            A_proc, axis, window = _prepare(np.asarray(A_raw), int(inputs.get("axis", -1)),
                                            int(inputs.get("window", 3)))
            padding = inputs.get("padding", "Valid")
            op = inputs.get("op", "Sum")
            func = _ROLLING_FUNCS.get(op)
            if func is None:
                raise ValueError(f"Unknown operation {op}")

            swv = sliding_window_view(A_proc, window_shape=window, axis=axis)
            arr = func(swv, axis=-1)
            if "Same" in padding:
                arr = _pad_front(arr, axis, window - 1)

            if ctx.is_cancelled():
                return {"result": _EMPTY}

            ctx.display("status", f"Output: ({_shape_str(arr)})\nMetric: {op}")
            return {"result": arr}

        except Exception as exc:
            ctx.display("status", f"Error: {exc}")
            return {"result": _EMPTY}
