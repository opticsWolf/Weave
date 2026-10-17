# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

slicer.py
---------
Slices an n-dimensional array.  One group of controls per dimension of
the *incoming* array (All / Index / Slice), with ranges sized to it.

Declarative dynamic node (``docs/DECLARATIVE_NODES.md``): the shape is
data-driven — ``facts()`` reduces the upstream array to its shape and
``structure()`` turns a shape into controls.  The shape is saved with the
node, so a loaded graph shows its dimensions before any data arrives.

Behaviour fix over the hand-written version: the per-dimension Index /
Start / Stop / Step values now reach ``compute()``.  They were registered
as BIDIRECTIONAL without input ports, which the engine never reads, so
"Index 3" always returned element 0 (see docs/DECLARATIVE_NODES.md).
"""
from __future__ import annotations

from typing import Any, ClassVar, Dict, List, Optional

import numpy as np

from weave.engine.enums import VerticalSizePolicy
from weave.registry import register_node
from weave.spec import (Choice, ComputeContext, Display, Dynamic, Execution,
                        Input, Int, NodeDef, Output, Separator, Structure)

_MODES = ("All (:)", "Index", "Slice")


@register_node
class NumpyArraySlicerNode(NodeDef):
    """Slices an array; controls scale with the incoming array's dimensions."""

    node_class:           ClassVar[str]                 = "NumPy"
    node_subclass:        ClassVar[str]                 = "Array Ops"
    node_name:            ClassVar[Optional[str]]       = "Array Slicer"
    node_description:     ClassVar[Optional[str]]       = "Slices an n-dimensional array, adjusting limits automatically"
    node_tags:            ClassVar[Optional[List[str]]] = ["numpy", "slice", "index", "array", "crop", "multidimensional"]
    node_icon:            ClassVar[str]                 = "slice"
    vertical_size_policy: ClassVar[VerticalSizePolicy]  = VerticalSizePolicy.FIT

    execution = Execution.THREADED
    inputs = (Input("A", "ndarray"),)
    outputs = (Output("result", "ndarray"),)
    controls = (
        Dynamic(),                       # per-dimension groups above the status line
        Display("status", default="Idle"),
    )
    structure_keys = ("A",)

    # ── shape ───────────────────────────────────────────────────────

    def facts(self, values: Dict[str, Any]) -> Dict[str, Any]:
        a = values.get("A")
        if a is None:
            return {"shape": []}
        try:
            return {"shape": [int(n) for n in np.shape(a)]}
        except Exception:
            return {"shape": []}

    def structure(self, facts: Dict[str, Any]) -> Structure:
        controls: List[Any] = []
        for d, size in enumerate(facts["shape"]):
            mode = f"mode_{d}"
            controls += [
                Separator(),
                Choice(mode, f"Dim {d} Mode", options=_MODES),
                Int(f"idx_{d}", f"Dim {d} Index", default=0,
                    minimum=-size, maximum=max(0, size - 1),
                    show_when=(mode, "Index")),
                Int(f"start_{d}", f"Dim {d} Start", default=0,
                    minimum=-size, maximum=size, show_when=(mode, "Slice")),
                Int(f"stop_{d}", f"Dim {d} Stop", default=size,
                    minimum=-size, maximum=size, show_when=(mode, "Slice")),
                Int(f"step_{d}", f"Dim {d} Step", default=1,
                    minimum=-size, maximum=size, show_when=(mode, "Slice")),
            ]
        return Structure(controls=controls)

    def legacy_facts(self, state: Dict[str, Any]) -> Optional[Dict[str, Any]]:
        saved = (state.get("numpy_slicer_node") or {}).get("shape")
        return None if saved is None else {"shape": [int(n) for n in saved]}

    # ── run ─────────────────────────────────────────────────────────

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        _EMPTY = np.array([], dtype=np.float64)
        if ctx.is_cancelled():
            return {"result": _EMPTY}
        try:
            A_raw = inputs.get("A")
            if A_raw is None:
                ctx.display("status", "Waiting for input...")
                return {"result": _EMPTY}

            A = np.asarray(A_raw)
            slice_tuple: List[Any] = []
            for d, size in enumerate(A.shape):
                mode = inputs.get(f"mode_{d}", "All (:)")
                if mode == "Index":
                    slice_tuple.append(int(inputs.get(f"idx_{d}") or 0))
                elif mode == "Slice":
                    start = int(inputs.get(f"start_{d}") or 0)
                    stop_raw = inputs.get(f"stop_{d}")
                    stop = size if stop_raw is None else int(stop_raw)
                    step = int(inputs.get(f"step_{d}") or 1) or 1
                    slice_tuple.append(slice(start, stop, step))
                else:
                    slice_tuple.append(slice(None))

            arr = A[tuple(slice_tuple)]
            if ctx.is_cancelled():
                return {"result": _EMPTY}

            out_shape_str = "×".join(str(n) for n in arr.shape) or "scalar"
            ctx.display("status", f"Shape: ({out_shape_str})\nDtype: {arr.dtype}")
            return {"result": arr}
        except Exception as exc:
            ctx.display("status", f"Error: {exc}")
            return {"result": _EMPTY}
