# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only
"""

from __future__ import annotations

from typing import Any, ClassVar, Dict, List, Optional

from PySide6.QtWidgets import QCheckBox, QFormLayout, QLabel, QFrame

from weave.node.base import ManualNode, VerticalSizePolicy
from weave.registry import register_node
from weave.widgetcore import WidgetCore, PortRole
from weave.widgetcore.binding_policy import PASSIVE
from weave.panel.mirror_contracts import MirrorContract

# Assuming SyncButton is in the local weave.widgets path
from weave.widgets.sync_button import SyncButton


class SectionHeader(QLabel):
    """Decorative header for the form layout."""
    def __init__(self, text: str, parent=None):
        super().__init__(text.upper(), parent)
        self.setStyleSheet("font-weight: bold; color: #888; margin-top: 8px;")
        self._text = text

    # R6.6.2 / R6.6.3: __mirror__ MUST be a class attribute.
    # R6.6.4: Decorative widgets only need a clone contract.
    __mirror__ = MirrorContract(
        clone=lambda src, _b: SectionHeader(text=src._text)
    )


@register_node
class SyncButtonGalleryNode(ManualNode):
    """
    A test node showcasing the SyncButton semantic mapping.

    Renders every label in :attr:`SyncButton.SEMANTIC_CATEGORIES`, in
    category order, so a missing icon or a wrong tone is visible rather
    than latent.  The node is deliberately tall -- it is a visual test,
    and a gallery that only shows some of the set cannot prove the rest.

    The checkbox on top switches every button's collapsing label (see
    :mod:`weave.widgets.label_collapse`); mirror the node into a pane
    and narrow it to watch the labels give way to their icons.
    """
    node_class:        ClassVar[str]                 = "Demo"
    node_subclass:     ClassVar[str]                 = "Testing"
    node_name:         ClassVar[Optional[str]]       = "Button Gallery"
    node_description:  ClassVar[Optional[str]]       = "Visual test for SyncButton semantic mapping."
    node_icon:         ClassVar[Optional[str]]       = "hand-click"
    node_tags:         ClassVar[Optional[List[str]]] = [
        "button", "gallery", "icon", "semantic", "demo", "testing"]

    # R1.1: ManualNode is user-triggered. FIT required for dynamic gallery height.
    vertical_size_policy: ClassVar[VerticalSizePolicy] = VerticalSizePolicy.FIT

    def __init__(self, title: str = "Button Gallery", **kwargs: Any) -> None:
        super().__init__(title=title, **kwargs)

        # State tracking for the clicked button
        self._last_clicked_action: str = "None"

        # 1. Graph ports
        self.add_output("last_action", datatype="string")

        # 2. Build Layout + WidgetCore
        form = QFormLayout()
        form.setContentsMargins(10, 10, 10, 10)
        form.setSpacing(6)
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)

        # The collapsing-label switch, for every button below.  PASSIVE:
        # it changes how the gallery looks, not what it computes.
        self._buttons: List[SyncButton] = []
        # Short text: a long one would set the pane's minimum width
        # itself, and the buttons would never be squeezed.
        self._collapse_box = QCheckBox("Collapse labels")
        self._collapse_box.setToolTip(
            "Squeezed buttons show their icon alone (narrow panes)")
        self._collapse_box.setChecked(SyncButton.COLLAPSE_LABEL)
        form.addRow(self._collapse_box)
        self._widget_core.register_widget(
            "collapse_labels", self._collapse_box,
            role=PortRole.INTERNAL,
            datatype="bool",
            default=SyncButton.COLLAPSE_LABEL,
            add_to_layout=False,
            policy=PASSIVE,
        )
        self._collapse_box.toggled.connect(self._on_collapse_toggled)

        # 3. Populate the gallery from the widget's own categories.
        # This used to be a second copy of the label list living here,
        # which made adding a category a two-file edit and let the two
        # lists disagree silently -- a label the map had lost would just
        # render as a button with no icon.  Reading SEMANTIC_CATEGORIES
        # means what the gallery shows is what the widget knows.
        for category_name, entries in SyncButton.SEMANTIC_CATEGORIES.items():
            # Decorative spanning widget
            header = SectionHeader(category_name)
            form.addRow(header)

            for label in entries:
                btn = SyncButton(initial_text=label)
                self._buttons.append(btn)
                btn.setToolTip(f"Semantic test for '{label}'")

                port_id = f"btn_{label.lower().replace(' ', '_')}"
                form.addRow(f"{label}:", btn)

                # R5.1 / R6.2: INTERNAL + PASSIVE prevents triggering compute()
                # on value changes. Buttons only drive logic via clicked action.
                self._widget_core.register_widget(
                    port_name=port_id,
                    widget=btn,
                    role=PortRole.INTERNAL,
                    datatype="str",
                    add_to_layout=False,
                    policy=PASSIVE
                )

                # FIX: Absorb the boolean emitted by QPushButton.clicked to preserve the label string
                btn.clicked.connect(lambda checked, l=label: self._on_button_clicked(l))

        # Separator & Status Display
        line = QFrame()
        line.setFrameShape(QFrame.HLine)
        line.setFrameShadow(QFrame.Sunken)
        form.addRow(line)

        self._status_label = QLabel("Click a button")
        self._status_label.setStyleSheet("color: #AAA; font-style: italic;")
        form.addRow("Status:", self._status_label)

        # R8.4: Register as DISPLAY to enable proper mirroring in dock panels.
        # Standard QLabels do not emit change signals, so WidgetCore must handle updates.
        self._widget_core.register_widget(
            "status", self._status_label,
            role=PortRole.DISPLAY,
            datatype="string",
            add_to_layout=False
        )

        # 4. Mount
        self.set_content_widget(self._widget_core)

        # 5. Patch render proxy & styles
        if hasattr(self._widget_core, 'patch_proxy'):
            self._widget_core.patch_proxy()
        if hasattr(self._widget_core, 'refresh_widget_palettes'):
            self._widget_core.refresh_widget_palettes()

        # Initial structural sync
        self.on_ui_change()

    def _on_collapse_toggled(self, collapsible: bool) -> None:
        """Every button follows the switch; mirrors follow their button."""
        for btn in self._buttons:
            btn.set_collapsible(collapsible)

    def _on_button_clicked(self, label: str) -> None:
        """Update internal state and trigger execution."""
        # 1. Store the state
        self._last_clicked_action = label

        # 2. Update status UI via WidgetCore to ensure panel mirroring (R8.4)
        # Direct setText() bypasses WidgetCore and breaks dock panel synchronization.
        self._widget_core.apply_port_value("status", f"Executed: {label}")

        # 3. Trigger ManualNode evaluation
        self.execute()

    def compute(self, inputs: Dict[str, Any]) -> Dict[str, Any]:
        """Return the instance state to the graph."""
        # R9.2: compute() acts as the pure producer, returning instance state.
        return {"last_action": self._last_clicked_action}

    def cleanup(self) -> None:
        # R15.1: super().cleanup() MUST be last
        super().cleanup()
