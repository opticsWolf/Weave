# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf
SPDX-License-Identifier: Apache-2.0

numpy_range_nd_node.py
----------------------
Generalized N-dimensional range array generator node.
Creates dynamic per-dimension controls for start, stop, and step/num parameters.
Aligned with V6 contracts: declarative visibility, push_display, and pinned footer.
"""
from __future__ import annotations

import numpy as np
from functools import reduce
from typing import Any, ClassVar, Dict, List, Optional, Tuple

from PySide6.QtCore import Signal, Slot
from PySide6.QtWidgets import (
    QComboBox,
    QDoubleSpinBox,
    QFormLayout,
    QLabel,
    QSpinBox,
)
from weave.default_widgets.seperator_line import SeparatorLine
from weave.basenode import VerticalSizePolicy
from weave.threadednodes import ThreadedNode
from weave.noderegistry import register_node
from weave.widgetcore import WidgetCore, PortRole
from weave.logger import get_logger

log = get_logger("NumpyRangeNDNode")

# ── Module-level constants ─────────────────────────────────────────────────

_FILL_MODES: Tuple[Tuple[str, str], ...] = (
    ("Zeros",          "zeros"),
    ("Ones",           "ones"),
    ("Full",           "full"),
    ("Random Uniform", "random_uniform"),
)
_DTYPE_OPTIONS: Tuple[Tuple[str, str], ...] = (
    ("float64",    "float64"),
    ("float32",    "float32"),
    ("int64",      "int64"),
    ("int32",      "int32"),
    ("complex128", "complex128"),
)
_GEN_MODES: Tuple[Tuple[str, str], ...] = (
    ("Arange", "arange"), 
    ("Linspace", "linspace")
)

_RESULT_MODES: Tuple[Tuple[str, str], ...] = (
    ("Shape Fill", "shape_fill"),
    ("Meshgrid Stack", "meshgrid_stack"),
    ("Outer Product", "outer"),
    ("Column Stack", "column_stack"),
)

# ══════════════════════════════════════════════════════════════════════════════

@register_node
class NumpyRangeNDNode(ThreadedNode):
    """Generalized N-dimensional range array generator with dynamic UI."""

    MAX_DIMS: ClassVar[int] = 8
    _DEFAULT_SIZE: ClassVar[int] = 10
    
    array_changed = Signal(object)
    status_updated = Signal(str)
    
    node_class:       ClassVar[str]           = "NumPy"
    node_subclass:    ClassVar[str]           = "Generator"
    node_name:        ClassVar[Optional[str]] = "Numpy Range ND"
    node_description: ClassVar[Optional[str]] = (
        "Generates N-D arrays with dynamic per-dimension range controls (arange/linspace)"
    )
    node_tags: ClassVar[List[str]] = [
        "numpy", "range", "ndarray", "generator", "multidimensional", "primitive",
    ]
    node_icon:        ClassVar[Optional[str]] = "grid-dots"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Range ND", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)
        
        # 1. Ports
        self.add_output("array", datatype="ndarray")
        self.add_input("dims", "int")
        
        # 2. Layout + WidgetCore
        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)
        
        # 3. Static Configuration Widgets
        self._spin_dims = QSpinBox()
        self._spin_dims.setRange(1, self.MAX_DIMS)
        self._spin_dims.setValue(1)
        self._spin_dims.setMinimumWidth(60)
        form.addRow("Dims:", self._spin_dims)
        self._widget_core.register_widget(
            "dims", self._spin_dims,
            role=PortRole.BIDIRECTIONAL, datatype="int", default=1, add_to_layout=False,
        )
        
        form.addRow(SeparatorLine())
        
        self._combo_gen_mode = QComboBox()
        for label, value in _GEN_MODES:
            self._combo_gen_mode.addItem(label, userData=value)
        form.addRow("Gen Mode:", self._combo_gen_mode)
        self._widget_core.register_widget(
            "gen_mode", self._combo_gen_mode,
            role=PortRole.INTERNAL, datatype="str", default="arange", add_to_layout=False,
        )
        
        self._combo_result_mode = QComboBox()
        for label, value in _RESULT_MODES:
            self._combo_result_mode.addItem(label, userData=value)
        form.addRow("Result Mode:", self._combo_result_mode)
        self._widget_core.register_widget(
            "result_mode", self._combo_result_mode,
            role=PortRole.INTERNAL, datatype="str", default="shape_fill", add_to_layout=False,
        )
        
        self._combo_fill = QComboBox()
        for label, value in _FILL_MODES:
            self._combo_fill.addItem(label, userData=value)
        form.addRow("Fill:", self._combo_fill)
        self._widget_core.register_widget(
            "fill_type", self._combo_fill,
            role=PortRole.INTERNAL, datatype="str", default="zeros", add_to_layout=False,
        )
        
        self._label_fill_val = QLabel("Value:")
        self._spin_fill_val = QDoubleSpinBox()
        self._spin_fill_val.setRange(-1e9, 1e9)
        self._spin_fill_val.setValue(0.0)
        form.addRow(self._label_fill_val, self._spin_fill_val)
        
        self._widget_core.register_widget(
            "label_fill_val", self._label_fill_val, role=PortRole.DISPLAY, add_to_layout=False
        )
        self._widget_core.register_widget(
            "fill_value", self._spin_fill_val, role=PortRole.INTERNAL, default=0.0, add_to_layout=False
        )
        
        self._combo_dtype = QComboBox()
        for label, value in _DTYPE_OPTIONS:
            self._combo_dtype.addItem(label, userData=value)
        form.addRow("Dtype:", self._combo_dtype)
        self._widget_core.register_widget(
            "dtype", self._combo_dtype, role=PortRole.INTERNAL, default="float64", add_to_layout=False
        )

        # 4. Footer Status Section (Pinned at the bottom)
        self._footer_sep = SeparatorLine()
        self._label_status = QLabel("Idle")
        self._label_status.setEnabled(False)
        self._label_status.setWordWrap(True)
        form.addRow(self._footer_sep)
        form.addRow(self._label_status)
        
        # Registering footer elements once here. They will stay at the bottom of the registry.
        self._widget_core.register_widget(
            "status_sep", self._footer_sep, role=PortRole.DISPLAY, add_to_layout=False
        )
        self._widget_core.register_widget(
            "status", self._label_status, role=PortRole.DISPLAY, default="Idle", add_to_layout=False
        )
                
        # 5. Dynamic State
        self._current_dims: int = 0
        self._dim_widgets: Dict[int, List[Any]] = {} 
        
        # 6. Mount & Visibility
        self.set_content_widget(self._widget_core)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()

        # Static visibility bindings
        self._widget_core.bind_visibility(
            trigger_port="fill_type",
            mapping={
                "full": ["fill_value", "label_fill_val"],
                "Full": ["fill_value", "label_fill_val"]
            }
        )
            
        # 7. Initial Build
        with self._widget_core.suppress_signals():
            self._set_dims(1)

        # 8. Signals
        self.status_updated.connect(self._on_status_updated)

    # ── Dynamic dimension management ──────────────────────────────────────────

    def _set_dims(self, new_dims: int) -> None:
        """Grow or shrink the dimension parameter rows."""
        new_dims = max(1, min(self.MAX_DIMS, new_dims))
        if new_dims == self._current_dims:
            return

        self._widget_core.setUpdatesEnabled(False)
        try:
            # Unregister status elements briefly from the registry so we can append them at the end
            # This affects ONLY the Mirror Panel; the widgets stay safe in the node layout
            self._widget_core.unregister_widget("status_sep")
            self._widget_core.unregister_widget("status")

            if new_dims > self._current_dims:
                for d in range(self._current_dims, new_dims):
                    self._add_dim(d)
            elif new_dims < self._current_dims:
                self._remove_dims(new_dims, self._current_dims)
            
            self._current_dims = new_dims
            self._refresh_nd_visibility_rules()
            
            # Re-register status elements to push them to the bottom of the Mirror Panel
            self._widget_core.register_widget(
                "status_sep", self._footer_sep, role=PortRole.DISPLAY, add_to_layout=False
            )
            self._widget_core.register_widget(
                "status", self._label_status, role=PortRole.DISPLAY, 
                default=self._label_status.text(), add_to_layout=False
            )
            
        finally:
            self._widget_core.setUpdatesEnabled(True)

    def _refresh_nd_visibility_rules(self) -> None:
        """Update visibility mapping using pretty IDs."""
        mapping = {"arange": [], "linspace": [], "Arange": [], "Linspace": []}
        for d in range(self._current_dims):
            mapping["arange"].append(f"Step {d}")
            mapping["Arange"].append(f"Step {d}")
            mapping["linspace"].append(f"Num {d}")
            mapping["Linspace"].append(f"Num {d}")
            
        self._widget_core.bind_visibility(
            trigger_port="gen_mode",
            mapping=mapping
        )

    def _add_dim(self, d: int) -> None:
        """Add parameter rows for dimension d above the footer."""
        form: QFormLayout = self._widget_core.layout()
        
        # Find index of footer to insert above it
        idx = -1
        for i in range(form.rowCount()):
            item = form.itemAt(i, QFormLayout.ItemRole.SpanningRole)
            if item and item.widget() == self._footer_sep:
                idx = i
                break
        
        if idx == -1: 
            idx = form.rowCount()
        
        widgets = []
        
        # 1. Separator
        sep = SeparatorLine()
        form.insertRow(idx, sep); idx += 1; widgets.append(sep)
        self._widget_core.register_widget(
            f"sep_dim_{d}", sep, role=PortRole.DISPLAY, add_to_layout=False
        )
        
        # 2. Header
        head = QLabel(f"<b>Dimension {d}</b>")
        form.insertRow(idx, head); idx += 1; widgets.append(head)
        self._widget_core.register_widget(
            f"header_dim_{d}", head, role=PortRole.DISPLAY, add_to_layout=False
        )

        # 3. Parameters
        s_start = QDoubleSpinBox(); s_start.setRange(-1e9, 1e9); s_start.setValue(0.0)
        form.insertRow(idx, f"Start {d}:", s_start); idx += 1; widgets.append(s_start)
        self._widget_core.register_widget(f"Start {d}", s_start, role=PortRole.BIDIRECTIONAL, default=0.0, add_to_layout=False)
        
        s_stop = QDoubleSpinBox(); s_stop.setRange(-1e9, 1e9); s_stop.setValue(10.0)
        form.insertRow(idx, f"Stop {d}:", s_stop); idx += 1; widgets.append(s_stop)
        self._widget_core.register_widget(f"Stop {d}", s_stop, role=PortRole.BIDIRECTIONAL, default=10.0, add_to_layout=False)
        
        s_step = QDoubleSpinBox(); s_step.setRange(1e-9, 1e9); s_step.setValue(1.0)
        form.insertRow(idx, f"Step {d}:", s_step); idx += 1; widgets.append(s_step)
        self._widget_core.register_widget(f"Step {d}", s_step, role=PortRole.BIDIRECTIONAL, default=1.0, add_to_layout=False)
        
        s_num = QSpinBox(); s_num.setRange(2, 9_999); s_num.setValue(self._DEFAULT_SIZE)
        form.insertRow(idx, f"Num {d}:", s_num); widgets.append(s_num)
        self._widget_core.register_widget(f"Num {d}", s_num, role=PortRole.BIDIRECTIONAL, default=self._DEFAULT_SIZE, add_to_layout=False)
        
        self._dim_widgets[d] = widgets
        self.add_input(f"Start {d}", "float")
        self.add_input(f"Stop {d}", "float")
        self.add_input(f"Step {d}", "float")
        self.add_input(f"Num {d}", "int")

    def _remove_dims(self, from_idx: int, to_idx: int) -> None:
        form: QFormLayout = self._widget_core.layout()
        for d in range(to_idx - 1, from_idx - 1, -1):
            for w in self._dim_widgets.pop(d, []):
                try: form.removeRow(w)
                except: pass
            
            self._widget_core.unregister_widget(f"sep_dim_{d}")
            self._widget_core.unregister_widget(f"header_dim_{d}")
            self._widget_core.unregister_widget(f"Start {d}")
            self._widget_core.unregister_widget(f"Stop {d}")
            self._widget_core.unregister_widget(f"Step {d}")
            self._widget_core.unregister_widget(f"Num {d}")
                            
        ports = []
        for d in range(from_idx, to_idx):
            ports.extend([f"Start {d}", f"Stop {d}", f"Step {d}", f"Num {d}"])
        self.remove_ports(ports, is_output=False)

    # ── Structural sync ───────────────────────────────────────────────────────

    def on_ui_change(self) -> None:
        try:
            dims_val = self._widget_core.get_port_value("dims")
            if dims_val is not None and int(dims_val) != self._current_dims:
                self._set_dims(int(dims_val))
                if hasattr(self._widget_core, 'refresh_widget_palettes'):
                    self._widget_core.refresh_widget_palettes()
        except Exception as exc:
            log.error(f"NumpyRangeNDNode.on_ui_change error: {exc}")

        if hasattr(self._widget_core, 'resume_content_notify'):
            self._widget_core.resume_content_notify(True)
        super().on_ui_change()

    # ── Computation ───────────────────────────────────────────────────────────

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        if self.is_compute_cancelled():
            return {"array": np.array([])}
        try:
            dims_val = inputs.get("dims")
            new_dims = max(1, min(self.MAX_DIMS, int(dims_val) if dims_val is not None else 1))
            
            # Robust string matching for comboboxes (handles both label and user_data)
            gen_mode = str(inputs.get("gen_mode", "arange")).lower().strip()
            result_mode = str(inputs.get("result_mode", "shape_fill")).lower().strip()
            fill_type = str(inputs.get("fill_type", "zeros")).lower().replace(" ", "_").strip()
            dtype = np.dtype(inputs.get("dtype", "float64"))
            
            arrays: List[np.ndarray] = []
            shape: List[int] = []
            
            for d in range(new_dims):
                start = float(inputs.get(f"Start {d}", 0.0))
                stop = float(inputs.get(f"Stop {d}", 10.0))
                
                if gen_mode == "arange":
                    step = max(1e-9, float(inputs.get(f"Step {d}", 1.0)))
                    size = int(np.ceil((stop - start) / step)) if stop > start else 1
                    arr_1d = np.arange(start, stop, step, dtype=dtype)
                else:
                    num = max(2, int(inputs.get(f"Num {d}", self._DEFAULT_SIZE)))
                    size = num
                    arr_1d = np.linspace(start, stop, num, dtype=dtype)
                
                arrays.append(arr_1d)
                shape.append(max(1, size))
                
            if result_mode == "meshgrid_stack":
                if new_dims == 1:
                    arr = arrays[0]
                else:
                    grids = np.meshgrid(*arrays, indexing="ij")
                    arr = np.stack(grids)
            elif result_mode == "outer":
                if new_dims == 1:
                    arr = arrays[0]
                else:
                    arr = reduce(np.multiply.outer, arrays)
            elif result_mode == "column_stack":
                if new_dims == 1:
                    arr = arrays[0]
                else:
                    min_len = min(len(a) for a in arrays)
                    arr = np.column_stack([a[:min_len] for a in arrays])
            else: # "shape_fill" legacy fallback
                if fill_type == "zeros": 
                    arr = np.zeros(shape, dtype=dtype)
                elif fill_type == "ones": 
                    arr = np.ones(shape, dtype=dtype)
                elif fill_type == "full": 
                    arr = np.full(shape, float(inputs.get("fill_value", 0.0)), dtype=dtype)
                elif fill_type == "random_uniform": 
                    if np.issubdtype(dtype, np.integer):
                        arr = np.random.randint(0, 100, size=shape, dtype=dtype)
                    else:
                        arr = np.random.uniform(0.0, 1.0, shape).astype(dtype)
                else: 
                    arr = np.zeros(shape, dtype=dtype)
                
            if self.is_compute_cancelled(): return {"array": np.array([])}
                
            shape_str = "×".join(str(d) for d in arr.shape)
            self.status_updated.emit(f"Shape: ({shape_str})\nDtype: {arr.dtype}")
            return {"array": arr, "_sync_dims": new_dims}

        except Exception as exc:
            log.error(f"NumpyRangeNDNode compute error: {exc}")
            return {"array": np.array([])}

    @Slot(str)
    def _on_status_updated(self, text: str) -> None:
        self._widget_core.push_display("status", text)

    def on_evaluate_finished(self) -> None:
        super().on_evaluate_finished()
        sync_dims = self._get_cached_value("_sync_dims")
        if sync_dims is not None and sync_dims != self._current_dims:
            with self._widget_core.suppress_signals():
                self._set_dims(sync_dims)
        
        result = self._get_cached_value("array")
        if result is not None:
            self.array_changed.emit(result)

    def get_state(self) -> Dict[str, Any]:
        state = super().get_state()
        state["range_nd_meta"] = {
            "num_dims": self._current_dims,
            "params": {
                str(d): {k: self._widget_core.get_port_value(f"{k.capitalize()} {d}") 
                         for k in ("start", "stop", "step", "num")}
                for d in range(self._current_dims)
            }
        }
        return state

    def restore_state(self, state: Dict[str, Any]) -> None:
        super().restore_state(state)
        meta = state.get("range_nd_meta", {})
        num_dims = meta.get("num_dims", 1)
        
        with self._widget_core.suppress_signals():
            self._widget_core.apply_port_value("dims", num_dims)
            self._set_dims(num_dims)
            params = meta.get("params", {})
            for d_str, vals in params.items():
                d = int(d_str)
                for k, v in vals.items():
                    self._widget_core.apply_port_value(f"{k.capitalize()} {d}", v)
                        
        if hasattr(self._widget_core, 'refresh_widget_palettes'):
            self._widget_core.refresh_widget_palettes()

    def cleanup(self) -> None:
        self.cancel_compute()
        super().cleanup()