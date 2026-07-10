# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis 
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

python_float_to_int_node.py
---------------------------
Converts a float input to an integer using a user-selected method.
Adheres to Weave Framework Custom Node V5 Rules.
"""
from __future__ import annotations

import math
from typing import Any, ClassVar, Dict, List, Optional

from PySide6.QtCore import Signal, Slot
from PySide6.QtWidgets import QComboBox, QFormLayout, QLabel

from weave.node.basenode import VerticalSizePolicy
from weave.node.threadednodes import ThreadedNode
from weave.noderegistry import register_node
from weave.widgetcore import WidgetCore, PortRole
from weave.default_widgets.seperator_line import SeparatorLine

# ── Conversion Methods ────────────────────────────────────────────────────────

_CONVERSION_METHODS = [
    ("Floor (⌊x⌋)", math.floor),
    ("Ceil (⌈x⌉)", math.ceil),
    ("Round (nearest)", round),
    ("Truncate (→0)", math.trunc),
]


# ── Node Definition ───────────────────────────────────────────────────────────

@register_node
class FloatToIntConverterNode(ThreadedNode):
    """
    Converts a float to an integer using a specified method.
    Threaded execution per V5 §1.
    """
    
    result_changed = Signal(object)
    status_updated = Signal(str)

    node_class:           ClassVar[str]                 = "Basic"
    node_subclass:        ClassVar[str]                 = "Convert"
    node_name:            ClassVar[Optional[str]]       = "Float to Int"
    node_description:     ClassVar[Optional[str]]       = "Converts a float to an integer using a specified rounding/truncation method"
    node_tags:            ClassVar[Optional[List[str]]] = ["python", "convert", "float", "int", "math", "round"]
    node_icon:            ClassVar[str]                 = "number-123"
    vertical_size_policy: ClassVar[VerticalSizePolicy]  = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Float to Int", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)
        
        # 1. Graph ports
        self.add_input("val", datatype="float")
        self.add_output("result", datatype="int")
        
        # 2. Layout + WidgetCore
        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)
        
        # 3. Widgets & Registration
        # INTERNAL: Conversion method selector
        self._combo_method = QComboBox()
        for label, _ in _CONVERSION_METHODS:
            self._combo_method.addItem(label)
        form.addRow("Method:", self._combo_method)
        self._widget_core.register_widget(
            "method", self._combo_method,
            role=PortRole.INTERNAL, datatype="string", default=_CONVERSION_METHODS[0][0],
            add_to_layout=False,
        )
        
        form.addRow(SeparatorLine())
        
        # DISPLAY: Status label (cosmetic, transient)
        self._label_status = QLabel("Waiting for input")
        self._label_status.setEnabled(False)
        self._label_status.setWordWrap(True)
        self._label_status.setMinimumWidth(160)
        form.addRow(self._label_status)
        
        self._widget_core.register_widget(
            "status", self._label_status,
            role=PortRole.DISPLAY, datatype="string", default="Waiting for input",
            add_to_layout=False,
        )
        
        # 4. Mount & Patch
        self.set_content_widget(self._widget_core)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()
        if hasattr(self._widget_core, 'refresh_widget_palettes'):
            self._widget_core.refresh_widget_palettes()
            
        # 5. Cross-thread UI wiring
        self.status_updated.connect(self._on_status_updated)
        self.on_ui_change()  # Initial structural sync

    @Slot(str)
    def _on_status_updated(self, text: str) -> None:
        """V5 §7: Cosmetic UI update via push_display. Bypasses eval fence & syncs dock mirrors."""
        if hasattr(self, '_widget_core'):
            try:
                self._widget_core.push_display("status", text)
            except RuntimeError:
                pass

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        """Strict I/O contract evaluation per V5 §6. Thread-safe, no Qt access."""
        _EMPTY = 0

        if self.is_compute_cancelled():
            return {"result": _EMPTY}

        try:
            val = inputs.get("val")
            if val is None:
                self.status_updated.emit("Waiting for input")
                return {"result": _EMPTY}
            
            method_name = inputs.get("method", _CONVERSION_METHODS[0][0])
            func = next((f for n, f in _CONVERSION_METHODS if n == method_name), None)
            if not func:
                raise ValueError(f"Unknown method: {method_name}")
            
            # Safe float conversion
            val_f = float(val)
            
            # Execute conversion
            res = func(val_f)
            
            if self.is_compute_cancelled():
                return {"result": _EMPTY}
            
            # Validate finite result before casting to int
            if not math.isfinite(res):
                raise ValueError("Result is not finite (inf/nan)")
            
            res_int = int(res)
            self.status_updated.emit(f"Converted: {res_int}")
            return {"result": res_int}
            
        except Exception as exc:
            self.status_updated.emit(f"Error: {exc}")
            return {"result": _EMPTY}

    def on_ui_change(self) -> None:
        """V5 §4: Structural sync & policy resolution."""
        if hasattr(self._widget_core, 'resume_content_notify'):
            self._widget_core.resume_content_notify(True)
        super().on_ui_change()

    def on_evaluate_finished(self) -> None:
        """V5 §8: Main-thread completion hook. super() MUST be called first."""
        super().on_evaluate_finished()
        result = self._get_cached_value("result")
        if result is not None:
            self.result_changed.emit(result)

    def cleanup(self) -> None:
        """V5 §15: Teardown hooks. super().cleanup() MUST be last."""
        self.cancel_compute()
        try:
            self.status_updated.disconnect(self._on_status_updated)
        except (RuntimeError, TypeError):
            pass
        super().cleanup()
