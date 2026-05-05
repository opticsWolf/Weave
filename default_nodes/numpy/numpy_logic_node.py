# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis 
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

numpy_logic_node.py
-------------------
Boolean comparison, logical operators, and bitwise math node for NumPy arrays.
Adheres to Weave Framework Custom Node V2 Rules.
"""

from typing import Any, ClassVar, Dict, List, Optional
import numpy as np

from PySide6.QtCore import Signal
from PySide6.QtWidgets import QComboBox, QDoubleSpinBox, QFormLayout, QLabel

from weave.basenode import VerticalSizePolicy
from weave.threadednodes import ThreadedNode
from weave.noderegistry import register_node
from weave.widgetcore import WidgetCore, PortRole
from weave.default_widgets.seperator_line import SeparatorLine

_OPS = {
    "Equal (A == B)": np.equal,
    "Not Equal (A != B)": np.not_equal,
    "Less (A < B)": np.less,
    "Less or Equal (A <= B)": np.less_equal,
    "Greater (A > B)": np.greater,
    "Greater or Equal (A >= B)": np.greater_equal,
    "Logical AND": np.logical_and,
    "Logical OR": np.logical_or,
    "Logical XOR": np.logical_xor,
    "Bitwise AND": np.bitwise_and,
    "Bitwise OR": np.bitwise_or,
    "Bitwise XOR": np.bitwise_xor,
    "Left Shift (A << B)": np.left_shift,
    "Right Shift (A >> B)": np.right_shift,
}

_DTYPES = ["Auto", "float64", "float32", "int64", "int32", "complex128", "bool"]

@register_node
class NumpyLogicNode(ThreadedNode):
    """Comparison and boolean logic node for NumPy arrays. Threaded execution per V2 §1."""
    
    result_changed = Signal(object)

    node_class:        ClassVar[str]                 = "NumPy"
    node_subclass:     ClassVar[str]                 = "Math"
    node_name:         ClassVar[Optional[str]]       = "Logic & Compare"
    node_description:  ClassVar[Optional[str]]       = "Comparisons, bitwise, and logical math on two NumPy arrays"
    node_tags:         ClassVar[Optional[List[str]]] = ["numpy", "logic", "compare", "boolean", "array"]
    node_icon:         ClassVar[Optional[str]]       = "git-compare"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Numpy Logic & Compare", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        # 1. Add ports
        self.add_input("A", datatype="ndarray")
        self.add_input("B", datatype="ndarray")
        self.inputs[-1]._auto_disable = True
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
            if A_raw is None:
                self._pending_status = "Waiting for A"
                return {"result": _EMPTY}
            
            A = np.asarray(A_raw)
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
