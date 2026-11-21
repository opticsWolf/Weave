# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

signal_generator.py
-------------------
1-D and 2-D signal generator nodes. Each emits a ``numpy.ndarray`` holding a
discrete-time signal built from NumPy alone (no SciPy).

``NumpySignalGeneratorNode``
    Generates a 1-D ``ndarray`` of *n_samples* values.

``NumpySignalGenerator2DNode``
    Generates a 2-D ``ndarray`` of shape (*n_signals*, *n_samples*): the base
    signal repeated per row, each row shifted by *phase_shift_row* more.

Every numeric parameter is an input with a control of its name as its
fallback.  Rows show only for the signals that use them (``show_when``).

Outputs: ``signal`` (1-D or 2-D) and ``time``, the time axis
``linspace(0, (n_samples-1)/sample_rate, n_samples)``.

Declarative nodes (``docs/DECLARATIVE_NODES.md``): no Qt imports.
"""

from __future__ import annotations

from typing import Any, ClassVar, Dict, List, Optional, Tuple

import numpy as np

from weave.engine.enums import VerticalSizePolicy
from weave.registry import register_node
from weave.spec import (Choice, ComputeContext, Display, Execution, Float, Input, Int,
                        NodeDef, Output, Separator)

# ── Signals ────────────────────────────────────────────────────────────────

_SIGNALS: Tuple[Tuple[str, str], ...] = (
    # Periodic
    ("Sine",                  "sine"),
    ("Cosine",                "cosine"),
    ("Square",                "square"),
    ("Sawtooth (rising)",     "sawtooth_rise"),
    ("Sawtooth (falling)",    "sawtooth_fall"),
    ("Triangle",              "triangle"),
    ("Pulse / PWM",           "pulse"),
    # Transient
    ("Step (Heaviside)",      "step"),
    ("Ramp (linear)",         "ramp"),
    ("Exponential Rise",      "exp_rise"),
    ("Exponential Decay",     "exp_decay"),
    ("Gaussian Envelope",     "gaussian"),
    ("Sinc",                  "sinc"),
    # Chirp / sweep
    ("Chirp (linear)",        "chirp_linear"),
    ("Chirp (exponential)",   "chirp_exp"),
    # Noise
    ("White (uniform)",       "noise_uniform"),
    ("White (normal)",        "noise_normal"),
    ("Pink (~1/f)",           "noise_pink"),
)
_SIG_DEFAULT = "sine"
_DTYPES = ["float64", "float32", "complex128"]

# The signals that use each parameter row.
_USES: Dict[str, List[str]] = {
    "sine":          ["frequency", "phase"],
    "cosine":        ["frequency", "phase"],
    "square":        ["frequency", "phase", "duty_cycle"],
    "sawtooth_rise": ["frequency", "phase"],
    "sawtooth_fall": ["frequency", "phase"],
    "triangle":      ["frequency", "phase"],
    "pulse":         ["frequency", "phase", "duty_cycle"],
    "step":          ["phase"],
    "ramp":          [],
    "exp_rise":      ["width"],
    "exp_decay":     ["width"],
    "gaussian":      ["frequency", "phase", "width"],
    "sinc":          ["frequency", "phase", "width"],
    "chirp_linear":  ["frequency", "phase", "f_end"],
    "chirp_exp":     ["frequency", "phase", "f_end"],
    "noise_uniform": [],
    "noise_normal":  [],
    "noise_pink":    [],
}
# The 2-D node's row shift applies wherever a phase does.
_NO_ROW_SHIFT = {"ramp", "exp_rise", "exp_decay", "noise_uniform", "noise_normal", "noise_pink"}


def _shown_for(param: str) -> Tuple[str, Tuple[str, ...]]:
    """``show_when`` for *param*: the signals whose rows include it."""
    if param == "phase_shift_row":
        return ("signal_type", tuple(k for _l, k in _SIGNALS if k not in _NO_ROW_SHIFT))
    return ("signal_type", tuple(k for _l, k in _SIGNALS if param in _USES[k]))


def _pink_noise(shape: Tuple[int, ...]) -> np.ndarray:
    """Unit-variance ~1/f noise along the last axis (white noise coloured by FFT)."""
    n = shape[-1]
    spectrum = np.fft.rfft(np.random.normal(0.0, 1.0, shape), axis=-1)
    f = np.fft.rfftfreq(n)
    scale = np.zeros_like(f)
    scale[1:] = 1.0 / np.sqrt(f[1:])            # power ~ 1/f; no DC
    pink = np.fft.irfft(spectrum * scale, n=n, axis=-1)
    std = pink.std(axis=-1, keepdims=True)
    return pink / np.where(std == 0, 1.0, std)


def _shape(sig_type: str, t: np.ndarray, phases: Any, shape: Tuple[int, ...],
           freq: float, duty: float, width: float, f_end: float) -> np.ndarray:
    """The unit waveform (before amplitude and offset) at times *t*.

    *t* runs over ``0..T``; *phases* (radians) broadcast against it, one per
    row in the 2-D node.  ``width`` is a fraction of ``T``: the time constant
    of the exponentials and the size of the Gaussian / Sinc envelopes, which
    are centred in the window and carry a ``freq`` cosine.
    """
    T = float(t[-1]) if t.size > 1 and t[-1] > 0 else 1.0
    tau = max(width, 1e-12) * T
    phi = (freq * t + phases / (2.0 * np.pi)) % 1.0  # cycle position, 0..1

    # Periodic
    if sig_type == "sine":
        return np.sin(2.0 * np.pi * freq * t + phases)
    if sig_type == "cosine":
        return np.cos(2.0 * np.pi * freq * t + phases)
    if sig_type == "square":
        return np.where(phi < duty, 1.0, -1.0)
    if sig_type == "sawtooth_rise":
        return 2.0 * phi - 1.0
    if sig_type == "sawtooth_fall":
        return 1.0 - 2.0 * phi
    if sig_type == "triangle":
        return 2.0 * np.abs(2.0 * phi - 1.0) - 1.0
    if sig_type == "pulse":                       # unipolar PWM: 1 for the duty, else 0
        return np.where(phi < duty, 1.0, 0.0)

    # Transient
    if sig_type == "step":                        # phase sets the step at a fraction of T
        at = (np.asarray(phases) / (2.0 * np.pi)) % 1.0 * T
        return np.where(t >= at, 1.0, 0.0)
    if sig_type == "ramp":
        return t / T
    if sig_type == "exp_rise":
        return 1.0 - np.exp(-t / tau)
    if sig_type == "exp_decay":
        return np.exp(-t / tau)
    if sig_type in ("gaussian", "sinc"):
        centred = t - T / 2.0
        if sig_type == "gaussian":
            envelope = np.exp(-0.5 * (centred / tau) ** 2)
        else:
            envelope = np.sinc(centred / tau)
        return envelope * np.cos(2.0 * np.pi * freq * centred + phases)

    # Chirp: the frequency sweeps from freq at t = 0 to f_end at t = T
    if sig_type == "chirp_linear":
        return np.sin(2.0 * np.pi * (freq * t + (f_end - freq) * t ** 2 / (2.0 * T)) + phases)
    if sig_type == "chirp_exp":
        k = f_end / freq
        if np.isclose(k, 1.0):
            cycles = freq * t
        else:
            cycles = freq * T / np.log(k) * (k ** (t / T) - 1.0)
        return np.sin(2.0 * np.pi * cycles + phases)

    # Noise
    if sig_type == "noise_uniform":
        return np.random.uniform(-1.0, 1.0, shape)
    if sig_type == "noise_normal":
        return np.random.normal(0.0, 1.0, shape)
    if sig_type == "noise_pink":
        return _pink_noise(shape)

    raise ValueError(f"unknown signal {sig_type!r}")


def _waveform(sig_type: str, t: np.ndarray, phases: Any, shape: Tuple[int, ...],
              inputs: Dict[str, Any]) -> np.ndarray:
    """amplitude × the waveform + offset, broadcast to *shape*."""
    unit = _shape(sig_type, t, phases, shape,
                  freq=float(inputs.get("frequency", 1.0)),
                  duty=float(inputs.get("duty_cycle", 0.5)),
                  width=float(inputs.get("width", 0.1)),
                  f_end=float(inputs.get("f_end", 100.0)))
    sig = float(inputs.get("amplitude", 1.0)) * unit + float(inputs.get("offset", 0.0))
    return np.broadcast_to(sig, shape)


def _shape_str(arr: np.ndarray) -> str:
    return "×".join(str(d) for d in arr.shape) or "scalar"


# ══════════════════════════════════════════════════════════════════════════════
# NumpySignalGeneratorNode (1D)
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class NumpySignalGeneratorNode(NodeDef):
    """1-D discrete-time signal generator."""

    node_class:       ClassVar[str]           = "NumPy"
    node_subclass:    ClassVar[str]           = "Generator"
    node_name:        ClassVar[Optional[str]] = "Signal Generator 1D"
    node_title:       ClassVar[str]           = "Signal Generator"
    node_description: ClassVar[Optional[str]] = "Generates a sampled 1-D waveform (sine, square, saw, noise)"
    node_icon:        ClassVar[Optional[str]] = "wave-sine"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    execution = Execution.THREADED
    inputs = (
        Input("n_samples", "int"),
        Input("sample_rate", "float"), Input("frequency", "float"),
        Input("amplitude", "float"), Input("offset", "float"), Input("phase", "float"),
        Input("duty_cycle", "float"), Input("width", "float"), Input("f_end", "float"),
    )
    outputs = (Output("time", "ndarray"), Output("signal", "ndarray"))
    controls = (
        Choice("signal_type", "Signal", options=_SIGNALS, default=_SIG_DEFAULT),
        Choice("dtype", "Dtype", options=_DTYPES, default="float64"),
        Separator(),
        Int("n_samples", "N Samples", default=1000, minimum=2, maximum=1_000_000),
        Float("sample_rate", "Sample Rate", default=1000.0, minimum=1e-3, maximum=1e9, decimals=4),
        Float("amplitude", "Amplitude", default=1.0, minimum=-1e9, maximum=1e9, decimals=4),
        Float("offset", "Offset", default=0.0, minimum=-1e9, maximum=1e9, decimals=4),
        Float("frequency", "Freq (Hz)", default=1.0, minimum=1e-9, maximum=1e9, decimals=4,
              show_when=_shown_for("frequency")),
        Float("phase", "Phase (rad)", default=0.0, minimum=-2 * np.pi, maximum=2 * np.pi,
              decimals=5, show_when=_shown_for("phase")),
        Float("duty_cycle", "Duty Cycle", default=0.5, minimum=0.001, maximum=0.999, decimals=4,
              show_when=_shown_for("duty_cycle")),
        Float("width", "Width (0-1)", default=0.1, minimum=1e-6, maximum=1.0, decimals=6,
              show_when=_shown_for("width")),
        Float("f_end", "End Freq", default=100.0, minimum=1e-9, maximum=1e9, decimals=4,
              show_when=_shown_for("f_end")),
        Separator(),
        Display("status", default="Idle"),
    )

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        empty = {"signal": np.empty(0), "time": np.empty(0)}
        if ctx.is_cancelled():
            return empty

        try:
            sig_type = str(inputs.get("signal_type", _SIG_DEFAULT))
            n = int(inputs.get("n_samples", 1000))
            sr = float(inputs.get("sample_rate", 1000.0))
            t = np.linspace(0.0, (n - 1) / sr, n)
            sig = _waveform(sig_type, t, float(inputs.get("phase", 0.0)), (n,), inputs)
            sig = sig.astype(str(inputs.get("dtype", "float64")))

            if ctx.is_cancelled():
                return empty

            ctx.display("status", f"Generated: {sig_type}\nShape: ({_shape_str(sig)})")
            return {"signal": sig, "time": t}

        except Exception as exc:
            ctx.display("status", f"Error: {exc}")
            return empty


# ══════════════════════════════════════════════════════════════════════════════
# NumpySignalGenerator2DNode (2D)
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class NumpySignalGenerator2DNode(NodeDef):
    """2-D signal generator: (n_signals × n_samples), each row phase-shifted."""

    node_class:       ClassVar[str]           = "NumPy"
    node_subclass:    ClassVar[str]           = "Generator"
    node_name:        ClassVar[Optional[str]] = "Signal Generator 2D"
    node_description: ClassVar[Optional[str]] = "Generates a stack of phase-shifted sampled waveforms as a 2-D array"
    node_icon:        ClassVar[Optional[str]] = "wave-sine"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    execution = Execution.THREADED
    inputs = (
        Input("n_signals", "int"), Input("n_samples", "int"), Input("phase_shift_row", "float"),
        Input("sample_rate", "float"), Input("frequency", "float"),
        Input("amplitude", "float"), Input("offset", "float"), Input("phase", "float"),
        Input("duty_cycle", "float"), Input("width", "float"), Input("f_end", "float"),
    )
    outputs = (Output("time", "ndarray"), Output("signal", "ndarray"))
    controls = (
        Choice("signal_type", "Signal", options=_SIGNALS, default=_SIG_DEFAULT),
        Choice("dtype", "Dtype", options=_DTYPES, default="float64"),
        Separator(),
        Int("n_signals", "N Signals (Rows)", default=8, minimum=1, maximum=1024),
        Float("phase_shift_row", "Phase Shift/Row (rad)", default=0.0,
              minimum=-2 * np.pi, maximum=2 * np.pi, decimals=4,
              show_when=_shown_for("phase_shift_row")),
        Int("n_samples", "N Samples (Cols)", default=1000, minimum=2, maximum=1_000_000),
        Float("sample_rate", "Sample Rate", default=1000.0, minimum=1e-3, maximum=1e9, decimals=4),
        Float("amplitude", "Amplitude", default=1.0, minimum=-1e9, maximum=1e9, decimals=4),
        Float("offset", "Offset", default=0.0, minimum=-1e9, maximum=1e9, decimals=4),
        Float("frequency", "Freq (Hz)", default=1.0, minimum=1e-9, maximum=1e9, decimals=4,
              show_when=_shown_for("frequency")),
        Float("phase", "Base Phase (rad)", default=0.0, minimum=-2 * np.pi, maximum=2 * np.pi,
              decimals=5, show_when=_shown_for("phase")),
        Float("duty_cycle", "Duty Cycle", default=0.5, minimum=0.001, maximum=0.999, decimals=4,
              show_when=_shown_for("duty_cycle")),
        Float("width", "Width (0-1)", default=0.1, minimum=1e-6, maximum=1.0, decimals=6,
              show_when=_shown_for("width")),
        Float("f_end", "End Freq", default=100.0, minimum=1e-9, maximum=1e9, decimals=4,
              show_when=_shown_for("f_end")),
        Separator(),
        Display("status", default="Idle"),
    )

    def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
        empty = {"signal": np.empty((0, 0)), "time": np.empty(0)}
        if ctx.is_cancelled():
            return empty

        try:
            sig_type = str(inputs.get("signal_type", _SIG_DEFAULT))
            n_rows = int(inputs.get("n_signals", 8))
            n_cols = int(inputs.get("n_samples", 1000))
            sr = float(inputs.get("sample_rate", 1000.0))
            t = np.linspace(0.0, (n_cols - 1) / sr, n_cols)
            # rows (n_rows, 1) against t (n_cols,) broadcast to (n_rows, n_cols)
            phases = (float(inputs.get("phase", 0.0))
                      + np.arange(n_rows).reshape(-1, 1) * float(inputs.get("phase_shift_row", 0.0)))
            sig = _waveform(sig_type, t, phases, (n_rows, n_cols), inputs)
            sig = sig.astype(str(inputs.get("dtype", "float64")))

            if ctx.is_cancelled():
                return empty

            ctx.display("status", f"2D Signal Generated\nShape: ({_shape_str(sig)})")
            return {"signal": sig, "time": t}

        except Exception as exc:
            ctx.display("status", f"Error: {exc}")
            return empty
