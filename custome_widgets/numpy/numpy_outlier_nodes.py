# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis 
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

numpy_outlier_nodes.py
----------------------
Category 4: Outlier Detection & Data Cleaning for NumPy arrays.
Nodes to sanitize experimental or noisy data using Z-Scores, IQR, and NaN handlers.
Adheres to Weave Framework Custom Node V6 Rules.
"""

from __future__ import annotations

from typing import Any, ClassVar, Dict, List, Optional, Tuple
import numpy as np

from PySide6.QtCore import Signal, Slot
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


# ══════════════════════════════════════════════════════════════════════════════
# NumpyZScoreFilterNode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class NumpyZScoreFilterNode(ThreadedNode):
    """
    Filters or clips arrays based on standard deviation (Z-Score) thresholds.
    Threaded execution per V6 §1.
    """
    
    result_changed = Signal(object) # Emits dict: {"filtered": ..., "outlier_mask": ...}
    status_updated = Signal(str)

    node_class:        ClassVar[str]                 = "NumPy"
    node_subclass:     ClassVar[str]                 = "Data Cleaning"
    node_name:         ClassVar[Optional[str]]       = "Z-Score Filter"
    node_description:  ClassVar[Optional[str]]       = "Masks, clips, or removes outliers beyond a Z-score threshold"
    node_tags:         ClassVar[Optional[List[str]]] = ["numpy", "z-score", "outlier", "clean", "filter", "std"]
    node_icon:         ClassVar[str]                 = "chart-covariate"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Z-Score Filter", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        # 1. Add ports per V6 §2
        self.add_input("A", datatype="ndarray")
        self.add_output("filtered", datatype="ndarray")
        self.add_output("outlier_mask", datatype="ndarray")

        # 2. Layout + WidgetCore per V6 §3
        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        # 3. Widgets & Registration per V6 §3 & §5
        self._combo_action = QComboBox()
        self._combo_action.addItems(["Mask (Insert NaNs)", "Clip (Limit to Bounds)", "Remove (Flattens Array)"])
        form.addRow("Action:", self._combo_action)
        self._widget_core.register_widget(
            "action", self._combo_action,
            role=PortRole.INTERNAL, datatype="string", default="Mask (Insert NaNs)",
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

        self._spin_threshold = QDoubleSpinBox()
        self._spin_threshold.setRange(0.1, 100.0)
        self._spin_threshold.setValue(3.0)
        self._spin_threshold.setSingleStep(0.5)
        form.addRow("Z-Threshold:", self._spin_threshold)
        self._widget_core.register_widget(
            "threshold", self._spin_threshold,
            role=PortRole.BIDIRECTIONAL, datatype="float", default=3.0,
            add_to_layout=False,
        )

        form.addRow(SeparatorLine())

        # Footer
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

        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()

        self._current_shape: Tuple[int, ...] = ()
        
        # Cross-thread wiring for UI updates
        self.status_updated.connect(self._on_status_updated)
        self.on_ui_change()

    @Slot(str)
    def _on_status_updated(self, text: str) -> None:
        """V6 §7: Cosmetic UI update via push_display bypass."""
        try:
            self._widget_core.push_display("status", text)
        except RuntimeError:
            pass

    def on_ui_change(self) -> None:
        """Dynamically sync Window Limits based on cached array shape."""
        if self._current_shape:
            actual_ndim = len(self._current_shape)
            with self._widget_core.suppress_signals():
                self._spin_axis.setMaximum(max(0, actual_ndim - 1))

        if hasattr(self._widget_core, 'resume_content_notify'):
            self._widget_core.resume_content_notify(True)

        super().on_ui_change()

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        """Strict I/O contract evaluation per V6 §6."""
        _EMPTY = np.array([], dtype=np.float64)

        if self.is_compute_cancelled():
            return {"filtered": _EMPTY, "outlier_mask": _EMPTY}

        try:
            A_raw = inputs.get("A")
            if A_raw is None:
                self.status_updated.emit("Waiting for A")
                return {"filtered": _EMPTY, "outlier_mask": _EMPTY, "_sync_shape": ()}
            
            A = np.asarray(A_raw)
            shape = A.shape
            axis_val = int(inputs.get("axis", -1))
            
            axis = None if axis_val == -1 else min(axis_val, max(0, A.ndim - 1))
            threshold = float(inputs.get("threshold", 3.0))
            action = str(inputs.get("action", "Mask (Insert NaNs)"))

            # Z-Score calculation
            mean = np.nanmean(A, axis=axis, keepdims=True)
            std = np.nanstd(A, axis=axis, keepdims=True)
            std = np.where(std == 0, 1e-10, std) # Prevent ZeroDivision
            
            z_scores = np.abs((A - mean) / std)
            outlier_mask = z_scores > threshold

            if "Mask" in action:
                arr = A.astype(np.float64) if not np.issubdtype(A.dtype, np.floating) else A.copy()
                arr[outlier_mask] = np.nan
            elif "Clip" in action:
                lower_bound = mean - threshold * std
                upper_bound = mean + threshold * std
                arr = np.clip(A, lower_bound, upper_bound)
            elif "Remove" in action:
                arr = A[~outlier_mask]
            else:
                arr = A.copy()

            if self.is_compute_cancelled():
                return {"filtered": _EMPTY, "outlier_mask": _EMPTY, "_sync_shape": shape}

            outliers_found = np.count_nonzero(outlier_mask)
            shape_str = "×".join(str(d) for d in arr.shape) or "scalar"
            self.status_updated.emit(f"Shape: ({shape_str})\nOutliers: {outliers_found}")
            
            return {"filtered": arr, "outlier_mask": outlier_mask, "_sync_shape": shape}

        except Exception as exc:
            self.status_updated.emit(f"Error: {exc}")
            return {"filtered": _EMPTY, "outlier_mask": _EMPTY, "_sync_shape": ()}

    def on_evaluate_finished(self) -> None:
        """Main thread loop hook per V6 §8."""
        super().on_evaluate_finished() 
        
        sync_shape = self._get_cached_value("_sync_shape")
        if sync_shape is not None and sync_shape != self._current_shape:
            self._current_shape = sync_shape
            self.on_ui_change() 

        filtered = self._get_cached_value("filtered")
        mask = self._get_cached_value("outlier_mask")
        if filtered is not None and mask is not None:
            self.result_changed.emit({"filtered": filtered, "outlier_mask": mask})

    def cleanup(self) -> None:
        """Teardown hooks per V6 §8."""
        self.cancel_compute()
        try:
            self.status_updated.disconnect(self._on_status_updated)
        except (RuntimeError, TypeError):
            pass
        super().cleanup()


# ══════════════════════════════════════════════════════════════════════════════
# NumpyIQRFilterNode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class NumpyIQRFilterNode(ThreadedNode):
    """Filters or clips arrays based on Interquartile Range (IQR). Adheres to V6 rules."""
    
    result_changed = Signal(object)
    status_updated = Signal(str)

    node_class:        ClassVar[str]                 = "NumPy"
    node_subclass:     ClassVar[str]                 = "Data Cleaning"
    node_name:         ClassVar[Optional[str]]       = "IQR Clipper"
    node_description:  ClassVar[Optional[str]]       = "Masks or clips robust outliers using the IQR percentile method"
    node_tags:         ClassVar[Optional[List[str]]] = ["numpy", "iqr", "outlier", "clean", "filter", "percentile"]
    node_icon:         ClassVar[str]                 = "chart-covariate"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(self, title: str = "IQR Clipper", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        self.add_input("A", datatype="ndarray")
        self.add_output("filtered", datatype="ndarray")
        self.add_output("outlier_mask", datatype="ndarray")

        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        self._combo_action = QComboBox()
        self._combo_action.addItems(["Mask (Insert NaNs)", "Clip (Limit to Bounds)", "Remove (Flattens Array)"])
        form.addRow("Action:", self._combo_action)
        self._widget_core.register_widget(
            "action", self._combo_action,
            role=PortRole.INTERNAL, datatype="string", default="Mask (Insert NaNs)",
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

        self._spin_multiplier = QDoubleSpinBox()
        self._spin_multiplier.setRange(0.0, 100.0)
        self._spin_multiplier.setValue(1.5)
        self._spin_multiplier.setSingleStep(0.5)
        form.addRow("IQR Multiplier:", self._spin_multiplier)
        self._widget_core.register_widget(
            "multiplier", self._spin_multiplier,
            role=PortRole.BIDIRECTIONAL, datatype="float", default=1.5,
            add_to_layout=False,
        )

        form.addRow(SeparatorLine())

        self._label_status = QLabel("Idle")
        self._label_status.setEnabled(False)
        self._label_status.setWordWrap(True)
        form.addRow(self._label_status)

        self._widget_core.register_widget(
            "status", self._label_status,
            role=PortRole.DISPLAY, datatype="string", default="Idle",
            add_to_layout=False,
        )

        self.set_content_widget(self._widget_core)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()

        self._current_shape: Tuple[int, ...] = ()
        self.status_updated.connect(self._on_status_updated)
        self.on_ui_change()

    @Slot(str)
    def _on_status_updated(self, text: str) -> None:
        try:
            self._widget_core.push_display("status", text)
        except RuntimeError:
            pass

    def on_ui_change(self) -> None:
        if self._current_shape:
            actual_ndim = len(self._current_shape)
            with self._widget_core.suppress_signals():
                self._spin_axis.setMaximum(max(0, actual_ndim - 1))

        if hasattr(self._widget_core, 'resume_content_notify'):
            self._widget_core.resume_content_notify(True)

        super().on_ui_change()

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        _EMPTY = np.array([], dtype=np.float64)

        if self.is_compute_cancelled():
            return {"filtered": _EMPTY, "outlier_mask": _EMPTY}

        try:
            A_raw = inputs.get("A")
            if A_raw is None:
                self.status_updated.emit("Waiting for A")
                return {"filtered": _EMPTY, "outlier_mask": _EMPTY, "_sync_shape": ()}
            
            A = np.asarray(A_raw)
            shape = A.shape
            axis_val = int(inputs.get("axis", -1))
            
            axis = None if axis_val == -1 else min(axis_val, max(0, A.ndim - 1))
            multiplier = float(inputs.get("multiplier", 1.5))
            action = str(inputs.get("action", "Mask (Insert NaNs)"))

            # IQR calculation
            q25 = np.nanpercentile(A, 25, axis=axis, keepdims=True)
            q75 = np.nanpercentile(A, 75, axis=axis, keepdims=True)
            iqr = q75 - q25
            
            lower_bound = q25 - multiplier * iqr
            upper_bound = q75 + multiplier * iqr
            
            outlier_mask = (A < lower_bound) | (A > upper_bound)

            if "Mask" in action:
                arr = A.astype(np.float64) if not np.issubdtype(A.dtype, np.floating) else A.copy()
                arr[outlier_mask] = np.nan
            elif "Clip" in action:
                arr = np.clip(A, lower_bound, upper_bound)
            elif "Remove" in action:
                arr = A[~outlier_mask]
            else:
                arr = A.copy()

            if self.is_compute_cancelled():
                return {"filtered": _EMPTY, "outlier_mask": _EMPTY, "_sync_shape": shape}

            outliers_found = np.count_nonzero(outlier_mask)
            shape_str = "×".join(str(d) for d in arr.shape) or "scalar"
            self.status_updated.emit(f"Shape: ({shape_str})\nOutliers: {outliers_found}")
            
            return {"filtered": arr, "outlier_mask": outlier_mask, "_sync_shape": shape}

        except Exception as exc:
            self.status_updated.emit(f"Error: {exc}")
            return {"filtered": _EMPTY, "outlier_mask": _EMPTY, "_sync_shape": ()}

    def on_evaluate_finished(self) -> None:
        super().on_evaluate_finished() 
        
        sync_shape = self._get_cached_value("_sync_shape")
        if sync_shape is not None and sync_shape != self._current_shape:
            self._current_shape = sync_shape
            self.on_ui_change() 

        filtered = self._get_cached_value("filtered")
        mask = self._get_cached_value("outlier_mask")
        if filtered is not None and mask is not None:
            self.result_changed.emit({"filtered": filtered, "outlier_mask": mask})

    def cleanup(self) -> None:
        self.cancel_compute()
        try:
            self.status_updated.disconnect(self._on_status_updated)
        except (RuntimeError, TypeError):
            pass
        super().cleanup()


# ══════════════════════════════════════════════════════════════════════════════
# NumpyNaNHandlerNode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class NumpyNaNHandlerNode(ThreadedNode):
    """Detects and replaces corrupted NaN and Inf values dynamically. Adheres to V6 rules."""
    
    result_changed = Signal(object)
    status_updated = Signal(str)

    node_class:        ClassVar[str]                 = "NumPy"
    node_subclass:     ClassVar[str]                 = "Data Cleaning"
    node_name:         ClassVar[Optional[str]]       = "NaN / Inf Handler"
    node_description:  ClassVar[Optional[str]]       = "Replaces NaNs or Infs with statistically calculated substitutes"
    node_tags:         ClassVar[Optional[List[str]]] = ["numpy", "nan", "inf", "clean", "filter", "impute"]
    node_icon:         ClassVar[str]                 = "chart-covariate"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(self, title: str = "NaN / Inf Handler", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        self.add_input("A", datatype="ndarray")
        self.add_output("cleaned", datatype="ndarray")
        self.add_output("mask", datatype="ndarray")

        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        self._combo_target = QComboBox()
        self._combo_target.addItems(["NaN Only", "Inf Only", "NaN or Inf"])
        form.addRow("Target:", self._combo_target)
        self._widget_core.register_widget(
            "target", self._combo_target,
            role=PortRole.INTERNAL, datatype="string", default="NaN Only",
            add_to_layout=False,
        )

        self._combo_strategy = QComboBox()
        self._combo_strategy.addItems(["Mean", "Median", "Fixed Scalar", "Drop (Flattens Array)"])
        form.addRow("Strategy:", self._combo_strategy)
        self._widget_core.register_widget(
            "strategy", self._combo_strategy,
            role=PortRole.INTERNAL, datatype="string", default="Mean",
            add_to_layout=False,
        )

        self._spin_fill_val = QDoubleSpinBox()
        self._spin_fill_val.setRange(-1e12, 1e12)
        self._spin_fill_val.setValue(0.0)
        self._label_fill_val = QLabel("Fill Value:")
        form.addRow(self._label_fill_val, self._spin_fill_val)
        self._widget_core.register_widget(
            "fill_value", self._spin_fill_val,
            role=PortRole.BIDIRECTIONAL, datatype="float", default=0.0,
            add_to_layout=False,
        )

        form.addRow(SeparatorLine())

        self._spin_axis = QSpinBox()
        self._spin_axis.setRange(-1, 0)
        self._spin_axis.setSpecialValueText("None (Flat)")
        self._spin_axis.setValue(-1)
        form.addRow("Compute Axis:", self._spin_axis)
        self._widget_core.register_widget(
            "axis", self._spin_axis,
            role=PortRole.INTERNAL, datatype="int", default=-1,
            add_to_layout=False,
        )

        form.addRow(SeparatorLine())

        self._label_status = QLabel("Idle")
        self._label_status.setEnabled(False)
        self._label_status.setWordWrap(True)
        form.addRow(self._label_status)

        self._widget_core.register_widget(
            "status", self._label_status,
            role=PortRole.DISPLAY, datatype="string", default="Idle",
            add_to_layout=False,
        )

        self.set_content_widget(self._widget_core)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()

        self._current_shape: Tuple[int, ...] = ()
        self.status_updated.connect(self._on_status_updated)
        self.on_ui_change()

    @Slot(str)
    def _on_status_updated(self, text: str) -> None:
        try:
            self._widget_core.push_display("status", text)
        except RuntimeError:
            pass

    def on_ui_change(self) -> None:
        """Sync parameter visibility and limits."""
        strategy = self._widget_core.get_port_value("strategy")
        is_fixed = (strategy == "Fixed Scalar")
        
        self._label_fill_val.setVisible(is_fixed)
        self._spin_fill_val.setVisible(is_fixed)

        if self._current_shape:
            actual_ndim = len(self._current_shape)
            with self._widget_core.suppress_signals():
                self._spin_axis.setMaximum(max(0, actual_ndim - 1))

        if hasattr(self._widget_core, 'resume_content_notify'):
            self._widget_core.resume_content_notify(True)

        super().on_ui_change()

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        _EMPTY = np.array([], dtype=np.float64)

        if self.is_compute_cancelled():
            return {"cleaned": _EMPTY, "mask": _EMPTY}

        try:
            A_raw = inputs.get("A")
            if A_raw is None:
                self.status_updated.emit("Waiting for A")
                return {"cleaned": _EMPTY, "mask": _EMPTY, "_sync_shape": ()}
            
            A = np.asarray(A_raw)
            shape = A.shape
            
            target = str(inputs.get("target", "NaN Only"))
            strategy = str(inputs.get("strategy", "Mean"))
            axis_val = int(inputs.get("axis", -1))
            axis = None if axis_val == -1 else min(axis_val, max(0, A.ndim - 1))

            if "NaN" in target and "Inf" in target:
                mask = np.isnan(A) | np.isinf(A)
            elif "Inf" in target:
                mask = np.isinf(A)
            else:
                mask = np.isnan(A)

            corrupt_found = np.count_nonzero(mask)

            if "Drop" in strategy:
                arr = A[~mask]
            else:
                arr = A.astype(np.float64) if not np.issubdtype(A.dtype, np.floating) else A.copy()

                if "Fixed Scalar" in strategy:
                    fill_val = float(inputs.get("fill_value", 0.0))
                    arr[mask] = fill_val
                elif "Mean" in strategy or "Median" in strategy:
                    safe_A = np.where(mask, np.nan, A)
                    stat = np.nanmean(safe_A, axis=axis, keepdims=True) if "Mean" in strategy else np.nanmedian(safe_A, axis=axis, keepdims=True)
                    stat_broadcasted = np.broadcast_to(stat, A.shape)
                    np.copyto(arr, stat_broadcasted, where=mask)

            if self.is_compute_cancelled():
                return {"cleaned": _EMPTY, "mask": _EMPTY, "_sync_shape": shape}

            shape_str = "×".join(str(d) for d in arr.shape) or "scalar"
            self.status_updated.emit(f"Shape: ({shape_str})\nHandled: {corrupt_found}")
            
            return {"cleaned": arr, "mask": mask, "_sync_shape": shape}

        except Exception as exc:
            self.status_updated.emit(f"Error: {exc}")
            return {"cleaned": _EMPTY, "mask": _EMPTY, "_sync_shape": ()}

    def on_evaluate_finished(self) -> None:
        super().on_evaluate_finished() 
        
        sync_shape = self._get_cached_value("_sync_shape")
        if sync_shape is not None and sync_shape != self._current_shape:
            self._current_shape = sync_shape
            self.on_ui_change() 

        cleaned = self._get_cached_value("cleaned")
        mask = self._get_cached_value("mask")
        if cleaned is not None and mask is not None:
            self.result_changed.emit({"cleaned": cleaned, "mask": mask})

    def cleanup(self) -> None:
        self.cancel_compute()
        try:
            self.status_updated.disconnect(self._on_status_updated)
        except (RuntimeError, TypeError):
            pass
        super().cleanup()