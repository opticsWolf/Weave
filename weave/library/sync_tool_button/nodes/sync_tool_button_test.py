# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
"""

from __future__ import annotations

from typing import Any, ClassVar, Dict, List, Optional

from PySide6.QtWidgets import QGridLayout, QLabel, QFrame
from PySide6.QtCore import Qt

from weave.node.base import ManualNode, VerticalSizePolicy
from weave.registry import register_node
from weave.widgetcore import WidgetCore, PortRole
from weave.widgetcore.binding_policy import PASSIVE
from weave.panel.mirror_contracts import MirrorContract

# Assuming SyncToolButton is in your local widgets path
from weave.library.sync_tool_button.widgets.sync_tool_button import SyncToolButton


class SectionHeader(QLabel):
    """Decorative header for the grid layout."""
    def __init__(self, text: str, parent=None):
        super().__init__(text.upper(), parent)
        self.setStyleSheet("font-weight: bold; color: #888; margin-top: 12px; margin-bottom: 4px;")
        self._text = text

    __mirror__ = MirrorContract(
        clone=lambda src, _b: SectionHeader(text=src._text)
    )


@register_node
class SyncToolButtonGalleryNode(ManualNode):
    """
    A test node showcasing the SyncToolButton semantic mapping.

    Every label in :attr:`SyncToolButton.SEMANTIC_CATEGORIES` as a 32x32
    icon-only button, eight to a row, in category order.  Icon-only is
    the point: if a stem fails to resolve there is no text to fall back
    on, so a blank cell here is the whole symptom.
    """
    node_class:        ClassVar[str]                 = "Demo"
    node_subclass:     ClassVar[str]                 = "Testing"
    node_name:         ClassVar[Optional[str]]       = "ToolButton Compact Gallery"
    node_description:  ClassVar[Optional[str]]       = "Visual grid test for every SyncToolButton semantic icon."
    node_icon:         ClassVar[Optional[str]]       = "hand-click"
    node_tags:         ClassVar[Optional[List[str]]] = [
        "toolbutton", "gallery", "icon", "semantic", "grid", "demo", "testing"]

    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    # 2: four more buttons (Force Stop, Steer, Interrupt, Queue).  Saves
    # from 1 still restore as they are -- the new buttons keep their
    # defaults -- so node_state_api stays 1.
    node_version: ClassVar[int] = 2

    def __init__(self, title: str = "ToolButton Gallery", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        self._last_clicked_action: str = "None"

        # 1. Graph ports
        self.add_output("last_action", datatype="string")

        # 2. Build Layout + WidgetCore
        grid = QGridLayout()
        grid.setContentsMargins(10, 10, 10, 10)
        grid.setSpacing(4) # Tighter spacing for compact buttons
        self._widget_core = WidgetCore(layout=grid)
        self._widget_core.set_node(self)

        # 3. The gallery reads the widget's own categories, so adding
        # one to SEMANTIC_CATEGORIES shows it here with no second list
        # to keep in step.
        MAX_COLUMNS = 8 # More columns because buttons are smaller
        current_row = 0

        for category_name, entries in SyncToolButton.SEMANTIC_CATEGORIES.items():
            header = SectionHeader(category_name)
            grid.addWidget(header, current_row, 0, 1, MAX_COLUMNS)
            current_row += 1

            col = 0
            for label in entries:
                if col >= MAX_COLUMNS:
                    col = 0
                    current_row += 1

                # Create the tool button: 32x32, no label
                btn = SyncToolButton(
                    initial_text=label,
                    show_label=False,
                    dimensions=32
                )
                btn.setToolTip(f"{label} Action")

                grid.addWidget(btn, current_row, col)

                port_id = f"btn_{label.lower().replace(' ', '_')}"

                self._widget_core.register_widget(
                    port_name=port_id,
                    widget=btn,
                    role=PortRole.INTERNAL,
                    datatype="str",
                    add_to_layout=False,
                    policy=PASSIVE
                )

                btn.clicked.connect(lambda checked, l=label: self._on_button_clicked(l))
                col += 1

            current_row += 1

        # Status Display
        line = QFrame()
        line.setFrameShape(QFrame.HLine)
        line.setFrameShadow(QFrame.Sunken)
        grid.addWidget(line, current_row, 0, 1, MAX_COLUMNS)
        current_row += 1

        self._status_label = QLabel("Click an icon to test...")
        self._status_label.setStyleSheet("color: #AAA; font-style: italic;")
        self._status_label.setAlignment(Qt.AlignCenter)
        grid.addWidget(self._status_label, current_row, 0, 1, MAX_COLUMNS)

        self._widget_core.register_widget(
            "status", self._status_label,
            role=PortRole.DISPLAY,
            datatype="string",
            add_to_layout=False
        )

        # 4. Mount
        self.set_content_widget(self._widget_core)

        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()
        if hasattr(self._widget_core, 'refresh_widget_palettes'):
            self._widget_core.refresh_widget_palettes()

        self.on_ui_change()

    def _on_button_clicked(self, label: str) -> None:
        self._last_clicked_action = label
        self._widget_core.apply_port_value("status", f"Executed: {label}")
        self.execute()

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        return {"last_action": self._last_clicked_action}

    def cleanup(self) -> None:
        super().cleanup()
