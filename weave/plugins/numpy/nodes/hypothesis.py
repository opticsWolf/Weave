# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

hypothesis.py
-------------
Category 5: Hypothesis Testing & Advanced Stats for NumPy arrays.
Nodes to evaluate statistical significance using scipy.stats.

Declarative nodes (``docs/DECLARATIVE_NODES.md``): no Qt imports.  All three
are dynamic on input ``A`` through ``AxisFollowsInput``: the axis is ranged
to the array's ``ndim`` (-1 = flat).
"""

from __future__ import annotations

from typing import Any, ClassVar, Dict, List, Optional
import numpy as np

try:
    import scipy.stats as stats
    HAS_SCIPY = True
except ImportError:
    HAS_SCIPY = False

from weave.engine.enums import VerticalSizePolicy
from weave.plugins.numpy.axis_facts import AxisFollowsInput
from weave.registry import register_node
from weave.spec import (Choice, ComputeContext, Display, Dynamic, Execution, Float, Input,
                        NodeDef, Output, Separator)

_EMPTY_RESULT = {"statistic": np.array([], dtype=np.float64),
                 "p_value": np.array([], dtype=np.float64)}


def _axis(A: np.ndarray, axis_val: int) -> Optional[int]:
    """The numpy axis for the axis control (-1 = flat)."""
    return None if axis_val == -1 else min(axis_val, max(0, A.ndim - 1))


def _result(res: Any) -> Dict[str, np.ndarray]:
    return {"statistic": np.asarray(getattr(res, "statistic", res[0])),
            "p_value": np.asarray(getattr(res, "pvalue", res[1]))}


def _shape_str(arr: np.ndarray) -> str:
    return "×".join(str(d) for d in arr.shape) or "scalar"


# ══════════════════════════════════════════════════════════════════════════════
# NumpyTTestNode
# ══════════════════════════════════════════════════════════════════════════════

_TTESTS = [
    "1-Sample T-Test",
    "Independent 2-Sample T-Test",
    "Paired (Related) 2-Sample T-Test",
]


@register_node
class NumpyTTestNode(AxisFollowsInput, NodeDef):
    """Evaluates 1-Sample and 2-Sample T-Tests returning statistics and p-values."""

    node_class:        ClassVar[str]                 = "NumPy"
    node_subclass:     ClassVar[str]                 = "Hypothesis Testing"
    node_name:         ClassVar[Optional[str]]       = "T-Test"
    node_description:  ClassVar[Optional[str]]       = "1-Sample, Independent 2-Sample, and Paired T-Tests"
    node_tags:         ClassVar[Optional[List[str]]] = ["numpy", "scipy", "t-test", "statistics", "p-value", "significance"]
    node_icon:         ClassVar[str]                 = "a-b"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    execution = Execution.THREADED
    inputs = (Input("A", "ndarray"), Input("B", "ndarray"))
    outputs = (Output("statistic", "ndarray"), Output("p_value", "ndarray"))
    controls = (
        Choice("op", "Test Type", options=_TTESTS, default=_TTESTS[1]),
        Separator(),
        Float("popmean", "Pop. Mean", default=0.0, minimum=-1e9, maximum=1e9, decimals=2,
              show_when=("op", _TTESTS[0])),
        Choice("equal_var", "Equal Var",
               options=["True (Standard t-test)", "False (Welch's t-test)"],
               default="True (Standard t-test)", show_when=("op", _TTESTS[1])),
        Separator(),
        Dynamic(),                       # the axis, ranged to the input's dimensions
        Separator(),
        Display("status", default="Idle"),
    )

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        if ctx.is_cancelled():
            return dict(_EMPTY_RESULT)
        if not HAS_SCIPY:
            ctx.display("status", "Error: scipy missing")
            return dict(_EMPTY_RESULT)

        try:
            A_raw = inputs.get("A")
            if A_raw is None:
                ctx.display("status", "Waiting for A")
                return dict(_EMPTY_RESULT)

            A = np.asarray(A_raw)
            axis = _axis(A, int(inputs.get("axis", -1)))
            op = str(inputs.get("op", _TTESTS[1]))

            if "1-Sample" in op:
                popmean = float(inputs.get("popmean", 0.0))
                res = stats.ttest_1samp(A, popmean, axis=axis, nan_policy="omit")
            else:
                B_raw = inputs.get("B")
                if B_raw is None:
                    ctx.display("status", "Waiting for B")
                    return dict(_EMPTY_RESULT)
                B = np.asarray(B_raw)
                if "Independent" in op:
                    eq_var = "True" in str(inputs.get("equal_var", "True"))
                    res = stats.ttest_ind(A, B, axis=axis, equal_var=eq_var, nan_policy="omit")
                else:  # paired / related
                    res = stats.ttest_rel(A, B, axis=axis, nan_policy="omit")

            if ctx.is_cancelled():
                return dict(_EMPTY_RESULT)

            out = _result(res)
            ctx.display("status", f"Shape: ({_shape_str(out['statistic'])})\nTest Complete")
            return out

        except Exception as exc:
            ctx.display("status", f"Error: {exc}")
            return dict(_EMPTY_RESULT)


# ══════════════════════════════════════════════════════════════════════════════
# NumpyNormalityTestNode
# ══════════════════════════════════════════════════════════════════════════════

_SHAPIRO = "Shapiro-Wilk"
_DAGOSTINO = "D'Agostino's K-squared"


@register_node
class NumpyNormalityTestNode(AxisFollowsInput, NodeDef):
    """Evaluates whether an array sample comes from a normal distribution."""

    node_class:        ClassVar[str]                 = "NumPy"
    node_subclass:     ClassVar[str]                 = "Hypothesis Testing"
    node_name:         ClassVar[Optional[str]]       = "Normality Test"
    node_description:  ClassVar[Optional[str]]       = "Shapiro-Wilk and D'Agostino's K-squared normality tests"
    node_tags:         ClassVar[Optional[List[str]]] = ["numpy", "scipy", "normality", "shapiro", "d'agostino"]
    node_icon:         ClassVar[str]                 = "a-b"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    execution = Execution.THREADED
    inputs = (Input("A", "ndarray"),)
    outputs = (Output("statistic", "ndarray"), Output("p_value", "ndarray"))
    controls = (
        Choice("op", "Test", options=[_SHAPIRO, _DAGOSTINO], default=_SHAPIRO),
        Separator(),
        Dynamic(),                       # the axis: Shapiro only tests the flat array
        Separator(),
        Display("status", default="Idle"),
    )
    axis_show_when = ("op", _DAGOSTINO)

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        if ctx.is_cancelled():
            return dict(_EMPTY_RESULT)
        if not HAS_SCIPY:
            ctx.display("status", "Error: scipy missing")
            return dict(_EMPTY_RESULT)

        try:
            A_raw = inputs.get("A")
            if A_raw is None:
                ctx.display("status", "Waiting for A")
                return dict(_EMPTY_RESULT)

            A = np.asarray(A_raw)
            if _SHAPIRO in str(inputs.get("op", _SHAPIRO)):
                flat_A = A.ravel()
                if flat_A.size < 3:
                    ctx.display("status", "Shapiro requires >=3 elements")
                    return dict(_EMPTY_RESULT)
                res = stats.shapiro(flat_A)
            else:
                axis = _axis(A, int(inputs.get("axis", -1)))
                obs_count = A.size if axis is None else A.shape[axis]
                if obs_count < 8:
                    ctx.display("status", f"D'Agostino requires >=8 obs (Found {obs_count})")
                    return dict(_EMPTY_RESULT)
                res = stats.normaltest(A, axis=axis, nan_policy="omit")

            if ctx.is_cancelled():
                return dict(_EMPTY_RESULT)

            out = _result(res)
            pval = out["p_value"]
            ctx.display("status", f"P-Value: {pval.item() if pval.size == 1 else 'Array'}")
            return out

        except Exception as exc:
            ctx.display("status", f"Error: {exc}")
            return dict(_EMPTY_RESULT)


# ══════════════════════════════════════════════════════════════════════════════
# NumpyANOVANode
# ══════════════════════════════════════════════════════════════════════════════

_GROUPS = ("A", "B", "C", "D")


@register_node
class NumpyANOVANode(AxisFollowsInput, NodeDef):
    """1-Way Analysis of Variance (ANOVA) comparing means across up to 4 groups."""

    node_class:        ClassVar[str]                 = "NumPy"
    node_subclass:     ClassVar[str]                 = "Hypothesis Testing"
    node_name:         ClassVar[Optional[str]]       = "One-Way ANOVA"
    node_description:  ClassVar[Optional[str]]       = "Analyzes variance across up to 4 groups"
    node_tags:         ClassVar[Optional[List[str]]] = ["numpy", "scipy", "anova", "variance", "f-test"]
    node_icon:         ClassVar[str]                 = "a-b"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT
    # api 2: the inputs are "A".."D" (were "Group A".."Group D", which a
    # squeezed node elided to four identical "Group…" labels).
    node_version: ClassVar[int] = 2
    node_state_api: ClassVar[int] = 2

    @staticmethod
    def migrate_state(state: Dict[str, Any], from_version: int) -> Dict[str, Any]:
        """api 1 → 2: "Group A".."Group D" are renamed "A".."D".

        The ports are rebuilt from the saved list, so it is renamed here.
        Connections are saved by port name outside the node's state and
        are not migrated: a wire into a "Group" port is dropped, and the
        load report names it.
        """
        for port in state.get("inputs") or ():
            name = port.get("name") if isinstance(port, dict) else None
            if isinstance(name, str) and name.startswith("Group "):
                port["name"] = name[len("Group "):]
        return state

    execution = Execution.THREADED
    inputs = (Input("A", "ndarray"), Input("B", "ndarray"),
              Input("C", "ndarray"), Input("D", "ndarray"))
    outputs = (Output("statistic", "ndarray"), Output("p_value", "ndarray"))
    controls = (
        Dynamic(),                       # the axis, ranged to A's dimensions
        Separator(),
        Display("status", default="Idle"),
    )

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        if ctx.is_cancelled():
            return dict(_EMPTY_RESULT)
        if not HAS_SCIPY:
            ctx.display("status", "Error: scipy missing")
            return dict(_EMPTY_RESULT)

        try:
            arrays = [np.asarray(inputs[g]) for g in _GROUPS if inputs.get(g) is not None]
            if len(arrays) < 2:
                ctx.display("status", f"Need >=2 groups (Found {len(arrays)})")
                return dict(_EMPTY_RESULT)

            axis_val = int(inputs.get("axis", -1))
            if axis_val == -1:
                arrays, axis = [a.ravel() for a in arrays], 0
            else:
                axis = min(axis_val, max(0, arrays[0].ndim - 1))

            res = stats.f_oneway(*arrays, axis=axis)
            if ctx.is_cancelled():
                return dict(_EMPTY_RESULT)

            ctx.display("status", f"Analyzed {len(arrays)} groups")
            return _result(res)

        except Exception as exc:
            ctx.display("status", f"Error: {exc}")
            return dict(_EMPTY_RESULT)
