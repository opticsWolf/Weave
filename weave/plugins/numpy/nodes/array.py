# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf
SPDX-License-Identifier: AGPL-3.0-only

array.py
--------
Multidimensional NumPy array generator: one size control (and input) per
dimension, a fill mode and an output dtype.

Declarative dynamic node (``docs/DECLARATIVE_NODES.md``): the number of
dimensions is the one fact.  ``dims`` is a control that also backs an input
of the same name, and ``structure()`` turns it into one ``dim_N`` size per
dimension, each backing an input of its name.  No Qt imports.
"""
from __future__ import annotations

import numpy as np
from typing import Any, ClassVar, Dict, List, Optional, Tuple

from weave.engine.enums import VerticalSizePolicy
from weave.logger import get_logger
from weave.registry import register_node
from weave.spec import (Choice, ComputeContext, Display, Dynamic, Execution, Float,
                        Input, Int, NodeDef, Output, Separator, Structure)

log = get_logger("NumpyArrayNode")

# ── Module-level constants ─────────────────────────────────────────────────

_FILL_MODES: Tuple[Tuple[str, str], ...] = (
    ("Zeros",          "zeros"),
    ("Ones",           "ones"),
    ("Full",           "full"),
    ("Rand Uniform",   "random_uniform"),
    ("Rand Normal",    "random_normal"),
    ("Eye / Identity", "eye"),
)

_DTYPE_OPTIONS: Tuple[Tuple[str, str], ...] = (
    ("float64",    "float64"),
    ("float32",    "float32"),
    ("int64",      "int64"),
    ("int32",      "int32"),
    ("complex128", "complex128"),
    ("bool",       "bool"),
)

MAX_DIMS = 8
DEFAULT_DIM_SIZE = 3


def clamp_dims(value: Any) -> int:
    """A dimension count in ``1..MAX_DIMS``; ``None`` or junk gives 1."""
    try:
        return max(1, min(MAX_DIMS, int(value)))
    except (TypeError, ValueError):
        return 1


def build_array(shape: List[int], mode: str, dtype: np.dtype, fill_value: float) -> np.ndarray:
    """An array of *shape* filled by *mode*."""
    if mode == "ones":
        return np.ones(shape, dtype=dtype)
    if mode == "full":
        return np.full(shape, fill_value, dtype=dtype)
    if mode == "random_uniform":
        return np.random.uniform(0.0, 1.0, shape).astype(dtype)
    if mode == "random_normal":
        return np.random.normal(0.0, 1.0, shape).astype(dtype)
    if mode == "eye":
        if len(shape) == 1:
            return np.ones(shape, dtype=dtype)
        eye_2d = np.eye(shape[0], shape[1], dtype=dtype)
        if len(shape) == 2:
            return eye_2d
        # The identity sits in the first 2-D plane; the rest stays zero.
        arr = np.zeros(shape, dtype=dtype)
        arr[(slice(None), slice(None)) + (0,) * (len(shape) - 2)] = eye_2d
        return arr
    return np.zeros(shape, dtype=dtype)


# ══════════════════════════════════════════════════════════════════════════════
# NumpyArrayNode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class NumpyArrayNode(NodeDef):
    """Threaded multidimensional NumPy array generator with per-dimension sizes."""

    node_class:           ClassVar[str]                 = "NumPy"
    node_subclass:        ClassVar[str]                 = "Generator"
    node_name:            ClassVar[Optional[str]]       = "NumPy Array"
    node_title:           ClassVar[Optional[str]]       = "Numpy Array"
    node_description:     ClassVar[Optional[str]]       = (
        "Builds a multidimensional NumPy array with dynamic per-dimension controls"
    )
    node_tags:            ClassVar[Optional[List[str]]] = [
        "numpy", "array", "ndarray", "matrix",
        "generator", "multidimensional", "primitive",
    ]
    node_icon:            ClassVar[str]                 = "grid-dots"
    vertical_size_policy: ClassVar[VerticalSizePolicy]  = VerticalSizePolicy.FIT

    execution = Execution.THREADED
    inputs = (Input("dims", "int"),)
    outputs = (Output("array", "ndarray"),)
    controls = (
        Int("dims", "Dims", default=1, minimum=1, maximum=MAX_DIMS),
        Separator(),
        Choice("fill_type", "Fill", options=_FILL_MODES, default="zeros"),
        Float("fill_value", "Value", default=0.0, minimum=-1e9, maximum=1e9,
              decimals=6, show_when=("fill_type", "full")),
        Choice("dtype", "Dtype", options=_DTYPE_OPTIONS, default="float64"),
        Separator(),
        Dynamic(),                       # one size per dimension
        Separator(),
        Display("status", default="Idle"),
    )
    structure_keys = ("dims",)

    # ── Structure ─────────────────────────────────────────────────────────────

    def facts(self, values: Dict[str, Any]) -> Dict[str, Any]:
        return {"dims": clamp_dims(values.get("dims"))}

    def structure(self, facts: Dict[str, Any]) -> Structure:
        dims = range(facts["dims"])
        return Structure(
            inputs=[Input(f"dim_{d}", "int") for d in dims],
            controls=[Int(f"dim_{d}", f"Dim {d}", default=DEFAULT_DIM_SIZE,
                          minimum=1, maximum=9_999) for d in dims],
        )

    def legacy_facts(self, state: Dict[str, Any]) -> Optional[Dict[str, Any]]:
        saved = state.get("numpy_array_node")
        if not saved:
            return None
        return {"dims": clamp_dims(saved.get("num_dims", 1))}

    # ── Computation ───────────────────────────────────────────────────────────

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        _EMPTY = np.array([], dtype=np.float64)
        if ctx.is_cancelled():
            return {"array": _EMPTY}
        try:
            shape: List[int] = []
            for d in range(clamp_dims(inputs.get("dims"))):
                size = inputs.get(f"dim_{d}")
                shape.append(max(1, int(size) if size is not None else DEFAULT_DIM_SIZE))

            arr = build_array(shape, inputs.get("fill_type", "zeros"),
                              np.dtype(inputs.get("dtype", "float64")),
                              float(inputs.get("fill_value", 0.0)))
            if ctx.is_cancelled():
                return {"array": _EMPTY}

            shape_str = "×".join(str(d) for d in arr.shape) or "scalar"
            ctx.display("status", f"Shape: ({shape_str})\nDtype: {arr.dtype}")
            return {"array": arr}
        except Exception as exc:
            log.error(f"Exception in NumpyArrayNode.compute: {exc}")
            ctx.display("status", f"Error: {exc}")
            return {"array": _EMPTY}
