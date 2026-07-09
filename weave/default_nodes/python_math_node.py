# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis 
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

python_math_node.py
-----------------------------
Binary linear algebra & mathematical operations using Python's built-in `math` module.
V5 Compliant: Thread-safe compute, WidgetCore V5 binding, push_display UI policy.
Element-wise continuous mathematical operations using Python's built-in `math` module.
V5 Compliant: Thread-safe compute, WidgetCore V5 binding, push_display UI policy.
"""
from __future__ import annotations

import math
import operator
from typing import Any, ClassVar, Dict, List, Optional

from PySide6.QtCore import Qt, Signal, Slot
from PySide6.QtWidgets import (
    QComboBox, QDoubleSpinBox, QFormLayout, QLabel, QFrame
)

from weave.basenode import VerticalSizePolicy
from weave.threadednodes import ThreadedNode
from weave.noderegistry import register_node
from weave.widgetcore import WidgetCore, PortRole
from weave.default_widgets.seperator_line import SeparatorLine

# ── Module-level constants ─────────────────────────────────────────────────

# ── Operation Mapping (Python stdlib) ─────────────────────────────────────────

def _safe_div(a: float, b: float) -> float:
    return a / b if b != 0 else float('inf')

def _safe_floordiv(a: float, b: float) -> float:
    return math.floor(a / b) if b != 0 else float('nan')

def _safe_mod(a: float, b: float) -> float:
    return a % b if b != 0 else float('nan')

def _safe_fmod(a: float, b: float) -> float:
    return math.fmod(a, b) if b != 0 else float('nan')

def _safe_pow(a: float, b: float) -> float:
    if a == 0 and b < 0:
        return float('inf')
    return a ** b


_OPS = [
    ("Add (A + B)", operator.add),
    ("Subtract (A - B)", operator.sub),
    ("Multiply (A * B)", operator.mul),
    ("True Divide (A / B)", _safe_div),
    ("Floor Divide (A // B)", _safe_floordiv),
    ("Modulo (A % B)", _safe_mod),
    ("Power (A ** B)", _safe_pow),
    ("Minimum", min),
    ("Maximum", max),
    ("Arctan2 (y=A, x=B)", math.atan2),
    ("Hypot", math.hypot),
    ("Copysign", math.copysign),
    ("Fmod", _safe_fmod),
    ("GCD (int)", lambda a, b: math.gcd(int(a), int(b))),
    ("LCM (int)", lambda a, b: math.lcm(int(a), int(b))),
]

_OPS_U = [
    ("Sin", math.sin), ("Cos", math.cos), ("Tan", math.tan),
    ("Asin", math.asin), ("Acos", math.acos), ("Atan", math.atan),
    ("Sinh", math.sinh), ("Cosh", math.cosh), ("Tanh", math.tanh),
    ("Exp", math.exp), ("Exp2", lambda x: math.exp2(x)),
    ("Log", math.log), ("Log2", math.log2), ("Log10", math.log10),
    ("Sqrt", math.sqrt), ("Abs", abs), ("Ceil", math.ceil),
    ("Floor", math.floor), ("Trunc", math.trunc), ("Round", round),
    ("Factorial", math.factorial),
]

@register_node
class PythonArithmeticNode(ThreadedNode):
    """
    Binary arithmetic node for scalar floats using Python's math module.
    Threaded execution per V5 §1.
    """
    
    # Signals
    result_changed = Signal(object)
    status_updated = Signal(str)

    # ClassVars per V5 §3
    node_class:           ClassVar[str]                 = "Basic"
    node_subclass:        ClassVar[str]                 = "Math"
    node_name:            ClassVar[Optional[str]]       = "Float Arithmetic"
    node_description:     ClassVar[Optional[str]]       = "Element-wise arithmetic on two scalar floats"
    node_tags:            ClassVar[Optional[List[str]]] = ["python", "math", "arithmetic", "float", "scalar"]
    node_icon:            ClassVar[str]                 = "math-symbols"
    vertical_size_policy: ClassVar[VerticalSizePolicy]  = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Float Arithmetic", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)
        
        # 1. Graph ports
        self.add_input("A", datatype="float")
        self.add_input("B", datatype="float")
        self.add_output("result", datatype="float")
        
        # 2. Layout + WidgetCore
        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)
        
        # 3. Widgets & Registration
        # INTERNAL: Operation selector
        self._combo_op = QComboBox()
        for label, _ in _OPS:
            self._combo_op.addItem(label)
        form.addRow("Op:", self._combo_op)
        self._widget_core.register_widget(
            "op", self._combo_op,
            role=PortRole.INTERNAL, datatype="string", default=_OPS[0][0],
            add_to_layout=False,
        )
        
        form.addRow(SeparatorLine())
        
        # BIDIRECTIONAL: Scalar B fallback widget
        self._spin_scalar_b = QDoubleSpinBox()
        self._spin_scalar_b.setRange(-1e12, 1e12)
        self._spin_scalar_b.setValue(1.0)
        self._spin_scalar_b.setDecimals(6)
        self._spin_scalar_b.setMinimumWidth(130)
        form.addRow("Scalar B:", self._spin_scalar_b)
        self._widget_core.register_widget(
            "B", self._spin_scalar_b,
            role=PortRole.BIDIRECTIONAL, datatype="float", default=1.0,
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
        _EMPTY = 0.0
        
        if self.is_compute_cancelled():
            return {"result": _EMPTY}
        
        try:
            a = inputs.get("A")
            b = inputs.get("B")
            
            if a is None or b is None:
                self.status_updated.emit("Waiting for input")
                return {"result": _EMPTY}
            
            op_name = inputs.get("op", _OPS[0][0])
            func = next((f for n, f in _OPS if n == op_name), None)
            
            if not func:
                raise ValueError(f"Unknown operation: {op_name}")
            
            res = func(float(a), float(b))
            
            if self.is_compute_cancelled():
                return {"result": _EMPTY}
            
            self.status_updated.emit(f"Result: {res:.6f}")
            return {"result": res}
            
        except Exception as exc:
            self.status_updated.emit(f"Error: {exc}")
            return {"result": _EMPTY}

    def on_ui_change(self) -> None:
        """V5 §4: Initial structural sync & policy resolution."""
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


@register_node
class PythonUnaryMathNode(ThreadedNode):
    """Unary math node using Python's `math` module. Threaded execution per V5 §1."""
    
    result_changed = Signal(object)
    status_updated = Signal(str)

    node_class:           ClassVar[str]                 = "Basic"
    node_subclass:        ClassVar[str]                 = "Math"
    node_name:            ClassVar[Optional[str]]       = "Float Unary Math"
    node_description:     ClassVar[Optional[str]]       = "Trig, Exp, Log, and rounding operations on scalar floats"
    node_tags:            ClassVar[Optional[List[str]]] = ["python", "math", "unary", "trig", "exp", "log", "scalar"]
    node_icon:            ClassVar[str]                 = "math-cos"
    vertical_size_policy: ClassVar[VerticalSizePolicy]  = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Python Unary Math", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        # 1. Graph ports
        self.add_input("val", datatype="float")
        self.add_output("result", datatype="float")

        # 2. Layout + WidgetCore
        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        # 3. Widgets & Registration
        self._combo_op = QComboBox()
        for label, _ in _OPS_U:
            self._combo_op.addItem(label)
        form.addRow("Op:", self._combo_op)
        self._widget_core.register_widget(
            "op", self._combo_op,
            role=PortRole.INTERNAL, datatype="string", default=_OPS_U[0][0],
            add_to_layout=False,
        )

        # Footer Section
        form.addRow(SeparatorLine())
        self._label_status = QLabel("Waiting for input")
        self._label_status.setEnabled(False)
        self._label_status.setWordWrap(True)
        self._label_status.setMinimumWidth(160)
        form.addRow(self._label_status)
        
        self._widget_core.register_widget(
            "status", self._label_status,
            role=PortRole.DISPLAY, datatype="string", default="Waiting for input",
            add_to_layout=False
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

    # ── Computation ───────────────────────────────────────────────────────────

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        """Strict I/O contract evaluation per V5 §9. Thread-safe, no Qt access."""
        _EMPTY = 0.0

        if self.is_compute_cancelled():
            return {"result": _EMPTY}

        try:
            val = inputs.get("val")
            if val is None:
                self.status_updated.emit("Waiting for input")
                return {"result": _EMPTY}
            
            op_name = inputs.get("op", _OPS_U[0][0])
            func = next((f for n, f in _OPS_U if n == op_name), None)
            if not func:
                raise ValueError(f"Unknown operation: {op_name}")

            res = func(float(val))

            if self.is_compute_cancelled():
                return {"result": _EMPTY}

            self.status_updated.emit(f"Result: {res:.6f}")
            return {"result": res}

        except Exception as exc:
            self.status_updated.emit(f"Error: {exc}")
            return {"result": _EMPTY}

    @Slot(str)
    def _on_status_updated(self, text: str) -> None:
        """Main-thread cosmetic UI update via push_display (bypasses eval fence)."""
        if hasattr(self, '_widget_core'):
            try:
                self._widget_core.push_display("status", text)
            except RuntimeError:
                pass

    def on_ui_change(self) -> None:
        if hasattr(self._widget_core, 'resume_content_notify'):
            self._widget_core.resume_content_notify(True)
        super().on_ui_change()

    def on_evaluate_finished(self) -> None:
        """Main-thread completion hook per V5 §9.6."""
        super().on_evaluate_finished()
        result = self._get_cached_value("result")
        if result is not None:
            self.result_changed.emit(result)

    def cleanup(self) -> None:
        """Teardown hooks per V5 §15. MUST be last."""
        self.cancel_compute()
        try:
            self.status_updated.disconnect(self._on_status_updated)
        except (RuntimeError, TypeError):
            pass
        super().cleanup()
