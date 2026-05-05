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
"""

from typing import Any, ClassVar, Dict, List, Optional
import numpy as np

from PySide6.QtCore import Signal
from PySide6.QtWidgets import QComboBox, QFormLayout, QLabel

from weave.basenode import VerticalSizePolicy
from weave.threadednodes import ThreadedNode
from weave.noderegistry import register_node
from weave.widgetcore import WidgetCore, PortRole
from weave.default_widgets.seperator_line import SeparatorLine

def _safe_tensordot(a: Any, b: Any) -> np.ndarray:
    return np.tensordot(a, b, axes=1)

_OPS = {
    "Dot Product": np.dot,
    "Matrix Multiply (A @ B)": np.matmul,
    "Outer Product": np.outer,
    "Cross Product": np.cross,
    "Tensordot (axes=1)": _safe_tensordot,
}

_DTYPES = ["Auto", "float64", "float32", "int64", "int32", "complex128"]

@register_node
class NumpyLinalgNode(ThreadedNode):
    """Linear algebra node for NumPy arrays. Threaded execution per V2 §1."""
    
    result_changed = Signal(object)

    node_class:        ClassVar[str]                 = "NumPy"
    node_subclass:     ClassVar[str]                 = "Math"
    node_name:         ClassVar[Optional[str]]       = "Linear Algebra"
    node_description:  ClassVar[Optional[str]]       = "Dot, Matmul, and Cross products on NumPy arrays"
    node_tags:         ClassVar[Optional[List[str]]] = ["numpy", "linalg", "matrix", "dot", "matmul", "array"]
    node_icon:         ClassVar[str]                 = "circle-x"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Numpy Linear Algebra", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        # 1. Add ports
        self.add_input("A", datatype="ndarray")
        self.add_input("B", datatype="ndarray")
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

        form.addRow(SeparatorLine())

        # ── Status Display (R8.4 Compliant) ──
        self._label_status = QLabel("--")
        self._label_status.setEnabled(False)
        self._label_status.setWordWrap(True)
        self._label_status.setMinimumWidth(160)
        form.addRow(self._label_status)
        self._widget_core.register_widget(
            "status", self._label_status,
            role=PortRole.DISPLAY, add_to_layout=False
        )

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
            B_raw = inputs.get("B")
            
            if A_raw is None or B_raw is None:
                self._pending_status = "Waiting for A and B"
                return {"result": _EMPTY}
            
            A = np.asarray(A_raw)
            B = np.asarray(B_raw)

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
        super().on_evaluate_finished() 
        
        if self._pending_status is not None:
            # R8.4: Use WidgetCore mirror dispatch instead of direct setText
            self._widget_core.apply_port_value("status", self._pending_status)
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
        super().cleanup()