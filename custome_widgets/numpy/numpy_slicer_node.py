# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis 
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

numpy_slicer_node.py
--------------------
Dynamic multidimensional NumPy array slicer node.
Adheres to Weave Framework Custom Node V6 Rules.
"""

from __future__ import annotations

from typing import Any, ClassVar, Dict, List, Optional, Tuple
import numpy as np

from PySide6.QtCore import Signal, Slot
from PySide6.QtWidgets import (
    QComboBox,
    QFormLayout,
    QLabel,
    QSpinBox,
)

from weave.basenode import VerticalSizePolicy
from weave.threadednodes import ThreadedNode
from weave.noderegistry import register_node
from weave.widgetcore import WidgetCore, PortRole
from weave.default_widgets.seperator_line import SeparatorLine
from weave.logger import get_logger

log = get_logger("NumpySlicerNode")


@register_node
class NumpyArraySlicerNode(ThreadedNode):
    """
    Dynamically scales slicing controls to match the incoming array's dimensions.
    Threaded execution per V6 §1.
    """

    result_changed = Signal(object)
    status_updated = Signal(str)

    node_class:           ClassVar[str]                 = "NumPy"
    node_subclass:        ClassVar[str]                 = "Array Ops"
    node_name:            ClassVar[Optional[str]]       = "Array Slicer"
    node_description:     ClassVar[Optional[str]]       = "Slices an n-dimensional array, adjusting limits automatically"
    node_tags:            ClassVar[Optional[List[str]]] = ["numpy", "slice", "index", "array", "crop", "multidimensional"]
    node_icon:            ClassVar[str]                 = "slice"
    vertical_size_policy: ClassVar[VerticalSizePolicy]  = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Array Slicer", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        # 1. Add ports per V6 §2
        self.add_input("A", datatype="ndarray")
        self.add_output("result", datatype="ndarray")

        # 2. Layout + WidgetCore per V6 §3
        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        # Footer Section
        self._label_status = QLabel("Idle")
        self._label_status.setEnabled(False)
        self._label_status.setWordWrap(True)
        self._label_status.setMinimumWidth(160)
        form.addRow(self._label_status)
        
        self._widget_core.register_widget(
            "status", self._label_status, 
            role=PortRole.DISPLAY, datatype="string", default="Idle", 
            add_to_layout=False
        )

        # 3. Dynamic structure state
        self._current_shape: Tuple[int, ...] = ()
        self._dim_widgets: Dict[int, Dict[str, Any]] = {}

        # 4. Mount per V6 §3
        self.set_content_widget(self._widget_core)

        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()

        # Cross-thread wiring for V6 status updates
        self.status_updated.connect(self._on_status_updated)
        
        self.on_ui_change()

    @Slot(str)
    def _on_status_updated(self, text: str) -> None:
        """V6 §7: Cosmetic UI update via push_display bypass."""
        try:
            self._widget_core.push_display("status", text)
        except RuntimeError:
            pass

    # ── Dynamic Dimension UI Builder ──────────────────────────────────────────

    def _rebuild_dynamic_ports(self, new_shape: Tuple[int, ...]) -> None:
        """Adds, removes, and scales dim controls securely on the main thread."""
        if not new_shape:
            new_shape = ()
            
        new_ndim = len(new_shape)
        old_ndim = len(self._current_shape)

        # 1. Expand or shrink dimension rows
        if new_ndim > old_ndim:
            for d in range(old_ndim, new_ndim):
                self._add_dim(d)
        elif new_ndim < old_ndim:
            self._remove_dims(new_ndim, old_ndim)

        # 2. Adjust limits to securely bound to actual array sizes
        for d, size in enumerate(new_shape):
            widgets = self._dim_widgets.get(d)
            if not widgets:
                continue

            max_val = max(0, size - 1)
            
            # SpinBoxes are given range bounds safely (-size to support negative indexing)
            widgets["idx"].setRange(-size, max_val)
            widgets["start"].setRange(-size, size)
            widgets["stop"].setRange(-size, size)
            widgets["step"].setRange(-size, size)

            # Auto-default the Stop size if it's newly constructed
            if widgets.get("_is_new", False):
                self._widget_core.apply_port_value(f"stop_{d}", size)
                widgets["_is_new"] = False

        self._current_shape = new_shape

    def _add_dim(self, d: int) -> None:
        """Builds the 5 controls (Mode, Idx, Start, Stop, Step) for dimension d."""
        form: QFormLayout = self._widget_core.layout()
        
        # Insert before the footer status row
        insertion_idx = form.rowCount() - 1
        
        sep = SeparatorLine()
        form.insertRow(insertion_idx, sep); insertion_idx += 1

        # Combo: Slicing strategy
        combo_mode = QComboBox()
        combo_mode.addItems(["All (:)", "Index", "Slice"])
        form.insertRow(insertion_idx, f"Dim {d} Mode:", combo_mode); insertion_idx += 1
        self._widget_core.register_widget(
            f"mode_{d}", combo_mode, role=PortRole.INTERNAL, 
            datatype="string", default="All (:)", add_to_layout=False
        )

        # Index selector
        spin_idx = QSpinBox()
        spin_idx.setValue(0)
        lbl_idx = QLabel(f"Dim {d} Index:")
        form.insertRow(insertion_idx, lbl_idx, spin_idx); insertion_idx += 1
        self._widget_core.register_widget(
            f"idx_{d}", spin_idx, role=PortRole.BIDIRECTIONAL, 
            datatype="int", default=0, add_to_layout=False
        )

        # Slice selectors
        spin_start = QSpinBox()
        spin_start.setValue(0)
        lbl_start = QLabel(f"Dim {d} Start:")
        form.insertRow(insertion_idx, lbl_start, spin_start); insertion_idx += 1
        self._widget_core.register_widget(
            f"start_{d}", spin_start, role=PortRole.BIDIRECTIONAL, 
            datatype="int", default=0, add_to_layout=False
        )

        spin_stop = QSpinBox()
        spin_stop.setValue(1)
        lbl_stop = QLabel(f"Dim {d} Stop:")
        form.insertRow(insertion_idx, lbl_stop, spin_stop); insertion_idx += 1
        self._widget_core.register_widget(
            f"stop_{d}", spin_stop, role=PortRole.BIDIRECTIONAL, 
            datatype="int", default=1, add_to_layout=False
        )

        spin_step = QSpinBox()
        spin_step.setValue(1)
        lbl_step = QLabel(f"Dim {d} Step:")
        form.insertRow(insertion_idx, lbl_step, spin_step); insertion_idx += 1
        self._widget_core.register_widget(
            f"step_{d}", spin_step, role=PortRole.BIDIRECTIONAL, 
            datatype="int", default=1, add_to_layout=False
        )

        self._dim_widgets[d] = {
            "sep": sep,
            "mode": combo_mode,
            "idx": spin_idx, "lbl_idx": lbl_idx,
            "start": spin_start, "lbl_start": lbl_start,
            "stop": spin_stop, "lbl_stop": lbl_stop,
            "step": spin_step, "lbl_step": lbl_step,
            "_is_new": True
        }

    def _remove_dims(self, from_idx: int, to_idx: int) -> None:
        """Tears down controls safely when array dimensions shrink."""
        form: QFormLayout = self._widget_core.layout()
        
        for d in range(to_idx - 1, from_idx - 1, -1):
            w_dict = self._dim_widgets.pop(d, None)
            if w_dict:
                try:
                    form.removeRow(w_dict["sep"])
                except Exception:
                    pass

            for suffix in ("mode", "idx", "start", "stop", "step"):
                port_name = f"{suffix}_{d}"
                w = self._widget_core.unregister_widget(port_name)
                if w is not None:
                    try:
                        form.removeRow(w)
                    except Exception as exc:
                        log.warning(f"Failed to remove {port_name}: {exc}")

        # Bulk removal of input ports
        ports_to_remove = []
        for d in range(from_idx, to_idx):
            ports_to_remove.extend([f"idx_{d}", f"start_{d}", f"stop_{d}", f"step_{d}"])
        self.remove_ports(ports_to_remove, is_output=False)


    # ── Visibility & Structural Sync ──────────────────────────────────────────

    def on_ui_change(self) -> None:
        """Centralized structural sync for visibility toggle."""
        for d in range(len(self._current_shape)):
            mode = self._widget_core.get_port_value(f"mode_{d}")
            is_idx = (mode == "Index")
            is_slice = (mode == "Slice")

            w = self._dim_widgets.get(d)
            if w:
                w["idx"].setVisible(is_idx)
                w["lbl_idx"].setVisible(is_idx)
                
                w["start"].setVisible(is_slice)
                w["lbl_start"].setVisible(is_slice)
                w["stop"].setVisible(is_slice)
                w["lbl_stop"].setVisible(is_slice)
                w["step"].setVisible(is_slice)
                w["lbl_step"].setVisible(is_slice)

        if hasattr(self._widget_core, 'resume_content_notify'):
            self._widget_core.resume_content_notify(True)

        super().on_ui_change()


    # ── Background Execution ──────────────────────────────────────────────────

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        """Performs actual NumPy slicing strictly using the inputs dictionary per V6 §6."""
        _EMPTY = np.array([], dtype=np.float64)

        if self.is_compute_cancelled():
            return {"result": _EMPTY}

        try:
            A_raw = inputs.get("A")
            if A_raw is None:
                self.status_updated.emit("Waiting for input...")
                return {"result": _EMPTY, "_sync_shape": ()}

            A = np.asarray(A_raw)
            shape = A.shape
            slice_tuple = []

            for d in range(len(shape)):
                mode = inputs.get(f"mode_{d}", "All (:)")

                if mode == "Index":
                    idx = int(inputs.get(f"idx_{d}", 0))
                    slice_tuple.append(idx)
                    
                elif mode == "Slice":
                    start = int(inputs.get(f"start_{d}", 0))
                    stop = int(inputs.get(f"stop_{d}", shape[d]))
                    step = int(inputs.get(f"step_{d}", 1))
                    if step == 0:
                        step = 1 
                    slice_tuple.append(slice(start, stop, step))
                    
                else:  # All (:)
                    slice_tuple.append(slice(None))

            arr = A[tuple(slice_tuple)]

            if self.is_compute_cancelled():
                return {"result": _EMPTY}

            out_shape_str = "×".join(str(d) for d in arr.shape) or "scalar"
            self.status_updated.emit(f"Shape: ({out_shape_str})\nDtype: {arr.dtype}")
            
            # Pass shape safely back to main-thread for UI reconciliation
            return {"result": arr, "_sync_shape": shape}

        except Exception as exc:
            self.status_updated.emit(f"Error: {exc}")
            return {"result": _EMPTY, "_sync_shape": ()}

    def on_evaluate_finished(self) -> None:
        """Main thread loop hook per V6 §8."""
        super().on_evaluate_finished()

        # Rebuild dimension controls if array shape changed upstream
        sync_shape = self._get_cached_value("_sync_shape")
        if sync_shape is not None and sync_shape != self._current_shape:
            with self._widget_core.suppress_signals():
                self._rebuild_dynamic_ports(sync_shape)
                self.on_ui_change()

        result = self._get_cached_value("result")
        if result is not None:
            self.result_changed.emit(result)


    # ── State Restoration ─────────────────────────────────────────────────────

    def get_state(self) -> Dict[str, Any]:
        state = super().get_state()
        state["numpy_slicer_node"] = {
            "shape": self._current_shape
        }
        return state

    def restore_state(self, state: Dict[str, Any]) -> None:
        """Dynamic topological restore. Rebuild structure BEFORE populating values."""
        ns = state.get("numpy_slicer_node", {})
        saved_shape = tuple(ns.get("shape", ()))

        with self._widget_core.suppress_signals():
            self._rebuild_dynamic_ports(saved_shape)

        super().restore_state(state)
        self.on_ui_change()

    def cleanup(self) -> None:
        """Teardown hooks per V6 §8."""
        self.cancel_compute()
        try:
            self.status_updated.disconnect(self._on_status_updated)
        except (RuntimeError, TypeError):
            pass
        super().cleanup()