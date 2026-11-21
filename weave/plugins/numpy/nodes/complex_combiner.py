# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

complex_combiner.py
-------------------
Combines real and imaginary inputs into a complex128 ndarray.

Declarative node (``docs/DECLARATIVE_NODES.md``): no Qt imports.
"""

from __future__ import annotations

import numpy as np
from typing import Any, ClassVar, Dict, List, Optional, Tuple

from weave.engine.enums import VerticalSizePolicy
from weave.registry import register_node
from weave.spec import (ComputeContext, Choice, Display, Execution, Float, Input,
                        NodeDef, Output, Separator)

_MISMATCH_OPTIONS: Tuple[Tuple[str, str], ...] = (
    ("Truncate", "truncate"),
    ("Continue", "continue"),
    ("Fill",     "fill"),
)


def to_float64(value: Any, component: str) -> np.ndarray:
    """*value* as a float64 array; a complex array gives its *component*."""
    if value is None:
        return np.array([0.0], dtype=np.float64)
    if isinstance(value, (bool, int, float)):
        return np.array([float(value)], dtype=np.float64)
    if isinstance(value, (list, tuple)):
        arr = np.asarray(value, dtype=np.float64)
        return arr.reshape(1) if arr.ndim == 0 else arr
    if isinstance(value, np.ndarray):
        if np.issubdtype(value.dtype, np.complexfloating):
            part = value.real if component == "real" else value.imag
            return part.astype(np.float64)
        return value.astype(np.float64)
    return np.array([0.0], dtype=np.float64)


def reduce_dims(arr: np.ndarray, target_ndim: int) -> np.ndarray:
    """Merge leading axes until *arr* has *target_ndim* dimensions."""
    if arr.ndim <= target_ndim:
        return arr
    leading = arr.ndim - target_ndim
    merged = int(np.prod(arr.shape[:leading + 1]))
    return arr.reshape((merged,) + arr.shape[leading + 1:])


def align_length(re_arr: np.ndarray, im_arr: np.ndarray, mode: str) -> Tuple[np.ndarray, np.ndarray]:
    """Equal axis-0 lengths: cut to the shorter (``truncate``), or pad the
    shorter with its last row (``continue``) or zeros (``fill``)."""
    lr, li = re_arr.shape[0], im_arr.shape[0]
    if lr == li:
        return re_arr, im_arr
    if mode == "truncate":
        n = min(lr, li)
        return re_arr[:n], im_arr[:n]

    n = max(lr, li)
    if mode == "continue":
        if lr < n:
            re_arr = np.concatenate([re_arr, np.repeat(re_arr[-1:], n - lr, axis=0)], axis=0)
        if li < n:
            im_arr = np.concatenate([im_arr, np.repeat(im_arr[-1:], n - li, axis=0)], axis=0)
    elif mode == "fill":
        if lr < n:
            pad = np.zeros((n - lr,) + re_arr.shape[1:], dtype=re_arr.dtype)
            re_arr = np.concatenate([re_arr, pad], axis=0)
        if li < n:
            pad = np.zeros((n - li,) + im_arr.shape[1:], dtype=im_arr.dtype)
            im_arr = np.concatenate([im_arr, pad], axis=0)
    return re_arr, im_arr


@register_node
class NumpyComplexCombinerNode(NodeDef):
    """Combines real and imaginary inputs into a complex128 ndarray (threaded)."""

    node_class:       ClassVar[str]           = "NumPy"
    node_subclass:    ClassVar[str]           = "Generator"
    node_name:        ClassVar[Optional[str]] = "Complex Combiner"
    node_description: ClassVar[Optional[str]] = (
        "Combines real and imaginary inputs into a complex128 ndarray"
    )
    node_tags: ClassVar[List[str]] = [
        "numpy", "complex", "combiner", "array", "real", "imaginary",
        "generator", "primitive",
    ]
    node_icon:        ClassVar[Optional[str]] = "grid-dots"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    execution = Execution.THREADED
    inputs = (Input("real", "ndarray"), Input("imag", "ndarray"))
    outputs = (Output("array", "ndarray"),)
    controls = (
        Choice("mismatch_mode", "Mismatch", options=_MISMATCH_OPTIONS, default="truncate"),
        Separator(),
        # Each backs the input of its name while that is unconnected.
        Float("real", "Real Fallback", default=0.0, minimum=-1e9, maximum=1e9, decimals=6),
        Float("imag", "Imag Fallback", default=0.0, minimum=-1e9, maximum=1e9, decimals=6),
        Separator(),
        Display("status", default="Idle"),
    )

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        _EMPTY = np.array([], dtype=np.complex128)
        if ctx.is_cancelled():
            return {"array": _EMPTY}
        try:
            mode = str(inputs.get("mismatch_mode", "truncate")).lower()
            re_arr = to_float64(inputs.get("real"), "real")
            im_arr = to_float64(inputs.get("imag"), "imag")

            # Dimension alignment
            if re_arr.ndim != im_arr.ndim:
                target_ndim = min(re_arr.ndim, im_arr.ndim)
                re_arr = reduce_dims(re_arr, target_ndim)
                im_arr = reduce_dims(im_arr, target_ndim)

            # Axis-0 length alignment
            if re_arr.shape[0] != im_arr.shape[0]:
                re_arr, im_arr = align_length(re_arr, im_arr, mode)

            result = (re_arr + 1j * im_arr).astype(np.complex128)
            if ctx.is_cancelled():
                return {"array": _EMPTY}

            shape_str = "×".join(str(d) for d in result.shape) or "scalar"
            ctx.display("status", f"Shape: ({shape_str})\nDtype: complex128")
            return {"array": result}
        except Exception as exc:
            ctx.display("status", f"Error: {exc}")
            return {"array": _EMPTY}
