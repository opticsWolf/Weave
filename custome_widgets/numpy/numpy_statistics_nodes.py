# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis 
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

numpy_statistics_nodes.py
-------------------------
Basic and advanced statistical evaluation nodes for NumPy arrays.
Refactored to align with V6 declarative UI contracts and threaded status updates.
Includes NaN-handling checkboxes and dynamic axis locking.
"""

from __future__ import annotations
import numpy as np
from typing import Any, ClassVar, Dict, List, Optional, Tuple

from PySide6.QtCore import Signal, Slot
from PySide6.QtWidgets import (
    QCheckBox,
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

# ── Module-level constants ─────────────────────────────────────────────────

_STAT_OPS: List[str] = [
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

# Mapping standard ops to their NaN-safe counterparts
_NAN_MAP: Dict[str, str] = {
    "Mean": "nanmean",
    "Median": "nanmedian",
    "Variance": "nanvar",
    "Standard Deviation": "nanstd",
    "Min": "nanmin",
    "Max": "nanmax",
    "Sum": "nansum",
    "Product": "nanprod",
    "Percentile": "nanpercentile",
}


# ══════════════════════════════════════════════════════════════════════════════
# NumpyBasicStatisticsNode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class NumpyBasicStatisticsNode(ThreadedNode):
    """Basic statistical node for NumPy arrays. Operates on the flattened array."""
    
    result_changed = Signal(object)
    status_updated = Signal(str)

    node_class:        ClassVar[str]                 = "NumPy"
    node_subclass:     ClassVar[str]                 = "Statistics"
    node_name:         ClassVar[Optional[str]]       = "Basic Statistics"
    node_description:  ClassVar[Optional[str]]       = "Evaluates basic statistical metrics over the entire flattened array."
    node_tags:         ClassVar[Optional[List[str]]] = ["numpy", "statistics", "mean", "median", "nan"]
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

        # 1. Operation Selection
        self._combo_op = QComboBox()
        self._combo_op.addItems(_STAT_OPS)
        form.addRow("Op:", self._combo_op)
        self._widget_core.register_widget(
            "op", self._combo_op,
            role=PortRole.INTERNAL, datatype="string", default="Mean",
            add_to_layout=False,
        )

        form.addRow(SeparatorLine())

        # 2. NaN Handling Toggle (Checkbox)
        self._check_nan = QCheckBox("Ignore NaNs")
        self._check_nan.setChecked(True)
        form.addRow(self._check_nan)
        self._widget_core.register_widget(
            "ignore_nan", self._check_nan,
            role=PortRole.INTERNAL, datatype="bool", default=True,
            add_to_layout=False,
        )

        # 3. Percentile Control (Declarative Visibility)
        self._spin_percentile = QDoubleSpinBox()
        self._spin_percentile.setRange(0.0, 100.0)
        self._spin_percentile.setValue(50.0)
        self._label_percentile = QLabel("Percentile:")
        form.addRow(self._label_percentile, self._spin_percentile)
        
        self._widget_core.register_widget(
            "label_percentile", self._label_percentile,
            role=PortRole.DISPLAY, add_to_layout=False
        )
        self._widget_core.register_widget(
            "percentile", self._spin_percentile,
            role=PortRole.BIDIRECTIONAL, datatype="float", default=50.0,
            add_to_layout=False,
        )

        form.addRow(SeparatorLine())

        # 4. Status Footer
        self._label_status = QLabel("--")
        self._label_status.setEnabled(False)
        self._label_status.setWordWrap(True)
        self._label_status.setMinimumWidth(160)
        form.addRow(self._label_status)

        self._widget_core.register_widget(
            "status", self._label_status,
            role=PortRole.DISPLAY, datatype="string", default="--",
            add_to_layout=False,
        )

        self.set_content_widget(self._widget_core)

        # 5. Declarative UI Wiring
        self._widget_core.bind_visibility(
            trigger_port="op",
            mapping={"Percentile": ["percentile", "label_percentile"]}
        )

        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()
            
        self.status_updated.connect(self._on_status_updated)

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        _EMPTY = np.array([], dtype=np.float64)
        if self.is_compute_cancelled():
            return {"result": _EMPTY}

        try:
            A_raw = inputs.get("A")
            if A_raw is None:
                self.status_updated.emit("Waiting for input A")
                return {"result": _EMPTY}
            
            A = np.asarray(A_raw)
            op_name = inputs.get("op", "Mean")
            ignore_nans = bool(inputs.get("ignore_nan", True))

            # Determine function name
            func_name = _NAN_MAP.get(op_name) if ignore_nans else op_name.lower().replace(" ", "")
            if func_name == "standarddeviation": func_name = "std" # normalize string
            
            func = getattr(np, func_name)

            # Compute
            if op_name == "Percentile":
                q = float(inputs.get("percentile", 50.0))
                arr = func(A, q)
            else:
                arr = func(A)

            if np.isscalar(arr):
                arr = np.array(arr)

            self.status_updated.emit(f"elements: {arr.size}\ndtype: {arr.dtype}\nvalue: {arr.item() if arr.size==1 else 'array'}")
            return {"result": arr}

        except Exception as exc:
            self.status_updated.emit(f"error: {exc}")
            return {"result": _EMPTY}

    @Slot(str)
    def _on_status_updated(self, text: str) -> None:
        self._widget_core.push_display("status", text)

    def on_evaluate_finished(self) -> None:
        super().on_evaluate_finished() 
        result = self._get_cached_value("result")
        if result is not None:
            self.result_changed.emit(result)

    def cleanup(self) -> None:
        self.cancel_compute()
        super().cleanup()


# ══════════════════════════════════════════════════════════════════════════════
# NumpyAdvancedStatisticsNode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class NumpyAdvancedStatisticsNode(ThreadedNode):
    """Advanced statistical node with NaN toggles and dynamic axis range locking."""
    
    result_changed = Signal(object)
    status_updated = Signal(str)

    node_class:        ClassVar[str]                 = "NumPy"
    node_subclass:     ClassVar[str]                 = "Statistics"
    node_name:         ClassVar[Optional[str]]       = "Advanced Statistics"
    node_description:  ClassVar[Optional[str]]       = "Evaluates metrics along a specific axis with NaN safety toggles."
    node_tags:         ClassVar[Optional[List[str]]] = ["numpy", "statistics", "axis", "nan", "dimension"]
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

        # 1. Operation Selection
        self._combo_op = QComboBox()
        self._combo_op.addItems(_STAT_OPS)
        form.addRow("Op:", self._combo_op)
        self._widget_core.register_widget("op", self._combo_op, role=PortRole.INTERNAL, default="Mean", add_to_layout=False)

        form.addRow(SeparatorLine())

        # 2. NaN Handling Toggle (Checkbox)
        self._check_nan = QCheckBox("Ignore NaNs")
        self._check_nan.setChecked(True)
        form.addRow(self._check_nan)
        self._widget_core.register_widget("ignore_nan", self._check_nan, role=PortRole.INTERNAL, datatype="bool", default=True, add_to_layout=False)

        # 3. Axis Control
        self._spin_axis = QSpinBox()
        self._spin_axis.setRange(-1, 0) 
        self._spin_axis.setSpecialValueText("None (Flat)")
        self._spin_axis.setValue(-1)
        form.addRow("Axis:", self._spin_axis)
        self._widget_core.register_widget("axis", self._spin_axis, role=PortRole.INTERNAL, datatype="int", default=-1, add_to_layout=False)

        self._combo_keepdims = QComboBox()
        self._combo_keepdims.addItems(["False", "True"])
        form.addRow("Keep Dims:", self._combo_keepdims)
        self._widget_core.register_widget("keepdims", self._combo_keepdims, role=PortRole.INTERNAL, default="False", add_to_layout=False)

        # 4. Percentile Control
        self._spin_percentile = QDoubleSpinBox()
        self._spin_percentile.setRange(0.0, 100.0)
        self._spin_percentile.setValue(50.0)
        self._label_percentile = QLabel("Percentile:")
        form.addRow(self._label_percentile, self._spin_percentile)
        
        self._widget_core.register_widget("label_percentile", self._label_percentile, role=PortRole.DISPLAY, add_to_layout=False)
        self._widget_core.register_widget("percentile", self._spin_percentile, role=PortRole.BIDIRECTIONAL, default=50.0, add_to_layout=False)

        form.addRow(SeparatorLine())

        # 5. Status Footer
        self._label_status = QLabel("--")
        self._label_status.setEnabled(False)
        self._label_status.setWordWrap(True)
        form.addRow(self._label_status)
        self._widget_core.register_widget("status", self._label_status, role=PortRole.DISPLAY, default="--", add_to_layout=False)

        self.set_content_widget(self._widget_core)

        # 6. UI Logic
        self._widget_core.bind_visibility(
            trigger_port="op",
            mapping={"Percentile": ["percentile", "label_percentile"]}
        )

        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()

        self._current_ndim: int = 1
        self.status_updated.connect(self._on_status_updated)

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        _EMPTY = np.array([], dtype=np.float64)
        if self.is_compute_cancelled():
            return {"result": _EMPTY}

        try:
            A_raw = inputs.get("A")
            if A_raw is None:
                self.status_updated.emit("Waiting for A")
                return {"result": _EMPTY, "_sync_ndim": 1}
            
            A = np.asarray(A_raw)
            actual_ndim = A.ndim
            op_name = inputs.get("op", "Mean")
            ignore_nans = bool(inputs.get("ignore_nan", True))
            axis_val = int(inputs.get("axis", -1))
            keepdims = (inputs.get("keepdims", "False") == "True")

            # Resolve function
            func_key = op_name if not ignore_nans else _NAN_MAP.get(op_name, op_name)
            if func_key == "Standard Deviation": func_key = "std"
            func = getattr(np, func_key.lower().replace(" ", ""))

            # Handle axis for scalars vs arrays
            if actual_ndim == 0:
                axis = None
            else:
                axis = None if axis_val == -1 else min(axis_val, actual_ndim - 1)

            if op_name == "Percentile":
                q = float(inputs.get("percentile", 50.0))
                arr = func(A, q, axis=axis, keepdims=keepdims)
            else:
                arr = func(A, axis=axis, keepdims=keepdims)

            if np.isscalar(arr):
                arr = np.array(arr)

            shape_str = "×".join(str(d) for d in arr.shape) or "scalar"
            self.status_updated.emit(f"shape: ({shape_str})\nelements: {arr.size}\ndtype: {arr.dtype}")
            
            return {"result": arr, "_sync_ndim": actual_ndim}

        except Exception as exc:
            self.status_updated.emit(f"error: {exc}")
            return {"result": _EMPTY, "_sync_ndim": 1}

    @Slot(str)
    def _on_status_updated(self, text: str) -> None:
        self._widget_core.push_display("status", text)

    def on_evaluate_finished(self) -> None:
        super().on_evaluate_finished() 
        
        # Sync dimensionality to UI
        sync_ndim = self._get_cached_value("_sync_ndim")
        if sync_ndim is not None and sync_ndim != self._current_ndim:
            with self._widget_core.suppress_signals():
                self._spin_axis.setMaximum(max(0, sync_ndim - 1))
            self._current_ndim = sync_ndim

        result = self._get_cached_value("result")
        if result is not None:
            self.result_changed.emit(result)

    def cleanup(self) -> None:
        self.cancel_compute()
        super().cleanup()