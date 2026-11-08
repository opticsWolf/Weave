# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

------------------------------------------------------------------------------
EXAMPLE: a themed container widget inside a node body
------------------------------------------------------------------------------

Companion node for :class:`weave.widgets.example_custom_widget.SimplePanel`
(the "reuse the generic style schema" pattern).  Where the badge example drives
a *value* widget, this one shows the other half of the story -- structural
scenery:

* ``SimplePanel`` is decorative, so its mirror contract declares ``clone``
  only.  Value / action keys on scenery make the framework treat it as state
  (WV604 / WVW501).
* Being a ``QFrame`` in the node body, it must opt out of WidgetCore's
  ``ContainerTransparencyFilter`` via ``setProperty("opaque_bg", True)`` --
  ``SimplePanel`` already does that for us (WVW502).
* The panel itself is never registered with WidgetCore.  The stock ``QLabel``
  *inside* it carries the value and is registered as ``PortRole.DISPLAY``, so
  writes go through ``generic_set()`` with no custom ``write_value`` needed.
"""

from __future__ import annotations

from typing import Any, ClassVar, Dict, List, Optional

from PySide6.QtWidgets import QCheckBox, QFormLayout, QLabel, QLineEdit

from weave.node.base import ActiveNode, VerticalSizePolicy
from weave.panel.mirror_contracts import MirrorContract
from weave.registry import register_node
from weave.widgetcore import WidgetCore, PortRole
from weave.widgetcore.binding_policy import TRANSIENT, debounced

from weave.widgets.example_custom_widget import SimplePanel


class ReportPanel(SimplePanel):
    """A ``SimplePanel`` that also hosts the report body label.

    The body label is exposed as ``.body`` so the node can register it with
    WidgetCore; the panel around it stays pure scenery.
    """

    def __init__(self, title: str = "", parent=None):
        super().__init__(title, parent)
        self._title_text = title

        self.body = QLabel("")
        self.body.setWordWrap(True)
        self.layout().addWidget(self.body)

    # WV601 / WVW301: class attribute, not module level.
    # WV604 / WVW501: scenery declares `clone` only -- no read/write/value keys.
    __mirror__ = MirrorContract(
        clone=lambda src, _b: ReportPanel(title=src._title_text),
    )


@register_node
class PanelReportNode(ActiveNode):
    """Renders incoming text as a themed report card."""

    node_class:        ClassVar[str]                 = "Demo"
    node_subclass:     ClassVar[str]                 = "Custom Widgets"
    node_name:         ClassVar[Optional[str]]       = "Panel Report"
    node_description:  ClassVar[Optional[str]]       = (
        "Display incoming text inside the custom-styled SimplePanel container."
    )
    node_tags:         ClassVar[Optional[List[str]]] = [
        "demo", "example", "panel", "display", "text", "theme", "style",
    ]
    node_icon:         ClassVar[Optional[str]]       = "article"
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.GROW_ONLY

    def __init__(self, title: str = "Panel Report", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        # 1. Graph ports
        self.add_input("text", datatype="string")
        self.add_output("line_count", datatype="int")

        # 2. Layout + WidgetCore
        form = QFormLayout()
        form.setContentsMargins(8, 8, 8, 8)
        form.setSpacing(4)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        # 3. Controls -- INTERNAL, gathered into compute()'s inputs (WV201).
        self._heading_edit = QLineEdit("Report")
        form.addRow("Heading:", self._heading_edit)
        self._widget_core.register_widget(
            "heading", self._heading_edit,
            role=PortRole.INTERNAL,
            datatype="string",
            default="Report",
            add_to_layout=False,
            policy=debounced(300),  # WV118
        )

        self._numbered_box = QCheckBox("Number the lines")
        form.addRow(self._numbered_box)
        self._widget_core.register_widget(
            "numbered", self._numbered_box,
            role=PortRole.INTERNAL,
            datatype="bool",
            default=False,
            add_to_layout=False,
        )

        # 4. The themed container -- scenery, so it is added to the layout but
        #    never registered.  Only the label inside it is a bound port.
        self._panel = ReportPanel(title="Output")
        form.addRow(self._panel)
        self._widget_core.register_widget(
            "body", self._panel.body,
            role=PortRole.DISPLAY,
            datatype="string",
            default="",
            add_to_layout=False,
            policy=TRANSIENT,  # WV119: displays are cosmetic, never persisted
        )

        # 5. Mount + finalise
        self.set_content_widget(self._widget_core)
        self._widget_core.patch_proxy()
        self._widget_core.refresh_widget_palettes()
        self.on_ui_change()

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:  # noqa: WV303
        """Format the incoming text; no Qt access here (WV301).

        ActiveNode computes on the UI thread, so there is no
        ``is_compute_cancelled()`` to poll -- that method belongs to
        ThreadedNode.

        ``line_count`` is the real graph output; ``_body`` is the display
        payload (underscore keys are cached but are not graph ports, WV304).
        """
        heading = str(inputs.get("heading") or "Report")
        raw = inputs.get("text")
        numbered = bool(inputs.get("numbered"))

        lines = str(raw).splitlines() if raw is not None else []
        if numbered:
            lines = [f"{i}. {line}" for i, line in enumerate(lines, start=1)]

        body = "\n".join(lines) if lines else "(no input)"
        return {"line_count": len(lines), "_body": f"{heading}\n\n{body}"}

    def on_evaluate_finished(self) -> None:
        """Main-thread sync: push the formatted text into the panel label."""
        super().on_evaluate_finished()

        text = self._get_cached_value("_body")
        if text is not None:
            # WV401: go through WidgetCore, never self._panel.body.setText().
            self._widget_core.push_display("body", text)

    def cleanup(self) -> None:
        # Drop the panel's StyleManager subscription (WVW601).
        self._panel.cleanup()
        # WV502: super().cleanup() MUST be last.
        super().cleanup()
