# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

histogram.py
------------
Category 2: Frequencies & Distributions for NumPy arrays.
Nodes for binning, counting, and analyzing data distributions.

Declarative nodes (``docs/DECLARATIVE_NODES.md``): no Qt imports.  The
unique node is dynamic on its input: the fact is the array's ``ndim``,
which ranges the axis control.
"""

from __future__ import annotations

from typing import Any, ClassVar, Dict, List, Optional
import numpy as np

from weave.engine.enums import VerticalSizePolicy
from weave.registry import register_node
from weave.plugins.numpy.axis_facts import AxisFollowsInput
from weave.spec import (Choice, ComputeContext, Display, Dynamic, Execution, Float,
                        Input, Int, NodeDef, Output, Separator)


# ══════════════════════════════════════════════════════════════════════════════
# NumpyHistogramNode
# ══════════════════════════════════════════════════════════════════════════════

_BIN_RULES = [
    "auto",
    "fd (Freedman-Diaconis)",
    "doane",
    "scott",
    "stone",
    "rice",
    "sturges",
    "sqrt"
]

_RANGE_AUTO = "Data Extents (Auto)"
_RANGE_CUSTOM = "Custom Range"


@register_node
class NumpyHistogramNode(NodeDef):
    """Computes the histogram of a dataset by a binning rule or a fixed count."""

    node_class:        ClassVar[str]                 = "NumPy"
    node_subclass:     ClassVar[str]                 = "Distributions"
    node_name:         ClassVar[Optional[str]]       = "Histogram"
    node_description:  ClassVar[Optional[str]]       = "Computes data distributions, returning counts and bin edges"
    node_tags:         ClassVar[Optional[List[str]]] = ["numpy", "histogram", "bins", "distribution", "frequencies"]
    node_icon:         ClassVar[str]                 = "chart-histogram"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    execution = Execution.THREADED
    inputs = (Input("A", "ndarray"),)
    outputs = (Output("counts", "ndarray"), Output("bin_edges", "ndarray"))
    controls = (
        Choice("bin_mode", "Bin Mode", options=["Auto Rule", "Fixed Count"], default="Auto Rule"),
        Choice("bin_rule", "Rule", options=_BIN_RULES, default="auto",
               show_when=("bin_mode", "Auto Rule")),
        Int("bin_count", "Count", default=10, minimum=1, maximum=1_000_000,
            show_when=("bin_mode", "Fixed Count")),
        Separator(),
        Choice("use_range", "Range Limit", options=[_RANGE_AUTO, _RANGE_CUSTOM], default=_RANGE_AUTO),
        Float("range_min", "Min", default=0.0, minimum=-1e12, maximum=1e12, decimals=2,
              show_when=("use_range", _RANGE_CUSTOM)),
        Float("range_max", "Max", default=1.0, minimum=-1e12, maximum=1e12, decimals=2,
              show_when=("use_range", _RANGE_CUSTOM)),
        Separator(),
        Display("status", default="Idle"),
    )

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        _EMPTY = np.array([], dtype=np.float64)
        if ctx.is_cancelled():
            return {"counts": _EMPTY, "bin_edges": _EMPTY}

        try:
            A_raw = inputs.get("A")
            if A_raw is None:
                ctx.display("status", "Waiting for A")
                return {"counts": _EMPTY, "bin_edges": _EMPTY}

            # Histograms require 1D arrays; strip NaNs
            A = np.asarray(A_raw).ravel()
            A = A[~np.isnan(A)]
            if A.size == 0:
                ctx.display("status", "Empty or pure NaN array")
                return {"counts": _EMPTY, "bin_edges": _EMPTY}

            if str(inputs.get("bin_mode", "Auto Rule")) == "Auto Rule":
                bins: Any = str(inputs.get("bin_rule", "auto")).split(" ")[0]
            else:
                bins = max(1, int(inputs.get("bin_count", 10)))

            hist_range = None
            if str(inputs.get("use_range", _RANGE_AUTO)) == _RANGE_CUSTOM:
                rmin = float(inputs.get("range_min", 0.0))
                rmax = float(inputs.get("range_max", 1.0))
                if rmax <= rmin:
                    rmax = rmin + 1e-9
                hist_range = (rmin, rmax)

            counts, edges = np.histogram(A, bins=bins, range=hist_range)
            if ctx.is_cancelled():
                return {"counts": _EMPTY, "bin_edges": _EMPTY}

            ctx.display("status", f"Bins: {counts.size}")
            return {"counts": counts, "bin_edges": edges}

        except Exception as exc:
            ctx.display("status", f"Error: {exc}")
            return {"counts": _EMPTY, "bin_edges": _EMPTY}


# ══════════════════════════════════════════════════════════════════════════════
# NumpyUniqueNode
# ══════════════════════════════════════════════════════════════════════════════

_FLAT = "Flattened Array"
_AXIS = "Specific Axis"


@register_node
class NumpyUniqueNode(AxisFollowsInput, NodeDef):
    """Finds unique elements, their counts, and inverse reconstruction indices."""

    node_class:        ClassVar[str]                 = "NumPy"
    node_subclass:     ClassVar[str]                 = "Distributions"
    node_name:         ClassVar[Optional[str]]       = "Unique / Counts"
    node_description:  ClassVar[Optional[str]]       = "Extracts unique elements/sub-arrays, generating counts and inverse indices"
    node_tags:         ClassVar[Optional[List[str]]] = ["numpy", "unique", "counts", "frequencies", "set"]
    node_icon:         ClassVar[str]                 = "chart-histogram"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    execution = Execution.THREADED
    inputs = (Input("A", "ndarray"),)
    outputs = (
        Output("values", "ndarray"),
        Output("counts", "ndarray"),
        Output("inverse_indices", "ndarray"),
    )
    controls = (
        Choice("axis_mode", "Mode", options=[_FLAT, _AXIS], default=_FLAT),
        Dynamic(),                       # the axis, ranged to the input's dimensions
        Separator(),
        Display("status", default="Idle"),
    )
    axis_flat = False
    axis_label = "Axis"
    axis_show_when = ("axis_mode", _AXIS)

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        _EMPTY = np.array([], dtype=np.float64)
        empty = {"values": _EMPTY, "counts": _EMPTY, "inverse_indices": _EMPTY}
        if ctx.is_cancelled():
            return empty

        try:
            A_raw = inputs.get("A")
            if A_raw is None:
                ctx.display("status", "Waiting for A")
                return empty

            A = np.asarray(A_raw)
            axis_val = int(inputs.get("axis", 0))
            axis = (None if str(inputs.get("axis_mode", _FLAT)) == _FLAT
                    else min(axis_val, max(0, A.ndim - 1)))

            unique_vals, inv_idx, counts = np.unique(
                A, return_inverse=True, return_counts=True, axis=axis
            )
            if ctx.is_cancelled():
                return empty

            ctx.display("status", f"Unique entries: {counts.size}")
            return {"values": unique_vals, "counts": counts, "inverse_indices": inv_idx}

        except Exception as exc:
            ctx.display("status", f"Error: {exc}")
            return empty
