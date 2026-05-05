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
Adheres to Weave Framework Custom Node V2 Rules.
"""

from typing import Any, ClassVar, Dict, List, Optional
import numpy as np

from PySide6.QtCore import Signal
from PySide6.QtWidgets import (
    QComboBox,
    QDoubleSpinBox,
    QFormLayout,
    QFrame,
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
    """Computes the histogram of a dataset with dynamic rule/count bindings."""
    
    result_changed = Signal(object) # Emits dict: {"counts": ..., "bin_edges": ...}

    node_class:        ClassVar[str]                 = "NumPy"
    node_subclass:     ClassVar[str]                 = "Distributions"
    node_name:         ClassVar[Optional[str]]       = "Histogram"
    node_description:  ClassVar[Optional[str]]       = "Computes data distributions, returning counts and bin edges"
    node_tags:         ClassVar[Optional[List[str]]] = ["numpy", "histogram", "bins", "distribution", "frequencies"]
    node_icon:         ClassVar[Optional[str]]       = "chart-histogram"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Histogram", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        self.add_input("A", datatype="ndarray")
        
        self.add_output("counts", datatype="ndarray")
        self.add_output("bin_edges", datatype="ndarray")

        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        # ── Binning Mode ──
        self._combo_mode = QComboBox()
        self._combo_mode.addItems(["Auto Rule", "Fixed Count"])
        form.addRow("Bin Mode:", self._combo_mode)
        self._widget_core.register_widget(
            "bin_mode", self._combo_mode,
            role=PortRole.INTERNAL, datatype="string", default="Auto Rule",
            add_to_layout=False,
        )

        # Bin Rule (Visible if mode == Auto Rule)
        self._combo_rule = QComboBox()
        self._combo_rule.addItems(_BIN_RULES)
        self._label_rule = QLabel("Rule:")
        form.addRow(self._label_rule, self._combo_rule)
        self._widget_core.register_widget(
            "bin_rule", self._combo_rule,
            role=PortRole.INTERNAL, datatype="string", default="auto",
            add_to_layout=False,
        )

        # Bin Count (Visible if mode == Fixed Count)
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

        form.addRow(_make_separator())

        # ── Range Override ──
        self._combo_range = QComboBox()
        self._combo_range.addItems(["Data Extents (Auto)", "Custom Range"])
        form.addRow("Range Limit:", self._combo_range)
        self._widget_core.register_widget(
            "use_range", self._combo_range,
            role=PortRole.INTERNAL, datatype="string", default="Data Extents (Auto)",
            add_to_layout=False,
        )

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

        form.addRow(_make_separator())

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

        self.set_content_widget(self._widget_core)

        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()

        self._pending_status: Optional[str] = None
        self.on_ui_change()  # Initial structural sync

    def on_ui_change(self) -> None:
        """Sync parameter visibility based on selected modes (R7.2)."""
        mode = self._widget_core.get_port_value("bin_mode")
        use_range = self._widget_core.get_port_value("use_range")

        is_rule = (mode == "Auto Rule")
        self._label_rule.setVisible(is_rule)
        self._combo_rule.setVisible(is_rule)
        self._label_count.setVisible(not is_rule)
        self._spin_count.setVisible(not is_rule)

        is_custom = (use_range == "Custom Range")
        self._label_min.setVisible(is_custom)
        self._spin_min.setVisible(is_custom)
        self._label_max.setVisible(is_custom)
        self._spin_max.setVisible(is_custom)

        if hasattr(self._widget_core, 'resume_content_notify'):
            self._widget_core.resume_content_notify(True)

        super().on_ui_change()

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        """Strict I/O contract evaluation (R9). Runs safely off the UI thread."""
        _EMPTY = np.array([], dtype=np.float64)

        if self.is_compute_cancelled():
            return {"counts": _EMPTY, "bin_edges": _EMPTY}

        try:
            A_raw = inputs.get("A")
            if A_raw is None:
                self._pending_status = "Waiting for A"
                return {"counts": _EMPTY, "bin_edges": _EMPTY}
            
            # Histograms require 1D arrays; also strip NaNs which break np.histogram
            A = np.asarray(A_raw).ravel()
            A = A[~np.isnan(A)]
            
            if A.size == 0:
                self._pending_status = "Array is empty or purely NaNs"
                return {"counts": _EMPTY, "bin_edges": _EMPTY}

            mode = inputs.get("bin_mode", "Auto Rule")
            if mode == "Auto Rule":
                # Split at space to extract just the rule key (e.g., "fd" from "fd (Freedman-Diaconis)")
                rule_str = inputs.get("bin_rule", "auto").split(" ")[0]
                bins = rule_str
            else:
                bins = max(1, int(inputs.get("bin_count", 10)))

            use_range = inputs.get("use_range", "Data Extents (Auto)")
            hist_range = None
            if use_range == "Custom Range":
                rmin = float(inputs.get("range_min", 0.0))
                rmax = float(inputs.get("range_max", 1.0))
                if rmax <= rmin:
                    rmax = rmin + 1e-9  # Prevent collapse
                hist_range = (rmin, rmax)

            counts, edges = np.histogram(A, bins=bins, range=hist_range)

            if self.is_compute_cancelled():
                return {"counts": _EMPTY, "bin_edges": _EMPTY}

            self._pending_status = f"Generated {counts.size} bins"
            return {"counts": counts, "bin_edges": edges}

        except Exception as exc:
            self._pending_status = f"error: {exc}"
            return {"counts": _EMPTY, "bin_edges": _EMPTY}

    def on_evaluate_finished(self) -> None:
        """Main thread completion hook (R9.6)."""
        super().on_evaluate_finished() 
        
        if self._pending_status is not None:
            # R8.4: Use WidgetCore mirror dispatch instead of direct setText
            self._widget_core.apply_port_value("status", self._pending_status)
            self._pending_status = None

        counts = self._get_cached_value("counts")
        edges = self._get_cached_value("bin_edges")
        if counts is not None and edges is not None:
            self.result_changed.emit({"counts": counts, "bin_edges": edges})

    def cleanup(self) -> None:
        self._pending_status = None
        if hasattr(self, 'cancel_compute'):
            self.cancel_compute()
        super().cleanup()


# ══════════════════════════════════════════════════════════════════════════════
# NumpyUniqueNode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class NumpyUniqueNode(ThreadedNode):
    """Finds unique elements, their counts, and inverse reconstruction indices."""
    
    result_changed = Signal(object)

    node_class:        ClassVar[str]                 = "NumPy"
    node_subclass:     ClassVar[str]                 = "Distributions"
    node_name:         ClassVar[Optional[str]]       = "Unique / Counts"
    node_description:  ClassVar[Optional[str]]       = "Extracts unique elements/sub-arrays, generating counts and inverse indices"
    node_tags:         ClassVar[Optional[List[str]]] = ["numpy", "unique", "counts", "frequencies", "set"]
    node_icon:         ClassVar[Optional[str]]       = "chart-histogram"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Unique / Counts", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        self.add_input("A", datatype="ndarray")
        
        self.add_output("values", datatype="ndarray")
        self.add_output("counts", datatype="ndarray")
        self.add_output("inverse_indices", datatype="ndarray")

        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        self._combo_axis_mode = QComboBox()
        self._combo_axis_mode.addItems(["Flattened Array", "Specific Axis"])
        form.addRow("Mode:", self._combo_axis_mode)
        self._widget_core.register_widget(
            "axis_mode", self._combo_axis_mode,
            role=PortRole.INTERNAL, datatype="string", default="Flattened Array",
            add_to_layout=False,
        )

        # Dynamic Axis selector bounds tracking exactly like Advanced Statistics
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

        form.addRow(_make_separator())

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

        self.set_content_widget(self._widget_core)

        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()

        self._current_ndim: int = 1
        self._pending_status: Optional[str] = None
        self.on_ui_change()

    def on_ui_change(self) -> None:
        """Toggle axis spinbox visibility."""
        mode = self._widget_core.get_port_value("axis_mode")
        is_axis = (mode == "Specific Axis")
        
        self._label_axis.setVisible(is_axis)
        self._spin_axis.setVisible(is_axis)

        if hasattr(self._widget_core, 'resume_content_notify'):
            self._widget_core.resume_content_notify(True)

        super().on_ui_change()

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        """Perform `np.unique` safely on background thread (R9)."""
        _EMPTY = np.array([], dtype=np.float64)
        
        if self.is_compute_cancelled():
            return {"values": _EMPTY, "counts": _EMPTY, "inverse_indices": _EMPTY, "_sync_ndim": 1}

        try:
            A_raw = inputs.get("A")
            if A_raw is None:
                self._pending_status = "Waiting for A"
                return {"values": _EMPTY, "counts": _EMPTY, "inverse_indices": _EMPTY, "_sync_ndim": 1}
            
            A = np.asarray(A_raw)
            actual_ndim = A.ndim

            axis_mode = inputs.get("axis_mode", "Flattened Array")
            axis_val = int(inputs.get("axis", 0))

            # Strictly bind target axis to real dimensionality constraints
            axis = None if axis_mode == "Flattened Array" else min(axis_val, max(0, actual_ndim - 1))

            unique_vals, inv_idx, counts = np.unique(
                A, return_inverse=True, return_counts=True, axis=axis
            )

            if self.is_compute_cancelled():
                return {"values": _EMPTY, "counts": _EMPTY, "inverse_indices": _EMPTY, "_sync_ndim": 1}

            self._pending_status = f"Found {counts.size} unique entries"
            
            return {
                "values": unique_vals, 
                "counts": counts, 
                "inverse_indices": inv_idx,
                "_sync_ndim": actual_ndim
            }

        except Exception as exc:
            self._pending_status = f"error: {exc}"
            return {"values": _EMPTY, "counts": _EMPTY, "inverse_indices": _EMPTY, "_sync_ndim": 1}

    def on_evaluate_finished(self) -> None:
        """Main thread hook. Sync dynamically scaled limits (R9.6)."""
        super().on_evaluate_finished() 
        
        # Read the real array dimensions to bound the axis spinbox
        sync_ndim = self._get_cached_value("_sync_ndim")
        if sync_ndim is not None and sync_ndim != self._current_ndim:
            with self._widget_core.suppress_signals():
                self._spin_axis.setMaximum(max(0, sync_ndim - 1))
            self._current_ndim = sync_ndim

        if self._pending_status is not None:
            # R8.4: Use WidgetCore mirror dispatch instead of direct setText
            self._widget_core.apply_port_value("status", self._pending_status)
            self._pending_status = None

        v = self._get_cached_value("values")
        c = self._get_cached_value("counts")
        i = self._get_cached_value("inverse_indices")
        
        if v is not None:
            self.result_changed.emit({"values": v, "counts": c, "inverse_indices": i})

    def cleanup(self) -> None:
        self._pending_status = None
        if hasattr(self, 'cancel_compute'):
            self.cancel_compute()
        super().cleanup()
