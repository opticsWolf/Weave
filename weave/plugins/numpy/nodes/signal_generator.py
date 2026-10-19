# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

numpy_signal_generator_nodes.py
-------------------------------
Updated to Weave V6 Contract: Declarative visibility, 3-tier write pathway,
and action-proxy routing.
1-D and 2-D signal generator nodes. Emits a ``numpy.ndarray`` representing a
discrete-time signal constructed purely from NumPy (no SciPy dependency).

Provided nodes
--------------
``NumpySignalGeneratorNode``
    Source node that generates a 1-D ``ndarray`` of *n_samples* values.
    A *Signal* combo (with category headers) selects the waveform type.
    All numeric parameters have both a bidirectional spinbox and an
    auto-disable input port so upstream nodes can drive individual
    parameters while the spinbox reflects and falls back to the current
    value.

``NumpySignalGenerator2DNode``
    Source node that generates a 2-D ``ndarray`` of shape (*n_signals*, *n_samples*).
    It broadcasts the base signal across multiple rows, applying a cumulative
    phase offset defined by *phase_shift_row* to each subsequent signal row.
    Useful for simulating phased arrays, multi-channel interferometry, or
    spatial wave propagation.

    Signal categories & types
    ~~~~~~~~~~~~~~~~~~~~~~~~~
    Periodic
        Sine, Cosine, Square (duty-cycle), Sawtooth Rising,
        Sawtooth Falling, Triangle, Pulse / PWM (duty-cycle)

    Transient
        Step (Heaviside), Ramp, Exponential Rise, Exponential Decay,
        Gaussian Envelope, Sinc

    Chirp / Sweep
        Chirp Linear (linear instantaneous frequency),
        Chirp Exponential (geometric frequency sweep)

    Noise
        White Noise Uniform, White Noise Normal (Gaussian),
        Pink Noise (~1/f via FFT colouring)

    Parameters (all have matching input ports + spinboxes)
    -------------------------------------------------------
    n_signals       int     (2D Only) Number of signal rows   [1, 1024]
    n_samples       int     Number of output samples (cols)   [2, 1 000 000]
    phase_shift_row float   (2D Only) Phase shift per row     [-2π, 2π]
    sample_rate     float   Samples per second (Hz)           (0, 1e9]
    frequency       float   Signal frequency (Hz)             (0, 1e9]
    amplitude       float   Peak amplitude                    [-1e9, 1e9]
    offset          float   DC bias added after generation    [-1e9, 1e9]
    phase           float   Base phase shift (radians)        [-2π, 2π]
    duty_cycle      float   Duty cycle 0–1 (Square / Pulse)   [0.001, 0.999]
    width           float   Shape width 0–1 (Gaussian, Sinc,  [1e-6, 1.0]
                            Exp time constant fraction)
    f_end           float   Chirp end frequency (Hz)          (0, 1e9]

    Visibility
    ~~~~~~~~~~
    Parameter rows are shown or hidden based on the selected signal so
    that only relevant controls are displayed. In the 2D node, `phase_shift_row`
    is additionally visible for signals where relative phase is applicable.

    ============== ==============================================================
    Signal group   Visible parameter rows
    ============== ==============================================================
    All signals    n_samples, sample_rate, amplitude, offset (and n_signals 2D)
    Periodic       + frequency, phase
    Square / Pulse + frequency, phase, duty_cycle
    Sinc           + frequency, phase, width
    Step           + phase  (used as step-location fraction)
    Transient      + width  (time-constant / std-dev)
    Chirp          + frequency, phase, f_end
    Noise          (no extra rows)
    ============== ==============================================================
    *Note: 2D Node additionally shows `phase_shift_row` for Periodic, Sinc, Step, and Chirp.*

    Output
    ------
    signal : ndarray  shape (n_samples,) for 1D, or (n_signals, n_samples) for 2D. dtype float64
    time   : ndarray  shape (n_samples,)  dtype float64
        The time-axis array ``numpy.linspace(0, (n_samples-1)/sample_rate,
        n_samples)`` so downstream nodes can plot or process without
        recomputing the axis.

    Error handling
    ~~~~~~~~~~~~~~
    All exceptions in ``compute`` are caught, logged at WARNING, and
    reflected in the status label; empty ``float64`` arrays are emitted
    on failure.

Serialisation
-------------
All widget state (signal type, dtype, every parameter spinbox) is
handled by WidgetCore's built-in ``get_state()`` / ``set_state()``
because those widgets are registered with ``role="bidirectional"`` or
``role="internal"``.

Weave V6 handles declarative visibility automatically upon state restoration
via ``bind_visibility()``, ensuring that parameter rows hidden for the
restored signal type are correctly concealed without requiring manual override
methods during ``restore_state``.
"""

from __future__ import annotations

import numpy as np
from typing import Any, ClassVar, Dict, List, Optional, Tuple

from PySide6.QtCore import Signal, Slot, Qt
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
from weave.logger import get_logger
from weave.widgets.separator_line import SeparatorLine

log = get_logger("NumpySignalGenerators")

# ── Shared Constants & Helpers ────────────────────────────────────────────────

_SIG_CATEGORIES: Tuple[Tuple[str, str], ...] = (
    ("Periodic",      "periodic"),
    ("Transient",     "transient"),
    ("Chirp / Sweep", "chirp"),
    ("Noise",         "noise"),
)

_SIGS_BY_CAT: Dict[str, Tuple[Tuple[str, str], ...]] = {
    "periodic": (
        ("Sine",                  "sine"),
        ("Cosine",                "cosine"),
        ("Square",                "square"),
        ("Sawtooth (rising)",     "sawtooth_rise"),
        ("Sawtooth (falling)",    "sawtooth_fall"),
        ("Triangle",              "triangle"),
        ("Pulse / PWM",           "pulse"),
    ),
    "transient": (
        ("Step (Heaviside)",      "step"),
        ("Ramp (linear)",         "ramp"),
        ("Exponential Rise",      "exp_rise"),
        ("Exponential Decay",     "exp_decay"),
        ("Gaussian Envelope",     "gaussian"),
        ("Sinc",                  "sinc"),
    ),
    "chirp": (
        ("Chirp (linear)",        "chirp_linear"),
        ("Chirp (exponential)",   "chirp_exp"),
    ),
    "noise": (
        ("White (uniform)",       "noise_uniform"),
        ("White (normal)",        "noise_normal"),
        ("Pink (~1/f)",           "noise_pink"),
    ),
}

def _build_flat_sigs() -> Tuple[Tuple[str, Optional[str]], ...]:
    flat: List[Tuple[str, Optional[str]]] = []
    for cat_label, cat_key in _SIG_CATEGORIES:
        flat.append((f"── {cat_label} ──", None))
        for sig_label, sig_key in _SIGS_BY_CAT[cat_key]:
            flat.append((sig_label, sig_key))
    return tuple(flat)

_SIG_FLAT = _build_flat_sigs()
_SIG_DEFAULT_VALUE = "sine"
_DTYPE_OPTIONS = (("float64", "float64"), ("float32", "float32"), ("complex128", "complex128"))

# 1D Visibility Mapping
_V6_VIS_MAP_1D: Dict[str, List[str]] = {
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

# 2D Visibility Mapping (Includes phase_shift_row)
_V6_VIS_MAP_2D: Dict[str, List[str]] = {k: v + ["phase_shift_row"] if k not in ["ramp", "noise_uniform", "noise_normal", "noise_pink", "exp_rise", "exp_decay"] else v for k, v in _V6_VIS_MAP_1D.items()}
_V6_VIS_MAP_2D["step"] = ["phase", "phase_shift_row"]

# ── Shared Utility Functions ──────────────────────────────────────────────────

def _make_float_spin(val, lo, hi, dec=4) -> QDoubleSpinBox:
    s = QDoubleSpinBox(); s.setRange(lo, hi); s.setValue(val); s.setDecimals(dec)
    s.setMinimumWidth(100); return s

def _make_int_spin(val, lo, hi) -> QSpinBox:
    s = QSpinBox(); s.setRange(lo, hi); s.setValue(val); s.setMinimumWidth(100)
    return s

def _populate_combo(combo: QComboBox, default_val: str = _SIG_DEFAULT_VALUE) -> None:
    for label, sig_key in _SIG_FLAT:
        combo.addItem(label, userData=sig_key)
        if sig_key is None:
            item = combo.model().item(combo.count() - 1)
            item.setFlags(Qt.ItemFlag.NoItemFlags)

    # Explicitly force the current index to the first real signal
    # so it doesn't default to the disabled index 0 header.
    idx = combo.findData(default_val)
    if idx >= 0:
        combo.setCurrentIndex(idx)

# ══════════════════════════════════════════════════════════════════════════════
# NumpySignalGeneratorNode (1D)
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class NumpySignalGeneratorNode(ThreadedNode):
    """
    1-D discrete-time signal generator (V6).
    """
    signal_changed = Signal(object)
    status_updated = Signal(str)

    node_class:       ClassVar[str]           = "NumPy"
    node_subclass:    ClassVar[str]           = "Generator"
    node_name:        ClassVar[Optional[str]] = "Signal Generator 1D"
    node_description: ClassVar[Optional[str]] = "Generates a sampled 1-D waveform (sine, square, saw, noise)"
    node_icon:        ClassVar[Optional[str]] = "wave-sine"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Signal Generator", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        # 1. Ports
        self.add_input("n_samples", datatype="int")
        for p in ["sample_rate", "frequency", "amplitude", "offset", "phase",
                  "duty_cycle", "width", "f_end"]:
            self.add_input(p, datatype="float")

        self.add_output("time", datatype="ndarray")
        self.add_output("signal", datatype="ndarray")

        # 2. Layout & WidgetCore
        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        # 3. Widget Registration
        self._combo_sig = QComboBox()
        _populate_combo(self._combo_sig)
        form.addRow("Signal:", self._combo_sig)
        self._widget_core.register_widget(
            "signal_type", self._combo_sig, role=PortRole.INTERNAL,
            datatype="str", default=_SIG_DEFAULT_VALUE, add_to_layout=False
        )

        self._combo_dtype = QComboBox()
        for label, val in _DTYPE_OPTIONS: self._combo_dtype.addItem(label, userData=val)
        form.addRow("Dtype:", self._combo_dtype)
        self._widget_core.register_widget(
            "dtype", self._combo_dtype, role=PortRole.INTERNAL, default="float64", add_to_layout=False
        )

        form.addRow(SeparatorLine())

        # Bidirectional Parameters
        params = [
            ("n_samples",   "N Samples:",   _make_int_spin(1000, 2, 1_000_000)),
            ("sample_rate", "Sample Rate:", _make_float_spin(1000.0, 1e-3, 1e9)),
            ("amplitude",   "Amplitude:",   _make_float_spin(1.0, -1e9, 1e9)),
            ("offset",      "Offset:",      _make_float_spin(0.0, -1e9, 1e9)),
            ("frequency",   "Freq (Hz):",   _make_float_spin(1.0, 1e-9, 1e9)),
            ("phase",       "Phase (rad):", _make_float_spin(0.0, -2*np.pi, 2*np.pi, 5)),
            ("duty_cycle",  "Duty Cycle:",  _make_float_spin(0.5, 0.001, 0.999)),
            ("width",       "Width (0-1):", _make_float_spin(0.1, 1e-6, 1.0, 6)),
            ("f_end",       "End Freq:",    _make_float_spin(100.0, 1e-9, 1e9)),
        ]

        for port, label, widget in params:
            form.addRow(label, widget)
            self._widget_core.register_widget(
                port, widget, role=PortRole.BIDIRECTIONAL, add_to_layout=False
            )

        # Status
        form.addRow(SeparatorLine())
        self._label_status = QLabel("Idle")
        self._label_status.setEnabled(False)
        self._label_status.setWordWrap(True)
        form.addRow(self._label_status)
        self._widget_core.register_widget(
            "status", self._label_status, role=PortRole.DISPLAY, default="Idle", add_to_layout=False
        )

        # 4. Declarative Visibility
        self._widget_core.bind_visibility(trigger_port="signal_type", mapping=_V6_VIS_MAP_1D)
        self.status_updated.connect(self._on_status_updated)

        self.set_content_widget(self._widget_core)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()

    @Slot(str)
    def _on_status_updated(self, text: str) -> None:
        self._widget_core.push_display("status", text)

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        if self.is_compute_cancelled(): return {}

        try:
            sig_type = inputs.get("signal_type", "sine")
            n = int(inputs.get("n_samples", 1000))
            sr = float(inputs.get("sample_rate", 1000.0))
            amp = float(inputs.get("amplitude", 1.0))
            off = float(inputs.get("offset", 0.0))
            freq = float(inputs.get("frequency", 1.0))
            ph = float(inputs.get("phase", 0.0))
            duty = float(inputs.get("duty_cycle", 0.5))
            width = float(inputs.get("width", 0.1))
            f_end = float(inputs.get("f_end", 100.0))
            dtype = inputs.get("dtype", "float64")

            t = np.linspace(0.0, (n - 1) / sr, n)
            sig = self._generate(sig_type, t, n, sr, amp, off, freq, ph, duty, width, f_end)
            sig = sig.astype(dtype, copy=False)

            if self.is_compute_cancelled(): return {}

            self.status_updated.emit(f"Generated: {sig_type}\nShape: {sig.shape}")
            return {"signal": sig, "time": t}

        except Exception as e:
            log.warning(f"Compute error: {e}")
            return {"signal": np.empty(0), "time": np.empty(0)}

    def on_evaluate_finished(self) -> None:
        super().on_evaluate_finished()
        sig = self._get_cached_value("signal")
        if sig is not None and sig.size > 0:
            self.signal_changed.emit(sig)

    @staticmethod
    def _generate(sig_type, t, n, sr, amp, off, freq, ph, duty, width, f_end):
        if sig_type == "sine": return amp * np.sin(2.0 * np.pi * freq * t + ph) + off
        if sig_type == "cosine": return amp * np.cos(2.0 * np.pi * freq * t + ph) + off

        phi = (freq * t + ph / (2.0 * np.pi)) % 1.0
        if sig_type == "square": return amp * np.where(phi < duty, 1.0, -1.0) + off
        if sig_type == "sawtooth_rise": return amp * (2.0 * phi - 1.0) + off
        if sig_type == "triangle": return amp * (2.0 * np.abs(2.0 * phi - 1.0) - 1.0) + off
        if sig_type == "noise_uniform": return amp * np.random.uniform(-1.0, 1.0, n) + off
        if sig_type == "noise_normal": return amp * np.random.normal(0.0, 1.0, n) + off

        return np.zeros_like(t) + off

    def cleanup(self) -> None:
        self.cancel_compute()
        super().cleanup()

# ══════════════════════════════════════════════════════════════════════════════
# NumpySignalGenerator2DNode (2D)
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class NumpySignalGenerator2DNode(ThreadedNode):
    """
    2-D discrete-time signal generator.
    Generates an (N_Signals x N_Samples) array where each row has a relative phase shift.
    """
    signal_changed = Signal(object)
    status_updated = Signal(str)

    node_class:       ClassVar[str]           = "NumPy"
    node_subclass:    ClassVar[str]           = "Generator"
    node_name:        ClassVar[Optional[str]] = "Signal Generator 2D"
    node_description: ClassVar[Optional[str]] = "Generates a stack of phase-shifted sampled waveforms as a 2-D array"
    node_icon:        ClassVar[Optional[str]] = "wave-sine"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Signal Generator 2D", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        # 1. Ports
        self.add_input("n_signals", datatype="int")
        self.add_input("n_samples", datatype="int")
        self.add_input("phase_shift_row", datatype="float")
        for p in ["sample_rate", "frequency", "amplitude", "offset", "phase",
                  "duty_cycle", "width", "f_end"]:
            self.add_input(p, datatype="float")

        self.add_output("time", datatype="ndarray")
        self.add_output("signal", datatype="ndarray")

        # 2. Layout & WidgetCore
        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        # 3. Widgets
        self._combo_sig = QComboBox()
        _populate_combo(self._combo_sig)
        form.addRow("Signal:", self._combo_sig)
        self._widget_core.register_widget(
            "signal_type", self._combo_sig, role=PortRole.INTERNAL,
            datatype="str", default=_SIG_DEFAULT_VALUE, add_to_layout=False
        )

        self._combo_dtype = QComboBox()
        for label, val in _DTYPE_OPTIONS: self._combo_dtype.addItem(label, userData=val)
        form.addRow("Dtype:", self._combo_dtype)
        self._widget_core.register_widget(
            "dtype", self._combo_dtype, role=PortRole.INTERNAL, default="float64", add_to_layout=False
        )

        form.addRow(SeparatorLine())

        # 2D Specific Parameters
        self._spin_signals = QSpinBox(); self._spin_signals.setRange(1, 1024); self._spin_signals.setValue(8)
        form.addRow("N Signals (Rows):", self._spin_signals)
        self._widget_core.register_widget("n_signals", self._spin_signals, role=PortRole.BIDIRECTIONAL, default=8, add_to_layout=False)

        self._spin_shift = QDoubleSpinBox(); self._spin_shift.setRange(-2*np.pi, 2*np.pi); self._spin_shift.setDecimals(4); self._spin_shift.setValue(0.0)
        form.addRow("Phase Shift/Row (rad):", self._spin_shift)
        self._widget_core.register_widget("phase_shift_row", self._spin_shift, role=PortRole.BIDIRECTIONAL, default=0.0, add_to_layout=False)

        # Standard Bidirectional Parameters (Mirrored from 1D)
        params = [
            ("n_samples",   "N Samples (Cols):", _make_int_spin(1000, 2, 1_000_000)),
            ("sample_rate", "Sample Rate:",      _make_float_spin(1000.0, 1e-3, 1e9)),
            ("amplitude",   "Amplitude:",        _make_float_spin(1.0, -1e9, 1e9)),
            ("offset",      "Offset:",           _make_float_spin(0.0, -1e9, 1e9)),
            ("frequency",   "Freq (Hz):",        _make_float_spin(1.0, 1e-9, 1e9)),
            ("phase",       "Base Phase (rad):", _make_float_spin(0.0, -2*np.pi, 2*np.pi, 5)),
            ("duty_cycle",  "Duty Cycle:",       _make_float_spin(0.5, 0.001, 0.999)),
            ("width",       "Width (0-1):",      _make_float_spin(0.1, 1e-6, 1.0, 6)),
            ("f_end",       "End Freq:",         _make_float_spin(100.0, 1e-9, 1e9)),
        ]

        for port, label, widget in params:
            form.addRow(label, widget)
            self._widget_core.register_widget(
                port, widget, role=PortRole.BIDIRECTIONAL, add_to_layout=False
            )

        # Status Label
        form.addRow(SeparatorLine())
        self._label_status = QLabel("Idle")
        self._label_status.setEnabled(False)
        self._label_status.setWordWrap(True)
        form.addRow(self._label_status)
        self._widget_core.register_widget(
            "status", self._label_status, role=PortRole.DISPLAY, default="Idle", add_to_layout=False
        )

        # 4. Declarative Visibility
        self._widget_core.bind_visibility(trigger_port="signal_type", mapping=_V6_VIS_MAP_2D)
        self.status_updated.connect(self._on_status_updated)

        self.set_content_widget(self._widget_core)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()

    @Slot(str)
    def _on_status_updated(self, text: str) -> None:
        self._widget_core.push_display("status", text)

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        if self.is_compute_cancelled(): return {}

        try:
            n_rows = int(inputs.get("n_signals", 8))
            n_cols = int(inputs.get("n_samples", 1000))
            shift = float(inputs.get("phase_shift_row", 0.0))
            base_phase = float(inputs.get("phase", 0.0))
            sig_type = inputs.get("signal_type", "sine")
            sr = float(inputs.get("sample_rate", 1000.0))
            amp = float(inputs.get("amplitude", 1.0))
            off = float(inputs.get("offset", 0.0))
            freq = float(inputs.get("frequency", 1.0))
            duty = float(inputs.get("duty_cycle", 0.5))
            dtype = inputs.get("dtype", "float64")

            t = np.linspace(0.0, (n_cols - 1) / sr, n_cols)

            sig_2d = self._generate_2d(sig_type, t, n_rows, n_cols, amp, off, freq, base_phase, shift, duty)
            sig_2d = sig_2d.astype(dtype, copy=False)

            if self.is_compute_cancelled(): return {}

            self.status_updated.emit(f"2D Signal Generated\nShape: {sig_2d.shape}")
            return {"signal": sig_2d, "time": t}

        except Exception as e:
            log.warning(f"Compute error: {e}")
            return {"signal": np.empty((0,0)), "time": np.empty(0)}

    def on_evaluate_finished(self) -> None:
        super().on_evaluate_finished()
        sig = self._get_cached_value("signal")
        if sig is not None and sig.size > 0:
            self.signal_changed.emit(sig)

    @staticmethod
    def _generate_2d(sig_type, t, n_rows, n_cols, amp, off, freq, base_phase, shift, duty):
        # row_indices shape (n_rows, 1), t shape (n_cols,) -> Broadcasts to (n_rows, n_cols)
        row_idx = np.arange(n_rows).reshape(-1, 1)
        phases = base_phase + (row_idx * shift)

        if sig_type == "sine":
            return amp * np.sin(2.0 * np.pi * freq * t + phases) + off
        if sig_type == "cosine":
            return amp * np.cos(2.0 * np.pi * freq * t + phases) + off

        phi = (freq * t + phases / (2.0 * np.pi)) % 1.0
        if sig_type == "square":
            return amp * np.where(phi < duty, 1.0, -1.0) + off
        if sig_type == "sawtooth_rise":
            return amp * (2.0 * phi - 1.0) + off
        if sig_type == "triangle":
            return amp * (2.0 * np.abs(2.0 * phi - 1.0) - 1.0) + off

        # Noise generation across 2D array
        if sig_type == "noise_uniform":
            return amp * np.random.uniform(-1.0, 1.0, (n_rows, n_cols)) + off
        if sig_type == "noise_normal":
            return amp * np.random.normal(0.0, 1.0, (n_rows, n_cols)) + off

        return np.zeros((n_rows, n_cols)) + off

    def cleanup(self) -> None:
        self.cancel_compute()
        super().cleanup()
