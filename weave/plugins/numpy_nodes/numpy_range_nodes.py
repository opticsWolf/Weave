# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf
SPDX-License-Identifier: Apache-2.0

numpy_range_nodes.py
-------------------
Updated range generator nodes (1D and 2D).
Aligned with V6 declarative UI contracts, push_display bypass, 
and pinned footer status labels.
"""
from __future__ import annotations

import numpy as np
from typing import Any, ClassVar, Dict, List, Optional, Tuple

from PySide6.QtCore import Signal, Slot
from PySide6.QtWidgets import (
    QComboBox, 
    QDoubleSpinBox, 
    QFormLayout, 
    QLabel, 
    QSpinBox
)

from weave.node.basenode import VerticalSizePolicy
from weave.node.threadednodes import ThreadedNode
from weave.noderegistry import register_node
from weave.widgetcore import WidgetCore, PortRole
from weave.default_widgets.seperator_line import SeparatorLine
from weave.logger import get_logger

log = get_logger("NumpyRangeNodes")

# ── Module-level constants ─────────────────────────────────────────────────

_GEN_MODES: Tuple[Tuple[str, str], ...] = (
    ("Arange", "arange"), 
    ("Linspace", "linspace")
)

_DTYPE_OPTIONS: Tuple[Tuple[str, str], ...] = (
    ("float64", "float64"), 
    ("float32", "float32"),
    ("int64", "int64"), 
    ("int32", "int32"), 
    ("complex128", "complex128"),
)

_RESULT_MODES: Tuple[Tuple[str, str], ...] = (
    ("Meshgrid X", "meshgrid_x"), 
    ("Meshgrid Y", "meshgrid_y"),
    ("Meshgrid Stack", "meshgrid_stack"), 
    ("Outer Product", "outer"),
    ("Column Stack", "column_stack"),
)

# ══════════════════════════════════════════════════════════════════════════════
# NumpyRange1DNode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class NumpyRange1DNode(ThreadedNode):
    """1D numpy array generator (arange or linspace) with V6 declarative UI."""

    array_changed = Signal(object)
    status_updated = Signal(str)

    node_class:           ClassVar[str]                 = "NumPy"
    node_subclass:        ClassVar[str]                 = "Generator"
    node_name:            ClassVar[Optional[str]]       = "Numpy Range 1D"
    node_description:     ClassVar[Optional[str]]       = "Generates 1D numpy arrays using arange or linspace."
    node_tags:            ClassVar[Optional[List[str]]] = ["numpy", "array", "1d", "range"]
    node_icon:            ClassVar[str]                 = "grid-dots"
    vertical_size_policy: ClassVar[VerticalSizePolicy]  = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Numpy Range 1D", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        # 1. Graph ports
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

        # 3. Mode & Dtype (INTERNAL)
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

        form.addRow(SeparatorLine())

        # 4. Parameters (BIDIRECTIONAL)
        self._spin_start = QDoubleSpinBox()
        self._spin_start.setRange(-1e9, 1e9)
        self._spin_start.setValue(0.0)
        form.addRow("Start:", self._spin_start)
        self._widget_core.register_widget(
            "start", self._spin_start,
            role=PortRole.BIDIRECTIONAL, datatype="float", default=0.0,
            add_to_layout=False,
        )

        self._spin_stop = QDoubleSpinBox()
        self._spin_stop.setRange(-1e9, 1e9)
        self._spin_stop.setValue(10.0)
        form.addRow("Stop:", self._spin_stop)
        self._widget_core.register_widget(
            "stop", self._spin_stop,
            role=PortRole.BIDIRECTIONAL, datatype="float", default=10.0,
            add_to_layout=False,
        )

        self._spin_step = QDoubleSpinBox()
        self._spin_step.setRange(1e-9, 1e9)
        self._spin_step.setValue(1.0)
        form.addRow("Step:", self._spin_step)
        self._widget_core.register_widget(
            "step", self._spin_step,
            role=PortRole.BIDIRECTIONAL, datatype="float", default=1.0,
            add_to_layout=False,
        )

        self._spin_num = QSpinBox()
        self._spin_num.setRange(2, 1_000_000)
        self._spin_num.setValue(50)
        form.addRow("Num:", self._spin_num)
        self._widget_core.register_widget(
            "num", self._spin_num,
            role=PortRole.BIDIRECTIONAL, datatype="int", default=50,
            add_to_layout=False,
        )

        # 5. FOOTER SECTION
        self._footer_sep = SeparatorLine()
        self._label_status = QLabel("Idle")
        self._label_status.setEnabled(False)
        self._label_status.setWordWrap(True)
        form.addRow(self._footer_sep)
        form.addRow(self._label_status)
        
        self._widget_core.register_widget(
            "status", self._label_status,
            role=PortRole.DISPLAY, datatype="str", default="Idle",
            add_to_layout=False,
        )

        # 6. Mount & patch
        self.set_content_widget(self._widget_core)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()

        # 7. Declarative UI: Visibility Binding
        self._widget_core.bind_visibility(
            trigger_port="mode",
            mapping={
                "arange": ["step"],
                "linspace": ["num"]
            }
        )

        # 8. Cross-thread UI wiring
        self.status_updated.connect(self._on_status_updated)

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

        shape_str = "×".join(str(d) for d in arr.shape)
        self.status_updated.emit(f"Shape: ({shape_str})\nDtype: {arr.dtype}")

        return {"array": arr}

    @Slot(str)
    def _on_status_updated(self, text: str) -> None:
        self._widget_core.push_display("status", text)

    def on_evaluate_finished(self) -> None:
        super().on_evaluate_finished()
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
    """2D numpy array generator with V6 declarative UI and footer labels."""

    array_changed = Signal(object)
    status_updated = Signal(str)

    node_class:           ClassVar[str]                 = "NumPy"
    node_subclass:        ClassVar[str]                 = "Generator"
    node_name:            ClassVar[Optional[str]]       = "Numpy Range 2D"
    node_description:     ClassVar[Optional[str]]       = "Generates 2D arrays via meshgrid, outer product, or column stack."
    node_tags:            ClassVar[Optional[List[str]]] = ["numpy", "array", "2d", "range"]
    node_icon:            ClassVar[str]                 = "grid-dots"
    vertical_size_policy: ClassVar[VerticalSizePolicy]  = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Numpy Range 2D", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        # 1. Ports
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

        # 3. Settings (INTERNAL)
        self._combo_mode = QComboBox()
        for label, value in _GEN_MODES:
            self._combo_mode.addItem(label, userData=value)
        form.addRow("Mode:", self._combo_mode)
        self._widget_core.register_widget("mode", self._combo_mode, role=PortRole.INTERNAL, default="arange", add_to_layout=False)

        self._combo_result = QComboBox()
        for label, value in _RESULT_MODES:
            self._combo_result.addItem(label, userData=value)
        form.addRow("Result:", self._combo_result)
        self._widget_core.register_widget("result_mode", self._combo_result, role=PortRole.INTERNAL, default="meshgrid_x", add_to_layout=False)

        self._combo_dtype = QComboBox()
        for label, value in _DTYPE_OPTIONS:
            self._combo_dtype.addItem(label, userData=value)
        form.addRow("Dtype:", self._combo_dtype)
        self._widget_core.register_widget("dtype", self._combo_dtype, role=PortRole.INTERNAL, default="float64", add_to_layout=False)

        # 4. Per-axis parameters
        for axis in (0, 1):
            form.addRow(SeparatorLine())
            form.addRow(QLabel(f"<b>Axis {axis}</b>"))

            s_start = QDoubleSpinBox(); s_start.setRange(-1e9, 1e9); s_start.setValue(0.0)
            form.addRow(f"Start {axis}:", s_start)
            self._widget_core.register_widget(f"start_{axis}", s_start, role=PortRole.BIDIRECTIONAL, default=0.0, add_to_layout=False)

            s_stop = QDoubleSpinBox(); s_stop.setRange(-1e9, 1e9); s_stop.setValue(10.0)
            form.addRow(f"Stop {axis}:", s_stop)
            self._widget_core.register_widget(f"stop_{axis}", s_stop, role=PortRole.BIDIRECTIONAL, default=10.0, add_to_layout=False)

            s_step = QDoubleSpinBox(); s_step.setRange(1e-9, 1e9); s_step.setValue(1.0)
            form.addRow(f"Step {axis}:", s_step)
            self._widget_core.register_widget(f"step_{axis}", s_step, role=PortRole.BIDIRECTIONAL, default=1.0, add_to_layout=False)

            s_num = QSpinBox(); s_num.setRange(2, 1_000_000); s_num.setValue(50)
            form.addRow(f"Num {axis}:", s_num)
            self._widget_core.register_widget(f"num_{axis}", s_num, role=PortRole.BIDIRECTIONAL, default=50, add_to_layout=False)

        # 5. FOOTER SECTION
        self._footer_sep = SeparatorLine()
        self._label_status = QLabel("Idle")
        self._label_status.setEnabled(False)
        self._label_status.setWordWrap(True)
        form.addRow(self._footer_sep)
        form.addRow(self._label_status)
        
        self._widget_core.register_widget(
            "status", self._label_status,
            role=PortRole.DISPLAY, datatype="str", default="Idle",
            add_to_layout=False,
        )

        # 6. Mount & patch
        self.set_content_widget(self._widget_core)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()

        # 7. Declarative UI: Visibility Binding (Covers both axes)
        self._widget_core.bind_visibility(
            trigger_port="mode",
            mapping={
                "arange": ["step_0", "step_1"],
                "linspace": ["num_0", "num_1"]
            }
        )

        # 8. Cross-thread UI wiring
        self.status_updated.connect(self._on_status_updated)

    def _build_1d(self, inputs: Dict[str, Any], axis: int, mode: str, dtype: np.dtype) -> np.ndarray:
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
            else:                             arr = np.stack([X, Y])
        elif result_mode == "outer":
            arr = np.outer(a0, a1)
        elif result_mode == "column_stack":
            n = min(len(a0), len(a1))
            arr = np.column_stack([a0[:n], a1[:n]])
        else:
            arr = np.outer(a0, a1)

        shape_str = "×".join(str(d) for d in arr.shape)
        self.status_updated.emit(f"Shape: ({shape_str})\nDtype: {arr.dtype}")

        return {"array": arr}

    @Slot(str)
    def _on_status_updated(self, text: str) -> None:
        self._widget_core.push_display("status", text)

    def on_evaluate_finished(self) -> None:
        super().on_evaluate_finished()
        result = self._get_cached_value("array")
        if result is not None:
            self.array_changed.emit(result)

    def cleanup(self) -> None:
        self.cancel_compute()
        super().cleanup()