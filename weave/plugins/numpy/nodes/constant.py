# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

numpy_constant_nodes.py
-----------------------
Two lightweight source nodes that emit a single ``float`` scalar constant
selected from a dropdown. No input ports; one output port.
Adheres to Weave Framework Custom Node V6 Rules.

Provided nodes
--------------
``MathConstantNode``      Emits fundamental mathematical constants.
``ScientificConstantNode``Emits physical / scientific constants (SI units).

Both nodes
----------
* Single output port ``value`` (``float``).
* Status label shows the selected constant's value and description.
* Declarative nodes (``docs/DECLARATIVE_NODES.md``): no Qt imports.
"""

from __future__ import annotations

import numpy as np
from typing import Any, ClassVar, Dict, List, Optional, Tuple

from weave.engine.enums import VerticalSizePolicy
from weave.registry import register_node
from weave.spec import (ComputeContext, Choice, Display, Execution, NodeDef, Output,
                        Separator)


# ── Entry tuples: (display_label, key_string, description_string) ─────────────
_MATH_ENTRIES: Tuple[Tuple[str, Optional[str], str], ...] = (
    ("── Circle & Exponential ──", None, ""),
    ("π", "pi", "Pi  ≈ 3.14159265…"),
    ("τ  (2π)", "tau", "Tau = 2π  ≈ 6.28318530…"),
    ("e", "e", "Euler's number  ≈ 2.71828182…"),
    ("── Algebraic ──", None, ""),
    ("φ  (golden ratio)", "phi", "Golden ratio  ≈ 1.61803398…"),
    ("√2", "sqrt2", "Square root of 2  ≈ 1.41421356…"),
    ("√3", "sqrt3", "Square root of 3  ≈ 1.73205080…"),
    ("√5", "sqrt5", "Square root of 5  ≈ 2.23606797…"),
    ("── Logarithms ──", None, ""),
    ("ln 2", "ln2", "Natural log of 2  ≈ 0.69314718…"),
    ("ln 10", "ln10", "Natural log of 10  ≈ 2.30258509…"),
    ("log₂ e", "log2e", "Log base-2 of e  ≈ 1.44269504…"),
    ("log₁₀ e", "log10e", "Log base-10 of e  ≈ 0.43429448…"),
    ("── Special ──", None, ""),
    ("γ  (Euler–Mascheroni)", "euler_gamma", "Euler–Mascheroni  ≈ 0.57721566…"),
    ("ζ(2)  (π²/6)", "zeta2", "Basel problem  ≈ 1.64493406…"),
    ("ζ(3)  (Apéry)", "zeta3", "Apéry's constant  ≈ 1.20205690…"),
    ("G  (Catalan)", "catalan", "Catalan's constant  ≈ 0.91596559…"),
)

_MATH_VALUES: Dict[str, float] = {
    "pi": np.pi, "tau": 2.0 * np.pi, "e": np.e,
    "phi": (1.0 + np.sqrt(5.0)) / 2.0,
    "sqrt2": np.sqrt(2.0), "sqrt3": np.sqrt(3.0), "sqrt5": np.sqrt(5.0),
    "ln2": np.log(2.0), "ln10": np.log(10.0),
    "log2e": np.log2(np.e), "log10e": np.log10(np.e),
    "euler_gamma": 0.57721566490153286,
    "zeta2": np.pi ** 2 / 6.0,
    "zeta3": 1.202056903159594,
    "catalan": 0.915965594177219,
}

_SCI_ENTRIES: Tuple[Tuple[str, Optional[str], str], ...] = (
    ("── Electromagnetic ──", None, ""),
    ("c  — Speed of light", "c", "2.99792458×10⁸ m/s"),
    ("e  — Electron charge", "e_charge", "1.602176634×10⁻¹⁹ C"),
    ("ε₀ — Vacuum permittivity", "eps0", "8.8541878188×10⁻¹² F/m"),
    ("μ₀ — Vacuum permeability", "mu0", "1.25663706127×10⁻⁶ N/A²"),
    ("α  — Fine-structure constant", "alpha", "7.2973525643×10⁻³"),
    ("── Quantum ──", None, ""),
    ("h  — Planck constant", "h", "6.62607015×10⁻³⁴ J·s"),
    ("ħ  — Reduced Planck", "hbar", "1.05457181764×10⁻³⁴ J·s"),
    ("m_e — Electron mass", "m_e", "9.1093837139×10⁻³¹ kg"),
    ("m_p — Proton mass", "m_p", "1.67262192595×10⁻²⁷ kg"),
    ("m_n — Neutron mass", "m_n", "1.67492750056×10⁻²⁷ kg"),
    ("a₀ — Bohr radius", "a0", "5.29177210544×10⁻¹¹ m"),
    ("R∞ — Rydberg constant", "rydberg", "1.0973731568157×10⁷ m⁻¹"),
    ("── Thermodynamic ──", None, ""),
    ("k_B — Boltzmann constant", "k_B", "1.380649×10⁻²³ J/K"),
    ("N_A — Avogadro constant", "N_A", "6.02214076e+23 mol⁻¹"),
    ("R  — Gas constant", "R_gas", "8.314462618 J/(mol·K)"),
    ("F  — Faraday constant", "faraday", "96485.33212 C/mol"),
    ("σ  — Stefan-Boltzmann", "sigma_sb", "5.670374419×10⁻⁸ W/(m²·K⁴)"),
    ("── Gravitational & Mechanical ──", None, ""),
    ("G  — Gravitational constant", "G", "6.67430×10⁻¹¹ m³/(kg·s²)"),
    ("g  — Standard gravity", "g_std", "9.80665 m/s²"),
    ("u  — Atomic mass unit", "amu", "1.66053906660×10⁻²⁷ kg"),
    ("atm — Standard atmosphere", "atm", "101325.0 Pa"),
)

_SCI_VALUES: Dict[str, float] = {
    "c": 2.99792458e8, "e_charge": 1.602176634e-19, "eps0": 8.8541878188e-12,
    "mu0": 1.25663706127e-6, "alpha": 7.2973525643e-3,
    "h": 6.62607015e-34, "hbar": 1.05457181764e-34,
    "m_e": 9.1093837139e-31, "m_p": 1.67262192595e-27, "m_n": 1.67492750056e-27,
    "a0": 5.29177210544e-11, "rydberg": 1.0973731568157e7,
    "k_B": 1.380649e-23, "N_A": 6.02214076e+23, "R_gas": 8.314462618,
    "faraday": 96485.33212, "sigma_sb": 5.670374419e-8,
    "G": 6.67430e-11, "g_std": 9.80665, "amu": 1.66053906660e-27, "atm": 101325.0,
}


def _options(entries: Tuple) -> Tuple[Tuple[str, str], ...]:
    """``(label, key)`` choices; the section headers (key ``None``) are left
    out, since a choice has no disabled entries."""
    return tuple((label, key) for label, key, _desc in entries if key is not None)


_MATH_OPTIONS = _options(_MATH_ENTRIES)
_SCI_OPTIONS = _options(_SCI_ENTRIES)


# ── Shared compute ────────────────────────────────────────────────────────────

class _LooksUpConstant:
    """Emits the chosen constant and shows its value and description."""

    _ENTRIES: ClassVar[Tuple]
    _VALUES: ClassVar[Dict[str, float]]

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        if ctx.is_cancelled():
            return {"value": np.float64(0.0)}
        try:
            default = next(k for (_l, k, _d) in self._ENTRIES if k is not None)
            key = str(inputs.get("constant", default))
            value = self._VALUES.get(key)
            if value is None:
                raise KeyError(f"Unknown constant key: {key!r}")
            desc = next((d for (_l, k, d) in self._ENTRIES if k == key), "")
            ctx.display("status", f"{value:.15g}\n{desc}")
            return {"value": np.float64(value)}
        except Exception as exc:
            ctx.display("status", f"Error: {exc}")
            return {"value": np.float64(0.0)}


# ══════════════════════════════════════════════════════════════════════════════
# MathConstantNode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class MathConstantNode(_LooksUpConstant, NodeDef):
    """Source node for fundamental mathematical constants."""
    node_class: ClassVar[str] = "NumPy"
    node_subclass: ClassVar[str] = "Constant"
    node_name: ClassVar[Optional[str]] = "Math Constant"
    node_description: ClassVar[Optional[str]] = "Emits a fundamental mathematical constant (π, e, φ, √2, γ, …)"
    node_tags: ClassVar[Optional[List[str]]] = [
        "constant", "math", "pi", "tau", "euler", "golden ratio",
        "sqrt2", "phi", "log", "zeta", "catalan", "primitive"
    ]
    node_icon: ClassVar[str] = "math-pi"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT
    _ENTRIES = _MATH_ENTRIES
    _VALUES = _MATH_VALUES

    execution = Execution.THREADED
    outputs = (Output("value", "float"),)
    controls = (
        Choice("constant", "Constant", options=_MATH_OPTIONS, default=_MATH_OPTIONS[0][1]),
        Separator(),
        Display("status", default="Idle"),
    )


# ══════════════════════════════════════════════════════════════════════════════
# ScientificConstantNode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class ScientificConstantNode(_LooksUpConstant, NodeDef):
    """Source node for physical/scientific constants in SI units."""
    node_class: ClassVar[str] = "NumPy"
    node_subclass: ClassVar[str] = "Constant"
    node_name: ClassVar[Optional[str]] = "Scientific Constant"
    node_description: ClassVar[Optional[str]] = (
        "Emits a physical/scientific constant in SI units (c, h, k_B, N_A, G, e, …)"
    )
    node_tags: ClassVar[Optional[List[str]]] = [
        "constant", "physics", "science", "si", "planck", "boltzmann",
        "avogadro", "speed of light", "electron", "gravity", "primitive"
    ]
    node_icon: ClassVar[str] = "alphabet-greek"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT
    _ENTRIES = _SCI_ENTRIES
    _VALUES = _SCI_VALUES

    execution = Execution.THREADED
    outputs = (Output("value", "float"),)
    controls = (
        Choice("constant", "Constant", options=_SCI_OPTIONS, default=_SCI_OPTIONS[0][1]),
        Separator(),
        Display("status", default="Idle"),
    )
