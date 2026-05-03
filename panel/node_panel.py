# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

node_panel — Embeddable widget that mirrors a single node's WidgetCore
=======================================================================

``NodePanel`` is a plain ``QWidget`` that can be dropped into any layout
(dock sidebar, dialog, tab widget, …).  It reads a node's ``WidgetCore``
bindings on bind, creates lightweight *mirror* widgets, and keeps them
bidirectionally synchronised with the node for as long as the panel is
bound.

Label mirroring
---------------
When building mirrors, the panel walks the source ``QFormLayout`` row
by row.  For each registered widget it reads the *actual* label from
``labelForField()`` (e.g. ``"Fill:"``, ``"Dim 0:"``).  Unregistered
decorative elements — section-header ``QLabel`` widgets like
``"── Axis 0 ──"`` and ``QFrame`` HLine separators — are cloned
into the panel at their correct position so the visual structure
matches the node body exactly.  Labels are never fabricated from
port names.

Visibility mirroring
--------------------
``WidgetCore`` emits ``widget_visibility_changed(port_name, visible)``
whenever a registered widget is directly shown or hidden (e.g.
``NumpyArrayNode._sync_fill_value_visibility``).  The panel hides or
shows the entire mirror row (label + widget) in response.  The initial
visibility is synced at bind time so widgets that start hidden (e.g. the
*Value* spinbox when Fill ≠ Full) appear correctly from the first frame.

Parent-propagated visibility changes (node body collapsed on the canvas)
are intentionally ignored — the dock panel stays fully visible.

Dynamic widget support
----------------------
When a node dynamically registers or unregisters widgets in its
``WidgetCore`` (e.g. ``MultiFloatOutputNode``, ``NumpyArrayNode``
adding/removing dim spinboxes), the panel reacts automatically via the
``widget_registered`` / ``widget_unregistered`` signals.  No full
rebuild is needed.

Sync paths
----------
User edits mirror widget
  → mirror signal fires
  → _on_mirror_edited()
  → widget_core.set_port_value(name, value)
  → widget_core.value_changed.emit(name)
  → node.compute()  (via existing signal chain)

Upstream data arrives / user edits node widget
  → widget_core.value_changed(port_name)  OR  port_value_written(port_name)
  → _on_node_value_changed(port_name)
  → update mirror widget  (signals blocked)
"""

from __future__ import annotations
import logging
from typing import Optional, TYPE_CHECKING

from PySide6.QtCore import Qt, QObject, Signal
from PySide6.QtWidgets import (
    QWidget, QVBoxLayout, QFormLayout, QScrollArea,
    QLabel, QFrame, QApplication,
)

# Import Mixins
from weave.panel.mirror_manager_mixin import MirrorManagerMixin
from weave.panel.node_binding_mixin import NodeBindingMixin
from weave.panel.panel_undo_redo_mixin import UndoRedoInterceptorMixin

if TYPE_CHECKING:
    from weave.node.node_core import Node
    from weave.widgetcore.widgetcore_port_models import WidgetBinding
    from weave.panel.mirror_contracts import MirrorContract

from weave.panel.panel_header import PanelHeader
from weave.logger import get_logger

log = get_logger("NodePanel")


class NodePanel(
    MirrorManagerMixin, 
    NodeBindingMixin, 
    UndoRedoInterceptorMixin,
    QWidget
):
    """
    A plain ``QWidget`` that mirrors the widgets of a single node's
    ``WidgetCore`` into standard Qt widgets suitable for embedding in
    dock panels, sidebars, dialogs, or tab widgets.
    
    Both **inspector** (dynamic) and **mirror** (static) panels are fully 
    **bidirectional**.
    
    Signals
    -------
    node_bound(object)
        Emitted when a new node is bound.
    node_unbound()
        Emitted when the current node is unbound.
    linked_node_lost()
        Emitted only in static mode when the pinned node is destroyed.
    pin_changed(bool)
        Emitted when the pin state changes.
    dock_title_changed(str)
        Emitted when the dock title should update (static mode).
    """
    
    node_bound = Signal(object)
    node_unbound = Signal()
    linked_node_lost = Signal()
    pin_changed = Signal(bool)
    dock_title_changed = Signal(str)

    def __init__(self, parent: Optional[QWidget] = None) -> None:
        super().__init__(parent)
        
        # --- State Initialization (Required by Mixins) ---
        self._node: Optional["Node"] = None
        self._static: bool = False
        self._pinned: bool = False
        self._watching_lifetime: bool = False
        
        # Mirror storage
        self._mirrors: dict[str, QWidget] = {}
        self._mirror_labels: dict[str, QLabel] = {}
        self._mirror_connections: dict[str, list] = {}
        self._custom_contracts: dict[type, "MirrorContract"] = {}

        # --- UI Layout Setup ---
        root = QVBoxLayout(self)
        root.setContentsMargins(0, 0, 0, 0)
        root.setSpacing(0)

        # Header
        self._header = PanelHeader(self)
        self._header.pin_toggled.connect(self._on_pin_toggled)
        root.addWidget(self._header)

        # Separator
        sep = QFrame(self)
        sep.setFrameShape(QFrame.Shape.HLine)
        sep.setFrameShadow(QFrame.Shadow.Sunken)
        sep.setFixedHeight(1)
        root.addWidget(sep)

        # Scrollable body
        self._scroll = QScrollArea(self)
        self._scroll.setWidgetResizable(True)
        self._scroll.setFrameShape(QFrame.Shape.NoFrame)
        root.addWidget(self._scroll, stretch=1)

        self._body = QWidget()
        self._form = QFormLayout(self._body)
        self._form.setContentsMargins(8, 8, 8, 8)
        self._form.setSpacing(6)
        self._scroll.setWidget(self._body)

        # Placeholder
        self._placeholder = QLabel("No node selected")
        self._placeholder.setAlignment(Qt.AlignmentFlag.AlignCenter)
        self._placeholder.setEnabled(False)
        self._form.addRow(self._placeholder)

        # --- Event Filter Setup (Undo/Redo) ---
        app = QApplication.instance()
        if app is not None:
            app.installEventFilter(self)

    @property
    def node(self) -> Optional["Node"]:
        return self._node

    @property
    def is_static(self) -> bool:
        return self._static

    @property
    def is_pinned(self) -> bool:
        return self._pinned

    def register_mirror_contract(
        self, widget_type: type, contract: "MirrorContract"
    ) -> None:
        """Register a per-panel custom mirror contract."""
        self._custom_contracts[widget_type] = contract
