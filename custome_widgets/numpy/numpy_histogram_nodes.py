# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis 
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

numpy_histogram_nodes.py
------------------------
Category 2: Frequencies & Distributions for NumPy arrays.
Nodes for binning, counting, and analyzing data distributions.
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
# NumpyHistogramNode
# ══════════════════════════════════════════════════════════════════════════════

_BIN_RULES = [
    "auto", 
    "fd (Freedman-Diaconis)", 
    "doane", 
    "scott", 
    "stone", 
    "rice", 
    "sturges", 
    "sqrt"
]

@register_node
class NumpyHistogramNode(ThreadedNode):
    """
    Computes the histogram of a dataset with dynamic rule/count bindings.
    Threaded execution per V6 §1.
    """
    
    result_changed = Signal(object) # Emits dict: {"counts": ..., "bin_edges": ...}
    status_updated = Signal(str)

    node_class:        ClassVar[str]                 = "NumPy"
    node_subclass:     ClassVar[str]                 = "Distributions"
    node_name:         ClassVar[Optional[str]]       = "Histogram"
    node_description:  ClassVar[Optional[str]]       = "Computes data distributions, returning counts and bin edges"
    node_tags:         ClassVar[Optional[List[str]]] = ["numpy", "histogram", "bins", "distribution", "frequencies"]
    node_icon:         ClassVar[str]                 = "chart-histogram"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Histogram", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        # 1. Add ports per V6 §2
        self.add_input("A", datatype="ndarray")
        self.add_output("counts", datatype="ndarray")
        self.add_output("bin_edges", datatype="ndarray")

        # 2. Layout + WidgetCore per V6 §3
        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        # 3. Widgets & Registration per V6 §3 & §5
        
        # Bin Mode (INTERNAL)
        self._combo_mode = QComboBox()
        self._combo_mode.addItems(["Auto Rule", "Fixed Count"])
        form.addRow("Bin Mode:", self._combo_mode)
        self._widget_core.register_widget(
            "bin_mode", self._combo_mode,
            role=PortRole.INTERNAL, datatype="string", default="Auto Rule",
            add_to_layout=False,
        )

        # Bin Rule (INTERNAL)
        self._combo_rule = QComboBox()
        self._combo_rule.addItems(_BIN_RULES)
        self._label_rule = QLabel("Rule:")
        form.addRow(self._label_rule, self._combo_rule)
        self._widget_core.register_widget(
            "bin_rule", self._combo_rule,
            role=PortRole.INTERNAL, datatype="string", default="auto",
            add_to_layout=False,
        )

        # Bin Count (BIDIRECTIONAL)
        self._spin_count = QSpinBox()
        self._spin_count.setRange(1, 1_000_000)
        self._spin_count.setValue(10)
        self._label_count = QLabel("Count:")
        form.addRow(self._label_count, self._spin_count)
        self._widget_core.register_widget(
            "bin_count", self._spin_count,
            role=PortRole.BIDIRECTIONAL, datatype="int", default=10,
            add_to_layout=False,
        )

        form.addRow(SeparatorLine())

        # Range Override (INTERNAL)
        self._combo_range = QComboBox()
        self._combo_range.addItems(["Data Extents (Auto)", "Custom Range"])
        form.addRow("Range Limit:", self._combo_range)
        self._widget_core.register_widget(
            "use_range", self._combo_range,
            role=PortRole.INTERNAL, datatype="string", default="Data Extents (Auto)",
            add_to_layout=False,
        )

        # Custom Min (BIDIRECTIONAL)
        self._spin_min = QDoubleSpinBox()
        self._spin_min.setRange(-1e12, 1e12)
        self._spin_min.setValue(0.0)
        self._label_min = QLabel("Min:")
        form.addRow(self._label_min, self._spin_min)
        self._widget_core.register_widget(
            "range_min", self._spin_min,
            role=PortRole.BIDIRECTIONAL, datatype="float", default=0.0,
            add_to_layout=False,
        )

        # Custom Max (BIDIRECTIONAL)
        self._spin_max = QDoubleSpinBox()
        self._spin_max.setRange(-1e12, 1e12)
        self._spin_max.setValue(1.0)
        self._label_max = QLabel("Max:")
        form.addRow(self._label_max, self._spin_max)
        self._widget_core.register_widget(
            "range_max", self._spin_max,
            role=PortRole.BIDIRECTIONAL, datatype="float", default=1.0,
            add_to_layout=False,
        )

        form.addRow(SeparatorLine())

        # Footer Status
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

        # 5. Declarative UI: Visibility Bindings (V6 §4)
        self._widget_core.bind_visibility(
            trigger_port="bin_mode",
            mapping={
                "Auto Rule": ["bin_rule", "_label_rule"],
                "Fixed Count": ["bin_count", "_label_count"]
            }
        )
        self._widget_core.bind_visibility(
            trigger_port="use_range",
            mapping={
                "Custom Range": ["range_min", "_label_min", "range_max", "_label_max"]
            }
        )

        # Cross-thread wiring for V6 status updates
        self.status_updated.connect(self._on_status_updated)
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
            return {"counts": _EMPTY, "bin_edges": _EMPTY}

        try:
            A_raw = inputs.get("A")
            if A_raw is None:
                self.status_updated.emit("Waiting for A")
                return {"counts": _EMPTY, "bin_edges": _EMPTY}
            
            # Histograms require 1D arrays; strip NaNs
            A = np.asarray(A_raw).ravel()
            A = A[~np.isnan(A)]
            
            if A.size == 0:
                self.status_updated.emit("Empty or pure NaN array")
                return {"counts": _EMPTY, "bin_edges": _EMPTY}

            mode = str(inputs.get("bin_mode", "Auto Rule"))
            if mode == "Auto Rule":
                rule_str = str(inputs.get("bin_rule", "auto")).split(" ")[0]
                bins = rule_str
            else:
                bins = max(1, int(inputs.get("bin_count", 10)))

            use_range = str(inputs.get("use_range", "Data Extents (Auto)"))
            hist_range = None
            if use_range == "Custom Range":
                rmin = float(inputs.get("range_min", 0.0))
                rmax = float(inputs.get("range_max", 1.0))
                if rmax <= rmin:
                    rmax = rmin + 1e-9
                hist_range = (rmin, rmax)

            counts, edges = np.histogram(A, bins=bins, range=hist_range)

            if self.is_compute_cancelled():
                return {"counts": _EMPTY, "bin_edges": _EMPTY}

            self.status_updated.emit(f"Bins: {counts.size}")
            return {"counts": counts, "bin_edges": edges}

        except Exception as exc:
            self.status_updated.emit(f"Error: {exc}")
            return {"counts": _EMPTY, "bin_edges": _EMPTY}

    def on_evaluate_finished(self) -> None:
        """Main thread completion hook per V6 §8."""
        super().on_evaluate_finished() 
        counts = self._get_cached_value("counts")
        edges = self._get_cached_value("bin_edges")
        if counts is not None and edges is not None:
            self.result_changed.emit({"counts": counts, "bin_edges": edges})

    def cleanup(self) -> None:
        """Teardown hooks per V6 §8."""
        self.cancel_compute()
        try:
            self.status_updated.disconnect(self._on_status_updated)
        except (RuntimeError, TypeError):
            pass
        super().cleanup()


# ══════════════════════════════════════════════════════════════════════════════
# NumpyUniqueNode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class NumpyUniqueNode(ThreadedNode):
    """
    Finds unique elements, their counts, and inverse reconstruction indices.
    Threaded execution per V6 §1.
    """
    
    result_changed = Signal(object)
    status_updated = Signal(str)

    node_class:        ClassVar[str]                 = "NumPy"
    node_subclass:     ClassVar[str]                 = "Distributions"
    node_name:         ClassVar[Optional[str]]       = "Unique / Counts"
    node_description:  ClassVar[Optional[str]]       = "Extracts unique elements/sub-arrays, generating counts and inverse indices"
    node_tags:         ClassVar[Optional[List[str]]] = ["numpy", "unique", "counts", "frequencies", "set"]
    node_icon:         ClassVar[str]                 = "chart-histogram"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Unique / Counts", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        # 1. Add ports per V6 §2
        self.add_input("A", datatype="ndarray")
        self.add_output("values", datatype="ndarray")
        self.add_output("counts", datatype="ndarray")
        self.add_output("inverse_indices", datatype="ndarray")

        # 2. Layout + WidgetCore per V6 §3
        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        # 3. Widgets & Registration per V6 §3 & §5
        self._combo_axis_mode = QComboBox()
        self._combo_axis_mode.addItems(["Flattened Array", "Specific Axis"])
        form.addRow("Mode:", self._combo_axis_mode)
        self._widget_core.register_widget(
            "axis_mode", self._combo_axis_mode,
            role=PortRole.INTERNAL, datatype="string", default="Flattened Array",
            add_to_layout=False,
        )

        self._spin_axis = QSpinBox()
        self._spin_axis.setRange(0, 0)
        self._spin_axis.setValue(0)
        self._label_axis = QLabel("Axis:")
        form.addRow(self._label_axis, self._spin_axis)
        self._widget_core.register_widget(
            "axis", self._spin_axis,
            role=PortRole.INTERNAL, datatype="int", default=0,
            add_to_layout=False,
        )

        form.addRow(SeparatorLine())

        # Footer Status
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

        # 5. Declarative UI: Visibility Binding (V6 §4)
        self._widget_core.bind_visibility(
            trigger_port="axis_mode",
            mapping={
                "Specific Axis": ["axis", "_label_axis"]
            }
        )

        self._current_ndim: int = 1
        
        # Cross-thread wiring for V6 status updates
        self.status_updated.connect(self._on_status_updated)
        self.on_ui_change()

    @Slot(str)
    def _on_status_updated(self, text: str) -> None:
        """V6 §7: Cosmetic UI update via push_display bypass."""
        try:
            self._widget_core.push_display("status", text)
        except RuntimeError:
            pass

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        """Perform `np.unique` safely on background thread per V6 §6."""
        _EMPTY = np.array([], dtype=np.float64)
        
        if self.is_compute_cancelled():
            return {"values": _EMPTY, "counts": _EMPTY, "inverse_indices": _EMPTY, "_sync_ndim": 1}

        try:
            A_raw = inputs.get("A")
            if A_raw is None:
                self.status_updated.emit("Waiting for A")
                return {"values": _EMPTY, "counts": _EMPTY, "inverse_indices": _EMPTY, "_sync_ndim": 1}
            
            A = np.asarray(A_raw)
            actual_ndim = A.ndim

            axis_mode = str(inputs.get("axis_mode", "Flattened Array"))
            axis_val = int(inputs.get("axis", 0))

            # Strictly bind target axis to real dimensionality constraints
            axis = None if axis_mode == "Flattened Array" else min(axis_val, max(0, actual_ndim - 1))

            unique_vals, inv_idx, counts = np.unique(
                A, return_inverse=True, return_counts=True, axis=axis
            )

            if self.is_compute_cancelled():
                return {"values": _EMPTY, "counts": _EMPTY, "inverse_indices": _EMPTY, "_sync_ndim": 1}

            self.status_updated.emit(f"Unique entries: {counts.size}")
            
            return {
                "values": unique_vals, 
                "counts": counts, 
                "inverse_indices": inv_idx,
                "_sync_ndim": actual_ndim
            }

        except Exception as exc:
            self.status_updated.emit(f"Error: {exc}")
            return {"values": _EMPTY, "counts": _EMPTY, "inverse_indices": _EMPTY, "_sync_ndim": 1}

    def on_evaluate_finished(self) -> None:
        """Main thread loop hook per V6 §8."""
        super().on_evaluate_finished() 
        
        # Sync dynamically scaled axis limits
        sync_ndim = self._get_cached_value("_sync_ndim")
        if sync_ndim is not None and sync_ndim != self._current_ndim:
            with self._widget_core.suppress_signals():
                self._spin_axis.setMaximum(max(0, sync_ndim - 1))
            self._current_ndim = sync_ndim

        v = self._get_cached_value("values")
        c = self._get_cached_value("counts")
        i = self._get_cached_value("inverse_indices")
        
        if v is not None:
            self.result_changed.emit({"values": v, "counts": c, "inverse_indices": i})

    def cleanup(self) -> None:
        """Teardown hooks per V6 §8."""
        self.cancel_compute()
        try:
            self.status_updated.disconnect(self._on_status_updated)
        except (RuntimeError, TypeError):
            pass
        super().cleanup()