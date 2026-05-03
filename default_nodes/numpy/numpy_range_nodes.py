# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0
"""

from __future__ import annotations

import numpy as np
from typing import Any, ClassVar, Dict, List, Optional, Tuple

from PySide6.QtCore import Signal
from PySide6.QtWidgets import QComboBox, QDoubleSpinBox, QFormLayout, QFrame, QLabel, QSpinBox

from weave.basenode import VerticalSizePolicy
from weave.threadednodes import ThreadedNode
from weave.noderegistry import register_node
from weave.widgetcore import WidgetCore, PortRole

from weave.logger import get_logger

log = get_logger("NumpyRangeNodes")

# ══════════════════════════════════════════════════════════════════════════════
# Constants & Helpers
# ══════════════════════════════════════════════════════════════════════════════

_GEN_MODES: Tuple[Tuple[str, str], ...] = (("Arange", "arange"), ("Linspace", "linspace"))
_DTYPE_OPTIONS: Tuple[Tuple[str, str], ...] = (
    ("float64", "float64"), ("float32", "float32"),
    ("int64", "int64"), ("int32", "int32"), ("complex128", "complex128"),
)
_RESULT_MODES: Tuple[Tuple[str, str], ...] = (
    ("Meshgrid X", "meshgrid_x"), ("Meshgrid Y", "meshgrid_y"),
    ("Meshgrid Stack", "meshgrid_stack"), ("Outer Product", "outer"),
    ("Column Stack", "column_stack"),
)


def _make_separator() -> QFrame:
    sep = QFrame()
    sep.setFrameShape(QFrame.Shape.HLine)
    sep.setFrameShadow(QFrame.Shadow.Sunken)
    return sep


def _make_float_spin(default: float) -> QDoubleSpinBox:
    spin = QDoubleSpinBox()
    spin.setRange(-1e9, 1e9)
    spin.setValue(float(default))
    return spin


def _make_step_spin(default: float) -> QDoubleSpinBox:
    spin = QDoubleSpinBox()
    spin.setRange(1e-9, 1e9)
    spin.setValue(float(default))
    return spin


def _make_int_spin(default: int) -> QSpinBox:
    spin = QSpinBox()
    spin.setRange(2, 1_000_000)
    spin.setValue(int(default))
    return spin


# ══════════════════════════════════════════════════════════════════════════════
# NumpyRange1DNode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class NumpyRange1DNode(ThreadedNode):
    """1D numpy array generator (arange or linspace)."""

    array_changed = Signal(object)

    node_class:           ClassVar[str]                 = "Numpy"
    node_subclass:        ClassVar[str]                 = "Generator"
    node_name:            ClassVar[Optional[str]]       = "Numpy Range 1D"
    node_description:     ClassVar[Optional[str]]       = "Generates 1D numpy arrays using arange or linspace."
    node_tags:            ClassVar[Optional[List[str]]] = ["numpy", "array", "1d", "range"]
    node_icon:            ClassVar[str]                 = "grid-dots"
    vertical_size_policy: ClassVar[VerticalSizePolicy]  = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Numpy Range 1D", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        # 1. Ports
        self.add_input("start", datatype="float")
        self.add_input("stop",  datatype="float")
        self.add_input("step",  datatype="float")
        self.add_input("num",   datatype="int")
        self.add_output("array", datatype="ndarray")

        # 2. Layout + WidgetCore
        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        # 3. Mode & Dtype (INTERNAL — no graph ports)
        self._combo_mode = QComboBox()
        for label, value in _GEN_MODES:
            self._combo_mode.addItem(label, userData=value)
        form.addRow("Mode:", self._combo_mode)
        self._widget_core.register_widget(
            "mode", self._combo_mode,
            role=PortRole.INTERNAL, datatype="str", default="arange",
            add_to_layout=False,
        )

        self._combo_dtype = QComboBox()
        for label, value in _DTYPE_OPTIONS:
            self._combo_dtype.addItem(label, userData=value)
        form.addRow("Dtype:", self._combo_dtype)
        self._widget_core.register_widget(
            "dtype", self._combo_dtype,
            role=PortRole.INTERNAL, datatype="str", default="float64",
            add_to_layout=False,
        )

        form.addRow(_make_separator())

        # 4. Numeric parameters (BIDIRECTIONAL — graph ports + widget defaults)
        self._spin_start = _make_float_spin(0.0)
        form.addRow("Start:", self._spin_start)
        self._widget_core.register_widget(
            "start", self._spin_start,
            role=PortRole.BIDIRECTIONAL, datatype="float", default=0.0,
            add_to_layout=False,
        )

        self._spin_stop = _make_float_spin(10.0)
        form.addRow("Stop:", self._spin_stop)
        self._widget_core.register_widget(
            "stop", self._spin_stop,
            role=PortRole.BIDIRECTIONAL, datatype="float", default=10.0,
            add_to_layout=False,
        )

        self._spin_step = _make_step_spin(1.0)
        self._label_step = QLabel("Step:")
        form.addRow(self._label_step, self._spin_step)
        self._widget_core.register_widget(
            "step", self._spin_step,
            role=PortRole.BIDIRECTIONAL, datatype="float", default=1.0,
            add_to_layout=False,
        )

        self._spin_num = _make_int_spin(50)
        self._label_num = QLabel("Num:")
        form.addRow(self._label_num, self._spin_num)
        self._widget_core.register_widget(
            "num", self._spin_num,
            role=PortRole.BIDIRECTIONAL, datatype="int", default=50,
            add_to_layout=False,
        )

        # 5. Mount & patch
        self.set_content_widget(self._widget_core)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()
        if hasattr(self._widget_core, 'refresh_widget_palettes'):
            self._widget_core.refresh_widget_palettes()

        # Initial UI sync (visibility for the default "arange" mode)
        self.on_ui_change()

    # ── Structural sync (R7.2) ────────────────────────────────────────────────

    def on_ui_change(self) -> None:
        """Sync mode-driven visibility, then propagate eval.

        Invoked automatically by WidgetCore on every user edit and on
        programmatic restores (Undo/Redo, deserialization). Idempotent —
        safe to run on every value change.
        """
        is_arange = self._widget_core.get_port_value("mode") == "arange"

        self._label_step.setVisible(is_arange)
        self._spin_step.setVisible(is_arange)
        self._label_num.setVisible(not is_arange)
        self._spin_num.setVisible(not is_arange)

        if hasattr(self._widget_core, 'resume_content_notify'):
            self._widget_core.resume_content_notify(True)

        super().on_ui_change()

    # ── Compute ───────────────────────────────────────────────────────────────

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        if self.is_compute_cancelled():
            return {"array": np.empty(0)}

        mode = inputs.get("mode", "arange")
        dtype = np.dtype(inputs.get("dtype", "float64"))
        start = float(inputs.get("start", 0.0))
        stop  = float(inputs.get("stop", 10.0))

        if mode == "arange":
            step = float(inputs.get("step", 1.0)) or 1.0
            arr = np.arange(start, stop, step, dtype=dtype)
        else:
            num = max(2, int(inputs.get("num", 50)))
            arr = np.linspace(start, stop, num, dtype=dtype)

        return {"array": arr}

    def on_evaluate_finished(self) -> None:
        super().on_evaluate_finished()  # MUST be first (R9.6)
        result = self._get_cached_value("array")
        if result is not None:
            self.array_changed.emit(result)

    def cleanup(self) -> None:
        self.cancel_compute()
        super().cleanup()


# ══════════════════════════════════════════════════════════════════════════════
# NumpyRange2DNode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class NumpyRange2DNode(ThreadedNode):
    """2D numpy array generator (meshgrid / outer / column_stack of two 1D ranges)."""

    array_changed = Signal(object)

    node_class:           ClassVar[str]                 = "Numpy"
    node_subclass:        ClassVar[str]                 = "Generator"
    node_name:            ClassVar[Optional[str]]       = "Numpy Range 2D"
    node_description:     ClassVar[Optional[str]]       = "Generates 2D numpy arrays via meshgrid, outer product, or column stack."
    node_tags:            ClassVar[Optional[List[str]]] = ["numpy", "array", "2d", "range"]
    node_icon:            ClassVar[str]                 = "grid-dots"
    vertical_size_policy: ClassVar[VerticalSizePolicy]  = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Numpy Range 2D", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        # 1. Ports — two axes worth of inputs, plus shared output
        for axis in (0, 1):
            self.add_input(f"start_{axis}", datatype="float")
            self.add_input(f"stop_{axis}",  datatype="float")
            self.add_input(f"step_{axis}",  datatype="float")
            self.add_input(f"num_{axis}",   datatype="int")
        self.add_output("array", datatype="ndarray")

        # 2. Layout + WidgetCore
        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        # 3. Mode / Result / Dtype (INTERNAL)
        self._combo_mode = QComboBox()
        for label, value in _GEN_MODES:
            self._combo_mode.addItem(label, userData=value)
        form.addRow("Mode:", self._combo_mode)
        self._widget_core.register_widget(
            "mode", self._combo_mode,
            role=PortRole.INTERNAL, datatype="str", default="arange",
            add_to_layout=False,
        )

        self._combo_result = QComboBox()
        for label, value in _RESULT_MODES:
            self._combo_result.addItem(label, userData=value)
        form.addRow("Result:", self._combo_result)
        self._widget_core.register_widget(
            "result_mode", self._combo_result,
            role=PortRole.INTERNAL, datatype="str", default="meshgrid_x",
            add_to_layout=False,
        )

        self._combo_dtype = QComboBox()
        for label, value in _DTYPE_OPTIONS:
            self._combo_dtype.addItem(label, userData=value)
        form.addRow("Dtype:", self._combo_dtype)
        self._widget_core.register_widget(
            "dtype", self._combo_dtype,
            role=PortRole.INTERNAL, datatype="str", default="float64",
            add_to_layout=False,
        )

        # 4. Per-axis BIDIRECTIONAL parameters
        # Per-axis labels stored in a tuple-of-dicts so on_ui_change can iterate.
        self._axis_widgets: List[Dict[str, Any]] = []

        for axis in (0, 1):
            form.addRow(_make_separator())
            form.addRow(QLabel(f"── Axis {axis} ──"))

            spin_start = _make_float_spin(0.0)
            form.addRow(f"Start {axis}:", spin_start)
            self._widget_core.register_widget(
                f"start_{axis}", spin_start,
                role=PortRole.BIDIRECTIONAL, datatype="float", default=0.0,
                add_to_layout=False,
            )

            spin_stop = _make_float_spin(10.0)
            form.addRow(f"Stop {axis}:", spin_stop)
            self._widget_core.register_widget(
                f"stop_{axis}", spin_stop,
                role=PortRole.BIDIRECTIONAL, datatype="float", default=10.0,
                add_to_layout=False,
            )

            spin_step = _make_step_spin(1.0)
            label_step = QLabel(f"Step {axis}:")
            form.addRow(label_step, spin_step)
            self._widget_core.register_widget(
                f"step_{axis}", spin_step,
                role=PortRole.BIDIRECTIONAL, datatype="float", default=1.0,
                add_to_layout=False,
            )

            spin_num = _make_int_spin(50)
            label_num = QLabel(f"Num {axis}:")
            form.addRow(label_num, spin_num)
            self._widget_core.register_widget(
                f"num_{axis}", spin_num,
                role=PortRole.BIDIRECTIONAL, datatype="int", default=50,
                add_to_layout=False,
            )

            self._axis_widgets.append({
                "spin_start": spin_start, "spin_stop": spin_stop,
                "spin_step":  spin_step,  "spin_num":  spin_num,
                "label_step": label_step, "label_num": label_num,
            })

        # 5. Mount & patch
        self.set_content_widget(self._widget_core)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()
        if hasattr(self._widget_core, 'refresh_widget_palettes'):
            self._widget_core.refresh_widget_palettes()

        # Initial UI sync
        self.on_ui_change()

    # ── Structural sync (R7.2) ────────────────────────────────────────────────

    def on_ui_change(self) -> None:
        """Sync mode-driven step/num visibility for both axes, then propagate eval."""
        is_arange = self._widget_core.get_port_value("mode") == "arange"

        for axis in self._axis_widgets:
            axis["label_step"].setVisible(is_arange)
            axis["spin_step"].setVisible(is_arange)
            axis["label_num"].setVisible(not is_arange)
            axis["spin_num"].setVisible(not is_arange)

        if hasattr(self._widget_core, 'resume_content_notify'):
            self._widget_core.resume_content_notify(True)

        super().on_ui_change()

    # ── Compute ───────────────────────────────────────────────────────────────

    def _build_1d(
        self, inputs: Dict[str, Any], axis: int, mode: str, dtype: "np.dtype"
    ) -> np.ndarray:
        sfx = f"_{axis}"
        start = float(inputs.get(f"start{sfx}", 0.0))
        stop  = float(inputs.get(f"stop{sfx}", 10.0))

        if mode == "arange":
            step = float(inputs.get(f"step{sfx}", 1.0)) or 1.0
            return np.arange(start, stop, step, dtype=dtype)
        num = max(2, int(inputs.get(f"num{sfx}", 50)))
        return np.linspace(start, stop, num, dtype=dtype)

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        if self.is_compute_cancelled():
            return {"array": np.empty(0)}

        dtype       = np.dtype(inputs.get("dtype", "float64"))
        mode        = inputs.get("mode", "arange")
        result_mode = inputs.get("result_mode", "meshgrid_x")

        a0 = self._build_1d(inputs, 0, mode, dtype)
        a1 = self._build_1d(inputs, 1, mode, dtype)

        if result_mode in ("meshgrid_x", "meshgrid_y", "meshgrid_stack"):
            X, Y = np.meshgrid(a0, a1, indexing="ij")
            if   result_mode == "meshgrid_x": arr = X
            elif result_mode == "meshgrid_y": arr = Y
            else:                              arr = np.stack([X, Y])
        elif result_mode == "outer":
            arr = np.outer(a0, a1)
        elif result_mode == "column_stack":
            n = min(len(a0), len(a1))
            arr = np.column_stack([a0[:n], a1[:n]])
        else:
            arr = np.outer(a0, a1)

        return {"array": arr}

    def on_evaluate_finished(self) -> None:
        super().on_evaluate_finished()  # MUST be first (R9.6)
        result = self._get_cached_value("array")
        if result is not None:
            self.array_changed.emit(result)

    def cleanup(self) -> None:
        self.cancel_compute()
        super().cleanup()
