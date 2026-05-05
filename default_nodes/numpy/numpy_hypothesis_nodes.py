# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis 
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

numpy_hypothesis_nodes.py
-------------------------
Category 5: Hypothesis Testing & Advanced Stats for NumPy arrays.
Nodes to evaluate statistical significance using scipy.stats.
Adheres to Weave Framework Custom Node V2 Rules.
"""

from typing import Any, ClassVar, Dict, List, Optional, Tuple
import numpy as np

try:
    import scipy.stats as stats
    HAS_SCIPY = True
except ImportError:
    HAS_SCIPY = False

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
# NumpyTTestNode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class NumpyTTestNode(ThreadedNode):
    """Evaluates 1-Sample and 2-Sample T-Tests returning statistics and p-values."""
    
    result_changed = Signal(object)

    node_class:        ClassVar[str]                 = "NumPy"
    node_subclass:     ClassVar[str]                 = "Hypothesis Testing"
    node_name:         ClassVar[Optional[str]]       = "T-Test"
    node_description:  ClassVar[Optional[str]]       = "1-Sample, Independent 2-Sample, and Paired T-Tests"
    node_tags:         ClassVar[Optional[List[str]]] = ["numpy", "scipy", "t-test", "statistics", "p-value", "significance"]
    node_icon:         ClassVar[Optional[str]]       = "a-b"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(self, title: str = "T-Test", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        self.add_input("A", datatype="ndarray")
        self.add_input("B", datatype="ndarray")
        self.inputs[-1]._auto_disable = True # B is optional depending on test type

        self.add_output("statistic", datatype="ndarray")
        self.add_output("p_value", datatype="ndarray")

        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        self._combo_op = QComboBox()
        self._combo_op.addItems([
            "1-Sample T-Test", 
            "Independent 2-Sample T-Test", 
            "Paired (Related) 2-Sample T-Test"
        ])
        form.addRow("Test Type:", self._combo_op)
        self._widget_core.register_widget(
            "op", self._combo_op,
            role=PortRole.INTERNAL, datatype="string", default="Independent 2-Sample T-Test",
            add_to_layout=False,
        )

        form.addRow(_make_separator())

        # Specific to 1-Sample T-Test
        self._spin_popmean = QDoubleSpinBox()
        self._spin_popmean.setRange(-1e12, 1e12)
        self._spin_popmean.setValue(0.0)
        self._label_popmean = QLabel("Pop. Mean:")
        form.addRow(self._label_popmean, self._spin_popmean)
        self._widget_core.register_widget(
            "popmean", self._spin_popmean,
            role=PortRole.BIDIRECTIONAL, datatype="float", default=0.0,
            add_to_layout=False,
        )

        # Specific to Independent 2-Sample
        self._combo_equal_var = QComboBox()
        self._combo_equal_var.addItems(["True (Standard t-test)", "False (Welch's t-test)"])
        self._label_equal_var = QLabel("Equal Var:")
        form.addRow(self._label_equal_var, self._combo_equal_var)
        self._widget_core.register_widget(
            "equal_var", self._combo_equal_var,
            role=PortRole.INTERNAL, datatype="string", default="True (Standard t-test)",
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

        self._current_shape: Tuple[int, ...] = ()
        self._pending_status: Optional[str] = None

        if not HAS_SCIPY:
            self._label_status.setText("WARNING: scipy is missing. Node disabled.")

        self.on_ui_change()

    def on_ui_change(self) -> None:
        """Sync parameter visibility based on test type and dynamically clamp axis constraints (R7.2)."""
        op = self._widget_core.get_port_value("op")
        
        is_1samp = ("1-Sample" in op)
        is_ind = ("Independent" in op)

        self._label_popmean.setVisible(is_1samp)
        self._spin_popmean.setVisible(is_1samp)

        self._label_equal_var.setVisible(is_ind)
        self._combo_equal_var.setVisible(is_ind)

        if self._current_shape:
            actual_ndim = len(self._current_shape)
            with self._widget_core.suppress_signals():
                self._spin_axis.setMaximum(max(0, actual_ndim - 1))

        if hasattr(self._widget_core, 'resume_content_notify'):
            self._widget_core.resume_content_notify(True)

        super().on_ui_change()

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        """Runs the Scipy tests securely inside the threaded context (R9)."""
        _EMPTY = np.array([], dtype=np.float64)

        if self.is_compute_cancelled() or not HAS_SCIPY:
            return {"statistic": _EMPTY, "p_value": _EMPTY, "_sync_shape": ()}

        try:
            A_raw = inputs.get("A")
            B_raw = inputs.get("B")

            if A_raw is None:
                self._pending_status = "Waiting for Array A"
                return {"statistic": _EMPTY, "p_value": _EMPTY, "_sync_shape": ()}

            A = np.asarray(A_raw)
            shape = A.shape
            axis_val = int(inputs.get("axis", -1))
            axis = None if axis_val == -1 else min(axis_val, max(0, A.ndim - 1))
            
            op = inputs.get("op", "Independent 2-Sample T-Test")

            if "1-Sample" in op:
                popmean = float(inputs.get("popmean", 0.0))
                res = stats.ttest_1samp(A, popmean, axis=axis, nan_policy='omit')
            else:
                if B_raw is None:
                    self._pending_status = "Waiting for Array B (required for 2-Sample)"
                    return {"statistic": _EMPTY, "p_value": _EMPTY, "_sync_shape": shape}
                
                B = np.asarray(B_raw)
                
                if "Independent" in op:
                    eq_var = "True" in inputs.get("equal_var", "True")
                    res = stats.ttest_ind(A, B, axis=axis, equal_var=eq_var, nan_policy='omit')
                else: # Paired / Related
                    res = stats.ttest_rel(A, B, axis=axis, nan_policy='omit')

            if self.is_compute_cancelled():
                return {"statistic": _EMPTY, "p_value": _EMPTY, "_sync_shape": shape}

            # Scipy returns specific test result objects, extract raw properties
            stat = np.asarray(getattr(res, 'statistic', res[0]))
            pval = np.asarray(getattr(res, 'pvalue', res[1]))

            shape_str = "×".join(str(d) for d in stat.shape) or "scalar"
            self._pending_status = f"Output shape: ({shape_str})\nTest Complete"

            return {"statistic": stat, "p_value": pval, "_sync_shape": shape}

        except Exception as exc:
            self._pending_status = f"error: {exc}"
            return {"statistic": _EMPTY, "p_value": _EMPTY, "_sync_shape": ()}

    def on_evaluate_finished(self) -> None:
        """Main thread hook to reconcile axis bounds and push outputs (R9.6)."""
        super().on_evaluate_finished() 
        
        sync_shape = self._get_cached_value("_sync_shape")
        if sync_shape is not None and sync_shape != self._current_shape:
            self._current_shape = sync_shape
            self.on_ui_change() 

        if self._pending_status is not None:
            # R8.4: Use WidgetCore mirror dispatch instead of direct setText
            self._widget_core.apply_port_value("status", self._pending_status)
            self._pending_status = None

        stat = self._get_cached_value("statistic")
        pval = self._get_cached_value("p_value")
        if stat is not None and pval is not None:
            self.result_changed.emit({"statistic": stat, "p_value": pval})

    def cleanup(self) -> None:
        self._pending_status = None
        if hasattr(self, 'cancel_compute'):
            self.cancel_compute()
        super().cleanup()


# ══════════════════════════════════════════════════════════════════════════════
# NumpyNormalityTestNode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class NumpyNormalityTestNode(ThreadedNode):
    """Evaluates whether an array sample comes from a normal distribution."""
    
    result_changed = Signal(object)

    node_class:        ClassVar[str]                 = "NumPy"
    node_subclass:     ClassVar[str]                 = "Hypothesis Testing"
    node_name:         ClassVar[Optional[str]]       = "Normality Test"
    node_description:  ClassVar[Optional[str]]       = "Shapiro-Wilk and D'Agostino's K-squared normality tests"
    node_tags:         ClassVar[Optional[List[str]]] = ["numpy", "scipy", "normality", "shapiro", "d'agostino"]
    node_icon:         ClassVar[Optional[str]]       = "a-b"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Normality Test", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        self.add_input("A", datatype="ndarray")
        self.add_output("statistic", datatype="ndarray")
        self.add_output("p_value", datatype="ndarray")

        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        self._combo_op = QComboBox()
        self._combo_op.addItems(["Shapiro-Wilk", "D'Agostino's K-squared"])
        form.addRow("Test:", self._combo_op)
        self._widget_core.register_widget(
            "op", self._combo_op,
            role=PortRole.INTERNAL, datatype="string", default="Shapiro-Wilk",
            add_to_layout=False,
        )

        form.addRow(_make_separator())

        self._spin_axis = QSpinBox()
        self._spin_axis.setRange(-1, 0)
        self._spin_axis.setSpecialValueText("None (Flat)")
        self._spin_axis.setValue(-1)
        self._label_axis = QLabel("Axis:")
        form.addRow(self._label_axis, self._spin_axis)
        self._widget_core.register_widget(
            "axis", self._spin_axis,
            role=PortRole.INTERNAL, datatype="int", default=-1,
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

        self._current_shape: Tuple[int, ...] = ()
        self._pending_status: Optional[str] = None

        if not HAS_SCIPY:
            self._label_status.setText("WARNING: scipy is missing. Node disabled.")

        self.on_ui_change()

    def on_ui_change(self) -> None:
        """Shapiro only evaluates on flat 1D arrays; toggle axis visibility dynamically (R7.2)."""
        op = self._widget_core.get_port_value("op")
        
        is_dagostino = ("D'Agostino" in op)
        self._label_axis.setVisible(is_dagostino)
        self._spin_axis.setVisible(is_dagostino)

        if self._current_shape and is_dagostino:
            actual_ndim = len(self._current_shape)
            with self._widget_core.suppress_signals():
                self._spin_axis.setMaximum(max(0, actual_ndim - 1))

        if hasattr(self._widget_core, 'resume_content_notify'):
            self._widget_core.resume_content_notify(True)

        super().on_ui_change()

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        _EMPTY = np.array([], dtype=np.float64)

        if self.is_compute_cancelled() or not HAS_SCIPY:
            return {"statistic": _EMPTY, "p_value": _EMPTY, "_sync_shape": ()}

        try:
            A_raw = inputs.get("A")
            if A_raw is None:
                self._pending_status = "Waiting for A"
                return {"statistic": _EMPTY, "p_value": _EMPTY, "_sync_shape": ()}

            A = np.asarray(A_raw)
            shape = A.shape
            op = inputs.get("op", "Shapiro-Wilk")

            if "Shapiro" in op:
                # Shapiro requires flattened sequences containing >= 3 entries
                flat_A = A.ravel()
                if flat_A.size < 3:
                    self._pending_status = "Shapiro-Wilk requires at least 3 elements"
                    return {"statistic": _EMPTY, "p_value": _EMPTY, "_sync_shape": shape}
                
                res = stats.shapiro(flat_A)
            
            else: # D'Agostino
                axis_val = int(inputs.get("axis", -1))
                axis = None if axis_val == -1 else min(axis_val, max(0, A.ndim - 1))
                
                # Check data constraints (needs 8+ observations along target axis)
                obs_count = A.size if axis is None else A.shape[axis]
                if obs_count < 8:
                    self._pending_status = f"D'Agostino requires >=8 obs along target axis (Found {obs_count})"
                    return {"statistic": _EMPTY, "p_value": _EMPTY, "_sync_shape": shape}

                res = stats.normaltest(A, axis=axis, nan_policy='omit')

            if self.is_compute_cancelled():
                return {"statistic": _EMPTY, "p_value": _EMPTY, "_sync_shape": shape}

            stat = np.asarray(getattr(res, 'statistic', res[0]))
            pval = np.asarray(getattr(res, 'pvalue', res[1]))

            shape_str = "×".join(str(d) for d in stat.shape) or "scalar"
            self._pending_status = f"Output shape: ({shape_str})\nTest Complete"

            return {"statistic": stat, "p_value": pval, "_sync_shape": shape}

        except Exception as exc:
            self._pending_status = f"error: {exc}"
            return {"statistic": _EMPTY, "p_value": _EMPTY, "_sync_shape": ()}

    def on_evaluate_finished(self) -> None:
        super().on_evaluate_finished() 
        
        sync_shape = self._get_cached_value("_sync_shape")
        if sync_shape is not None and sync_shape != self._current_shape:
            self._current_shape = sync_shape
            self.on_ui_change() 

        if self._pending_status is not None:
            # R8.4: Use WidgetCore mirror dispatch instead of direct setText
            self._widget_core.apply_port_value("status", self._pending_status)
            self._pending_status = None

        stat = self._get_cached_value("statistic")
        pval = self._get_cached_value("p_value")
        if stat is not None and pval is not None:
            self.result_changed.emit({"statistic": stat, "p_value": pval})

    def cleanup(self) -> None:
        self._pending_status = None
        if hasattr(self, 'cancel_compute'):
            self.cancel_compute()
        super().cleanup()


# ══════════════════════════════════════════════════════════════════════════════
# NumpyANOVANode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class NumpyANOVANode(ThreadedNode):
    """1-Way Analysis of Variance (ANOVA) comparing means across multiple groups."""
    
    result_changed = Signal(object)

    node_class:        ClassVar[str]                 = "NumPy"
    node_subclass:     ClassVar[str]                 = "Hypothesis Testing"
    node_name:         ClassVar[Optional[str]]       = "One-Way ANOVA"
    node_description:  ClassVar[Optional[str]]       = "Analyzes variance across up to 4 groups"
    node_tags:         ClassVar[Optional[List[str]]] = ["numpy", "scipy", "anova", "variance", "f-test"]
    node_icon:         ClassVar[Optional[str]]       = "a-b"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(self, title: str = "One-Way ANOVA", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        self.add_input("Group A", datatype="ndarray")
        self.add_input("Group B", datatype="ndarray")
        self.add_input("Group C", datatype="ndarray")
        self.add_input("Group D", datatype="ndarray")
        
        # Only Group A is explicitly strictly required at all times.
        self.inputs[1]._auto_disable = True
        self.inputs[2]._auto_disable = True
        self.inputs[3]._auto_disable = True

        self.add_output("statistic", datatype="ndarray")
        self.add_output("p_value", datatype="ndarray")

        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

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

        self._current_shape: Tuple[int, ...] = ()
        self._pending_status: Optional[str] = None

        if not HAS_SCIPY:
            self._label_status.setText("WARNING: scipy is missing. Node disabled.")

        self.on_ui_change()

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

        if self.is_compute_cancelled() or not HAS_SCIPY:
            return {"statistic": _EMPTY, "p_value": _EMPTY, "_sync_shape": ()}

        try:
            arrays = []
            for group in ["Group A", "Group B", "Group C", "Group D"]:
                arr = inputs.get(group)
                if arr is not None:
                    arrays.append(np.asarray(arr))
            
            if len(arrays) < 2:
                self._pending_status = f"ANOVA requires at least 2 groups (Connected: {len(arrays)})"
                return {"statistic": _EMPTY, "p_value": _EMPTY, "_sync_shape": ()}

            shape = arrays[0].shape
            axis_val = int(inputs.get("axis", -1))
            axis = 0 if axis_val == -1 else min(axis_val, max(0, arrays[0].ndim - 1))
            
            if axis_val == -1:
                arrays = [a.ravel() for a in arrays]

            # f_oneway expands positional arguments containing the array sequence
            res = stats.f_oneway(*arrays, axis=axis)

            if self.is_compute_cancelled():
                return {"statistic": _EMPTY, "p_value": _EMPTY, "_sync_shape": shape}

            stat = np.asarray(getattr(res, 'statistic', res[0]))
            pval = np.asarray(getattr(res, 'pvalue', res[1]))

            shape_str = "×".join(str(d) for d in stat.shape) or "scalar"
            self._pending_status = f"Output shape: ({shape_str})\nAnalyzed {len(arrays)} groups"

            return {"statistic": stat, "p_value": pval, "_sync_shape": shape}

        except Exception as exc:
            self._pending_status = f"error: {exc}"
            return {"statistic": _EMPTY, "p_value": _EMPTY, "_sync_shape": ()}

    def on_evaluate_finished(self) -> None:
        super().on_evaluate_finished() 
        
        sync_shape = self._get_cached_value("_sync_shape")
        if sync_shape is not None and sync_shape != self._current_shape:
            self._current_shape = sync_shape
            self.on_ui_change() 

        if self._pending_status is not None:
            # R8.4: Use WidgetCore mirror dispatch instead of direct setText
            self._widget_core.apply_port_value("status", self._pending_status)
            self._pending_status = None

        stat = self._get_cached_value("statistic")
        pval = self._get_cached_value("p_value")
        if stat is not None and pval is not None:
            self.result_changed.emit({"statistic": stat, "p_value": pval})

    def cleanup(self) -> None:
        self._pending_status = None
        if hasattr(self, 'cancel_compute'):
            self.cancel_compute()
        super().cleanup()
