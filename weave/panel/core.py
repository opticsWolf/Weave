# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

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

Grid Layout Mirroring
---------------------
When the source node uses a ``QGridLayout``, the panel dynamically
switches its internal body from ``QFormLayout`` to ``QGridLayout``
so that row/column positions and spans are preserved faithfully in
the inspector / dock panel.

Sync paths
----------
On a canvas on the engine (``WEAVE_RUST_CANVAS=1 WEAVE_RUST_UNDO=1``,
R5e) the mirrors are a surface of ``weave_core::bindings``
(``weave.canvas.rust_bindings``):

User edits mirror widget
  → _write_from_mirror(name, value)
  → surface.admit(name)          (refused: disabled / read-only; mirror reverts)
  → widget_core.apply_port_value(name, value, user_edit=True)
                                 (recorded by the undo manager, R5d-2)
  → surface.wrote(name, value)   (every *other* surface shows it)

The node changes (its own widget, upstream data, undo, a reshape)
  → CanvasBindings feeds it into the core (once per node)
  → value / ui / display / stream / rebuild event for each surface
  → _on_surface_event()  → update mirror widget  (signals blocked)

Mirror button pressed
  → surface.invoke(name)  → the core forwards it (or refuses it: disabled)
  → CanvasBindings runs the press on the node's widget

Otherwise (and for a node the engine does not hold) the panel follows the
node directly:

User edits mirror widget
  → _write_from_mirror(name, value)
  → widget_core.apply_port_value(name, value, user_edit=True)
  → widget_core.value_changed.emit(name)
  → node.compute()  (via existing signal chain)

Upstream data arrives / user edits node widget
  → widget_core.value_changed(port_name)  OR  port_value_written(port_name)
  → _on_node_value_changed(port_name)
  → update mirror widget  (signals blocked)
"""

from __future__ import annotations
from typing import Any, Optional, TYPE_CHECKING

from PySide6.QtCore import Qt, Signal
from PySide6.QtWidgets import (
    QWidget, QVBoxLayout, QFormLayout, QGridLayout, QScrollArea,
    QLabel, QFrame, QApplication,
)

# Import Mixins
from weave.panel.group_view_mixin import GroupViewMixin
from weave.panel.mirror_manager_mixin import MirrorManagerMixin
from weave.panel.node_binding_mixin import NodeBindingMixin
from weave.panel.undo_redo_mixin import UndoRedoInterceptorMixin

if TYPE_CHECKING:
    from weave.node.core import Node
    from weave.panel.mirror_contracts import MirrorContract

from weave.panel.header import PanelHeader
from weave.logger import get_logger

log = get_logger("NodePanel")


class NodePanel(
    GroupViewMixin,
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
        # The scene whose node_removed is watched (the node may have left it).
        self._lifetime_scene: Optional[Any] = None
        # A bound group's view (GroupViewMixin).
        self._group_view: Optional[Any] = None
        # This panel's own pane layout per group UUID, kept across rebuilds.
        self._group_layouts: dict[str, Any] = {}

        # Mirror storage
        self._mirrors: dict[str, QWidget] = {}
        self._mirror_labels: dict[str, QLabel] = {}
        self._mirror_connections: dict[str, list] = {}
        self._custom_contracts: dict[type, "MirrorContract"] = {}

        # Track current body layout type ('form' or 'grid')
        self._layout_type: str = 'form'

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
        self._header_sep = sep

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

    def set_header_visible(self, visible: bool) -> None:
        """Show or hide the header and its separator (a member's panel
        inside a group panel has a caption instead)."""
        self._header.setVisible(visible)
        self._header_sep.setVisible(visible)

    # --------------------------------------------------------------------- #
    #  Dynamic body-layout switching (used by MirrorManagerMixin)
    # --------------------------------------------------------------------- #
    def _recreate_body_layout(self, layout_class: type) -> None:
        """
        Replace the body widget (and its layout) with a new instance
        of *layout_class* (QFormLayout or QGridLayout).

        This is called by MirrorManagerMixin when the source node
        switches between form and grid layouts.
        """
        # Preserve placeholder reference
        old_placeholder = getattr(self, '_placeholder', None)
        if old_placeholder is not None:
            old_placeholder.setParent(None)

        # Destroy old body
        old_body = self._body
        old_body.setParent(None)
        old_body.deleteLater()

        # Create new body
        self._body = QWidget()
        new_layout = layout_class(self._body)

        if isinstance(new_layout, QFormLayout):
            new_layout.setContentsMargins(8, 8, 8, 8)
            new_layout.setSpacing(6)
        elif isinstance(new_layout, QGridLayout):
            new_layout.setContentsMargins(8, 8, 8, 8)
            new_layout.setSpacing(6)

        self._scroll.setWidget(self._body)

        # Restore placeholder
        self._placeholder = QLabel("No node selected")
        self._placeholder.setAlignment(Qt.AlignmentFlag.AlignCenter)
        self._placeholder.setEnabled(False)

        if isinstance(new_layout, QFormLayout):
            new_layout.addRow(self._placeholder)
        elif isinstance(new_layout, QGridLayout):
            new_layout.addWidget(self._placeholder, 0, 0, 1, 1)

        self._layout_type = 'grid' if layout_class is QGridLayout else 'form'
