# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis 
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

numpy_unary_math_node.py
------------------------
Element-wise continuous mathematical operations for NumPy arrays.
Adheres to Weave Framework Custom Node V6 Rules.
"""

from __future__ import annotations

from typing import Any, ClassVar, Dict, List, Optional
import numpy as np

from PySide6.QtCore import Signal, Slot
from PySide6.QtWidgets import QComboBox, QFormLayout, QLabel

from weave.basenode import VerticalSizePolicy
from weave.threadednodes import ThreadedNode
from weave.noderegistry import register_node
from weave.widgetcore import WidgetCore, PortRole
from weave.default_widgets.seperator_line import SeparatorLine

def _safe_angle_deg(a: Any) -> np.ndarray:
    """Helper to return complex angle in degrees."""
    return np.degrees(np.angle(a))

# Operation mapping
_OPS = {
    # Trigonometric
    "Sin": np.sin, "Cos": np.cos, "Tan": np.tan,
    "Arcsin": np.arcsin, "Arccos": np.arccos, "Arctan": np.arctan,
    "Sinh": np.sinh, "Cosh": np.cosh, "Tanh": np.tanh,
    "Arcsinh": np.arcsinh, "Arccosh": np.arccosh, "Arctanh": np.arctanh,
    "Deg → Rad": np.deg2rad, "Rad → Deg": np.rad2deg,
    # Exponential & Log
    "Exp (eˣ)": np.exp, "Exp2 (2ˣ)": np.exp2, "Expm1 (eˣ − 1)": np.expm1,
    "Log (ln)": np.log, "Log2": np.log2, "Log10": np.log10, "Log1p (ln(1+x))": np.log1p,
    # Rounding
    "Floor (⌊x⌋)": np.floor, "Ceil (⌈x⌉)": np.ceil, "Trunc (→ 0)": np.trunc,
    "Rint (round int)": np.rint, "Fix (→ 0 int)": np.fix, "Round (nearest)": np.round,
    # Sign & Magnitude
    "Abs (|x|)": np.abs, "Sign": np.sign, "Negative": np.negative, "Positive": np.positive,
    "Reciprocal": np.reciprocal, "Cube Root": np.cbrt, "Square": np.square, "Sqrt": np.sqrt,
    # Complex
    "Real Part": np.real, "Imaginary Part": np.imag, "Conjugate": np.conj,
    "Angle (rad)": np.angle, "Angle (deg)": _safe_angle_deg,
}

_DTYPES = ["Auto", "float64", "float32", "int64", "int32", "complex128", "bool"]


@register_node
class NumpyUnaryMathNode(ThreadedNode):
    """
    Element-wise unary continuous math node for NumPy arrays. 
    Threaded execution per V6 §1.
    """
    
    result_changed = Signal(object)
    status_updated = Signal(str)

    node_class:        ClassVar[str]                 = "NumPy"
    node_subclass:     ClassVar[str]                 = "Math"
    node_name:         ClassVar[Optional[str]]       = "Unary Math"
    node_description:  ClassVar[Optional[str]]       = "Trig, Exp, Log, Rounding, and Complex math on an array"
    node_tags:         ClassVar[Optional[List[str]]] = ["numpy", "math", "unary", "trig", "exp", "log", "round", "array"]
    node_icon:         ClassVar[str]                 = "math-cos"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Numpy Unary Math", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        # 1. Add ports per V6 §2
        self.add_input("A", datatype="ndarray")
        self.add_output("result", datatype="ndarray")

        # 2. Layout + WidgetCore per V6 §3
        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        # 3. Widgets & Registration per V6 §3 & §5
        self._combo_op = QComboBox()
        self._combo_op.addItems(list(_OPS.keys()))
        form.addRow("Op:", self._combo_op)
        self._widget_core.register_widget(
            "op", self._combo_op,
            role=PortRole.INTERNAL, datatype="string", default=list(_OPS.keys())[0],
            add_to_layout=False,
        )

        self._combo_dtype = QComboBox()
        self._combo_dtype.addItems(_DTYPES)
        form.addRow("Out Dtype:", self._combo_dtype)
        self._widget_core.register_widget(
            "dtype", self._combo_dtype,
            role=PortRole.INTERNAL, datatype="string", default="Auto",
            add_to_layout=False,
        )

        form.addRow(SeparatorLine())

        # Footer Section
        self._label_status = QLabel("Idle")
        self._label_status.setEnabled(False)
        self._label_status.setWordWrap(True)
        self._label_status.setMinimumWidth(160)
        form.addRow(self._label_status)

        self._widget_core.register_widget(
            "status", self._label_status,
            role=PortRole.DISPLAY, datatype="string", default="Idle",
            add_to_layout=False,
        )

        # 4. Mount per V6 §3
        self.set_content_widget(self._widget_core)

        # 5. Patch render proxy & styles per V6 §3
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()
        if hasattr(self._widget_core, 'refresh_widget_palettes'):
            self._widget_core.refresh_widget_palettes()

        # V6 §6: Cross-thread wiring for UI updates
        self.status_updated.connect(self._on_status_updated)
        
        # Initial structural sync
        self.on_ui_change()

    @Slot(str)
    def _on_status_updated(self, text: str) -> None:
        """V6 §7: Cosmetic UI update via push_display bypass."""
        try:
            self._widget_core.push_display("status", text)
        except RuntimeError:
            pass

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        """Strict I/O contract evaluation per V6 §6."""
        _EMPTY = np.array([], dtype=np.float64)

        if self.is_compute_cancelled():
            return {"result": _EMPTY}

        try:
            A_raw = inputs.get("A")
            if A_raw is None:
                self.status_updated.emit("Waiting for A")
                return {"result": _EMPTY}
            
            A = np.asarray(A_raw)

            op_name = inputs.get("op", list(_OPS.keys())[0])
            op_func = _OPS.get(op_name)
            if not op_func:
                raise ValueError(f"Unknown operation: {op_name}")

            arr = op_func(A)

            if self.is_compute_cancelled():
                return {"result": _EMPTY}

            out_dtype = inputs.get("dtype", "Auto")
            if out_dtype != "Auto":
                arr = arr.astype(out_dtype, copy=False)

            shape_str = "×".join(str(d) for d in arr.shape) or "scalar"
            self.status_updated.emit(f"Shape: ({shape_str})\nDtype: {arr.dtype}")
            
            return {"result": arr}

        except Exception as exc:
            self.status_updated.emit(f"Error: {exc}")
            return {"result": _EMPTY}

    def on_evaluate_finished(self) -> None:
        """Main-thread completion hook per V6 §8."""
        super().on_evaluate_finished() 
        result = self._get_cached_value("result")
        if result is not None:
            self.result_changed.emit(result)

    def cleanup(self) -> None:
        """Teardown hooks per V6 §8."""
        self.cancel_compute()
        try:
            self.status_updated.disconnect(self._on_status_updated)
        except (RuntimeError, TypeError):
            pass
        super().cleanup()