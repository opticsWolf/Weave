# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

outlier.py
----------
Category 4: Outlier Detection & Data Cleaning for NumPy arrays.
Nodes to sanitize experimental or noisy data using Z-Scores, IQR, and NaN handlers.

Declarative nodes (``docs/DECLARATIVE_NODES.md``): no Qt imports.  All three
are dynamic on their input through ``AxisFollowsInput``: the axis is ranged
to the array's ``ndim`` (-1 = flat).
"""

from __future__ import annotations

from typing import Any, ClassVar, Dict, List, Optional, Tuple
import numpy as np

from weave.engine.enums import VerticalSizePolicy
from weave.plugins.numpy.axis_facts import AxisFollowsInput
from weave.registry import register_node
from weave.spec import (Choice, ComputeContext, Display, Dynamic, Execution, Float, Input,
                        NodeDef, Output, Separator)

_ACTIONS = ["Mask (Insert NaNs)", "Clip (Limit to Bounds)", "Remove (Flattens Array)"]


def _axis(A: np.ndarray, axis_val: int) -> Optional[int]:
    """The numpy axis for the axis control (-1 = flat)."""
    return None if axis_val == -1 else min(axis_val, max(0, A.ndim - 1))


def _as_float(A: np.ndarray) -> np.ndarray:
    """A float copy of *A*, so NaNs can be written into it."""
    return A.astype(np.float64) if not np.issubdtype(A.dtype, np.floating) else A.copy()


def _apply(A: np.ndarray, outliers: np.ndarray, action: str,
           lower: np.ndarray, upper: np.ndarray) -> np.ndarray:
    """*A* with its *outliers* masked, clipped to the bounds, or removed."""
    if "Mask" in action:
        arr = _as_float(A)
        arr[outliers] = np.nan
        return arr
    if "Clip" in action:
        return np.clip(A, lower, upper)
    if "Remove" in action:
        return A[~outliers]
    return A.copy()


def _shape_str(arr: np.ndarray) -> str:
    return "×".join(str(d) for d in arr.shape) or "scalar"


class _FiltersOutliers:
    """Shared compute: bounds from :meth:`bounds`, then the chosen action."""

    def bounds(self, A: np.ndarray, axis: Optional[int],
               inputs: Dict[str, Any]) -> Tuple[np.ndarray, np.ndarray]:
        raise NotImplementedError

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        _EMPTY = np.array([], dtype=np.float64)
        empty = {"filtered": _EMPTY, "outlier_mask": _EMPTY}
        if ctx.is_cancelled():
            return empty

        try:
            A_raw = inputs.get("A")
            if A_raw is None:
                ctx.display("status", "Waiting for A")
                return empty

            A = np.asarray(A_raw)
            lower, upper = self.bounds(A, _axis(A, int(inputs.get("axis", -1))), inputs)
            outliers = (A < lower) | (A > upper)
            arr = _apply(A, outliers, str(inputs.get("action", _ACTIONS[0])), lower, upper)

            if ctx.is_cancelled():
                return empty

            ctx.display("status", f"Shape: ({_shape_str(arr)})\n"
                                  f"Outliers: {np.count_nonzero(outliers)}")
            return {"filtered": arr, "outlier_mask": outliers}

        except Exception as exc:
            ctx.display("status", f"Error: {exc}")
            return empty


# ══════════════════════════════════════════════════════════════════════════════
# NumpyZScoreFilterNode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class NumpyZScoreFilterNode(_FiltersOutliers, AxisFollowsInput, NodeDef):
    """Filters or clips arrays based on standard deviation (Z-Score) thresholds."""

    node_class:        ClassVar[str]                 = "NumPy"
    node_subclass:     ClassVar[str]                 = "Data Cleaning"
    node_name:         ClassVar[Optional[str]]       = "Z-Score Filter"
    node_description:  ClassVar[Optional[str]]       = "Masks, clips, or removes outliers beyond a Z-score threshold"
    node_tags:         ClassVar[Optional[List[str]]] = ["numpy", "z-score", "outlier", "clean", "filter", "std"]
    node_icon:         ClassVar[str]                 = "chart-covariate"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    execution = Execution.THREADED
    inputs = (Input("A", "ndarray"),)
    outputs = (Output("filtered", "ndarray"), Output("outlier_mask", "ndarray"))
    controls = (
        Choice("action", "Action", options=_ACTIONS, default=_ACTIONS[0]),
        Separator(),
        Dynamic(),                       # the axis, ranged to the input's dimensions
        Float("threshold", "Z-Threshold", default=3.0, minimum=0.1, maximum=100.0, step=0.5, decimals=2),
        Separator(),
        Display("status", default="Idle"),
    )

    def bounds(self, A, axis, inputs):
        threshold = float(inputs.get("threshold", 3.0))
        mean = np.nanmean(A, axis=axis, keepdims=True)
        std = np.nanstd(A, axis=axis, keepdims=True)
        std = np.where(std == 0, 1e-10, std)  # no division by zero
        return mean - threshold * std, mean + threshold * std


# ══════════════════════════════════════════════════════════════════════════════
# NumpyIQRFilterNode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class NumpyIQRFilterNode(_FiltersOutliers, AxisFollowsInput, NodeDef):
    """Filters or clips arrays based on the Interquartile Range (IQR)."""

    node_class:        ClassVar[str]                 = "NumPy"
    node_subclass:     ClassVar[str]                 = "Data Cleaning"
    node_name:         ClassVar[Optional[str]]       = "IQR Clipper"
    node_description:  ClassVar[Optional[str]]       = "Masks or clips robust outliers using the IQR percentile method"
    node_tags:         ClassVar[Optional[List[str]]] = ["numpy", "iqr", "outlier", "clean", "filter", "percentile"]
    node_icon:         ClassVar[str]                 = "chart-covariate"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    execution = Execution.THREADED
    inputs = (Input("A", "ndarray"),)
    outputs = (Output("filtered", "ndarray"), Output("outlier_mask", "ndarray"))
    controls = (
        Choice("action", "Action", options=_ACTIONS, default=_ACTIONS[0]),
        Separator(),
        Dynamic(),                       # the axis, ranged to the input's dimensions
        Float("multiplier", "IQR Multiplier", default=1.5, minimum=0.0, maximum=100.0, step=0.5, decimals=2),
        Separator(),
        Display("status", default="Idle"),
    )

    def bounds(self, A, axis, inputs):
        multiplier = float(inputs.get("multiplier", 1.5))
        q25 = np.nanpercentile(A, 25, axis=axis, keepdims=True)
        q75 = np.nanpercentile(A, 75, axis=axis, keepdims=True)
        iqr = q75 - q25
        return q25 - multiplier * iqr, q75 + multiplier * iqr


# ══════════════════════════════════════════════════════════════════════════════
# NumpyNaNHandlerNode
# ══════════════════════════════════════════════════════════════════════════════

_STRATEGIES = ["Mean", "Median", "Fixed Scalar", "Drop (Flattens Array)"]


@register_node
class NumpyNaNHandlerNode(AxisFollowsInput, NodeDef):
    """Detects and replaces NaN and Inf values."""

    node_class:        ClassVar[str]                 = "NumPy"
    node_subclass:     ClassVar[str]                 = "Data Cleaning"
    node_name:         ClassVar[Optional[str]]       = "NaN / Inf Handler"
    node_description:  ClassVar[Optional[str]]       = "Replaces NaNs or Infs with statistically calculated substitutes"
    node_tags:         ClassVar[Optional[List[str]]] = ["numpy", "nan", "inf", "clean", "filter", "impute"]
    node_icon:         ClassVar[str]                 = "chart-covariate"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    execution = Execution.THREADED
    inputs = (Input("A", "ndarray"),)
    outputs = (Output("cleaned", "ndarray"), Output("mask", "ndarray"))
    controls = (
        Choice("target", "Target", options=["NaN Only", "Inf Only", "NaN or Inf"], default="NaN Only"),
        Choice("strategy", "Strategy", options=_STRATEGIES, default="Mean"),
        Float("fill_value", "Fill Value", default=0.0, minimum=-1e12, maximum=1e12, decimals=2,
              show_when=("strategy", "Fixed Scalar")),
        Separator(),
        Dynamic(),                       # the axis, ranged to the input's dimensions
        Separator(),
        Display("status", default="Idle"),
    )
    axis_label = "Compute Axis (-1 = flat)"

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        _EMPTY = np.array([], dtype=np.float64)
        empty = {"cleaned": _EMPTY, "mask": _EMPTY}
        if ctx.is_cancelled():
            return empty

        try:
            A_raw = inputs.get("A")
            if A_raw is None:
                ctx.display("status", "Waiting for A")
                return empty

            A = np.asarray(A_raw)
            target = str(inputs.get("target", "NaN Only"))
            strategy = str(inputs.get("strategy", "Mean"))
            axis = _axis(A, int(inputs.get("axis", -1)))

            if "NaN" in target and "Inf" in target:
                mask = np.isnan(A) | np.isinf(A)
            elif "Inf" in target:
                mask = np.isinf(A)
            else:
                mask = np.isnan(A)

            if "Drop" in strategy:
                arr = A[~mask]
            else:
                arr = _as_float(A)
                if "Fixed Scalar" in strategy:
                    arr[mask] = float(inputs.get("fill_value", 0.0))
                else:
                    safe_A = np.where(mask, np.nan, A)
                    reduce = np.nanmean if "Mean" in strategy else np.nanmedian
                    stat = reduce(safe_A, axis=axis, keepdims=True)
                    np.copyto(arr, np.broadcast_to(stat, A.shape), where=mask)

            if ctx.is_cancelled():
                return empty

            ctx.display("status", f"Shape: ({_shape_str(arr)})\n"
                                  f"Handled: {np.count_nonzero(mask)}")
            return {"cleaned": arr, "mask": mask}

        except Exception as exc:
            ctx.display("status", f"Error: {exc}")
            return empty
