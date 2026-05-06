# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis 
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

numpy_linalg_node.py
--------------------
Linear algebra mathematical operators for NumPy arrays.
Adheres to Weave Framework Custom Node V2 Rules.
Fully compliant with V6 declarative UI contracts and state persistence.
"""
from __future__ import annotations

import numpy as np
from typing import Any, ClassVar, Dict, List, Optional, Tuple

from PySide6.QtCore import Signal, Slot
from PySide6.QtWidgets import QComboBox, QFormLayout, QLabel

from weave.basenode import VerticalSizePolicy
from weave.threadednodes import ThreadedNode
from weave.noderegistry import register_node
from weave.widgetcore import WidgetCore, PortRole
from weave.default_widgets.seperator_line import SeparatorLine
from weave.logger import get_logger

log = get_logger("NumpyLinalgNode")

# ── Module-level constants ─────────────────────────────────────────────────

def _safe_tensordot(a: Any, b: Any) -> np.ndarray:
    """Convenience wrapper for axes=1 tensordot."""
    return np.tensordot(a, b, axes=1)

_OPS: Tuple[Tuple[str, Any], ...] = (
    ("Dot Product",             np.dot),
    ("Matrix Multiply (A @ B)", np.matmul),
    ("Outer Product",           np.outer),
    ("Cross Product",           np.cross),
    ("Tensordot (axes=1)",      _safe_tensordot),
)

_DTYPE_OPTIONS: Tuple[Tuple[str, str], ...] = (
    ("Auto",       "Auto"),
    ("float64",    "float64"),
    ("float32",    "float32"),
    ("int64",      "int64"),
    ("int32",      "int32"),
    ("complex128", "complex128"),
)

# ══════════════════════════════════════════════════════════════════════════════
# NumpyLinalgNode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class NumpyLinalgNode(ThreadedNode):
    """Linear algebra node for NumPy arrays. Threaded execution per V2 §1."""
    
    result_changed = Signal(object)
    status_updated = Signal(str)

    node_class:           ClassVar[str]                 = "NumPy"
    node_subclass:        ClassVar[str]                 = "Math"
    node_name:            ClassVar[Optional[str]]       = "Linear Algebra"
    node_description:     ClassVar[Optional[str]]       = "Dot, Matmul, and Cross products on NumPy arrays"
    node_tags:            ClassVar[Optional[List[str]]] = ["numpy", "linalg", "matrix", "dot", "matmul", "array"]
    node_icon:            ClassVar[str]                 = "circle-x"
    vertical_size_policy: ClassVar[VerticalSizePolicy]  = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Numpy Linear Algebra", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        # 1. Graph ports
        self.add_input("A", datatype="ndarray")
        self.add_input("B", datatype="ndarray")
        self.add_output("result", datatype="ndarray")

        # 2. Layout + WidgetCore
        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        # 3. Create widgets & register with WidgetCore
        self._combo_op = QComboBox()
        for label, _ in _OPS:
            self._combo_op.addItem(label)
        form.addRow("Op:", self._combo_op)
        self._widget_core.register_widget(
            "op", self._combo_op,
            role=PortRole.INTERNAL, datatype="str", default=_OPS[0][0],
            add_to_layout=False,
        )

        self._combo_dtype = QComboBox()
        for label, value in _DTYPE_OPTIONS:
            self._combo_dtype.addItem(label, userData=value)
        form.addRow("Out Dtype:", self._combo_dtype)
        self._widget_core.register_widget(
            "dtype", self._combo_dtype,
            role=PortRole.INTERNAL, datatype="str", default="Auto",
            add_to_layout=False,
        )

        # 4. FOOTER SECTION: Separator and Status Label
        form.addRow(SeparatorLine())
        self._label_status = QLabel("Idle")
        self._label_status.setEnabled(False)
        self._label_status.setWordWrap(True)
        self._label_status.setMinimumWidth(160)
        form.addRow(self._label_status)
        
        self._widget_core.register_widget(
            "status", self._label_status,
            role=PortRole.DISPLAY, datatype="str", default="Idle",
            add_to_layout=False
        )

        # 5. Mount & Patch
        self.set_content_widget(self._widget_core)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()
        if hasattr(self._widget_core, 'refresh_widget_palettes'):
            self._widget_core.refresh_widget_palettes()

        # 6. Cross-thread UI wiring
        self.status_updated.connect(self._on_status_updated)

    # ── Computation ───────────────────────────────────────────────────────────

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        """Strict I/O contract evaluation per V2 §9."""
        _EMPTY = np.array([], dtype=np.float64)

        if self.is_compute_cancelled():
            return {"result": _EMPTY}

        try:
            A_raw = inputs.get("A")
            B_raw = inputs.get("B")
            
            if A_raw is None or B_raw is None:
                self.status_updated.emit("Waiting for A and B")
                return {"result": _EMPTY}
            
            A = np.asarray(A_raw)
            B = np.asarray(B_raw)

            op_name = inputs.get("op", _OPS[0][0])
            # Find function by name in our tuple list
            op_func = next((func for name, func in _OPS if name == op_name), None)
            
            if not op_func:
                raise ValueError(f"Unknown operation: {op_name}")

            # Execute math
            arr = op_func(A, B)

            if self.is_compute_cancelled():
                return {"result": _EMPTY}

            # Optional DType Cast
            out_dtype = inputs.get("dtype", "Auto")
            if out_dtype != "Auto":
                arr = arr.astype(out_dtype, copy=False)

            shape_str = "×".join(str(d) for d in arr.shape) or "scalar"
            self.status_updated.emit(f"Shape: ({shape_str})\nDtype: {arr.dtype}")
            
            return {"result": arr}

        except Exception as exc:
            log.error(f"NumpyLinalgNode compute error: {exc}")
            self.status_updated.emit(f"Error: {exc}")
            return {"result": _EMPTY}

    @Slot(str)
    def _on_status_updated(self, text: str) -> None:
        """Main-thread cosmetic UI update via push_display."""
        if hasattr(self, '_widget_core'):
            try:
                self._widget_core.push_display("status", text)
            except RuntimeError:
                pass

    def on_evaluate_finished(self) -> None:
        """Main-thread completion hook per V2 §9.6."""
        super().on_evaluate_finished() 
        result = self._get_cached_value("result")
        if result is not None:
            self.result_changed.emit(result)


    # ── Cleanup ───────────────────────────────────────────────────────────────

    def cleanup(self) -> None:
        """Teardown hooks per V2 §15."""
        self.cancel_compute()
        try:
            self.status_updated.disconnect(self._on_status_updated)
        except RuntimeError:
            pass
        if hasattr(self, '_widget_core'):
            self._widget_core.cleanup()
        super().cleanup()