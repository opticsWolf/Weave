# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

numpy_complex_combiner_node.py
-------------------------------
Combines two numeric inputs into a single complex-valued NumPy array.
Adheres to Weave Framework Custom Node V6 Rules.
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
)

from weave.node.basenode import VerticalSizePolicy
from weave.node.threadednodes import ThreadedNode
from weave.noderegistry import register_node
from weave.widgetcore import WidgetCore, PortRole
from weave.default_widgets.seperator_line import SeparatorLine
from weave.logger import get_logger

log = get_logger("NumpyComplexCombinerNode")


# ── Module-level constants ─────────────────────────────────────────────────

_MISMATCH_OPTIONS: Tuple[Tuple[str, str], ...] = (
    ("Truncate", "truncate"),
    ("Continue", "continue"),
    ("Fill",     "fill"),
)


# =============================================================================
# NumpyComplexCombinerNode
# =============================================================================

@register_node
class NumpyComplexCombinerNode(ThreadedNode):
    """
    Combines real and imaginary inputs into a complex128 ndarray.
    Threaded execution per V6 §1.
    """

    array_changed = Signal(object)
    status_updated = Signal(str)

    node_class:       ClassVar[str]           = "NumPy"
    node_subclass:    ClassVar[str]           = "Generator"
    node_name:        ClassVar[Optional[str]] = "Complex Combiner"
    node_description: ClassVar[Optional[str]] = (
        "Combines real and imaginary inputs into a complex128 ndarray"
    )
    node_tags: ClassVar[List[str]] = [
        "numpy", "complex", "combiner", "array", "real", "imaginary",
        "generator", "primitive",
    ]
    node_icon:        ClassVar[Optional[str]] = "grid-dots"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Complex Combiner", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        # ── 1. Add ports per V6 §2 ──────────────────────────────────────
        # BIDIRECTIONAL role handles graph-to-widget fallback natively.
        self.add_input("real", datatype="ndarray")
        self.add_input("imag", datatype="ndarray")
        self.add_output("array", datatype="ndarray")

        # ── 2. Layout + WidgetCore per V6 §3 ────────────────────────────
        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        # ── 3. Widgets & Registration per V6 §3 & §5 ────────────────────
        
        # Mismatch behaviour (INTERNAL)
        self._combo_mismatch = QComboBox()
        for label, value in _MISMATCH_OPTIONS:
            self._combo_mismatch.addItem(label, userData=value)
        form.addRow("Mismatch:", self._combo_mismatch)
        self._widget_core.register_widget(
            "mismatch_mode", self._combo_mismatch,
            role=PortRole.INTERNAL, datatype="string", default="truncate",
            add_to_layout=False
        )

        form.addRow(SeparatorLine())

        # BIDIRECTIONAL widgets (fallback scalars)
        self._spin_real = QDoubleSpinBox()
        self._spin_real.setRange(-1e9, 1e9)
        self._spin_real.setValue(0.0)
        self._spin_real.setDecimals(6)
        self._spin_real.setMinimumWidth(110)
        form.addRow("Real Fallback:", self._spin_real)
        self._widget_core.register_widget(
            "real", self._spin_real,
            role=PortRole.BIDIRECTIONAL, datatype="float", default=0.0,
            add_to_layout=False
        )

        self._spin_imag = QDoubleSpinBox()
        self._spin_imag.setRange(-1e9, 1e9)
        self._spin_imag.setValue(0.0)
        self._spin_imag.setDecimals(6)
        self._spin_imag.setMinimumWidth(110)
        form.addRow("Imag Fallback:", self._spin_imag)
        self._widget_core.register_widget(
            "imag", self._spin_imag,
            role=PortRole.BIDIRECTIONAL, datatype="float", default=0.0,
            add_to_layout=False
        )

        # FOOTER SECTION
        form.addRow(SeparatorLine())
        self._label_status = QLabel("Idle")
        self._label_status.setEnabled(False)
        self._label_status.setWordWrap(True)
        form.addRow(self._label_status)
        
        self._widget_core.register_widget(
            "status", self._label_status, 
            role=PortRole.DISPLAY, datatype="string", default="Idle", 
            add_to_layout=False
        )

        # ── 4. Mount & Patch per V6 §3 ──────────────────────────────────
        self.set_content_widget(self._widget_core)
        
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()
        if hasattr(self._widget_core, 'refresh_widget_palettes'):
            self._widget_core.refresh_widget_palettes()

        # Cross-thread wiring for V6 status updates
        self.status_updated.connect(self._on_status_updated)
        self.on_ui_change()

    @Slot(str)
    def _on_status_updated(self, text: str) -> None:
        """V6 §7: Cosmetic UI update via push_display. Bypasses eval fence."""
        try:
            self._widget_core.push_display("status", text)
        except RuntimeError:
            pass

    # ── Helpers (Pure Logic) ─────────────────────────────────────────

    @staticmethod
    def _to_float64(value: Any, component: str) -> np.ndarray:
        """Convert input to a float64 ndarray."""
        if value is None:
            return np.array([0.0], dtype=np.float64)

        if isinstance(value, (bool, int, float)):
            return np.array([float(value)], dtype=np.float64)

        if isinstance(value, (list, tuple)):
            arr = np.asarray(value, dtype=np.float64)
            return arr.reshape(1) if arr.ndim == 0 else arr

        if isinstance(value, np.ndarray):
            if np.issubdtype(value.dtype, np.complexfloating):
                part = value.real if component == "real" else value.imag
                return part.astype(np.float64)
            return value.astype(np.float64)

        return np.array([0.0], dtype=np.float64)

    @staticmethod
    def _reduce_dims(arr: np.ndarray, target_ndim: int) -> np.ndarray:
        if arr.ndim <= target_ndim:
            return arr
        leading = arr.ndim - target_ndim
        merged  = int(np.prod(arr.shape[:leading + 1]))
        return arr.reshape((merged,) + arr.shape[leading + 1:])

    @staticmethod
    def _align_length(re_arr: np.ndarray, im_arr: np.ndarray, mode: str) -> Tuple[np.ndarray, np.ndarray]:
        lr, li = re_arr.shape[0], im_arr.shape[0]
        if lr == li:
            return re_arr, im_arr

        if mode == "truncate":
            n = min(lr, li)
            return re_arr[:n], im_arr[:n]

        n = max(lr, li)
        if mode == "continue":
            if lr < n:
                pad = np.repeat(re_arr[-1:], n - lr, axis=0)
                re_arr = np.concatenate([re_arr, pad], axis=0)
            if li < n:
                pad = np.repeat(im_arr[-1:], n - li, axis=0)
                im_arr = np.concatenate([im_arr, pad], axis=0)
        elif mode == "fill":
            if lr < n:
                pad = np.zeros((n - lr,) + re_arr.shape[1:], dtype=re_arr.dtype)
                re_arr = np.concatenate([re_arr, pad], axis=0)
            if li < n:
                pad = np.zeros((n - li,) + im_arr.shape[1:], dtype=im_arr.dtype)
                im_arr = np.concatenate([im_arr, pad], axis=0)
        return re_arr, im_arr

    # ── Background Computation ───────────────────────────────────────

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        """Execute the complex combination logic on a background thread."""
        _EMPTY = np.array([], dtype=np.complex128)

        if self.is_compute_cancelled():
            return {"array": _EMPTY}

        try:
            mode = str(inputs.get("mismatch_mode", "truncate")).lower()

            # Bidirectional inputs: will contain graph data OR spinbox value
            re_arr = self._to_float64(inputs.get("real"), "real")
            im_arr = self._to_float64(inputs.get("imag"), "imag")

            # Dimension alignment
            if re_arr.ndim != im_arr.ndim:
                target_ndim = min(re_arr.ndim, im_arr.ndim)
                if re_arr.ndim > target_ndim:
                    re_arr = self._reduce_dims(re_arr, target_ndim)
                if im_arr.ndim > target_ndim:
                    im_arr = self._reduce_dims(im_arr, target_ndim)

            # Axis-0 length alignment
            if re_arr.shape[0] != im_arr.shape[0]:
                re_arr, im_arr = self._align_length(re_arr, im_arr, mode)

            result = (re_arr + 1j * im_arr).astype(np.complex128)
            
            if self.is_compute_cancelled():
                return {"array": _EMPTY}

            shape_str = "×".join(str(d) for d in result.shape) or "scalar"
            self.status_updated.emit(f"Shape: ({shape_str})\nDtype: complex128")

            return {"array": result}

        except Exception as exc:
            self.status_updated.emit(f"Error: {exc}")
            return {"array": _EMPTY}

    def on_evaluate_finished(self) -> None:
        """Main-thread completion hook per V6 §6 & §8."""
        super().on_evaluate_finished() 
        result = self._get_cached_value("array")
        if result is not None:
            self.array_changed.emit(result)

    def cleanup(self) -> None:
        """Teardown hooks per V6 §8."""
        self.cancel_compute()
        try:
            self.status_updated.disconnect(self._on_status_updated)
        except (RuntimeError, TypeError):
            pass
        super().cleanup()