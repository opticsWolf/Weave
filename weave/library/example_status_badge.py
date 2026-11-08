# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

------------------------------------------------------------------------------
EXAMPLE: driving a custom-styled widget from a node
------------------------------------------------------------------------------

Companion node for :class:`weave.widgets.example_custom_widget.StatusBadgeWidget`
(the "bespoke style schema" pattern).  It shows the three things a node has to
do to put a hand-painted widget into the node body:

1. Give the widget a :class:`MirrorContract` so ``WidgetCore`` knows how to
   clone it into a dock panel and how to write a value into it.  The stock
   ``StatusBadgeWidget`` is a plain ``QWidget`` with no ``setValue()`` and no
   USER property, so ``generic_set()`` has nothing to grab without one.
2. Register it as ``PortRole.DISPLAY`` -- the badge is cosmetic: it never feeds
   ``compute()`` and is never persisted.
3. Classify off the UI thread in ``compute()``, then push the result to the
   widget on the main thread in ``on_evaluate_finished()``.
"""

from __future__ import annotations

from typing import Any, ClassVar, Dict, List, Optional

from PySide6.QtWidgets import QDoubleSpinBox, QFormLayout, QLineEdit

from weave.node.base import VerticalSizePolicy
from weave.node.threaded import ThreadedNode
from weave.panel.mirror_contracts import MirrorContract
from weave.registry import register_node
from weave.widgetcore import WidgetCore, PortRole
from weave.widgetcore.binding_policy import TRANSIENT, debounced

from weave.widgets.example_custom_widget import StatusBadgeWidget

# The badge's display payload is {"text": <label>, "state": <idle|active|error>}.
_STATES = ("idle", "active", "error")


class MirroredStatusBadge(StatusBadgeWidget):
    """``StatusBadgeWidget`` plus the mirror contract WidgetCore needs.

    Kept node-side on purpose: the widget module stays a pure styling
    example, and the panel / WidgetCore knowledge lives with the node that
    actually mounts it.
    """

    def set_display(self, payload: Any) -> None:
        """Apply a ``{"text": ..., "state": ...}`` payload (or a bare state)."""
        if isinstance(payload, dict):
            text = payload.get("text")
            state = payload.get("state")
        else:
            text, state = None, payload
        if text is not None:
            self.set_text(str(text))
        if state in _STATES:
            self.set_state(state)

    # WVW301: must be a class attribute -- resolve_mirror_contract() reads
    # cls.__dict__["__mirror__"] and walks the MRO.
    __mirror__ = MirrorContract(
        clone=lambda src, _b: MirroredStatusBadge(text=src._text, state=src._state),
        write_value=lambda w, v: w.set_display(v),
        default_role="DISPLAY",
        default_datatype="dict",
    )


@register_node
class StatusBadgeNode(ThreadedNode):
    """Classifies a number against two thresholds and shows it as a badge."""

    node_class:        ClassVar[str]                 = "Demo"
    node_subclass:     ClassVar[str]                 = "Custom Widgets"
    node_name:         ClassVar[Optional[str]]       = "Status Badge"
    node_description:  ClassVar[Optional[str]]       = (
        "Threshold a number into idle / active / error and render it with the "
        "custom-styled StatusBadgeWidget."
    )
    node_tags:         ClassVar[Optional[List[str]]] = [
        "demo", "example", "status", "badge", "display", "theme", "style",
    ]
    node_icon:         ClassVar[Optional[str]]       = "device-desktop-analytics"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Status Badge", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        # 1. Graph ports
        self.add_input("value", datatype="number")
        self.add_output("state", datatype="string")

        # 2. Layout + WidgetCore
        form = QFormLayout()
        form.setContentsMargins(8, 8, 8, 8)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        # 3. Controls -- INTERNAL, so they are gathered into the inputs dict of
        #    compute() without also becoming graph ports (WV201).
        self._label_edit = QLineEdit("Signal")
        form.addRow("Label:", self._label_edit)
        self._widget_core.register_widget(
            "label", self._label_edit,
            role=PortRole.INTERNAL,
            datatype="string",
            default="Signal",
            add_to_layout=False,
            # WV118: a line edit emits per keystroke -- coalesce the evals.
            policy=debounced(300),
        )

        self._warn_spin = QDoubleSpinBox()
        self._warn_spin.setRange(-1e9, 1e9)
        self._warn_spin.setValue(1.0)
        form.addRow("Active at >=:", self._warn_spin)
        self._widget_core.register_widget(
            "warn_at", self._warn_spin,
            role=PortRole.INTERNAL,
            datatype="float",
            default=1.0,
            add_to_layout=False,
        )

        self._error_spin = QDoubleSpinBox()
        self._error_spin.setRange(-1e9, 1e9)
        self._error_spin.setValue(10.0)
        form.addRow("Error at >=:", self._error_spin)
        self._widget_core.register_widget(
            "error_at", self._error_spin,
            role=PortRole.INTERNAL,
            datatype="float",
            default=10.0,
            add_to_layout=False,
        )

        # 4. The custom widget itself -- cosmetic only (DISPLAY + TRANSIENT).
        self._badge = MirroredStatusBadge(text="Signal: --", state="idle")
        form.addRow(self._badge)
        self._widget_core.register_widget(
            "badge", self._badge,
            role=PortRole.DISPLAY,
            datatype="dict",
            default=None,
            add_to_layout=False,
            policy=TRANSIENT,
        )

        # 5. Mount + finalise
        self.set_content_widget(self._widget_core)
        self._widget_core.patch_proxy()
        self._widget_core.refresh_widget_palettes()
        self.on_ui_change()

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        """Worker thread: pure classification, no Qt access (R9.3 / WV301).

        ``state`` is the real graph output.  ``_badge`` is the display payload:
        an underscore-prefixed key is cached like any other result but is not
        expected to match a declared output port (WV304).
        """
        if self.is_compute_cancelled():
            return {"state": "idle", "_badge": None}

        label = str(inputs.get("label") or "Signal")
        raw = inputs.get("value")

        if raw is None:
            return {"state": "idle",
                    "_badge": {"text": f"{label}: --", "state": "idle"}}

        try:
            value = float(raw)
        except (TypeError, ValueError):
            return {"state": "error",
                    "_badge": {"text": f"{label}: not a number", "state": "error"}}

        warn_at = float(inputs.get("warn_at") or 0.0)
        error_at = float(inputs.get("error_at") or 0.0)

        if value >= error_at:
            state = "error"
        elif value >= warn_at:
            state = "active"
        else:
            state = "idle"

        return {"state": state,
                "_badge": {"text": f"{label}: {value:g}", "state": state}}

    def on_evaluate_finished(self) -> None:
        """Main thread: pump the computed payload into the badge (R9.6)."""
        super().on_evaluate_finished()

        payload = self._get_cached_value("_badge")
        if payload is not None:
            # WV401: never call set_state()/set_text() directly on a registered
            # DISPLAY widget -- that bypasses WidgetCore and desyncs dock mirrors.
            self._widget_core.push_display("badge", payload)

    def cleanup(self) -> None:
        self.cancel_compute()
        # Drop the badge's StyleManager subscription (WVW601).
        self._badge.cleanup()
        # WV502: super().cleanup() MUST be last.
        super().cleanup()
