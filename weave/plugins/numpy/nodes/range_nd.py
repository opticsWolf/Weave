# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf
SPDX-License-Identifier: AGPL-3.0-only

range_nd.py
-----------
Generalized N-dimensional range array generator node, with start, stop and
step (arange) or num (linspace) per dimension.

Declarative node (``docs/DECLARATIVE_NODES.md``): no Qt imports.  It is
dynamic on ``dims``, a control that also backs an input of its name:
``structure()`` declares one Start/Stop/Step/Num control and input per
dimension.  The names keep the hand-written node's ("Start 0", ...), so
saved values and wires still match.
"""
from __future__ import annotations

from functools import reduce
from typing import Any, ClassVar, Dict, List, Optional, Tuple

import numpy as np

from weave.engine.enums import VerticalSizePolicy
from weave.registry import register_node
from weave.spec import (Choice, ComputeContext, Display, Dynamic, Execution, Float, Input,
                        Int, NodeDef, Output, Separator, Structure)

MAX_DIMS = 8
DEFAULT_SIZE = 10

_FILL_MODES: Tuple[Tuple[str, str], ...] = (
    ("Zeros",          "zeros"),
    ("Ones",           "ones"),
    ("Full",           "full"),
    ("Random Uniform", "random_uniform"),
)
_DTYPE_OPTIONS: Tuple[Tuple[str, str], ...] = (
    ("float64",    "float64"),
    ("float32",    "float32"),
    ("int64",      "int64"),
    ("int32",      "int32"),
    ("complex128", "complex128"),
)
_GEN_MODES: Tuple[Tuple[str, str], ...] = (
    ("Arange", "arange"),
    ("Linspace", "linspace"),
)
_RESULT_MODES: Tuple[Tuple[str, str], ...] = (
    ("Shape Fill", "shape_fill"),
    ("Meshgrid Stack", "meshgrid_stack"),
    ("Outer Product", "outer"),
    ("Column Stack", "column_stack"),
)


def clamp_dims(value: Any) -> int:
    """*value* as a dimension count in ``1..MAX_DIMS`` (1 when unset)."""
    try:
        return max(1, min(MAX_DIMS, int(value)))
    except (TypeError, ValueError):
        return 1


def _axis_values(inputs: Dict[str, Any], d: int, gen_mode: str,
                 dtype: np.dtype) -> Tuple[np.ndarray, int]:
    """Dimension *d*'s 1-D range and its size."""
    start = float(inputs.get(f"Start {d}", 0.0))
    stop = float(inputs.get(f"Stop {d}", 10.0))
    if gen_mode == "arange":
        step = max(1e-9, float(inputs.get(f"Step {d}", 1.0)))
        size = int(np.ceil((stop - start) / step)) if stop > start else 1
        return np.arange(start, stop, step, dtype=dtype), max(1, size)
    num = max(2, int(inputs.get(f"Num {d}", DEFAULT_SIZE)))
    return np.linspace(start, stop, num, dtype=dtype), num


def _fill(shape: List[int], fill_type: str, dtype: np.dtype, value: float) -> np.ndarray:
    if fill_type == "ones":
        return np.ones(shape, dtype=dtype)
    if fill_type == "full":
        return np.full(shape, value, dtype=dtype)
    if fill_type == "random_uniform":
        if np.issubdtype(dtype, np.integer):
            return np.random.randint(0, 100, size=shape, dtype=dtype)
        return np.random.uniform(0.0, 1.0, shape).astype(dtype)
    return np.zeros(shape, dtype=dtype)


def _combine(arrays: List[np.ndarray], result_mode: str) -> Optional[np.ndarray]:
    """The ranges combined by *result_mode* (``None`` for Shape Fill)."""
    if result_mode == "shape_fill":
        return None
    if len(arrays) == 1:
        return arrays[0]
    if result_mode == "meshgrid_stack":
        return np.stack(np.meshgrid(*arrays, indexing="ij"))
    if result_mode == "outer":
        return reduce(np.multiply.outer, arrays)
    if result_mode == "column_stack":
        min_len = min(len(a) for a in arrays)
        return np.column_stack([a[:min_len] for a in arrays])
    return None


@register_node
class NumpyRangeNDNode(NodeDef):
    """Generalized N-dimensional range array generator."""

    node_class:       ClassVar[str]           = "NumPy"
    node_subclass:    ClassVar[str]           = "Generator"
    node_name:        ClassVar[Optional[str]] = "Numpy Range ND"
    node_title:       ClassVar[str]           = "Range ND"
    node_description: ClassVar[Optional[str]] = (
        "Generates N-D arrays with dynamic per-dimension range controls (arange/linspace)"
    )
    node_tags: ClassVar[List[str]] = [
        "numpy", "range", "ndarray", "generator", "multidimensional", "primitive",
    ]
    node_icon:        ClassVar[Optional[str]] = "grid-dots"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    execution = Execution.THREADED
    inputs = (Input("dims", "int"),)
    outputs = (Output("array", "ndarray"),)
    controls = (
        Int("dims", "Dims", default=1, minimum=1, maximum=MAX_DIMS),
        Separator(),
        Choice("gen_mode", "Gen Mode", options=_GEN_MODES, default="arange"),
        Choice("result_mode", "Result Mode", options=_RESULT_MODES, default="shape_fill"),
        Choice("fill_type", "Fill", options=_FILL_MODES, default="zeros"),
        Float("fill_value", "Value", default=0.0, minimum=-1e9, maximum=1e9, decimals=2,
              show_when=("fill_type", "full")),
        Choice("dtype", "Dtype", options=_DTYPE_OPTIONS, default="float64"),
        Dynamic(),                       # start / stop / step or num per dimension
        Separator(),
        Display("status", default="Idle"),
    )
    structure_keys = ("dims",)

    # ── Structure ─────────────────────────────────────────────────────────────

    def facts(self, values: Dict[str, Any]) -> Dict[str, Any]:
        return {"dims": clamp_dims(values.get("dims"))}

    def structure(self, facts: Dict[str, Any]) -> Structure:
        inputs: List[Input] = []
        controls: List[Any] = []
        for d in range(facts["dims"]):
            inputs += [Input(f"Start {d}", "float"), Input(f"Stop {d}", "float"),
                       Input(f"Step {d}", "float"), Input(f"Num {d}", "int")]
            controls += [
                Separator(),
                Float(f"Start {d}", f"Start {d}", default=0.0, minimum=-1e9, maximum=1e9,
                      decimals=2),
                Float(f"Stop {d}", f"Stop {d}", default=10.0, minimum=-1e9, maximum=1e9,
                      decimals=2),
                Float(f"Step {d}", f"Step {d}", default=1.0, minimum=1e-9, maximum=1e9,
                      decimals=2, show_when=("gen_mode", "arange")),
                Int(f"Num {d}", f"Num {d}", default=DEFAULT_SIZE, minimum=2, maximum=9_999,
                    show_when=("gen_mode", "linspace")),
            ]
        return Structure(inputs=inputs, controls=controls)

    def legacy_facts(self, state: Dict[str, Any]) -> Optional[Dict[str, Any]]:
        saved = state.get("range_nd_meta")
        if not saved:
            return None
        return {"dims": clamp_dims(saved.get("num_dims", 1))}

    # ── Computation ───────────────────────────────────────────────────────────

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        _EMPTY = np.array([])
        if ctx.is_cancelled():
            return {"array": _EMPTY}
        try:
            dims = clamp_dims(inputs.get("dims"))
            gen_mode = str(inputs.get("gen_mode", "arange")).lower().strip()
            result_mode = str(inputs.get("result_mode", "shape_fill")).lower().strip()
            fill_type = str(inputs.get("fill_type", "zeros")).lower().replace(" ", "_").strip()
            dtype = np.dtype(inputs.get("dtype", "float64"))

            ranges = [_axis_values(inputs, d, gen_mode, dtype) for d in range(dims)]
            arr = _combine([a for a, _size in ranges], result_mode)
            if arr is None:
                arr = _fill([size for _a, size in ranges], fill_type, dtype,
                            float(inputs.get("fill_value", 0.0)))

            if ctx.is_cancelled():
                return {"array": _EMPTY}

            shape_str = "×".join(str(d) for d in arr.shape)
            ctx.display("status", f"Shape: ({shape_str})\nDtype: {arr.dtype}")
            return {"array": arr}

        except Exception as exc:
            ctx.display("status", f"Error: {exc}")
            return {"array": _EMPTY}
