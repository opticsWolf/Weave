# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis 
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

numpy_rolling_nodes.py
----------------------
Category 3: Rolling / Windowed Statistics for NumPy arrays.
Nodes for moving averages and sliding window aggregations.
Adheres to Weave Framework Custom Node V4 Rules.
"""

from typing import Any, ClassVar, Dict, List, Optional, Tuple
import numpy as np
from numpy.lib.stride_tricks import sliding_window_view

try:
    import scipy.signal as signal
    HAS_SCIPY = True
except ImportError:
    HAS_SCIPY = False

from PySide6.QtCore import Signal
from PySide6.QtWidgets import (
    QComboBox,
    QFormLayout,
    QLabel,
    QSpinBox,
)

from weave.basenode import VerticalSizePolicy
from weave.threadednodes import ThreadedNode
from weave.noderegistry import register_node
from weave.widgetcore import WidgetCore, PortRole
from weave.default_widgets.seperator_line import SeparatorLine


def _make_separator(margin: int = 4) -> "QFrame":
    """Create a horizontal line separator for the node UI."""
    return SeparatorLine(margin)


# ══════════════════════════════════════════════════════════════════════════════
# NumpyMovingAverageNode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class NumpyMovingAverageNode(ThreadedNode):
    """Computes Simple and Exponential Moving Averages using sliding windows and SciPy IIR filters."""
    
    result_changed = Signal(object)

    node_class:        ClassVar[str]                 = "NumPy"
    node_subclass:     ClassVar[str]                 = "Statistics"
    node_name:         ClassVar[Optional[str]]       = "Moving Average"
    node_description:  ClassVar[Optional[str]]       = "Computes Simple (SMA) and Exponential (EMA) moving averages"
    node_tags:         ClassVar[Optional[List[str]]] = ["numpy", "scipy", "rolling", "window", "sma", "ema", "average"]
    node_icon:         ClassVar[Optional[str]]       = "chart-line"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Moving Average", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        self.add_input("A", datatype="ndarray")
        self.add_output("result", datatype="ndarray")

        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        self._combo_op = QComboBox()
        self._combo_op.addItems(["SMA (Simple)", "EMA (Exponential)"])
        form.addRow("Method:", self._combo_op)
        self._widget_core.register_widget(
            "op", self._combo_op,
            role=PortRole.INTERNAL, datatype="string", default="SMA (Simple)",
            add_to_layout=False,
        )

        form.addRow(_make_separator())

        # Axis selector (-1 implies Flattened)
        self._spin_axis = QSpinBox()
        self._spin_axis.setRange(-1, 0)
        self._spin_axis.setSpecialValueText("None (Flat)")
        self._spin_axis.setValue(-1)
        form.addRow("Axis:", self._spin_axis)
        self._widget_core.register_widget(
            "axis", self._spin_axis,
            role=PortRole.INTERNAL, datatype="int", default=-1,
            add_to_layout=False,
        )

        # Window Size dynamically bounded
        self._spin_window = QSpinBox()
        self._spin_window.setRange(1, 1)
        self._spin_window.setValue(3)
        form.addRow("Window Size:", self._spin_window)
        self._widget_core.register_widget(
            "window", self._spin_window,
            role=PortRole.BIDIRECTIONAL, datatype="int", default=3,
            add_to_layout=False,
        )

        self._combo_pad = QComboBox()
        self._combo_pad.addItems(["Valid (Shrinks Array)", "Same (Pads with NaNs)"])
        form.addRow("Padding:", self._combo_pad)
        self._widget_core.register_widget(
            "padding", self._combo_pad,
            role=PortRole.INTERNAL, datatype="string", default="Valid (Shrinks Array)",
            add_to_layout=False,
        )

        form.addRow(_make_separator())

        self._label_status = QLabel("--")
        self._label_status.setEnabled(False)
        self._label_status.setWordWrap(True)
        self._label_status.setMinimumWidth(160)
        form.addRow(self._label_status)
        
        # R8.4 COMPLIANCE: Register status label as DISPLAY so mirrors/panels sync correctly
        self._widget_core.register_widget(
            "status", self._label_status, 
            role=PortRole.DISPLAY, 
            datatype="string", 
            default="--", 
            add_to_layout=False
        )

        self.set_content_widget(self._widget_core)

        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()

        self._current_shape: Tuple[int, ...] = ()
        self._pending_status: Optional[str] = None

        if not HAS_SCIPY:
            # R8.4 COMPLIANCE: Use WidgetCore for programmatic status updates
            self._widget_core.apply_port_value("status", "WARNING: scipy is missing. EMA is disabled.")

        self.on_ui_change()

    def on_ui_change(self) -> None:
        """Dynamically sync Window Limits based on selected Axis and cached array shape (R7.2)."""
        if self._current_shape:
            axis_val = self._widget_core.get_port_value("axis")
            actual_ndim = len(self._current_shape)
            
            # Map -1 to flattening context length, otherwise bounded axis size
            if axis_val == -1:
                dim_size = np.prod(self._current_shape)
            else:
                axis = min(axis_val, actual_ndim - 1)
                dim_size = self._current_shape[axis]

            with self._widget_core.suppress_signals():
                self._spin_axis.setMaximum(max(0, actual_ndim - 1))
                self._spin_window.setMaximum(max(1, int(dim_size)))

        if hasattr(self._widget_core, 'resume_content_notify'):
            self._widget_core.resume_content_notify(True)

        super().on_ui_change()

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        """Calculates moving averages natively in C off the UI thread (R9)."""
        _EMPTY = np.array([], dtype=np.float64)

        if self.is_compute_cancelled():
            return {"result": _EMPTY}

        try:
            A_raw = inputs.get("A")
            if A_raw is None:
                self._pending_status = "Waiting for A"
                return {"result": _EMPTY, "_sync_shape": ()}
            
            A = np.asarray(A_raw)
            shape = A.shape
            actual_ndim = A.ndim
            axis_val = int(inputs.get("axis", -1))

            if axis_val == -1:
                A = A.ravel()
                axis = 0
            else:
                axis = min(axis_val, max(0, actual_ndim - 1))

            window = int(inputs.get("window", 3))
            window = min(window, A.shape[axis])
            padding = inputs.get("padding", "Valid")
            op = inputs.get("op", "SMA")

            if window <= 0:
                return {"result": _EMPTY, "_sync_shape": shape}

            if "EMA" in op:
                if not HAS_SCIPY:
                    raise RuntimeError("SciPy is required for EMA processing.")
                # EMA as an IIR Filter
                alpha = 2.0 / (window + 1)
                b = [alpha]
                a = [1.0, -(1.0 - alpha)]
                arr = signal.lfilter(b, a, A, axis=axis)
                
                if "Valid" in padding:
                    slices = [slice(None)] * arr.ndim
                    slices[axis] = slice(window - 1, None)
                    arr = arr[tuple(slices)]
                elif "Same" in padding:
                    # Fill incomplete initial warmup window with NaNs (mimics pandas)
                    if not np.issubdtype(arr.dtype, np.floating):
                        arr = arr.astype(np.float64)
                    slices = [slice(None)] * arr.ndim
                    slices[axis] = slice(0, window - 1)
                    arr[tuple(slices)] = np.nan

            else:  # SMA
                # Highly efficient zero-copy rolling memory view
                swv = sliding_window_view(A, window_shape=window, axis=axis)
                arr = np.mean(swv, axis=-1)

                if "Same" in padding:
                    if not np.issubdtype(arr.dtype, np.floating):
                        arr = arr.astype(np.float64)
                    pad_shape = list(arr.shape)
                    pad_shape[axis] = window - 1
                    pad_nans = np.full(pad_shape, np.nan, dtype=arr.dtype)
                    arr = np.concatenate((pad_nans, arr), axis=axis)

            if self.is_compute_cancelled():
                return {"result": _EMPTY, "_sync_shape": shape}

            shape_str = "×".join(str(d) for d in arr.shape) or "scalar"
            self._pending_status = f"Output shape: ({shape_str})"
            
            return {"result": arr, "_sync_shape": shape}

        except Exception as exc:
            self._pending_status = f"error: {exc}"
            return {"result": _EMPTY, "_sync_shape": ()}

    def on_evaluate_finished(self) -> None:
        """Main thread hook to reconcile bounds (R9.6)."""
        super().on_evaluate_finished() 
        
        sync_shape = self._get_cached_value("_sync_shape")
        if sync_shape is not None and sync_shape != self._current_shape:
            self._current_shape = sync_shape
            self.on_ui_change()  # Triggers the limit resync automatically

        # R8.4 COMPLIANCE: Update status label via WidgetCore to mirror dock panels
        if self._pending_status is not None:
            self._widget_core.apply_port_value("status", self._pending_status)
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
# NumpyRollingAggregationNode
# ══════════════════════════════════════════════════════════════════════════════

_ROLLING_OPS = [
    "Sum",
    "Min",
    "Max",
    "Median",
    "Variance",
    "Standard Deviation",
]

@register_node
class NumpyRollingAggregationNode(ThreadedNode):
    """Applies a sliding window metric across the specified dimension."""
    
    result_changed = Signal(object)

    node_class:        ClassVar[str]                 = "NumPy"
    node_subclass:     ClassVar[str]                 = "Statistics"
    node_name:         ClassVar[Optional[str]]       = "Rolling Aggregation"
    node_description:  ClassVar[Optional[str]]       = "Computes rolling Var, Std, Min, Max, Median, and Sum"
    node_tags:         ClassVar[Optional[List[str]]] = ["numpy", "rolling", "window", "statistics", "variance", "min", "max"]
    node_icon:         ClassVar[Optional[str]]       = "chart-line"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Rolling Aggregation", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        self.add_input("A", datatype="ndarray")
        self.add_output("result", datatype="ndarray")

        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        self._combo_op = QComboBox()
        self._combo_op.addItems(_ROLLING_OPS)
        form.addRow("Metric:", self._combo_op)
        self._widget_core.register_widget(
            "op", self._combo_op,
            role=PortRole.INTERNAL, datatype="string", default="Sum",
            add_to_layout=False,
        )

        form.addRow(_make_separator())

        self._spin_axis = QSpinBox()
        self._spin_axis.setRange(-1, 0)
        self._spin_axis.setSpecialValueText("None (Flat)")
        self._spin_axis.setValue(-1)
        form.addRow("Axis:", self._spin_axis)
        self._widget_core.register_widget(
            "axis", self._spin_axis,
            role=PortRole.INTERNAL, datatype="int", default=-1,
            add_to_layout=False,
        )

        self._spin_window = QSpinBox()
        self._spin_window.setRange(1, 1)
        self._spin_window.setValue(3)
        form.addRow("Window Size:", self._spin_window)
        self._widget_core.register_widget(
            "window", self._spin_window,
            role=PortRole.BIDIRECTIONAL, datatype="int", default=3,
            add_to_layout=False,
        )

        self._combo_pad = QComboBox()
        self._combo_pad.addItems(["Valid (Shrinks Array)", "Same (Pads with NaNs)"])
        form.addRow("Padding:", self._combo_pad)
        self._widget_core.register_widget(
            "padding", self._combo_pad,
            role=PortRole.INTERNAL, datatype="string", default="Valid (Shrinks Array)",
            add_to_layout=False,
        )

        form.addRow(_make_separator())

        self._label_status = QLabel("--")
        self._label_status.setEnabled(False)
        self._label_status.setWordWrap(True)
        self._label_status.setMinimumWidth(160)
        form.addRow(self._label_status)
        
        # R8.4 COMPLIANCE: Register status label as DISPLAY so mirrors/panels sync correctly
        self._widget_core.register_widget(
            "status", self._label_status, 
            role=PortRole.DISPLAY, 
            datatype="string", 
            default="--", 
            add_to_layout=False
        )

        self.set_content_widget(self._widget_core)

        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()

        self._current_shape: Tuple[int, ...] = ()
        self._pending_status: Optional[str] = None
        self.on_ui_change()

    def on_ui_change(self) -> None:
        """Dynamically sync Window Limits based on selected Axis and cached array shape (R7.2)."""
        if self._current_shape:
            axis_val = self._widget_core.get_port_value("axis")
            actual_ndim = len(self._current_shape)
            
            if axis_val == -1:
                dim_size = np.prod(self._current_shape)
            else:
                axis = min(axis_val, actual_ndim - 1)
                dim_size = self._current_shape[axis]

            with self._widget_core.suppress_signals():
                self._spin_axis.setMaximum(max(0, actual_ndim - 1))
                self._spin_window.setMaximum(max(1, int(dim_size)))

        if hasattr(self._widget_core, 'resume_content_notify'):
            self._widget_core.resume_content_notify(True)

        super().on_ui_change()

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        """Calculates rolling aggregations cleanly in background context (R9)."""
        _EMPTY = np.array([], dtype=np.float64)

        if self.is_compute_cancelled():
            return {"result": _EMPTY}

        try:
            A_raw = inputs.get("A")
            if A_raw is None:
                self._pending_status = "Waiting for A"
                return {"result": _EMPTY, "_sync_shape": ()}
            
            A = np.asarray(A_raw)
            shape = A.shape
            actual_ndim = A.ndim
            axis_val = int(inputs.get("axis", -1))

            if axis_val == -1:
                A = A.ravel()
                axis = 0
            else:
                axis = min(axis_val, max(0, actual_ndim - 1))

            window = int(inputs.get("window", 3))
            window = min(window, A.shape[axis])
            padding = inputs.get("padding", "Valid")
            op = inputs.get("op", "Sum")

            if window <= 0:
                return {"result": _EMPTY, "_sync_shape": shape}

            # Map operations cleanly off the high-performance windowed view
            swv = sliding_window_view(A, window_shape=window, axis=axis)
            
            if op == "Sum":                 arr = np.sum(swv, axis=-1)
            elif op == "Min":               arr = np.min(swv, axis=-1)
            elif op == "Max":               arr = np.max(swv, axis=-1)
            elif op == "Median":            arr = np.median(swv, axis=-1)
            elif op == "Variance":          arr = np.var(swv, axis=-1)
            elif op == "Standard Deviation": arr = np.std(swv, axis=-1)
            else:
                raise ValueError(f"Unknown operation {op}")

            if "Same" in padding:
                if not np.issubdtype(arr.dtype, np.floating):
                    arr = arr.astype(np.float64)
                pad_shape = list(arr.shape)
                pad_shape[axis] = window - 1
                pad_nans = np.full(pad_shape, np.nan, dtype=arr.dtype)
                arr = np.concatenate((pad_nans, arr), axis=axis)

            if self.is_compute_cancelled():
                return {"result": _EMPTY, "_sync_shape": shape}

            shape_str = "×".join(str(d) for d in arr.shape) or "scalar"
            self._pending_status = f"Output shape: ({shape_str})"
            
            return {"result": arr, "_sync_shape": shape}

        except Exception as exc:
            self._pending_status = f"error: {exc}"
            return {"result": _EMPTY, "_sync_shape": ()}

    def on_evaluate_finished(self) -> None:
        """Main thread hook to reconcile bounds (R9.6)."""
        super().on_evaluate_finished() 
        
        sync_shape = self._get_cached_value("_sync_shape")
        if sync_shape is not None and sync_shape != self._current_shape:
            self._current_shape = sync_shape
            self.on_ui_change()

        # R8.4 COMPLIANCE: Update status label via WidgetCore to mirror dock panels
        if self._pending_status is not None:
            self._widget_core.apply_port_value("status", self._pending_status)
            self._pending_status = None

        result = self._get_cached_value("result")
        if result is not None:
            self.result_changed.emit(result)

    def cleanup(self) -> None:
        self._pending_status = None
        if hasattr(self, 'cancel_compute'):
            self.cancel_compute()
        super().cleanup()
