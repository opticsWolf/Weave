# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

type_adapter_node.py
--------------------------
Test / demo node for exercising the dynamic port removal and
addition API introduced in ``NodePortsMixin``.

Provided nodes
--------------

``TypeAdapterNode``
    Starts with a generic input and a generic output.  When an
    upstream trace is connected, ``compute()`` detects the source
    port's datatype and triggers a main-thread reconciliation to
    remove the old output and create a new one that matches.
    When disconnected, the output reverts to generic.
"""

from __future__ import annotations

from typing import Any, ClassVar, Dict, List, Optional

from PySide6.QtWidgets import (
    QFormLayout,
    QLabel,
)

from weave.node.base import ActiveNode
from weave.registry import register_node
from weave.widgetcore import WidgetCore
from weave.node.base import VerticalSizePolicy
import os

from weave.logger import get_logger

log = get_logger("DemoDynamicPorts")

_DEBUG = os.environ.get("WEAVE_DEBUG", "0") == "1"


def _dbg(msg: str) -> None:
    """Debug helper (gated on WEAVE_DEBUG so it's free in normal runs)."""
    if _DEBUG:
        print(f"[DemoDynamicPorts] {msg}", flush=True)
        log.debug(msg)


# ══════════════════════════════════════════════════════════════════════════════
# TypeAdapterNode
# ══════════════════════════════════════════════════════════════════════════════

@register_node
class TypeAdapterNode(ActiveNode):
    """
    Passthrough node that adapts its output port type to match
    whatever is connected to its input.
    """

    node_class:       ClassVar[str]            = "Basic"
    node_subclass:    ClassVar[str]            = "Utility"
    node_name:        ClassVar[Optional[str]]  = "Type Adapter"
    node_description: ClassVar[Optional[str]]  = (
        "Adapts output port type to match connected input type"
    )
    node_tags: ClassVar[Optional[List[str]]] = [
        "demo", "adapter", "type", "dynamic", "passthrough",
    ]
    # R3.1: Required for dynamic UI nodes
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT
    node_state_api = 1   # owns a hand-written state dict

    def __init__(self, title: str = "Type Adapter", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        _dbg("TypeAdapterNode.__init__: creating ports")

        # 1. Add ports
        self.add_input("data_in", datatype="any")
        self.add_output("data_out", datatype="any")

        _dbg(f"  inputs:  {[p.name for p in self.inputs]}")
        _dbg(f"  outputs: {[p.name for p in self.outputs]}")

        self._current_out_type: str = "any"

        # 2. Layout + WidgetCore
        form = QFormLayout()
        form.setContentsMargins(5, 5, 5, 5)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        # 3. Create widget & place in layout (DISPLAY only, no WidgetCore port needed)
        self._label_type = QLabel("any")
        self._label_type.setEnabled(False)
        self._label_type.setMinimumWidth(120)
        form.addRow("Type:", self._label_type)

        # 4. Mount + Patch
        self.set_content_widget(self._widget_core)
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()

        if hasattr(self._widget_core, 'refresh_widget_palettes'):
            self._widget_core.refresh_widget_palettes()

        _dbg("TypeAdapterNode.__init__: done")

    # ── Port type adaptation ──────────────────────────────────────────────

    def _detect_input_type(self, value: Any) -> str:
        """Inspect value type instead of port internals for thread-safety."""
        if value is None:
            return "any"
        if isinstance(value, (int, float)):
            return "float"
        if isinstance(value, bool):
            return "bool"
        if isinstance(value, str):
            return "string"
        if isinstance(value, (list, tuple)):
            return "list"
        if isinstance(value, dict):
            return "json"
        return "any"

    def _adapt_output_type(self, new_type: str) -> None:
        """Remove the current output port and create a new one with
        *new_type* — but only if the type actually changed.

        Note: This is strictly a main-thread operation.
        """
        if new_type == self._current_out_type:
            return

        _dbg(f"_adapt_output_type: '{self._current_out_type}' → '{new_type}'")

        self.remove_ports(["data_out"], is_output=True)
        self.add_output("data_out", new_type)
        self._current_out_type = new_type

        try:
            self._label_type.setText(new_type)
        except RuntimeError:
            pass

    # ── Computation ───────────────────────────────────────────────────────

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        """Runs in background. Computes values and flags main-thread UI sync."""
        value = inputs.get("data_in")
        detected = self._detect_input_type(value)

        # We pass _sync_type so the main thread knows to update the UI
        return {
            "data_out": value,
            "_sync_type": detected
        }

    # ── Main-thread completion hook ───────────────────────────────────────────

    def on_evaluate_finished(self) -> None:
        """Main thread execution. Safely mutates the UI based on compute results."""
        super().on_evaluate_finished()

        sync_type = self._get_cached_value("_sync_type")
        if sync_type is not None and sync_type != self._current_out_type:
            self._adapt_output_type(sync_type)

    # ── Serialisation ────────────────────────────────────────────────────

    def get_state(self) -> Dict[str, Any]:
        state = super().get_state()
        state["type_adapter"] = {
            "current_out_type": self._current_out_type,
        }
        return state

    def restore_state(self, state: Dict[str, Any]) -> None:
        """Restore state and structurally sync prior to evaluation."""
        super().restore_state(state)

        ta = state.get("type_adapter", {})
        self._current_out_type = ta.get("current_out_type", "any")

        try:
            self._label_type.setText(self._current_out_type)
        except RuntimeError:
            pass

        # Rebuild output port if type changed during save
        if self._current_out_type != "any":
            self.remove_ports(["data_out"], is_output=True)
            self.add_output("data_out", self._current_out_type)

    # ── Cleanup ──────────────────────────────────────────────────────────

    def cleanup(self) -> None:
        super().cleanup()
