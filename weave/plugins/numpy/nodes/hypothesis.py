# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

numpy_hypothesis_nodes.py
-------------------------
Category 5: Hypothesis Testing & Advanced Stats for NumPy arrays.
Nodes to evaluate statistical significance using scipy.stats.
Adheres to Weave Framework Custom Node V6 Rules.
"""

from __future__ import annotations

from typing import Any, ClassVar, Dict, List, Optional, Tuple
import numpy as np

try:
    import scipy.stats as stats
    HAS_SCIPY = True
except ImportError:
    HAS_SCIPY = False

from PySide6.QtCore import Signal, Slot
from PySide6.QtWidgets import (
    QComboBox,
    QDoubleSpinBox,
    QFormLayout,
    QLabel,
    QSpinBox,
)

from weave.node.base import VerticalSizePolicy
from weave.node.threaded import ThreadedNode
from weave.registry import register_node
from weave.widgetcore import WidgetCore, PortRole
from weave.widgets.separator_line import SeparatorLine


# ══════════════════════════════════════════════════════════════════════════════
# NumpyTTestNode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class NumpyTTestNode(ThreadedNode):
    """
    Evaluates 1-Sample and 2-Sample T-Tests returning statistics and p-values.
    Threaded execution per V6 §1.
    """

    result_changed = Signal(object)
    status_updated = Signal(str)

    node_class:        ClassVar[str]                 = "NumPy"
    node_subclass:     ClassVar[str]                 = "Hypothesis Testing"
    node_name:         ClassVar[Optional[str]]       = "T-Test"
    node_description:  ClassVar[Optional[str]]       = "1-Sample, Independent 2-Sample, and Paired T-Tests"
    node_tags:         ClassVar[Optional[List[str]]] = ["numpy", "scipy", "t-test", "statistics", "p-value", "significance"]
    node_icon:         ClassVar[str]                 = "a-b"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(self, title: str = "T-Test", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        # 1. Add ports per V6 §2
        self.add_input("A", datatype="ndarray")
        self.add_input("B", datatype="ndarray")
        self.add_output("statistic", datatype="ndarray")
        self.add_output("p_value", datatype="ndarray")

        # 2. Layout + WidgetCore per V6 §3
        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        # 3. Widgets & Registration per V6 §3 & §5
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

        form.addRow(SeparatorLine())

        # Specific to 1-Sample (BIDIRECTIONAL)
        self._spin_popmean = QDoubleSpinBox()
        self._spin_popmean.setRange(-1e9, 1e9)
        self._spin_popmean.setValue(0.0)
        self._label_popmean = QLabel("Pop. Mean:")
        form.addRow(self._label_popmean, self._spin_popmean)
        self._widget_core.register_widget(
            "popmean", self._spin_popmean,
            role=PortRole.BIDIRECTIONAL, datatype="float", default=0.0,
            add_to_layout=False,
        )

        # Specific to Independent 2-Sample (INTERNAL)
        self._combo_equal_var = QComboBox()
        self._combo_equal_var.addItems(["True (Standard t-test)", "False (Welch's t-test)"])
        self._label_equal_var = QLabel("Equal Var:")
        form.addRow(self._label_equal_var, self._combo_equal_var)
        self._widget_core.register_widget(
            "equal_var", self._combo_equal_var,
            role=PortRole.INTERNAL, datatype="string", default="True (Standard t-test)",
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

        form.addRow(SeparatorLine())

        # Footer Status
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

        # 4. Mount per V6 §3
        self.set_content_widget(self._widget_core)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()

        # 5. Declarative UI: Visibility Bindings (V6 §4)
        self._widget_core.bind_visibility(
            trigger_port="op",
            mapping={
                "1-Sample T-Test": ["popmean", "_label_popmean"],
                "Independent 2-Sample T-Test": ["equal_var", "_label_equal_var"]
            }
        )

        self._current_shape: Tuple[int, ...] = ()

        # Cross-thread wiring for V6 status updates
        self.status_updated.connect(self._on_status_updated)

        if not HAS_SCIPY:
            self.status_updated.emit("Error: scipy missing")

        self.on_ui_change()

    @Slot(str)
    def _on_status_updated(self, text: str) -> None:
        """V6 §7: Cosmetic UI update via push_display bypass."""
        try:
            self._widget_core.push_display("status", text)
        except RuntimeError:
            pass

    def on_ui_change(self) -> None:
        """Sync parameter visibility and clamping."""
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

        if self.is_compute_cancelled() or not HAS_SCIPY:
            return {"statistic": _EMPTY, "p_value": _EMPTY, "_sync_shape": ()}

        try:
            A_raw = inputs.get("A")
            B_raw = inputs.get("B")

            if A_raw is None:
                self.status_updated.emit("Waiting for A")
                return {"statistic": _EMPTY, "p_value": _EMPTY, "_sync_shape": ()}

            A = np.asarray(A_raw)
            shape = A.shape
            axis_val = int(inputs.get("axis", -1))
            axis = None if axis_val == -1 else min(axis_val, max(0, A.ndim - 1))

            op = str(inputs.get("op", "Independent 2-Sample T-Test"))

            if "1-Sample" in op:
                popmean = float(inputs.get("popmean", 0.0))
                res = stats.ttest_1samp(A, popmean, axis=axis, nan_policy='omit')
            else:
                if B_raw is None:
                    self.status_updated.emit("Waiting for B")
                    return {"statistic": _EMPTY, "p_value": _EMPTY, "_sync_shape": shape}

                B = np.asarray(B_raw)
                if "Independent" in op:
                    eq_var = "True" in str(inputs.get("equal_var", "True"))
                    res = stats.ttest_ind(A, B, axis=axis, equal_var=eq_var, nan_policy='omit')
                else: # Paired / Related
                    res = stats.ttest_rel(A, B, axis=axis, nan_policy='omit')

            if self.is_compute_cancelled():
                return {"statistic": _EMPTY, "p_value": _EMPTY, "_sync_shape": shape}

            stat = np.asarray(getattr(res, 'statistic', res[0]))
            pval = np.asarray(getattr(res, 'pvalue', res[1]))

            shape_str = "×".join(str(d) for d in stat.shape) or "scalar"
            self.status_updated.emit(f"Shape: ({shape_str})\nTest Complete")

            return {"statistic": stat, "p_value": pval, "_sync_shape": shape}

        except Exception as exc:
            self.status_updated.emit(f"Error: {exc}")
            return {"statistic": _EMPTY, "p_value": _EMPTY, "_sync_shape": ()}

    def on_evaluate_finished(self) -> None:
        """Main thread loop hook per V6 §8."""
        super().on_evaluate_finished()

        sync_shape = self._get_cached_value("_sync_shape")
        if sync_shape is not None and sync_shape != self._current_shape:
            self._current_shape = sync_shape
            self.on_ui_change()

        stat = self._get_cached_value("statistic")
        pval = self._get_cached_value("p_value")
        if stat is not None and pval is not None:
            self.result_changed.emit({"statistic": stat, "p_value": pval})

    def cleanup(self) -> None:
        """Teardown hooks per V6 §8."""
        self.cancel_compute()
        try:
            self.status_updated.disconnect(self._on_status_updated)
        except (RuntimeError, TypeError):
            pass
        super().cleanup()


# ══════════════════════════════════════════════════════════════════════════════
# NumpyNormalityTestNode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class NumpyNormalityTestNode(ThreadedNode):
    """Evaluates whether an array sample comes from a normal distribution. Adheres to V6 rules."""

    result_changed = Signal(object)
    status_updated = Signal(str)

    node_class:        ClassVar[str]                 = "NumPy"
    node_subclass:     ClassVar[str]                 = "Hypothesis Testing"
    node_name:         ClassVar[Optional[str]]       = "Normality Test"
    node_description:  ClassVar[Optional[str]]       = "Shapiro-Wilk and D'Agostino's K-squared normality tests"
    node_tags:         ClassVar[Optional[List[str]]] = ["numpy", "scipy", "normality", "shapiro", "d'agostino"]
    node_icon:         ClassVar[str]                 = "a-b"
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

        form.addRow(SeparatorLine())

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

        form.addRow(SeparatorLine())

        # Footer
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

        self.set_content_widget(self._widget_core)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()

        # Declarative visibility: Shapiro only supports flattened/1D
        self._widget_core.bind_visibility(
            trigger_port="op",
            mapping={
                "D'Agostino's K-squared": ["axis", "_label_axis"]
            }
        )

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

        if self.is_compute_cancelled() or not HAS_SCIPY:
            return {"statistic": _EMPTY, "p_value": _EMPTY, "_sync_shape": ()}

        try:
            A_raw = inputs.get("A")
            if A_raw is None:
                self.status_updated.emit("Waiting for A")
                return {"statistic": _EMPTY, "p_value": _EMPTY, "_sync_shape": ()}

            A = np.asarray(A_raw)
            shape = A.shape
            op = str(inputs.get("op", "Shapiro-Wilk"))

            if "Shapiro" in op:
                flat_A = A.ravel()
                if flat_A.size < 3:
                    self.status_updated.emit("Shapiro requires >=3 elements")
                    return {"statistic": _EMPTY, "p_value": _EMPTY, "_sync_shape": shape}
                res = stats.shapiro(flat_A)
            else:
                axis_val = int(inputs.get("axis", -1))
                axis = None if axis_val == -1 else min(axis_val, max(0, A.ndim - 1))
                obs_count = A.size if axis is None else A.shape[axis]
                if obs_count < 8:
                    self.status_updated.emit(f"D'Agostino requires >=8 obs (Found {obs_count})")
                    return {"statistic": _EMPTY, "p_value": _EMPTY, "_sync_shape": shape}
                res = stats.normaltest(A, axis=axis, nan_policy='omit')

            if self.is_compute_cancelled():
                return {"statistic": _EMPTY, "p_value": _EMPTY, "_sync_shape": shape}

            stat = np.asarray(getattr(res, 'statistic', res[0]))
            pval = np.asarray(getattr(res, 'pvalue', res[1]))
            self.status_updated.emit(f"P-Value: {pval.item() if pval.size==1 else 'Array'}")

            return {"statistic": stat, "p_value": pval, "_sync_shape": shape}

        except Exception as exc:
            self.status_updated.emit(f"Error: {exc}")
            return {"statistic": _EMPTY, "p_value": _EMPTY, "_sync_shape": ()}

    def on_evaluate_finished(self) -> None:
        super().on_evaluate_finished()
        sync_shape = self._get_cached_value("_sync_shape")
        if sync_shape is not None and sync_shape != self._current_shape:
            self._current_shape = sync_shape
            self.on_ui_change()

        stat = self._get_cached_value("statistic")
        pval = self._get_cached_value("p_value")
        if stat is not None and pval is not None:
            self.result_changed.emit({"statistic": stat, "p_value": pval})

    def cleanup(self) -> None:
        self.cancel_compute()
        try:
            self.status_updated.disconnect(self._on_status_updated)
        except (RuntimeError, TypeError):
            pass
        super().cleanup()


# ══════════════════════════════════════════════════════════════════════════════
# NumpyANOVANode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class NumpyANOVANode(ThreadedNode):
    """1-Way Analysis of Variance (ANOVA) comparing means across multiple groups. Adheres to V6 rules."""

    result_changed = Signal(object)
    status_updated = Signal(str)

    node_class:        ClassVar[str]                 = "NumPy"
    node_subclass:     ClassVar[str]                 = "Hypothesis Testing"
    node_name:         ClassVar[Optional[str]]       = "One-Way ANOVA"
    node_description:  ClassVar[Optional[str]]       = "Analyzes variance across up to 4 groups"
    node_tags:         ClassVar[Optional[List[str]]] = ["numpy", "scipy", "anova", "variance", "f-test"]
    node_icon:         ClassVar[str]                 = "a-b"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT
    # api 2: the inputs are "A".."D" (were "Group A".."Group D", which a
    # squeezed node elided to four identical "Group…" labels).
    node_version: ClassVar[int] = 2
    node_state_api: ClassVar[int] = 2

    @staticmethod
    def migrate_state(state: Dict[str, Any], from_version: int) -> Dict[str, Any]:
        """api 1 → 2: "Group A".."Group D" are renamed "A".."D".

        The ports are rebuilt from the saved list, so it is renamed here.
        Connections are saved by port name outside the node's state and
        are not migrated: a wire into a "Group" port is dropped, and the
        load report names it.
        """
        for port in state.get("inputs") or ():
            name = port.get("name") if isinstance(port, dict) else None
            if isinstance(name, str) and name.startswith("Group "):
                port["name"] = name[len("Group "):]
        return state

    def __init__(self, title: str = "One-Way ANOVA", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        self.add_input("A", datatype="ndarray")
        self.add_input("B", datatype="ndarray")
        self.add_input("C", datatype="ndarray")
        self.add_input("D", datatype="ndarray")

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

        form.addRow(SeparatorLine())

        # Footer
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

        if self.is_compute_cancelled() or not HAS_SCIPY:
            return {"statistic": _EMPTY, "p_value": _EMPTY, "_sync_shape": ()}

        try:
            arrays = []
            for group in ["A", "B", "C", "D"]:
                arr = inputs.get(group)
                if arr is not None:
                    arrays.append(np.asarray(arr))

            if len(arrays) < 2:
                self.status_updated.emit(f"Need >=2 groups (Found {len(arrays)})")
                return {"statistic": _EMPTY, "p_value": _EMPTY, "_sync_shape": ()}

            shape = arrays[0].shape
            axis_val = int(inputs.get("axis", -1))
            axis = 0 if axis_val == -1 else min(axis_val, max(0, arrays[0].ndim - 1))

            if axis_val == -1:
                arrays = [a.ravel() for a in arrays]

            res = stats.f_oneway(*arrays, axis=axis)

            if self.is_compute_cancelled():
                return {"statistic": _EMPTY, "p_value": _EMPTY, "_sync_shape": shape}

            stat = np.asarray(getattr(res, 'statistic', res[0]))
            pval = np.asarray(getattr(res, 'pvalue', res[1]))
            self.status_updated.emit(f"Analyzed {len(arrays)} groups")

            return {"statistic": stat, "p_value": pval, "_sync_shape": shape}

        except Exception as exc:
            self.status_updated.emit(f"Error: {exc}")
            return {"statistic": _EMPTY, "p_value": _EMPTY, "_sync_shape": ()}

    def on_evaluate_finished(self) -> None:
        super().on_evaluate_finished()
        sync_shape = self._get_cached_value("_sync_shape")
        if sync_shape is not None and sync_shape != self._current_shape:
            self._current_shape = sync_shape
            self.on_ui_change()

        stat = self._get_cached_value("statistic")
        pval = self._get_cached_value("p_value")
        if stat is not None and pval is not None:
            self.result_changed.emit({"statistic": stat, "p_value": pval})

    def cleanup(self) -> None:
        self.cancel_compute()
        try:
            self.status_updated.disconnect(self._on_status_updated)
        except (RuntimeError, TypeError):
            pass
        super().cleanup()
