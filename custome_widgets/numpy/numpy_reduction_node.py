# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis 
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

numpy_reduction_node.py
-----------------------
Array reduction operations for NumPy arrays.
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

# Reductions wrap the original keepdims=True requirement to output a dimensioned array
_OPS = {
    "Sum": lambda a: np.sum(a, keepdims=True),
    "Prod": lambda a: np.prod(a, keepdims=True),
    "Nan Sum": lambda a: np.nansum(a, keepdims=True),
    "Nan Prod": lambda a: np.nanprod(a, keepdims=True),
    "Min": lambda a: np.min(a, keepdims=True),
    "Max": lambda a: np.max(a, keepdims=True),
    "Nan Min": lambda a: np.nanmin(a, keepdims=True),
    "Nan Max": lambda a: np.nanmax(a, keepdims=True),
    "Mean": lambda a: np.mean(a, keepdims=True),
    "Nan Mean": lambda a: np.nanmean(a, keepdims=True),
    "Std": lambda a: np.std(a, keepdims=True),
    "Nan Std": lambda a: np.nanstd(a, keepdims=True),
    "Var": lambda a: np.var(a, keepdims=True),
    "Nan Var": lambda a: np.nanvar(a, keepdims=True),
    "Norm (Frobenius)": lambda a: np.linalg.norm(a, keepdims=True),
    "Trace": lambda a: np.trace(a, keepdims=True),
    "Any": lambda a: np.any(a, keepdims=True),
    "All": lambda a: np.all(a, keepdims=True),
}

_DTYPES = ["Auto", "float64", "float32", "int64", "int32", "complex128", "bool"]


@register_node
class NumpyReductionNode(ThreadedNode):
    """
    Reduction node for NumPy arrays. 
    Threaded execution per V6 §1.
    """
    
    result_changed = Signal(object)
    status_updated = Signal(str)

    node_class:        ClassVar[str]                 = "NumPy"
    node_subclass:     ClassVar[str]                 = "Math"
    node_name:         ClassVar[Optional[str]]       = "Reductions"
    node_description:  ClassVar[Optional[str]]       = "Sum, Mean, Min, Max, and logical reductions on an array"
    node_tags:         ClassVar[Optional[List[str]]] = ["numpy", "reduction", "sum", "mean", "min", "max", "array"]
    node_icon:         ClassVar[str]                 = "sum"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Numpy Reductions", **kwargs: Any) -> None:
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
            add_to_layout=False
        )

        # 4. Mount per V6 §3
        self.set_content_widget(self._widget_core)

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
        """Main thread completion hook per V6 §8."""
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