# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis 
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

numpy_logic_node.py
-------------------
Boolean comparison, logical operators, and bitwise math node for NumPy arrays.
Fully compliant with Weave Framework Custom Node V6 Rules.
"""

from __future__ import annotations
from typing import Any, ClassVar, Dict, List, Optional
import numpy as np

from PySide6.QtCore import Signal, Slot
from PySide6.QtWidgets import QComboBox, QDoubleSpinBox, QFormLayout, QLabel

from weave.basenode import VerticalSizePolicy
from weave.threadednodes import ThreadedNode
from weave.noderegistry import register_node
from weave.widgetcore import WidgetCore, PortRole
from weave.default_widgets.seperator_line import SeparatorLine
from weave.logger import get_logger

log = get_logger("NumpyLogicNode")

# ── Module-level constants ─────────────────────────────────────────────────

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

# ══════════════════════════════════════════════════════════════════════════════
# NumpyLogicNode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class NumpyLogicNode(ThreadedNode):
    """Comparison and boolean logic node for NumPy arrays. Threaded execution per V2 §1."""
    
    result_changed = Signal(object)
    status_updated = Signal(str)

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
        # Automatically disable the 'B' graph port if no wire is connected, 
        # allowing the internal scalar spinbox to take priority.
        if hasattr(self.inputs[-1], '_auto_disable'):
            self.inputs[-1]._auto_disable = True
            
        self.add_output("result", datatype="ndarray")

        # 2. Build layout + WidgetCore
        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        # 3. Operation & Dtype
        self._combo_op = QComboBox()
        self._combo_op.addItems(list(_OPS.keys()))
        form.addRow("Op:", self._combo_op)
        self._widget_core.register_widget(
            "op", self._combo_op,
            role=PortRole.INTERNAL, datatype="str", default=list(_OPS.keys())[0],
            add_to_layout=False,
        )

        self._combo_dtype = QComboBox()
        self._combo_dtype.addItems(_DTYPES)
        form.addRow("Out Dtype:", self._combo_dtype)
        self._widget_core.register_widget(
            "dtype", self._combo_dtype,
            role=PortRole.INTERNAL, datatype="str", default="Auto",
            add_to_layout=False,
        )

        form.addRow(SeparatorLine())

        # 4. Scalar B input (Bidirectional)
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

        # 5. Status Display (R8.4 Compliant)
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

        # 6. Mount & Patch
        self.set_content_widget(self._widget_core)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()
        if hasattr(self._widget_core, 'refresh_widget_palettes'):
            self._widget_core.refresh_widget_palettes()

        # 7. Wiring
        self.status_updated.connect(self._on_status_updated)

    # ── Computation ───────────────────────────────────────────────────────────

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        """Strict I/O contract evaluation per V2 §9."""
        _EMPTY = np.array([], dtype=np.bool_)

        if self.is_compute_cancelled():
            return {"result": _EMPTY}

        try:
            A_raw = inputs.get("A")
            if A_raw is None:
                self.status_updated.emit("Waiting for input A")
                return {"result": _EMPTY}
            
            A = np.asarray(A_raw)
            # Fetch B from inputs (can be ndarray from port or float from internal spinbox)
            B_raw = inputs.get("B", 1.0)
            B = np.asarray(B_raw)

            op_name = inputs.get("op", list(_OPS.keys())[0])
            op_func = _OPS.get(op_name)
            if not op_func:
                raise ValueError(f"Unknown operation: {op_name}")

            # Heavy logic execution
            arr = op_func(A, B)

            if self.is_compute_cancelled():
                return {"result": _EMPTY}

            # Optional Dtype Casting
            out_dtype = inputs.get("dtype", "Auto")
            if out_dtype != "Auto":
                arr = arr.astype(out_dtype, copy=False)

            shape_str = "×".join(str(d) for d in arr.shape) or "scalar"
            self.status_updated.emit(f"Shape: ({shape_str})\nDtype: {arr.dtype}")
            
            return {"result": arr}

        except Exception as exc:
            log.error(f"NumpyLogicNode error: {exc}")
            self.status_updated.emit(f"Error: {exc}")
            return {"result": _EMPTY}

    @Slot(str)
    def _on_status_updated(self, text: str) -> None:
        """Main-thread cosmetic UI update via push_display bypass (R8.4)."""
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