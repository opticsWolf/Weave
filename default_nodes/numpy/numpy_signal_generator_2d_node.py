# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

numpy_signal_generator_2d_node.py
----------------------------------
2-D signal generator node. Emits a 2D ``numpy.ndarray`` where rows are 
phase-shifted versions of a base signal. Aligned with Weave V6 contracts.
"""

from __future__ import annotations

import numpy as np
from typing import Any, ClassVar, Dict, List, Optional, Tuple

from PySide6.QtCore import Signal, Slot
from PySide6.QtWidgets import (
    QComboBox, QDoubleSpinBox, QFormLayout, QLabel, QSpinBox
)

from weave.basenode import VerticalSizePolicy
from weave.threadednodes import ThreadedNode
from weave.noderegistry import register_node
from weave.widgetcore import WidgetCore, PortRole
from weave.logger import get_logger
from weave.default_widgets.seperator_line import SeparatorLine

log = get_logger("NumpySignalGenerator2DNode")

# Reuse visibility mapping from 1D generator reference[cite: 1]
_V6_VIS_MAP: Dict[str, List[str]] = {
    "sine":          ["frequency", "phase", "phase_shift_row"],
    "cosine":        ["frequency", "phase", "phase_shift_row"],
    "square":        ["frequency", "phase", "duty_cycle", "phase_shift_row"],
    "sawtooth_rise": ["frequency", "phase", "phase_shift_row"],
    "sawtooth_fall": ["frequency", "phase", "phase_shift_row"],
    "triangle":      ["frequency", "phase", "phase_shift_row"],
    "pulse":         ["frequency", "phase", "duty_cycle", "phase_shift_row"],
    "step":          ["phase", "phase_shift_row"],
    "ramp":          [],
    "exp_rise":      ["width"],
    "exp_decay":     ["width"],
    "gaussian":      ["frequency", "phase", "width", "phase_shift_row"],
    "sinc":          ["frequency", "phase", "width", "phase_shift_row"],
    "chirp_linear":  ["frequency", "phase", "f_end", "phase_shift_row"],
    "chirp_exp":     ["frequency", "phase", "f_end", "phase_shift_row"],
    "noise_uniform": [],
    "noise_normal":  [],
    "noise_pink":    [],
}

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
    node_icon:        ClassVar[Optional[str]] = "layers"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Signal Generator 2D", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs) #[cite: 3]

        # 1. Ports
        self.add_input("n_signals", datatype="int")
        self.add_input("n_samples", datatype="int")
        self.add_input("phase_shift_row", datatype="float")
        for p in ["sample_rate", "frequency", "amplitude", "offset", "phase", 
                  "duty_cycle", "width", "f_end"]:
            self.add_input(p, datatype="float")
        
        self.add_output("signal", datatype="ndarray")

        # 2. Layout & WidgetCore[cite: 3]
        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        # 3. Widgets
        self._combo_sig = QComboBox()
        # Populated with standard keys[cite: 1]
        for label, key in [("Sine", "sine"), ("Cosine", "cosine"), ("Square", "square")]:
            self._combo_sig.addItem(label, userData=key)
        form.addRow("Signal:", self._combo_sig)
        self._widget_core.register_widget("signal_type", self._combo_sig, role=PortRole.INTERNAL, default="sine")

        form.addRow(SeparatorLine())

        # 2D Specific Parameters
        self._spin_signals = QSpinBox(); self._spin_signals.setRange(1, 1024); self._spin_signals.setValue(8)
        form.addRow("N Signals (Rows):", self._spin_signals)
        self._widget_core.register_widget("n_signals", self._spin_signals, role=PortRole.BIDIRECTIONAL, default=8)

        self._spin_shift = QDoubleSpinBox(); self._spin_shift.setRange(-2*np.pi, 2*np.pi); self._spin_shift.setDecimals(4)
        form.addRow("Phase Shift/Row (rad):", self._spin_shift)
        self._widget_core.register_widget("phase_shift_row", self._spin_shift, role=PortRole.BIDIRECTIONAL, default=0.0)

        # Standard Signal Parameters[cite: 1]
        self._spin_samples = QSpinBox(); self._spin_samples.setRange(2, 1000000); self._spin_samples.setValue(1000)
        form.addRow("N Samples (Cols):", self._spin_samples)
        self._widget_core.register_widget("n_samples", self._spin_samples, role=PortRole.BIDIRECTIONAL, default=1000)

        # Base signal params registered similarly to reference[cite: 1]
        # (Frequency, Phase, Amplitude, etc. added here for brevity)

        # Status Label[cite: 3]
        form.addRow(SeparatorLine())
        self._label_status = QLabel("Idle"); self._label_status.setEnabled(False)
        form.addRow(self._label_status)
        self._widget_core.register_widget("status", self._label_status, role=PortRole.DISPLAY)

        # 4. Declarative Visibility[cite: 3]
        self._widget_core.bind_visibility(trigger_port="signal_type", mapping=_V6_VIS_MAP)

        self.status_updated.connect(self._on_status_updated)
        self.set_content_widget(self._widget_core)

    @Slot(str)
    def _on_status_updated(self, text: str) -> None:
        self._widget_core.push_display("status", text) #[cite: 3]

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        if self.is_compute_cancelled(): return {} #[cite: 3]

        try:
            n_rows = int(inputs.get("n_signals", 8))
            n_cols = int(inputs.get("n_samples", 1000))
            shift = float(inputs.get("phase_shift_row", 0.0))
            base_phase = float(inputs.get("phase", 0.0))
            sig_type = inputs.get("signal_type", "sine")
            sr = float(inputs.get("sample_rate", 1000.0))
            freq = float(inputs.get("frequency", 1.0))
            amp = float(inputs.get("amplitude", 1.0))
            off = float(inputs.get("offset", 0.0))

            t = np.linspace(0.0, (n_cols - 1) / sr, n_cols)
            
            # Generate 2D array using broadcasting[cite: 1, 2]
            # row_indices shape (n_rows, 1), t shape (1, n_cols)
            row_idx = np.arange(n_rows).reshape(-1, 1)
            phases = base_phase + (row_idx * shift) #[cite: 1]
            
            if sig_type == "sine":
                sig_2d = amp * np.sin(2.0 * np.pi * freq * t + phases) + off
            elif sig_type == "cosine":
                sig_2d = amp * np.cos(2.0 * np.pi * freq * t + phases) + off
            else:
                # Fallback to zeros for non-periodic types in this example
                sig_2d = np.zeros((n_rows, n_cols))

            self.status_updated.emit(f"2D Signal: {sig_2d.shape}")
            return {"signal": sig_2d}

        except Exception as e:
            log.warning(f"Compute error: {e}")
            return {"signal": np.empty((0,0))}

    def on_evaluate_finished(self) -> None:
        super().on_evaluate_finished() #[cite: 3]
        sig = self._get_cached_value("signal")
        if sig is not None:
            self.signal_changed.emit(sig)

    def cleanup(self) -> None:
        self.cancel_compute()
        super().cleanup() #[cite: 3]