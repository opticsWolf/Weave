# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

python_math.py
--------------
Scalar float arithmetic and unary math using Python's built-in ``math``
module.

Declarative nodes (``docs/DECLARATIVE_NODES.md``): this module imports
no Qt.  The canvas renders the controls; the same definitions run
headless via ``weave.spec.headless``.
"""
from __future__ import annotations

import math
import operator
from typing import Any, ClassVar, Dict, List, Optional

from weave.engine.enums import VerticalSizePolicy
from weave.registry import register_node
from weave.spec import (ComputeContext, Choice, Display, Execution, Float,
                        Input, NodeDef, Output, Separator)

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
class PythonArithmeticNode(NodeDef):
    """Binary arithmetic on two scalar floats (threaded)."""

    node_class:           ClassVar[str]                 = "Basic"
    node_subclass:        ClassVar[str]                 = "Math"
    node_name:            ClassVar[Optional[str]]       = "Float Arithmetic"
    node_description:     ClassVar[Optional[str]]       = "Element-wise arithmetic on two scalar floats"
    node_tags:            ClassVar[Optional[List[str]]] = ["python", "math", "arithmetic", "float", "scalar"]
    node_icon:            ClassVar[str]                 = "math-symbols"
    vertical_size_policy: ClassVar[VerticalSizePolicy]  = VerticalSizePolicy.FIT

    execution = Execution.THREADED
    rust_kernel = "weave.math.arithmetic"
    inputs = (Input("A", "float"), Input("B", "float"))
    outputs = (Output("result", "float"),)
    controls = (
        Choice("op", "Op", options=[label for label, _ in _OPS]),
        Separator(),
        # Backs input B while it is unconnected.
        Float("B", "Scalar B", default=1.0, minimum=-1e12, maximum=1e12, decimals=6),
        Separator(),
        Display("status", default="Waiting for input"),
    )

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        _EMPTY = 0.0
        if ctx.is_cancelled():
            return {"result": _EMPTY}
        try:
            a = inputs.get("A")
            b = inputs.get("B")
            if a is None or b is None:
                ctx.display("status", "Waiting for input")
                return {"result": _EMPTY}

            op_name = inputs.get("op", _OPS[0][0])
            func = next((f for n, f in _OPS if n == op_name), None)
            if not func:
                raise ValueError(f"Unknown operation: {op_name}")

            res = func(float(a), float(b))
            if ctx.is_cancelled():
                return {"result": _EMPTY}

            ctx.display("status", f"Result: {res:.6f}")
            return {"result": res}
        except Exception as exc:
            ctx.display("status", f"Error: {exc}")
            return {"result": _EMPTY}


@register_node
class PythonUnaryMathNode(NodeDef):
    """Unary math on a scalar float (threaded)."""

    node_class:           ClassVar[str]                 = "Basic"
    node_subclass:        ClassVar[str]                 = "Math"
    node_name:            ClassVar[Optional[str]]       = "Float Unary Math"
    node_title:           ClassVar[Optional[str]]       = "Python Unary Math"
    node_description:     ClassVar[Optional[str]]       = "Trig, Exp, Log, and rounding operations on scalar floats"
    node_tags:            ClassVar[Optional[List[str]]] = ["python", "math", "unary", "trig", "exp", "log", "scalar"]
    node_icon:            ClassVar[str]                 = "math-cos"
    vertical_size_policy: ClassVar[VerticalSizePolicy]  = VerticalSizePolicy.FIT

    execution = Execution.THREADED
    rust_kernel = "weave.math.unary"
    inputs = (Input("val", "float"),)
    outputs = (Output("result", "float"),)
    controls = (
        Choice("op", "Op", options=[label for label, _ in _OPS_U]),
        Separator(),
        Display("status", default="Waiting for input"),
    )

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        _EMPTY = 0.0
        if ctx.is_cancelled():
            return {"result": _EMPTY}
        try:
            val = inputs.get("val")
            if val is None:
                ctx.display("status", "Waiting for input")
                return {"result": _EMPTY}

            op_name = inputs.get("op", _OPS_U[0][0])
            func = next((f for n, f in _OPS_U if n == op_name), None)
            if not func:
                raise ValueError(f"Unknown operation: {op_name}")

            res = func(float(val))
            if ctx.is_cancelled():
                return {"result": _EMPTY}

            ctx.display("status", f"Result: {res:.6f}")
            return {"result": res}
        except Exception as exc:
            ctx.display("status", f"Error: {exc}")
            return {"result": _EMPTY}
