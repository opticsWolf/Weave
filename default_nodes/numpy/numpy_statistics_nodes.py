# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis 
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

numpy_statistics_nodes.py
-------------------------
Basic and advanced statistical evaluation nodes for NumPy arrays.
Adheres to Weave Framework Custom Node V2 Rules.
"""

from typing import Any, ClassVar, Dict, List, Optional
import numpy as np

from PySide6.QtCore import Signal
from PySide6.QtWidgets import (
    QComboBox,
    QDoubleSpinBox,
    QFormLayout,
    QLabel,
    QSpinBox,
)

from weave.basenode import VerticalSizePolicy
from weave.threadednodes import ThreadedNode
from weave.noderegistry import register_node
from weave.widgetcore import WidgetCore, PortRole
from weave.default_widgets.seperator_line import SeparatorLine


_STAT_OPS = [
    "Mean",
    "Median",
    "Variance",
    "Standard Deviation",
    "Min",
    "Max",
    "Sum",
    "Product",
    "Percentile",
]

def _make_separator(margin: int = 4) -> "QFrame":
    """Create a horizontal line separator for the node UI."""
    return SeparatorLine(margin)


# ══════════════════════════════════════════════════════════════════════════════
# NumpyBasicStatisticsNode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class NumpyBasicStatisticsNode(ThreadedNode):
    """Basic statistical node for NumPy arrays. Operates on the flattened array."""
    
    result_changed = Signal(object)

    node_class:        ClassVar[str]                 = "NumPy"
    node_subclass:     ClassVar[str]                 = "Statistics"
    node_name:         ClassVar[Optional[str]]       = "Basic Statistics"
    node_description:  ClassVar[Optional[str]]       = "Evaluates basic statistical metrics over the entire flattened array"
    node_tags:         ClassVar[Optional[List[str]]] = ["numpy", "statistics", "mean", "median", "variance", "std"]
    node_icon:         ClassVar[Optional[str]]       = "chart-covariate"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Basic Statistics", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        self.add_input("A", datatype="ndarray")
        self.add_output("result", datatype="ndarray")

        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        self._combo_op = QComboBox()
        self._combo_op.addItems(_STAT_OPS)
        form.addRow("Op:", self._combo_op)
        self._widget_core.register_widget(
            "op", self._combo_op,
            role=PortRole.INTERNAL, datatype="string", default="Mean",
            add_to_layout=False,
        )

        # Percentile spinbox (Visible only when Op == Percentile)
        self._spin_percentile = QDoubleSpinBox()
        self._spin_percentile.setRange(0.0, 100.0)
        self._spin_percentile.setValue(50.0)
        self._label_percentile = QLabel("Percentile:")
        form.addRow(self._label_percentile, self._spin_percentile)
        self._widget_core.register_widget(
            "percentile", self._spin_percentile,
            role=PortRole.BIDIRECTIONAL, datatype="float", default=50.0,
            add_to_layout=False,
        )

        form.addRow(_make_separator())

        self._label_status = QLabel("--")
        self._label_status.setEnabled(False)
        self._label_status.setWordWrap(True)
        self._label_status.setMinimumWidth(160)
        form.addRow(self._label_status)

        # [FIX] Register the label with WidgetCore as a DISPLAY role so mirrors can track it
        self._widget_core.register_widget(
            "status", self._label_status,
            role=PortRole.DISPLAY, datatype="string", default="--",
            add_to_layout=False,
        )

        self.set_content_widget(self._widget_core)

        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()
            
        self._pending_status: Optional[str] = None
        self.on_ui_change()  # Initial structural sync

    def on_ui_change(self) -> None:
        """Sync parameter visibility based on selected operation (R7.2)."""
        op = self._widget_core.get_port_value("op")
        is_percentile = (op == "Percentile")
        
        self._label_percentile.setVisible(is_percentile)
        self._spin_percentile.setVisible(is_percentile)

        if hasattr(self._widget_core, 'resume_content_notify'):
            self._widget_core.resume_content_notify(True)

        super().on_ui_change()

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        """Compute statistics safely on a background thread (R9)."""
        _EMPTY = np.array([], dtype=np.float64)

        if self.is_compute_cancelled():
            return {"result": _EMPTY}

        try:
            A_raw = inputs.get("A")
            if A_raw is None:
                self._pending_status = "Waiting for A"
                return {"result": _EMPTY}
            
            A = np.asarray(A_raw)
            op = inputs.get("op", "Mean")

            # Basic node flattens by default (axis=None)
            if op == "Mean": arr = np.mean(A)
            elif op == "Median": arr = np.median(A)
            elif op == "Variance": arr = np.var(A)
            elif op == "Standard Deviation": arr = np.std(A)
            elif op == "Min": arr = np.min(A)
            elif op == "Max": arr = np.max(A)
            elif op == "Sum": arr = np.sum(A)
            elif op == "Product": arr = np.prod(A)
            elif op == "Percentile":
                q = float(inputs.get("percentile", 50.0))
                arr = np.percentile(A, q)
            else:
                raise ValueError(f"Unknown operation: {op}")

            if np.isscalar(arr):
                arr = np.array(arr)

            self._pending_status = f"shape: scalar\nelements: {arr.size}\ndtype: {arr.dtype}"
            return {"result": arr}

        except Exception as exc:
            self._pending_status = f"error: {exc}"
            return {"result": _EMPTY}

    def on_evaluate_finished(self) -> None:
        super().on_evaluate_finished() 
        if self._pending_status is not None:
            try:
                # [FIX] Update via WidgetCore to ensure port_value_written fires for Mirror panels
                self._widget_core.apply_port_value("status", self._pending_status)
            except RuntimeError:
                pass
            self._pending_status = None

        result = self._get_cached_value("result")
        if result is not None:
            self.result_changed.emit(result)

    def cleanup(self) -> None:
        self._pending_status = None
        if hasattr(self, 'cancel_compute'):
            self.cancel_compute()
        super().cleanup()


# ══════════════════════════════════════════════════════════════════════════════
# NumpyAdvancedStatisticsNode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class NumpyAdvancedStatisticsNode(ThreadedNode):
    """Advanced statistical node that dynamically locks limits to array dimensions."""
    
    result_changed = Signal(object)

    node_class:        ClassVar[str]                 = "NumPy"
    node_subclass:     ClassVar[str]                 = "Statistics"
    node_name:         ClassVar[Optional[str]]       = "Advanced Statistics"
    node_description:  ClassVar[Optional[str]]       = "Evaluates statistical metrics along a dynamically specified array dimension"
    node_tags:         ClassVar[Optional[List[str]]] = ["numpy", "statistics", "axis", "advanced", "dimension"]
    node_icon:         ClassVar[Optional[str]]       = "chart-covariate"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Advanced Statistics", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        self.add_input("A", datatype="ndarray")
        self.add_output("result", datatype="ndarray")

        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        self._combo_op = QComboBox()
        self._combo_op.addItems(_STAT_OPS)
        form.addRow("Op:", self._combo_op)
        self._widget_core.register_widget(
            "op", self._combo_op,
            role=PortRole.INTERNAL, datatype="string", default="Mean",
            add_to_layout=False,
        )

        # Dynamic Axis target.
        # Uses -1 as a special stand-in for "None" (flattened mode)
        self._spin_axis = QSpinBox()
        self._spin_axis.setRange(-1, 0) # Initially capped at 0 until we see a multi-dimensional array
        self._spin_axis.setSpecialValueText("None (Flat)")
        self._spin_axis.setValue(-1)
        form.addRow("Axis:", self._spin_axis)
        self._widget_core.register_widget(
            "axis", self._spin_axis,
            role=PortRole.INTERNAL, datatype="int", default=-1,
            add_to_layout=False,
        )

        self._combo_keepdims = QComboBox()
        self._combo_keepdims.addItems(["False", "True"])
        form.addRow("Keep Dims:", self._combo_keepdims)
        self._widget_core.register_widget(
            "keepdims", self._combo_keepdims,
            role=PortRole.INTERNAL, datatype="string", default="False",
            add_to_layout=False,
        )

        # Percentile spinbox (Visible only when Op == Percentile)
        self._spin_percentile = QDoubleSpinBox()
        self._spin_percentile.setRange(0.0, 100.0)
        self._spin_percentile.setValue(50.0)
        self._label_percentile = QLabel("Percentile:")
        form.addRow(self._label_percentile, self._spin_percentile)
        self._widget_core.register_widget(
            "percentile", self._spin_percentile,
            role=PortRole.BIDIRECTIONAL, datatype="float", default=50.0,
            add_to_layout=False,
        )

        form.addRow(_make_separator())

        self._label_status = QLabel("--")
        self._label_status.setEnabled(False)
        self._label_status.setWordWrap(True)
        self._label_status.setMinimumWidth(160)
        form.addRow(self._label_status)

        # [FIX] Register the label with WidgetCore as a DISPLAY role so mirrors can track it
        self._widget_core.register_widget(
            "status", self._label_status,
            role=PortRole.DISPLAY, datatype="string", default="--",
            add_to_layout=False,
        )

        self.set_content_widget(self._widget_core)

        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()

        self._current_ndim: int = 1
        self._pending_status: Optional[str] = None
        self.on_ui_change()

    def on_ui_change(self) -> None:
        """Sync parameter visibility based on selected operation (R7.2)."""
        op = self._widget_core.get_port_value("op")
        is_percentile = (op == "Percentile")
        
        self._label_percentile.setVisible(is_percentile)
        self._spin_percentile.setVisible(is_percentile)

        if hasattr(self._widget_core, 'resume_content_notify'):
            self._widget_core.resume_content_notify(True)

        super().on_ui_change()

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        """Process axis selections while passing actual array dimension back (R9)."""
        _EMPTY = np.array([], dtype=np.float64)

        if self.is_compute_cancelled():
            return {"result": _EMPTY}

        try:
            A_raw = inputs.get("A")
            if A_raw is None:
                self._pending_status = "Waiting for A"
                return {"result": _EMPTY, "_sync_ndim": 1}
            
            A = np.asarray(A_raw)
            actual_ndim = A.ndim

            op = inputs.get("op", "Mean")
            axis_val = int(inputs.get("axis", -1))
            keepdims = (inputs.get("keepdims", "False") == "True")

            # Safely bound the target axis to the real incoming data
            axis = None if axis_val == -1 else min(axis_val, max(0, actual_ndim - 1))

            if op == "Mean": arr = np.mean(A, axis=axis, keepdims=keepdims)
            elif op == "Median": arr = np.median(A, axis=axis, keepdims=keepdims)
            elif op == "Variance": arr = np.var(A, axis=axis, keepdims=keepdims)
            elif op == "Standard Deviation": arr = np.std(A, axis=axis, keepdims=keepdims)
            elif op == "Min": arr = np.min(A, axis=axis, keepdims=keepdims)
            elif op == "Max": arr = np.max(A, axis=axis, keepdims=keepdims)
            elif op == "Sum": arr = np.sum(A, axis=axis, keepdims=keepdims)
            elif op == "Product": arr = np.prod(A, axis=axis, keepdims=keepdims)
            elif op == "Percentile":
                q = float(inputs.get("percentile", 50.0))
                arr = np.percentile(A, q, axis=axis, keepdims=keepdims)
            else:
                raise ValueError(f"Unknown operation: {op}")

            if np.isscalar(arr):
                arr = np.array(arr)

            shape_str = "×".join(str(d) for d in arr.shape) or "scalar"
            self._pending_status = f"shape: ({shape_str})\nelements: {arr.size}\ndtype: {arr.dtype}"
            
            # Pack `_sync_ndim` to pass the array info back to the main thread securely 
            return {"result": arr, "_sync_ndim": actual_ndim}

        except Exception as exc:
            self._pending_status = f"error: {exc}"
            return {"result": _EMPTY, "_sync_ndim": 1}

    def on_evaluate_finished(self) -> None:
        """Read data dimensionality from background evaluation and dynamically adjust the Axis SpinBox limit (R9.6)"""
        super().on_evaluate_finished() 
        
        # Pull the actual array dimension limits from the evaluation marker payload
        sync_ndim = self._get_cached_value("_sync_ndim")
        if sync_ndim is not None and sync_ndim != self._current_ndim:
            with self._widget_core.suppress_signals():
                # Correctly set max value property to `ndim - 1` without causing evaluation storms
                self._spin_axis.setMaximum(max(0, sync_ndim - 1))
            self._current_ndim = sync_ndim

        if self._pending_status is not None:
            try:
                # [FIX] Update via WidgetCore to ensure port_value_written fires for Mirror panels
                self._widget_core.apply_port_value("status", self._pending_status)
            except RuntimeError:
                pass
            self._pending_status = None

        result = self._get_cached_value("result")
        if result is not None:
            self.result_changed.emit(result)

    def cleanup(self) -> None:
        self._pending_status = None
        if hasattr(self, 'cancel_compute'):
            self.cancel_compute()
        super().cleanup()