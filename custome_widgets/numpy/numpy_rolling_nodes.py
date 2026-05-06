# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis 
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

numpy_rolling_nodes.py
----------------------
Rolling / Windowed Statistics for NumPy arrays.
Nodes for moving averages and sliding window aggregations.
Fully compliant with Weave Framework Custom Node V6 Rules.
"""

from __future__ import annotations
import numpy as np
from typing import Any, ClassVar, Dict, List, Optional, Tuple
from numpy.lib.stride_tricks import sliding_window_view

try:
    import scipy.signal as signal
    HAS_SCIPY = True
except ImportError:
    HAS_SCIPY = False

from PySide6.QtCore import Signal, Slot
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
from weave.logger import get_logger

log = get_logger("NumpyRollingNodes")

# ── Module-level constants ─────────────────────────────────────────────────

_ROLLING_OPS = [
    "Sum",
    "Min",
    "Max",
    "Median",
    "Variance",
    "Standard Deviation",
]

# ══════════════════════════════════════════════════════════════════════════════
# NumpyMovingAverageNode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class NumpyMovingAverageNode(ThreadedNode):
    """Computes Simple and Exponential Moving Averages using sliding windows and SciPy IIR filters."""
    
    result_changed = Signal(object)
    status_updated = Signal(str)

    node_class:        ClassVar[str]                 = "NumPy"
    node_subclass:     ClassVar[str]                 = "Statistics"
    node_name:         ClassVar[Optional[str]]       = "Moving Average"
    node_description:  ClassVar[Optional[str]]       = "Computes Simple (SMA) and Exponential (EMA) moving averages"
    node_tags:         ClassVar[Optional[List[str]]] = ["numpy", "scipy", "rolling", "window", "sma", "ema", "average"]
    node_icon:         ClassVar[Optional[str]]       = "chart-line"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Moving Average", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        # 1. Ports
        self.add_input("A", datatype="ndarray")
        self.add_output("result", datatype="ndarray")

        # 2. Layout
        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        # 3. Widgets
        self._combo_op = QComboBox()
        self._combo_op.addItems(["SMA (Simple)", "EMA (Exponential)"])
        form.addRow("Method:", self._combo_op)
        self._widget_core.register_widget(
            "op", self._combo_op,
            role=PortRole.INTERNAL, datatype="str", default="SMA (Simple)",
            add_to_layout=False,
        )

        form.addRow(SeparatorLine())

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
        self._spin_window.setRange(1, 1000000)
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
            role=PortRole.INTERNAL, datatype="str", default="Valid (Shrinks Array)",
            add_to_layout=False,
        )

        form.addRow(SeparatorLine())

        self._label_status = QLabel("Idle")
        self._label_status.setEnabled(False)
        self._label_status.setWordWrap(True)
        form.addRow(self._label_status)
        self._widget_core.register_widget(
            "status", self._label_status, 
            role=PortRole.DISPLAY, datatype="str", default="Idle", 
            add_to_layout=False
        )

        # 4. Mount & Patch
        self.set_content_widget(self._widget_core)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()

        self._current_shape: Tuple[int, ...] = ()
        self.status_updated.connect(self._on_status_updated)

        if not HAS_SCIPY:
            self.status_updated.emit("WARNING: scipy missing. EMA disabled.")

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        _EMPTY = np.array([], dtype=np.float64)

        if self.is_compute_cancelled():
            return {"result": _EMPTY}

        try:
            A_raw = inputs.get("A")
            if A_raw is None:
                self.status_updated.emit("Waiting for input A")
                return {"result": _EMPTY, "_sync_shape": ()}
            
            A = np.asarray(A_raw)
            shape = A.shape
            actual_ndim = A.ndim
            axis_val = int(inputs.get("axis", -1))

            if axis_val == -1:
                A_proc = A.ravel()
                axis = 0
            else:
                axis = min(axis_val, max(0, actual_ndim - 1))
                A_proc = A

            window = int(inputs.get("window", 3))
            window = max(1, min(window, A_proc.shape[axis]))
            padding = inputs.get("padding", "Valid")
            op = inputs.get("op", "SMA")

            if "EMA" in op:
                if not HAS_SCIPY:
                    raise RuntimeError("SciPy required for EMA.")
                alpha = 2.0 / (window + 1)
                b, a = [alpha], [1.0, -(1.0 - alpha)]
                arr = signal.lfilter(b, a, A_proc, axis=axis)
                
                if "Valid" in padding:
                    slices = [slice(None)] * arr.ndim
                    slices[axis] = slice(window - 1, None)
                    arr = arr[tuple(slices)]
                elif "Same" in padding:
                    if not np.issubdtype(arr.dtype, np.floating):
                        arr = arr.astype(np.float64)
                    slices = [slice(None)] * arr.ndim
                    slices[axis] = slice(0, window - 1)
                    arr[tuple(slices)] = np.nan
            else:
                swv = sliding_window_view(A_proc, window_shape=window, axis=axis)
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
            self.status_updated.emit(f"Output: ({shape_str})\nDtype: {arr.dtype}")
            
            return {"result": arr, "_sync_shape": shape}

        except Exception as exc:
            self.status_updated.emit(f"Error: {exc}")
            return {"result": _EMPTY, "_sync_shape": ()}

    @Slot(str)
    def _on_status_updated(self, text: str) -> None:
        if hasattr(self, '_widget_core'):
            try:
                self._widget_core.push_display("status", text)
            except RuntimeError:
                pass

    def on_evaluate_finished(self) -> None:
        super().on_evaluate_finished() 
        
        sync_shape = self._get_cached_value("_sync_shape")
        if sync_shape is not None and sync_shape != self._current_shape:
            self._current_shape = sync_shape
            actual_ndim = len(self._current_shape)
            axis_val = self._widget_core.get_port_value("axis")
            
            if axis_val == -1:
                dim_size = np.prod(self._current_shape)
            else:
                axis = min(axis_val, max(0, actual_ndim - 1))
                dim_size = self._current_shape[axis]

            with self._widget_core.suppress_signals():
                self._spin_axis.setMaximum(max(0, actual_ndim - 1))
                self._spin_window.setMaximum(max(1, int(dim_size)))

        result = self._get_cached_value("result")
        if result is not None:
            self.result_changed.emit(result)

    def get_state(self) -> Dict[str, Any]:
        state = super().get_state()
        state["numpy_moving_average_node"] = {
            "op": self._widget_core.get_port_value("op"),
            "axis": self._widget_core.get_port_value("axis"),
            "window": self._widget_core.get_port_value("window"),
            "padding": self._widget_core.get_port_value("padding"),
        }
        return state

    def restore_state(self, state: Dict[str, Any]) -> None:
        super().restore_state(state)
        ns = state.get("numpy_moving_average_node", {})
        with self._widget_core.suppress_signals():
            for key in ["op", "axis", "window", "padding"]:
                if key in ns:
                    self._widget_core.apply_port_value(key, ns[key])
        if hasattr(self._widget_core, 'refresh_widget_palettes'):
            self._widget_core.refresh_widget_palettes()

    def cleanup(self) -> None:
        self.cancel_compute()
        super().cleanup()


# ══════════════════════════════════════════════════════════════════════════════
# NumpyRollingAggregationNode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class NumpyRollingAggregationNode(ThreadedNode):
    """Applies a sliding window metric (Min, Max, Sum, etc.) across a dimension."""
    
    result_changed = Signal(object)
    status_updated = Signal(str)

    node_class:        ClassVar[str]                 = "NumPy"
    node_subclass:     ClassVar[str]                 = "Statistics"
    node_name:         ClassVar[Optional[str]]       = "Rolling Aggregation"
    node_description:  ClassVar[Optional[str]]       = "Computes rolling Var, Std, Min, Max, Median, and Sum"
    node_tags:         ClassVar[Optional[List[str]]] = ["numpy", "rolling", "window", "statistics", "variance"]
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
            role=PortRole.INTERNAL, datatype="str", default="Sum",
            add_to_layout=False,
        )

        form.addRow(SeparatorLine())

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
        self._spin_window.setRange(1, 1000000)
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
            role=PortRole.INTERNAL, datatype="str", default="Valid (Shrinks Array)",
            add_to_layout=False,
        )

        form.addRow(SeparatorLine())

        self._label_status = QLabel("Idle")
        self._label_status.setEnabled(False)
        self._label_status.setWordWrap(True)
        form.addRow(self._label_status)
        self._widget_core.register_widget(
            "status", self._label_status, 
            role=PortRole.DISPLAY, datatype="str", default="Idle", 
            add_to_layout=False
        )

        self.set_content_widget(self._widget_core)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()

        self._current_shape: Tuple[int, ...] = ()
        self.status_updated.connect(self._on_status_updated)

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        _EMPTY = np.array([], dtype=np.float64)

        if self.is_compute_cancelled():
            return {"result": _EMPTY}

        try:
            A_raw = inputs.get("A")
            if A_raw is None:
                self.status_updated.emit("Waiting for A")
                return {"result": _EMPTY, "_sync_shape": ()}
            
            A = np.asarray(A_raw)
            shape = A.shape
            actual_ndim = A.ndim
            axis_val = int(inputs.get("axis", -1))

            if axis_val == -1:
                A_proc = A.ravel()
                axis = 0
            else:
                axis = min(axis_val, max(0, actual_ndim - 1))
                A_proc = A

            window = int(inputs.get("window", 3))
            window = max(1, min(window, A_proc.shape[axis]))
            padding = inputs.get("padding", "Valid")
            op = inputs.get("op", "Sum")

            swv = sliding_window_view(A_proc, window_shape=window, axis=axis)
            
            if op == "Sum":                 arr = np.sum(swv, axis=-1)
            elif op == "Min":               arr = np.min(swv, axis=-1)
            elif op == "Max":               arr = np.max(swv, axis=-1)
            elif op == "Median":            arr = np.median(swv, axis=-1)
            elif op == "Variance":          arr = np.var(swv, axis=-1)
            elif op == "Standard Deviation": arr = np.std(swv, axis=-1)
            else: raise ValueError(f"Unknown operation {op}")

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
            self.status_updated.emit(f"Output: ({shape_str})\nMetric: {op}")
            
            return {"result": arr, "_sync_shape": shape}

        except Exception as exc:
            self.status_updated.emit(f"Error: {exc}")
            return {"result": _EMPTY, "_sync_shape": ()}

    @Slot(str)
    def _on_status_updated(self, text: str) -> None:
        if hasattr(self, '_widget_core'):
            try:
                self._widget_core.push_display("status", text)
            except RuntimeError:
                pass

    def on_evaluate_finished(self) -> None:
        super().on_evaluate_finished() 
        
        sync_shape = self._get_cached_value("_sync_shape")
        if sync_shape is not None and sync_shape != self._current_shape:
            self._current_shape = sync_shape
            actual_ndim = len(self._current_shape)
            axis_val = self._widget_core.get_port_value("axis")
            
            if axis_val == -1:
                dim_size = np.prod(self._current_shape)
            else:
                axis = min(axis_val, max(0, actual_ndim - 1))
                dim_size = self._current_shape[axis]

            with self._widget_core.suppress_signals():
                self._spin_axis.setMaximum(max(0, actual_ndim - 1))
                self._spin_window.setMaximum(max(1, int(dim_size)))

        result = self._get_cached_value("result")
        if result is not None:
            self.result_changed.emit(result)

    def cleanup(self) -> None:
        self.cancel_compute()
        super().cleanup()