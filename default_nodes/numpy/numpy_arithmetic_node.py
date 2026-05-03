# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis 
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

numpy_arithmetic_node.py
------------------------
Element-wise arithmetic math node for NumPy arrays.
Adheres to Weave Framework Custom Node V2 Rules.
"""

from typing import Any, ClassVar, Dict, List, Optional
import numpy as np

from PySide6.QtCore import Signal
from PySide6.QtWidgets import QComboBox, QDoubleSpinBox, QFormLayout, QFrame, QLabel

from weave.basenode import VerticalSizePolicy
from weave.threadednodes import ThreadedNode
from weave.noderegistry import register_node
from weave.widgetcore import WidgetCore, PortRole

def _safe_gcd(a: Any, b: Any) -> np.ndarray:
    return np.gcd(np.asarray(a).astype(np.int64), np.asarray(b).astype(np.int64))

def _safe_lcm(a: Any, b: Any) -> np.ndarray:
    return np.lcm(np.asarray(a).astype(np.int64), np.asarray(b).astype(np.int64))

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

_DTYPES = ["Auto", "float64", "float32", "int64", "int32", "complex128", "bool"]

@register_node
class NumpyArithmeticNode(ThreadedNode):
    """Binary arithmetic node for NumPy arrays. Threaded execution per V2 §1."""
    
    result_changed = Signal(object)

    node_class:        ClassVar[str]                 = "Numpy"
    node_subclass:     ClassVar[str]                 = "Math"
    node_name:         ClassVar[Optional[str]]       = "Arithmetic"
    node_description:  ClassVar[Optional[str]]       = "Element-wise arithmetic math on two NumPy arrays"
    node_tags:         ClassVar[Optional[List[str]]] = ["numpy", "math", "arithmetic", "add", "multiply", "array"]
    node_icon:         ClassVar[str]                 = "math-symbols"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Numpy Arithmetic", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        # 1. Add ports
        self.add_input("A", datatype="ndarray")
        self.add_input("B", datatype="ndarray")
        self.inputs[-1]._auto_disable = True  # B disables scalar spinbox
        self.add_output("result", datatype="ndarray")

        # 2. Build layout + WidgetCore
        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        # 3. Create widgets, place in layout, register with WidgetCore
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

        sep1 = QFrame()
        sep1.setFrameShape(QFrame.Shape.HLine)
        sep1.setFrameShadow(QFrame.Shadow.Sunken)
        form.addRow(sep1)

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

        sep2 = QFrame()
        sep2.setFrameShape(QFrame.Shape.HLine)
        sep2.setFrameShadow(QFrame.Shadow.Sunken)
        form.addRow(sep2)

        self._label_status = QLabel("--")
        self._label_status.setEnabled(False)
        self._label_status.setWordWrap(True)
        self._label_status.setMinimumWidth(160)
        form.addRow(self._label_status)

        # 4. Mount
        self.set_content_widget(self._widget_core)

        # 5. Patch render proxy & styles
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()
        if hasattr(self._widget_core, 'refresh_widget_palettes'):
            self._widget_core.refresh_widget_palettes()

        self._pending_status: Optional[str] = None

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        """Strict I/O contract evaluation per V2 §9."""
        _EMPTY = np.array([], dtype=np.float64)

        if self.is_compute_cancelled():
            return {"result": _EMPTY}

        try:
            A_raw = inputs.get("A")
            if A_raw is None:
                self._pending_status = "Waiting for A"
                return {"result": _EMPTY}
            
            A = np.asarray(A_raw)
            # Bidirectional port merge: reads Array from graph OR Float from widget seamlessly
            B = np.asarray(inputs.get("B", 1.0))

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
            self._pending_status = f"shape: ({shape_str})\ndtype: {arr.dtype}"
            return {"result": arr}

        except Exception as exc:
            self._pending_status = f"error: {exc}"
            return {"result": _EMPTY}

    def on_evaluate_finished(self) -> None:
        """Main-thread completion hook per V2 §9.6."""
        super().on_evaluate_finished()  # MUST be first
        
        if self._pending_status is not None:
            try:
                self._label_status.setText(self._pending_status)
            except RuntimeError:
                pass  # Widget likely destroyed
            self._pending_status = None

        result = self._get_cached_value("result")
        if result is not None:
            self.result_changed.emit(result)

    def cleanup(self) -> None:
        """Teardown hooks per V2 §15."""
        self._pending_status = None
        if hasattr(self, 'cancel_compute'):
            self.cancel_compute()
        if hasattr(self, '_widget_core'):
            self._widget_core.cleanup()
        super().cleanup()  # MUST be last