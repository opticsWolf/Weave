# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

CommandsBase
------------
Shared state contract and helpers for the canvas command mixins
(:mod:`file_ops`, :mod:`editing`, :mod:`panels`, :mod:`view_prefs`).

Every command mixin inherits from this class; the host
(:class:`~weave.canvas.commands.CanvasCommandsMixin`) sets
``self._canvas`` in ``_init_commands`` before any command runs.
"""

from typing import Optional, List, Dict, Any

from PySide6.QtWidgets import QGraphicsItem

from weave.logger import get_logger
log = get_logger("CanvasCommands")

from weave.node import NodeTrace, DragTrace
HAS_NODE_COMPONENTS = True

from weave.canvas.serializer import GraphSerializer  # noqa: F401 — re-exported to file_ops
HAS_SERIALIZER = True


class CommandsBase:
    """Shared plumbing for all canvas command mixins.

    Subclasses assume ``self._canvas`` is set (done by
    ``CanvasCommandsMixin._init_commands``).
    """

    _canvas: Any

    @property
    def _undo_manager(self):
        """Alias to the canvas-owned UndoManager.

        Retained so existing ``provider._undo_manager`` access keeps
        working; new code should use ``canvas.undo_manager`` directly.
        """
        return self._canvas.undo_manager

    def _get_view(self):
        """Return the first QGraphicsView attached to the canvas, or None."""
        views = self._canvas.views()
        return views[0] if views else None

    def _get_parent_widget(self):
        """Best-effort parent for modal dialogs; None is acceptable."""
        try:
            view = self._get_view()
            return view.window() if view is not None else None
        except Exception:
            return None

    def _get_registry_map(self) -> Dict[str, type]:
        """Return ``{class_name: cls}`` for node instantiation by undo commands."""
        try:
            from weave.registry import NODE_REGISTRY
            return {cls.__name__: cls for cls in NODE_REGISTRY.get_all_nodes()}
        except ImportError:
            return {}

    def _get_movable_selected(self) -> List[QGraphicsItem]:
        """Return selected movable non-trace nodes."""
        return [
            item for item in self._canvas.selectedItems()
            if (item.flags() & QGraphicsItem.GraphicsItemFlag.ItemIsMovable)
            and not (HAS_NODE_COMPONENTS and isinstance(item, (NodeTrace, DragTrace)))
        ]

    @staticmethod
    def _resolve_root(item: Optional[QGraphicsItem]) -> Optional[QGraphicsItem]:
        """Walk up the parent hierarchy to the root item."""
        node = item
        while node and node.parentItem():
            node = node.parentItem()
        return node
