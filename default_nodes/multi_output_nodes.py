# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

multi_output_nodes.py
-----------------------------
Dynamic multi-output generator nodes for primitive types.
Follows Weave V4 Contract-First Architecture.

Provided nodes
--------------
``MultiFloatOutputNode``  Dynamic QDoubleSpinBox outputs (float)
``MultiIntOutputNode``    Dynamic QSpinBox outputs (int)
``MultiTextOutputNode``   Dynamic QLineEdit outputs (string)
``MultiBoolOutputNode``   Dynamic QComboBox outputs (bool)
``MultiMixedOutputNode``  Dynamic QLineEdit outputs (generic)
"""

from __future__ import annotations

from typing import Any, ClassVar, Dict, List, Optional

from PySide6.QtCore import Qt, Signal
from PySide6.QtWidgets import (
    QComboBox,
    QDoubleSpinBox,
    QFormLayout,
    QFrame,
    QLineEdit,
    QSpinBox,
)

from weave.basenode import ActiveNode, VerticalSizePolicy
from weave.noderegistry import register_node
from weave.widgetcore import WidgetCore, PortRole
from weave.widgetcore.binding_policy import debounced

from weave.logger import get_logger

log = get_logger("DynamicMultiOutput")


# ══════════════════════════════════════════════════════════════════════════════
# Base Implementation (Abstract)
# ══════════════════════════════════════════════════════════════════════════════

class _DynamicMultiBase(ActiveNode):
    """Base handler for dynamic multi-output port management.
    
    Leaf classes must override:
        _WIDGET_CLASS, _DATATYPE, _DEFAULT_VALUE, _LABEL_PREFIX,
        _INITIAL_COUNT, MAX_OUTPUTS, and all ClassVar metadata.
    """
    _WIDGET_CLASS = None
    _DATATYPE = "float"
    _DEFAULT_VALUE = 0.0
    _LABEL_PREFIX = "Value"
    _INITIAL_COUNT = 2
    MAX_OUTPUTS = 20

    values_changed = Signal(dict)

    def __init__(self, title: str = "Dynamic Multi", initial_count: int | None = None, **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)
        count = initial_count if initial_count is not None else self._INITIAL_COUNT

        # 1. Ports
        self.add_input("count", datatype="int")
        self.inputs[-1]._auto_disable = True

        # 2. Layout + WidgetCore
        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        # 3. Count Widget (BIDIRECTIONAL for graph override or UI control)
        self._spin_count = QSpinBox()
        self._spin_count.setRange(1, self.MAX_OUTPUTS)
        self._spin_count.setValue(count)
        self._spin_count.setMinimumWidth(60)
        form.addRow("Count:", self._spin_count)

        self._widget_core.register_widget(
            "count", self._spin_count,
            role=PortRole.BIDIRECTIONAL, datatype="int", default=count,
            add_to_layout=False,
        )

        # Separator
        sep = QFrame()
        sep.setFrameShape(QFrame.Shape.HLine)
        sep.setFrameShadow(QFrame.Shadow.Sunken)
        form.addRow(sep)

        self._current_count: int = 0

        # 4. Mount & patch
        self.set_content_widget(self._widget_core)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()

        # Build initial outputs (signals blocked to avoid mid-init compute storms)
        with self._widget_core.suppress_signals():
            self._set_count(count)

        if hasattr(self._widget_core, 'refresh_widget_palettes'):
            self._widget_core.refresh_widget_palettes()

        # 5. Initial structural sync
        self.on_ui_change()

    def _set_count(self, new_count: int) -> None:
        """Grow or shrink dynamic outputs to *new_count*."""
        new_count = max(1, min(self.MAX_OUTPUTS, new_count))
        if new_count == self._current_count:
            return

        if new_count > self._current_count:
            for i in range(self._current_count, new_count):
                self._add_output(i)
        else:
            self._remove_outputs(new_count, self._current_count)

        self._current_count = new_count

    def _add_output(self, i: int) -> None:
        """Add a single dynamic output port + widget row."""
        form = self._widget_core.layout()
        port_name = f"{self._LABEL_PREFIX.lower()}_{i}"
        
        widget = self._WIDGET_CLASS()
        self._configure_widget(widget, i)
        form.addRow(f"{self._LABEL_PREFIX} {i}:", widget)

        # Debounce text inputs to avoid graph storms
        policy = debounced(300) if self._DATATYPE in ("string", "generic") else None

        self._widget_core.register_widget(
            port_name, widget,
            role=PortRole.OUTPUT, datatype=self._DATATYPE, default=self._DEFAULT_VALUE,
            policy=policy,
            add_to_layout=False,
        )
        self.add_output(port_name, self._DATATYPE)

    def _configure_widget(self, widget: Any, index: int) -> None:
        """Configure widget-specific properties."""
        if hasattr(widget, 'setRange'):
            widget.setRange(-1e9, 1e9)
        if hasattr(widget, 'setValue'):
            widget.setValue(self._DEFAULT_VALUE)
        if hasattr(widget, 'setDecimals'):
            widget.setDecimals(4)
        widget.setMinimumWidth(100)

    def _remove_outputs(self, from_idx: int, to_idx: int) -> None:
        """Remove dynamic outputs LIFO."""
        form = self._widget_core.layout()
        for i in range(to_idx - 1, from_idx - 1, -1):
            port_name = f"{self._LABEL_PREFIX.lower()}_{i}"
            widget = self._widget_core.unregister_widget(port_name)
            if widget is not None:
                try:
                    form.removeRow(widget)
                except Exception:
                    pass
        port_names = [f"{self._LABEL_PREFIX.lower()}_{i}" for i in range(from_idx, to_idx)]
        self.remove_ports(port_names, is_output=True)

    def on_ui_change(self) -> None:
        """R7.2: Structural sync triggered by WidgetCore policy dispatch."""
        try:
            count_val = self._widget_core.get_port_value("count")
            if count_val is not None:
                new_count = int(count_val)
                if new_count != self._current_count:
                    self._set_count(new_count)
                    if hasattr(self._widget_core, 'refresh_widget_palettes'):
                        self._widget_core.refresh_widget_palettes()
        except Exception as exc:
            log.error(f"Exception in _DynamicMultiBase.on_ui_change: {exc}")

        if hasattr(self._widget_core, 'resume_content_notify'):
            self._widget_core.resume_content_notify(True)
        super().on_ui_change()

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        """R9.2/R9.3: Read directly from output widgets. Process dynamic counts."""
        result: Dict[str, Any] = {}
        
        # Resolve dynamic count from upstream if attached
        count_val = inputs.get("count")
        new_count = max(1, min(self.MAX_OUTPUTS, int(count_val) if count_val is not None else self._current_count))
        result["_sync_count"] = new_count
        
        for i in range(new_count):
            port_name = f"{self._LABEL_PREFIX.lower()}_{i}"
            try:
                # Read from widget core as this is a source node
                val = self._widget_core.get_port_value(port_name)
                if val is None:
                    val = self._DEFAULT_VALUE
            except Exception:
                val = self._DEFAULT_VALUE

            if self._DATATYPE == "float":
                result[port_name] = float(val)
            elif self._DATATYPE == "int":
                result[port_name] = int(val)
            elif self._DATATYPE == "bool":
                result[port_name] = bool(val)
            elif self._DATATYPE == "string":
                result[port_name] = str(val)
            else:
                result[port_name] = val
        return result

    def on_evaluate_finished(self) -> None:
        """Reconcile dynamic count changes & emit custom output signals."""
        super().on_evaluate_finished()

        # Reconcile count if driven dynamically from upstream
        sync_count = self._get_cached_value("_sync_count")
        if sync_count is not None and sync_count != self._current_count:
            with self._widget_core.suppress_signals():
                self._widget_core.apply_port_value("count", sync_count)
                self._set_count(sync_count)
            if hasattr(self._widget_core, 'refresh_widget_palettes'):
                self._widget_core.refresh_widget_palettes()

        # Emit standard values changed
        vals = {}
        for i in range(self._current_count):
            port_name = f"{self._LABEL_PREFIX.lower()}_{i}"
            val = self._get_cached_value(port_name)
            if val is not None:
                vals[port_name] = val
        if vals:
            self.values_changed.emit(vals)

    def get_state(self) -> Dict[str, Any]:
        """R14.1: Capture dynamic structure & values."""
        state = super().get_state()
        state["dynamic_multi"] = {
            "count": self._current_count,
            "values": {
                str(i): self._widget_core.get_port_value(f"{self._LABEL_PREFIX.lower()}_{i}")
                for i in range(self._current_count)
            },
        }
        return state

    def restore_state(self, state: Dict[str, Any]) -> None:
        """R14.2: Rebuild structure first, then restore values completely silently."""
        super().restore_state(state)
        dm = state.get("dynamic_multi", {})
        count = dm.get("count", self._INITIAL_COUNT)

        # 1. Tear down stale dynamic widgets/ports
        prefix = f"{self._LABEL_PREFIX.lower()}"
        stale_ports = [p for p in list(self.outputs) if p.name.startswith(f"{prefix}_")]
        if stale_ports:
            self.remove_ports([p.name for p in stale_ports], is_output=True)
        form = self._widget_core.layout()
        for i in range(self._current_count):
            port_name = f"{prefix}_{i}"
            widget = self._widget_core.unregister_widget(port_name)
            if widget is not None:
                try:
                    form.removeRow(widget)
                except Exception:
                    pass
        self._current_count = 0

        # 2. Rebuild & apply values under signal suppression using apply_port_value
        with self._widget_core.suppress_signals():
            self._widget_core.apply_port_value("count", count)
            self._set_count(count)

            for i_str, val in dm.get("values", {}).items():
                port_name = f"{prefix}_{int(i_str)}"
                if self._widget_core.has_binding(port_name):
                    self._widget_core.apply_port_value(port_name, val)

        if hasattr(self._widget_core, 'refresh_widget_palettes'):
            self._widget_core.refresh_widget_palettes()

    def cleanup(self) -> None:
        """R15.1: super().cleanup() MUST be last."""
        super().cleanup()


# ══════════════════════════════════════════════════════════════════════════════
# Leaf Nodes (Contract-First)
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class MultiFloatOutputNode(_DynamicMultiBase):
    """Dynamic QDoubleSpinBox outputs (float)."""
    _WIDGET_CLASS = QDoubleSpinBox
    _DATATYPE = "float"
    _DEFAULT_VALUE = 0.0
    _LABEL_PREFIX = "Float"
    _INITIAL_COUNT = 2

    node_class:        ClassVar[str]                 = "Basic"
    node_subclass:     ClassVar[str]                 = "MultiOutput"
    node_name:         ClassVar[Optional[str]]       = "Multi Float"
    node_description:  ClassVar[Optional[str]]       = "Generates dynamic float output ports"
    node_tags:         ClassVar[Optional[List[str]]] = ["dynamic", "float", "multi", "generator"]
    node_icon:         ClassVar[Optional[str]]       = "decimal"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT


@register_node
class MultiIntOutputNode(_DynamicMultiBase):
    """Dynamic QSpinBox outputs (int)."""
    _WIDGET_CLASS = QSpinBox
    _DATATYPE = "int"
    _DEFAULT_VALUE = 0
    _LABEL_PREFIX = "Int"
    _INITIAL_COUNT = 2

    node_class:        ClassVar[str]                 = "Basic"
    node_subclass:     ClassVar[str]                 = "MultiOutput"
    node_name:         ClassVar[Optional[str]]       = "Multi Int"
    node_description:  ClassVar[Optional[str]]       = "Generates dynamic integer output ports"
    node_tags:         ClassVar[Optional[List[str]]] = ["dynamic", "int", "multi", "generator"]
    node_icon:         ClassVar[Optional[str]]       = "number-123"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT


@register_node
class MultiTextOutputNode(_DynamicMultiBase):
    """Dynamic QLineEdit outputs (string)."""
    _WIDGET_CLASS = QLineEdit
    _DATATYPE = "string"
    _DEFAULT_VALUE = ""
    _LABEL_PREFIX = "Text"
    _INITIAL_COUNT = 2

    def _configure_widget(self, widget: Any, index: int) -> None:
        widget.setMinimumWidth(120)
        widget.setPlaceholderText(f"Text {index}")

    node_class:        ClassVar[str]                 = "Basic"
    node_subclass:     ClassVar[str]                 = "MultiOutput"
    node_name:         ClassVar[Optional[str]]       = "Multi Text"
    node_description:  ClassVar[Optional[str]]       = "Generates dynamic string output ports"
    node_tags:         ClassVar[Optional[List[str]]] = ["dynamic", "string", "multi", "generator"]
    node_icon:         ClassVar[Optional[str]]       = "abc"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT


@register_node
class MultiBoolOutputNode(_DynamicMultiBase):
    """Dynamic QComboBox outputs (bool)."""
    _WIDGET_CLASS = QComboBox
    _DATATYPE = "bool"
    _DEFAULT_VALUE = False
    _LABEL_PREFIX = "Bool"
    _INITIAL_COUNT = 2

    def _configure_widget(self, widget: Any, index: int) -> None:
        widget.addItem("True", userData=True)
        widget.addItem("False", userData=False)
        widget.setCurrentIndex(0 if self._DEFAULT_VALUE else 1)
        widget.setMinimumWidth(80)

    node_class:        ClassVar[str]                 = "Basic"
    node_subclass:     ClassVar[str]                 = "MultiOutput"
    node_name:         ClassVar[Optional[str]]       = "Multi Bool"
    node_description:  ClassVar[Optional[str]]       = "Generates dynamic boolean output ports"
    node_tags:         ClassVar[Optional[List[str]]] = ["dynamic", "bool", "multi", "generator"]
    node_icon:         ClassVar[Optional[str]]       = "number-10"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT