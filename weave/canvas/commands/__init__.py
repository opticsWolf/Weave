# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

Canvas command mixins, one per concern:

* :mod:`base`       — shared state contract and helpers
* :mod:`file_ops`   — new / save / open, recent-file history, serializer
* :mod:`editing`    — select / duplicate / delete / disconnect, undo/redo
* :mod:`panels`     — dynamic inspectors and static per-node docks
* :mod:`layouts`    — named session layouts (panels + dock layout)
* :mod:`plugins`    — the Plugin Manager and the hot-load verb
* :mod:`view_prefs` — grid type, trace style, snapping

:class:`CanvasCommandsMixin` (defined here) aggregates them.
"""

from weave.canvas.commands.base import (
    CommandsBase, HAS_NODE_COMPONENTS, HAS_SERIALIZER,
)
from weave.canvas.commands.file_ops import FileCommandsMixin
from weave.canvas.commands.editing import EditCommandsMixin
from weave.canvas.commands.panels import PanelCommandsMixin
from weave.canvas.commands.layouts import LayoutCommandsMixin
from weave.canvas.commands.plugins import PluginCommandsMixin
from weave.canvas.commands.view_prefs import ViewCommandsMixin

__all__ = [
    "CommandsBase",
    "CanvasCommandsMixin",
    "FileCommandsMixin",
    "EditCommandsMixin",
    "PanelCommandsMixin",
    "LayoutCommandsMixin",
    "PluginCommandsMixin",
    "ViewCommandsMixin",
    "HAS_NODE_COMPONENTS",
    "HAS_SERIALIZER",
]


class CanvasCommandsMixin(
    FileCommandsMixin,
    EditCommandsMixin,
    PanelCommandsMixin,
    LayoutCommandsMixin,
    PluginCommandsMixin,
    ViewCommandsMixin,
):
    """
    Mixin providing all canvas commands as public ``cmd_*`` methods.

    Subclasses (or users of the mixin) must set ``self._canvas`` before
    calling any command — :meth:`_init_commands` does this.
    :class:`ContextMenuProvider` calls it in its ``__init__``;
    :class:`DefaultInteractionState` accesses the mixin through
    ``canvas._context_menu_provider``.

    File-management state (current path, serializer cache, history) also
    lives here so it is shared by whichever entry point triggers the
    operation.
    """

    def _init_commands(self, canvas) -> None:
        """
        Initialise command state.  Call from ``__init__`` of the host class.
        """
        self._canvas = canvas
        self._init_file_commands()
        self._init_panel_commands()
        self._init_layout_commands()

        # Undo / Redo — owned by the Canvas (document-level concern).
        # Attach one for plain scenes that were not constructed as a
        # weave Canvas (tests, embedding).
        if getattr(canvas, 'undo_manager', None) is None:
            from weave.canvas.undo_manager import create_undo_manager
            canvas.undo_manager = create_undo_manager(canvas, self._get_registry_map)
