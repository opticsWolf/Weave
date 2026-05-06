# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis 
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf
SPDX-License-Identifier: Apache-2.0
numpy_arithmetic_node.py
------------------------
Element-wise arithmetic math node for NumPy arrays.
Adheres to Weave Framework Custom Node V6 Rules.
"""
from __future__ import annotations

from typing import Any, ClassVar, Dict, List, Optional
import numpy as np
from PySide6.QtCore import Qt, Signal, Slot
from PySide6.QtWidgets import (
    QComboBox, QDoubleSpinBox, QFormLayout, QLabel, QFrame
)

from weave.basenode import VerticalSizePolicy
from weave.threadednodes import ThreadedNode
from weave.noderegistry import register_node
from weave.widgetcore import WidgetCore, PortRole


def _safe_gcd(a: Any, b: Any) -> np.ndarray:
    """Helper for GCD to handle type casting safely."""
    return np.gcd(np.asarray(a).astype(np.int64), np.asarray(b).astype(np.int64))

def _safe_lcm(a: Any, b: Any) -> np.ndarray:
    """Helper for LCM to handle type casting safely."""
    return np.lcm(np.asarray(a).astype(np.int64), np.asarray(b).astype(np.int64))


# Operation mapping
_OPS = {
    "Add (A + B)": np.add,
    "Subtract (A - B)": np.subtract,
    "Multiply (A * B)": np.multiply,
    "True Divide (A / B)": np.true_divide,
    "Floor Divide (A // B)": np.floor_divide,
    "Modulo (A % B)": np.mod,
    "Power (A ** B)": np.power,
    "Minimum (elem-wise)": np.minimum,
    "Maximum (elem-wise)": np.maximum,
    "Arctan2 (y=A, x=B)": np.arctan2,
    "Hypot (√(A²+B²))": np.hypot,
    "Copysign (|A|·sgn B)": np.copysign,
    "Fmod (C fmod)": np.fmod,
    "GCD (integer)": _safe_gcd,
    "LCM (integer)": _safe_lcm,
}

# Data type options
_DTYPES = ["Auto", "float64", "float32", "int64", "int32", "complex128", "bool"]


@register_node
class NumpyArithmeticNode(ThreadedNode):
    """
    Binary arithmetic node for NumPy arrays. 
    Threaded execution per V6 §1.
    """
    
    # Signals
    result_changed = Signal(object)
    # Cross-thread signal for local UI updates from compute() per V6 §6
    status_updated = Signal(str)

    # ClassVars per V6 §3.2
    node_class:        ClassVar[str]                 = "NumPy"
    node_subclass:     ClassVar[str]                 = "Math"
    node_name:         ClassVar[Optional[str]]       = "Arithmetic"
    node_description:  ClassVar[Optional[str]]       = "Element-wise arithmetic math on two NumPy arrays"
    node_tags:         ClassVar[Optional[List[str]]] = ["numpy", "math", "arithmetic", "add", "multiply", "array"]
    node_icon:         ClassVar[Optional[str]]       = "math-symbols"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Numpy Arithmetic", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)
        
        # 1. Add ports per V6 §2
        self.add_input("A", datatype="ndarray")
        # V6: BIDIRECTIONAL role natively handles graph-array-to-widget fallback.
        # No manual _auto_disable hack required.
        self.add_input("B", datatype="ndarray")
        self.add_output("result", datatype="ndarray")

        # 2. Layout + WidgetCore per V6 §3
        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        # 3. Widgets & Registration per V6 §3 & §5
        # INTERNAL widgets (config, no graph port, DEFAULT policy auto-resolved)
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

        form.addRow(QFrame(frameShape=QFrame.Shape.HLine, frameShadow=QFrame.Shadow.Sunken))

        # BIDIRECTIONAL widget (graph input with native fallback)
        self._spin_scalar_b = QDoubleSpinBox()
        self._spin_scalar_b.setRange(-1e12, 1e12)
        self._spin_scalar_b.setValue(1.0)
        self._spin_scalar_b.setDecimals(6)
        self._spin_scalar_b.setMinimumWidth(130)
        form.addRow("Scalar B:", self._spin_scalar_b)
        self._widget_core.register_widget(
            "B", self._spin_scalar_b,
            role=PortRole.BIDIRECTIONAL, datatype="float", default=1.0,
            add_to_layout=False,
        )

        form.addRow(QFrame(frameShape=QFrame.Shape.HLine, frameShadow=QFrame.Shadow.Sunken))

        # DISPLAY widget (cosmetic, no graph port, TRANSIENT policy auto-resolved)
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
        
        # V6 §4 & §7.2: Initial structural sync. 
        # Note: V6 mandates declarative visibility via bind_visibility() instead of on_ui_change overrides.
        # No dynamic visibility is required here, so we call super() to trigger initial graph dirty state.
        self.on_ui_change()

    @Slot(str)
    def _on_status_updated(self, text: str) -> None:
        """V6 §7: Cosmetic UI update via push_display. Bypasses eval fence & syncs dock mirrors."""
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
            
            # Bidirectional merge: graph array wins, falls back to widget float
            B = np.asarray(inputs["B"])
            
            op_name = inputs.get("op", list(_OPS.keys())[0])
            op_func = _OPS.get(op_name)
            
            if not op_func:
                raise ValueError(f"Unknown operation: {op_name}")
            
            arr = op_func(A, B)
            
            if self.is_compute_cancelled():
                return {"result": _EMPTY}
            
            out_dtype = inputs.get("dtype", "Auto")
            if out_dtype != "Auto":
                arr = arr.astype(out_dtype, copy=False)
            
            shape_str = "×".join(str(d) for d in arr.shape) or "scalar"
            
            # Emit status update from worker thread (Qt safely handles unconnected signals)
            self.status_updated.emit(f"shape: ({shape_str})\ndtype: {arr.dtype}")
                
            return {"result": arr}
        except Exception as exc:
            self.status_updated.emit(f"error: {exc}")
            return {"result": _EMPTY}

    def on_evaluate_finished(self) -> None:
        """Main-thread completion hook per V6 §6 & §8."""
        super().on_evaluate_finished()  # MUST be first
        
        result = self._get_cached_value("result")
        if result is not None:
            self.result_changed.emit(result)

    def cleanup(self) -> None:
        """Teardown hooks per V6 §8."""
        self.cancel_compute()
        try:
            self.status_updated.disconnect(self._on_status_updated)
        except RuntimeError:
            pass
        super().cleanup()  # MUST be last
