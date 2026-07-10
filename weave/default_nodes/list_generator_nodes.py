# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis 
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

list_generator_nodes.py
---------------------------
Range List Generator nodes (Int and Float versions).
"""

import numpy as np
from typing import Any, ClassVar, Dict, List, Optional

from PySide6.QtCore import Signal, Slot
from PySide6.QtWidgets import QDoubleSpinBox, QFormLayout, QSpinBox

from weave.node.basenode import VerticalSizePolicy
from weave.node.threadednodes import ThreadedNode
from weave.noderegistry import register_node
from weave.widgetcore import WidgetCore, PortRole
from weave.logger import get_logger

log = get_logger("AdvancedListGen")


# ══════════════════════════════════════════════════════════════════════════════
# IntRangeListNode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class IntRangeListNode(ThreadedNode):
    """Generates integer lists using Python's built-in range()."""
    
    list_changed = Signal(list)

    # ── Registry metadata ────────────────────────────────────────────
    node_class:        ClassVar[str]                 = "Basic"
    node_subclass:     ClassVar[str]                 = "Generator"
    node_name:         ClassVar[Optional[str]]       = "Int Range List"
    node_description:  ClassVar[Optional[str]]       = "Generates integer lists via range(start, stop, step)"
    node_tags:         ClassVar[Optional[List[str]]] = ["list", "range", "generator", "int", "integer"]
    node_icon:         ClassVar[Optional[str]]       = "list-numbers"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Int Range List", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        # 1. Graph ports
        self.add_input("start", datatype="int")
        self.add_input("stop", datatype="int")
        self.add_input("step", datatype="int")
        self.add_output("list", datatype="list")

        # 2. WidgetCore setup
        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        # 3. Create widgets & register bindings
        spin_start = QSpinBox()
        spin_start.setRange(-999999, 999999)
        spin_start.setSingleStep(1)
        spin_start.setValue(0)

        spin_stop = QSpinBox()
        spin_stop.setRange(-999999, 999999)
        spin_stop.setSingleStep(1)
        spin_stop.setValue(10)

        spin_step = QSpinBox()
        spin_step.setRange(1, 999999)  # Int range usually requires step >= 1
        spin_step.setSingleStep(1)
        spin_step.setValue(1)

        form.addRow("Start:", spin_start)
        form.addRow("Stop:",  spin_stop)
        form.addRow("Step:",  spin_step)

        # V6 FIX: Use PortRole.INPUT to prevent generating accidental Output graph pins
        self._widget_core.register_widget(
            "start", spin_start, role=PortRole.INPUT, datatype="int", default=0, add_to_layout=False
        )
        self._widget_core.register_widget(
            "stop", spin_stop, role=PortRole.INPUT, datatype="int", default=10, add_to_layout=False
        )
        self._widget_core.register_widget(
            "step", spin_step, role=PortRole.INPUT, datatype="int", default=1, add_to_layout=False
        )

        # 4. Mount & patch proxy
        self.set_content_widget(self._widget_core)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()
        if hasattr(self._widget_core, 'refresh_widget_palettes'):
            self._widget_core.refresh_widget_palettes()
            
        # V6 FIX: Complete the initialization cycle
        self.on_ui_change()

    # ── Computation (Worker Thread) ──────────────────────────────────

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        try:
            start = int(inputs.get("start", 0))
            stop  = int(inputs.get("stop", 10))
            step  = int(inputs.get("step", 1))

            if step == 0:
                step = 1

            # Cooperative cancellation check
            if self.is_compute_cancelled():
                return {"list": []}

            # Standard Python range for integers
            result_list = list(range(start, stop, step))
            return {"list": result_list}

        except Exception as e:
            log.error(f"Exception in IntRangeListNode.compute: {e}")
            return {"list": []}

    # ── Main Thread Hooks ────────────────────────────────────────────

    @Slot()
    def on_evaluate_finished(self) -> None:
        """Emit list_changed on the main thread after results are cached."""
        super().on_evaluate_finished()
        result = self._get_cached_value("list")
        if result is not None:
            self.list_changed.emit(result)

    def cleanup(self) -> None:
        """Release resources and break reference cycles safely."""
        self.cancel_compute()
        super().cleanup()  # R15.1: super() MUST be last


# ══════════════════════════════════════════════════════════════════════════════
# FloatRangeListNode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class FloatRangeListNode(ThreadedNode):
    """Generates float lists using NumPy's arange()."""
    
    list_changed = Signal(list)

    # ── Registry metadata ────────────────────────────────────────────
    node_class:        ClassVar[str]                 = "Basic"
    node_subclass:     ClassVar[str]                 = "Generator"
    node_name:         ClassVar[Optional[str]]       = "Float Range List"
    node_description:  ClassVar[Optional[str]]       = "Generates float lists via np.arange(start, stop, step)"
    node_tags:         ClassVar[Optional[List[str]]] = ["list", "range", "generator", "float", "numpy"]
    node_icon:         ClassVar[Optional[str]]       = "list-numbers"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Float Range List", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        # 1. Graph ports
        self.add_input("start", datatype="float")
        self.add_input("stop", datatype="float")
        self.add_input("step", datatype="float")
        self.add_output("list", datatype="list")

        # 2. WidgetCore setup
        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        # 3. Create widgets & register bindings
        spin_start = QDoubleSpinBox()
        spin_start.setRange(-1e9, 1e9)
        spin_start.setDecimals(3)
        spin_start.setSingleStep(1.0)
        spin_start.setValue(0.0)

        spin_stop = QDoubleSpinBox()
        spin_stop.setRange(-1e9, 1e9)
        spin_stop.setDecimals(3)
        spin_stop.setSingleStep(1.0)
        spin_stop.setValue(10.0)

        spin_step = QDoubleSpinBox()
        spin_step.setRange(0.001, 1e9)  # Float step must be > 0
        spin_step.setDecimals(3)
        spin_step.setSingleStep(1.0)
        spin_step.setValue(1.0)

        form.addRow("Start:", spin_start)
        form.addRow("Stop:",  spin_stop)
        form.addRow("Step:",  spin_step)

        # V6 FIX: Use PortRole.INPUT to prevent generating accidental Output graph pins
        self._widget_core.register_widget(
            "start", spin_start, role=PortRole.INPUT, datatype="float", default=0.0, add_to_layout=False
        )
        self._widget_core.register_widget(
            "stop", spin_stop, role=PortRole.INPUT, datatype="float", default=10.0, add_to_layout=False
        )
        self._widget_core.register_widget(
            "step", spin_step, role=PortRole.INPUT, datatype="float", default=1.0, add_to_layout=False
        )

        # 4. Mount & patch proxy
        self.set_content_widget(self._widget_core)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()
        if hasattr(self._widget_core, 'refresh_widget_palettes'):
            self._widget_core.refresh_widget_palettes()
            
        # V6 FIX: Complete the initialization cycle
        self.on_ui_change()

    # ── Computation (Worker Thread) ──────────────────────────────────

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        try:
            start = float(inputs.get("start", 0.0))
            stop  = float(inputs.get("stop", 10.0))
            step  = float(inputs.get("step", 1.0))

            if step == 0.0:
                step = 1.0

            # Cooperative cancellation check
            if self.is_compute_cancelled():
                return {"list": []}

            # NumPy arange for float support
            result_list = np.arange(start, stop, step).tolist()
            return {"list": result_list}

        except Exception as e:
            log.error(f"Exception in FloatRangeListNode.compute: {e}")
            return {"list": []}

    # ── Main Thread Hooks ────────────────────────────────────────────

    @Slot()
    def on_evaluate_finished(self) -> None:
        """Emit list_changed on the main thread after results are cached."""
        super().on_evaluate_finished()
        result = self._get_cached_value("list")
        if result is not None:
            self.list_changed.emit(result)

    def cleanup(self) -> None:
        """Release resources and break reference cycles safely."""
        self.cancel_compute()
        super().cleanup()  # R15.1: super() MUST be last