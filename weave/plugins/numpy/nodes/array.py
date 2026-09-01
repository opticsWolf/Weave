# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf
SPDX-License-Identifier: LGPL-3.0-only

numpy_array_node.py
-------------------
Refactored multidimensional NumPy array generator node.
Updated layout logic: shape and dtype labels remain at the bottom,
separated from dynamic dimension spinners by a separator line.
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
    QSpinBox,
)
from weave.widgets.separator_line import SeparatorLine
from weave.node.base import VerticalSizePolicy
from weave.node.threaded import ThreadedNode
from weave.registry import register_node
from weave.widgetcore import WidgetCore, PortRole
from weave.logger import get_logger

log = get_logger("NumpyArrayNode")

# ── Module-level constants ─────────────────────────────────────────────────

_FILL_MODES: Tuple[Tuple[str, str], ...] = (
    ("Zeros",          "zeros"),
    ("Ones",           "ones"),
    ("Full",           "full"),
    ("Rand Uniform",   "random_uniform"),
    ("Rand Normal",    "random_normal"),
    ("Eye / Identity", "eye"),
)

_DTYPE_OPTIONS: Tuple[Tuple[str, str], ...] = (
    ("float64",    "float64"),
    ("float32",    "float32"),
    ("int64",      "int64"),
    ("int32",      "int32"),
    ("complex128", "complex128"),
    ("bool",       "bool"),
)


# ══════════════════════════════════════════════════════════════════════════════
# NumpyArrayNode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class NumpyArrayNode(ThreadedNode):
    """Threaded multidimensional NumPy array generator with dynamic per-dimension controls."""
    node_state_api = 1   # owns a hand-written state dict

    MAX_DIMS: ClassVar[int] = 8
    _DEFAULT_DIM_SIZE: ClassVar[int] = 3

    array_changed = Signal(object)
    status_updated = Signal(str)

    node_class:           ClassVar[str]                 = "NumPy"
    node_subclass:        ClassVar[str]                 = "Generator"
    node_name:            ClassVar[Optional[str]]       = "NumPy Array"
    node_description:     ClassVar[Optional[str]]       = (
        "Builds a multidimensional NumPy array with dynamic per-dimension controls"
    )
    node_tags:            ClassVar[Optional[List[str]]] = [
        "numpy", "array", "ndarray", "matrix",
        "generator", "multidimensional", "primitive",
    ]
    node_icon:            ClassVar[str]                 = "grid-dots"
    vertical_size_policy: ClassVar[VerticalSizePolicy]  = VerticalSizePolicy.FIT

    # ── Construction ──────────────────────────────────────────────────────────

    def __init__(
        self,
        title: str = "Numpy Array",
        initial_dims: int = 1,
        **kwargs: Any,
    ) -> None:
        super().__init__(title=title, **kwargs)

        # 1. Graph ports
        self.add_output("array", "ndarray")
        self.add_input("dims", "int")

        # 2. Layout + WidgetCore
        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        # 3. Dims spinbox (BIDIRECTIONAL)
        self._spin_dims = QSpinBox()
        self._spin_dims.setRange(1, self.MAX_DIMS)
        self._spin_dims.setValue(initial_dims)
        self._spin_dims.setMinimumWidth(60)
        form.addRow("Dims:", self._spin_dims)
        self._widget_core.register_widget(
            "dims", self._spin_dims,
            role=PortRole.BIDIRECTIONAL, datatype="int", default=1,
            add_to_layout=False,
        )

        form.addRow(SeparatorLine())

        # 4. Fill mode (INTERNAL)
        self._combo_fill = QComboBox()
        for label, value in _FILL_MODES:
            self._combo_fill.addItem(label, userData=value)
        form.addRow("Fill:", self._combo_fill)
        self._widget_core.register_widget(
            "fill_type", self._combo_fill,
            role=PortRole.INTERNAL, datatype="str", default="zeros",
            add_to_layout=False,
        )

        # 5. Fill value spinbox (INTERNAL)
        self._label_fill_val = QLabel("Value:")
        self._spin_fill_val = QDoubleSpinBox()
        self._spin_fill_val.setRange(-1e9, 1e9)
        self._spin_fill_val.setValue(0.0)
        self._spin_fill_val.setDecimals(6)
        self._spin_fill_val.setMinimumWidth(100)
        form.addRow(self._label_fill_val, self._spin_fill_val)

        self._widget_core.register_widget(
            "label_fill_val", self._label_fill_val,
            role=PortRole.DISPLAY, datatype="str", add_to_layout=False
        )
        self._widget_core.register_widget(
            "fill_value", self._spin_fill_val,
            role=PortRole.INTERNAL, datatype="float", default=0.0,
            add_to_layout=False,
        )

        # 6. Dtype (INTERNAL)
        self._combo_dtype = QComboBox()
        for label, value in _DTYPE_OPTIONS:
            self._combo_dtype.addItem(label, userData=value)
        form.addRow("Dtype:", self._combo_dtype)
        self._widget_core.register_widget(
            "dtype", self._combo_dtype,
            role=PortRole.INTERNAL, datatype="str", default="float64",
            add_to_layout=False,
        )

        # 7. Separator for dynamic section (Static part)
        form.addRow(SeparatorLine())

        # 8. Dynamic dimension state
        self._current_dims: int = 0

        # 9. FOOTER SECTION: Separator and Status Label
        # We define these now, but we'll manage their position in the form layout
        self._footer_sep = SeparatorLine()
        self._label_status = QLabel("Idle")
        self._label_status.setEnabled(False)
        self._label_status.setWordWrap(True)
        self._label_status.setMinimumWidth(160)

        # Add them to the layout; they will be pushed down as we add rows above them
        form.addRow(self._footer_sep)
        form.addRow(self._label_status)

        self._widget_core.register_widget(
            "status", self._label_status,
            role=PortRole.DISPLAY, datatype="str", default="Idle",
            add_to_layout=False,
        )

        # 10. Mount & patch
        self.set_content_widget(self._widget_core)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()
        if hasattr(self._widget_core, 'refresh_widget_palettes'):
            self._widget_core.refresh_widget_palettes()

        # 11. V6 Declarative Visibility Contract
        self._widget_core.bind_visibility(
            trigger_port="fill_type",
            mapping={"full": ["fill_value", "label_fill_val"]}
        )

        # 12. Build initial dim rows
        with self._widget_core.suppress_signals():
            self._set_dims(initial_dims)

        # 13. Cross-thread UI wiring
        self.status_updated.connect(self._on_status_updated)

        # 14. Initial structural sync
        self.on_ui_change()

    # ── Dynamic dimension management ──────────────────────────────────────────

    def _set_dims(self, new_dims: int) -> None:
        """Grow or shrink the dim-widget/port set to *new_dims*."""
        new_dims = max(1, min(self.MAX_DIMS, new_dims))
        old_dims = self._current_dims

        if new_dims > old_dims:
            for d in range(old_dims, new_dims):
                self._add_dim(d)
        elif new_dims < old_dims:
            self._remove_dims(new_dims, old_dims)

        self._current_dims = new_dims

    def _add_dim(self, d: int) -> None:
        """Add a QSpinBox row for dimension *d* and register the matching input port."""
        form: QFormLayout = self._widget_core.layout()
        port_name = f"dim_{d}"

        spin = QSpinBox()
        spin.setRange(1, 9_999)
        spin.setValue(self._DEFAULT_DIM_SIZE)
        spin.setMinimumWidth(80)

        # Insert BEFORE the footer (the footer consists of the last 2 rows: sep + status)
        # FormLayout.rowCount() - 2 gives us the index where the footer starts.
        insertion_idx = form.rowCount() - 2
        form.insertRow(insertion_idx, f"Dim {d}:", spin)

        self._widget_core.register_widget(
            port_name, spin,
            role=PortRole.BIDIRECTIONAL, datatype="int",
            default=self._DEFAULT_DIM_SIZE,
            add_to_layout=False,
        )

        self.add_input(port_name, "int")

    def _remove_dims(self, from_idx: int, to_idx: int) -> None:
        """Remove dim widgets from *to_idx - 1* down to *from_idx*."""
        form: QFormLayout = self._widget_core.layout()

        for d in range(to_idx - 1, from_idx - 1, -1):
            port_name = f"dim_{d}"
            spin = self._widget_core.unregister_widget(port_name)
            if spin is not None:
                try:
                    form.removeRow(spin)
                except Exception as exc:
                    log.warning(f"NumpyArrayNode: removeRow failed for dim {d}: {exc}")

        port_names = [f"dim_{d}" for d in range(from_idx, to_idx)]
        self.remove_ports(port_names, is_output=False)

    # ── Structural sync ───────────────────────────────────────────────────────

    def on_ui_change(self) -> None:
        """Centralised structural sync."""
        try:
            dims_val = self._widget_core.get_port_value("dims")
            if dims_val is not None:
                new_dims = int(dims_val)
                if new_dims != self._current_dims:
                    self._set_dims(new_dims)
                    if hasattr(self._widget_core, 'refresh_widget_palettes'):
                        self._widget_core.refresh_widget_palettes()
        except Exception as exc:
            log.error(f"Exception in NumpyArrayNode.on_ui_change: {exc}")

        if hasattr(self._widget_core, 'resume_content_notify'):
            self._widget_core.resume_content_notify(True)

        super().on_ui_change()

    # ── Computation ───────────────────────────────────────────────────────────

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        """Build the ndarray from current state."""
        _EMPTY = np.array([], dtype=np.float64)

        if self.is_compute_cancelled():
            return {"array": _EMPTY}

        try:
            dims_val = inputs.get("dims")
            new_dims = max(1, min(self.MAX_DIMS, int(dims_val) if dims_val is not None else 1))

            shape: List[int] = []
            for d in range(new_dims):
                size_val = inputs.get(f"dim_{d}")
                size = int(size_val) if size_val is not None else self._DEFAULT_DIM_SIZE
                shape.append(max(1, size))
            if not shape:
                shape = [1]

            dtype = np.dtype(inputs.get("dtype", "float64"))
            mode = inputs.get("fill_type", "zeros")

            if mode == "zeros":
                arr = np.zeros(shape, dtype=dtype)
            elif mode == "ones":
                arr = np.ones(shape, dtype=dtype)
            elif mode == "full":
                fill_val = float(inputs.get("fill_value", 0.0))
                arr = np.full(shape, fill_val, dtype=dtype)
            elif mode == "random_uniform":
                arr = np.random.uniform(0.0, 1.0, shape).astype(dtype)
            elif mode == "random_normal":
                arr = np.random.normal(0.0, 1.0, shape).astype(dtype)
            elif mode == "eye":
                rows = shape[0]
                cols = shape[1] if len(shape) > 1 else shape[0]
                eye_2d = np.eye(rows, cols, dtype=dtype)
                if len(shape) == 1:
                    arr = np.ones(shape, dtype=dtype)
                elif len(shape) == 2:
                    arr = eye_2d
                else:
                    arr = np.zeros(shape, dtype=dtype)
                    idx: List[Any] = [slice(None), slice(None)]
                    idx += [0] * (len(shape) - 2)
                    arr[tuple(idx)] = eye_2d
            else:
                arr = np.zeros(shape, dtype=dtype)

            if self.is_compute_cancelled():
                return {"array": _EMPTY}

            shape_str = "×".join(str(d) for d in arr.shape) or "scalar"
            self.status_updated.emit(f"Shape: ({shape_str})\nDtype: {arr.dtype}")

            return {"array": arr}

        except Exception as exc:
            log.error(f"Exception in NumpyArrayNode.compute: {exc}")
            self.status_updated.emit(f"Error: {exc}")
            return {"array": _EMPTY}

    @Slot(str)
    def _on_status_updated(self, text: str) -> None:
        """Cosmetic UI update via push_display."""
        try:
            self._widget_core.push_display("status", text)
        except RuntimeError:
            pass

    def on_evaluate_finished(self) -> None:
        super().on_evaluate_finished()
        result = self._get_cached_value("array")
        if result is not None:
            self.array_changed.emit(result)

    # ── Serialisation ─────────────────────────────────────────────────────────

    def get_state(self) -> Dict[str, Any]:
        state = super().get_state()
        state["numpy_array_node"] = {
            "num_dims": self._current_dims,
            "dim_sizes": {
                str(d): self._widget_core.get_port_value(f"dim_{d}")
                for d in range(self._current_dims)
            },
        }
        return state

    def restore_state(self, state: Dict[str, Any]) -> None:
        super().restore_state(state)

        ns = state.get("numpy_array_node", {})
        num_dims = ns.get("num_dims", 1)

        # 1. Remove stale dim ports
        stale_dim_ports = [p.name for p in self.inputs if p.name.startswith("dim_")]
        if stale_dim_ports:
            self.remove_ports(stale_dim_ports)

        # 2. Tear down stale dim widget bindings
        form: QFormLayout = self._widget_core.layout()
        for d in range(self._current_dims):
            port_name = f"dim_{d}"
            spin = self._widget_core.unregister_widget(port_name)
            if spin is not None:
                try:
                    form.removeRow(spin)
                except Exception:
                    pass
        self._current_dims = 0

        # 3. Rebuild structure
        with self._widget_core.suppress_signals():
            self._widget_core.apply_port_value("dims", num_dims)
            self._set_dims(num_dims)

            for d_str, size in ns.get("dim_sizes", {}).items():
                port_name = f"dim_{int(d_str)}"
                if self._widget_core.has_binding(port_name):
                    self._widget_core.apply_port_value(port_name, int(size))

        if hasattr(self._widget_core, 'refresh_widget_palettes'):
            self._widget_core.refresh_widget_palettes()

    # ── Cleanup ───────────────────────────────────────────────────────────────

    def cleanup(self) -> None:
        self.cancel_compute()
        try:
            self.status_updated.disconnect(self._on_status_updated)
        except RuntimeError:
            pass
        super().cleanup()
