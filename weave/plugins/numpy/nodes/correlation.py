# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

correlation.py
--------------
Correlation & Covariance nodes for NumPy arrays.
Leverages `scipy.stats` and `scipy.signal` for rigorous statistical testing.

Declarative nodes (``docs/DECLARATIVE_NODES.md``): no Qt imports.
"""

from __future__ import annotations

from typing import Any, ClassVar, Dict, List, Optional
import numpy as np

try:
    import scipy.stats as stats
    import scipy.signal as signal
    HAS_SCIPY = True
except ImportError:
    HAS_SCIPY = False

from weave.engine.enums import VerticalSizePolicy
from weave.registry import register_node
from weave.spec import (Choice, ComputeContext, Display, Execution, Input, NodeDef,
                        Output, Separator)


def _shape_str(arr: np.ndarray) -> str:
    return "×".join(str(d) for d in arr.shape) or "scalar"


# ══════════════════════════════════════════════════════════════════════════════
# NumpyCorrelationNode
# ══════════════════════════════════════════════════════════════════════════════

_CORR_OPS = [
    "Pearson (1D Pairwise)",
    "Spearman (1D Pairwise)",
    "Kendall Tau (1D Pairwise)",
    "Pearson Matrix (2D)",
    "Spearman Matrix (2D)",
]


@register_node
class NumpyCorrelationNode(NodeDef):
    """Computes correlation coefficients and p-values using Scipy."""

    node_class:        ClassVar[str]                 = "NumPy"
    node_subclass:     ClassVar[str]                 = "Statistics"
    node_name:         ClassVar[Optional[str]]       = "Correlation"
    node_description:  ClassVar[Optional[str]]       = "Pearson, Spearman, and Kendall Tau correlation with p-values"
    node_tags:         ClassVar[Optional[List[str]]] = ["numpy", "scipy", "statistics", "correlation", "pearson", "spearman"]
    node_icon:         ClassVar[Optional[str]]       = "chart-covariate"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    execution = Execution.THREADED
    # B is optional for the matrix methods.
    inputs = (Input("A", "ndarray"), Input("B", "ndarray"))
    outputs = (Output("statistic", "ndarray"), Output("p_value", "ndarray"))
    controls = (
        Choice("op", "Method", options=_CORR_OPS, default=_CORR_OPS[0]),
        Separator(),
        Display("status", default="Idle"),
    )

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        _EMPTY = np.array([], dtype=np.float64)
        empty = {"statistic": _EMPTY, "p_value": _EMPTY}
        if ctx.is_cancelled():
            return empty
        if not HAS_SCIPY:
            ctx.display("status", "Error: scipy missing")
            return empty

        try:
            A_raw = inputs.get("A")
            if A_raw is None:
                ctx.display("status", "Waiting for A")
                return empty

            A = np.asarray(A_raw)
            B_raw = inputs.get("B")
            B = np.asarray(B_raw) if B_raw is not None else None

            op = str(inputs.get("op", _CORR_OPS[0]))
            stat, pval = _EMPTY, _EMPTY

            if "Pairwise" in op:
                if B is None:
                    ctx.display("status", "Pairwise requires A & B")
                    return empty

                A_flat, B_flat = A.ravel(), B.ravel()
                if A_flat.size != B_flat.size:
                    ctx.display("status", f"Mismatch: {A_flat.size} vs {B_flat.size}")
                    return empty

                if "Pearson" in op:
                    res = stats.pearsonr(A_flat, B_flat)
                elif "Spearman" in op:
                    res = stats.spearmanr(A_flat, B_flat)
                else:
                    res = stats.kendalltau(A_flat, B_flat)
                stat, pval = np.array(res.statistic), np.array(res.pvalue)

            else:  # Matrix Modes
                if "Pearson" in op:
                    stat = np.corrcoef(A, y=B)
                    pval = np.full_like(stat, np.nan)
                elif "Spearman" in op:
                    res = stats.spearmanr(A, b=B, axis=1)
                    stat, pval = np.asarray(res.statistic), np.asarray(res.pvalue)

            if ctx.is_cancelled():
                return empty

            ctx.display("status", f"Shape: ({_shape_str(stat)})\nTest Complete")
            return {"statistic": stat, "p_value": pval}

        except Exception as exc:
            ctx.display("status", f"Error: {exc}")
            return empty


# ══════════════════════════════════════════════════════════════════════════════
# NumpyCovarianceNode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class NumpyCovarianceNode(NodeDef):
    """Estimates the covariance matrix."""

    node_class:        ClassVar[str]                 = "NumPy"
    node_subclass:     ClassVar[str]                 = "Statistics"
    node_name:         ClassVar[Optional[str]]       = "Covariance Matrix"
    node_description:  ClassVar[Optional[str]]       = "Computes the covariance matrix with bias and rowvar controls"
    node_tags:         ClassVar[Optional[List[str]]] = ["numpy", "statistics", "covariance", "matrix", "variance"]
    node_icon:         ClassVar[Optional[str]]       = "chart-covariate"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    execution = Execution.THREADED
    inputs = (Input("A", "ndarray"), Input("B", "ndarray"))
    outputs = (Output("covariance", "ndarray"),)
    controls = (
        Choice("rowvar", "Rowvar",
               options=["True (Rows are variables)", "False (Columns are variables)"],
               default="True (Rows are variables)"),
        Choice("bias", "Normalization", options=["Sample (N-1)", "Population (N)"],
               default="Sample (N-1)"),
        Separator(),
        Display("status", default="Idle"),
    )

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        _EMPTY = np.array([], dtype=np.float64)
        if ctx.is_cancelled():
            return {"covariance": _EMPTY}

        try:
            A_raw = inputs.get("A")
            if A_raw is None:
                ctx.display("status", "Waiting for A")
                return {"covariance": _EMPTY}

            A = np.asarray(A_raw)
            B_raw = inputs.get("B")
            B = np.asarray(B_raw) if B_raw is not None else None

            rowvar = "True" in str(inputs.get("rowvar", "True"))
            bias = "Population" in str(inputs.get("bias", "Sample"))
            cov_matrix = np.cov(A, y=B, rowvar=rowvar, bias=bias)

            if ctx.is_cancelled():
                return {"covariance": _EMPTY}

            ctx.display("status", f"Shape: ({_shape_str(cov_matrix)})")
            return {"covariance": cov_matrix}

        except Exception as exc:
            ctx.display("status", f"Error: {exc}")
            return {"covariance": _EMPTY}


# ══════════════════════════════════════════════════════════════════════════════
# NumpyCrossCorrelationNode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class NumpyCrossCorrelationNode(NodeDef):
    """Computes cross-correlation of two sequences."""

    node_class:        ClassVar[str]                 = "NumPy"
    node_subclass:     ClassVar[str]                 = "Statistics"
    node_name:         ClassVar[Optional[str]]       = "Cross-Correlation"
    node_description:  ClassVar[Optional[str]]       = "Signal cross-correlation of two sequences with computed lags"
    node_tags:         ClassVar[Optional[List[str]]] = ["numpy", "scipy", "signal", "cross-correlation", "lags", "time-series"]
    node_icon:         ClassVar[Optional[str]]       = "chart-covariate"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    execution = Execution.THREADED
    inputs = (Input("A", "ndarray"), Input("B", "ndarray"))
    outputs = (Output("correlation", "ndarray"), Output("lags", "ndarray"))
    controls = (
        Choice("mode", "Mode", options=["full", "valid", "same"], default="full"),
        Choice("method", "Method", options=["auto", "fft", "direct"], default="auto"),
        Separator(),
        Display("status", default="Idle"),
    )

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        _EMPTY = np.array([], dtype=np.float64)
        empty = {"correlation": _EMPTY, "lags": _EMPTY}
        if ctx.is_cancelled():
            return empty
        if not HAS_SCIPY:
            ctx.display("status", "Error: scipy missing")
            return empty

        try:
            A_raw = inputs.get("A")
            B_raw = inputs.get("B")
            if A_raw is None or B_raw is None:
                ctx.display("status", "Waiting for A and B")
                return empty

            A = np.asarray(A_raw).ravel()
            B = np.asarray(B_raw).ravel()
            mode = str(inputs.get("mode", "full"))
            method = str(inputs.get("method", "auto"))

            corr = signal.correlate(A, B, mode=mode, method=method)
            lags = signal.correlation_lags(A.size, B.size, mode=mode)

            if ctx.is_cancelled():
                return empty

            ctx.display("status", f"Len: {corr.size}\nLags evaluated")
            return {"correlation": corr, "lags": lags}

        except Exception as exc:
            ctx.display("status", f"Error: {exc}")
            return empty
