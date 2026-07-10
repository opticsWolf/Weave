# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

CanvasCommandsMixin
-------------------
Aggregates all canvas-level commands as public ``cmd_*`` methods.

The implementations live in :mod:`weave.canvas.commands`, split by
concern (file I/O, editing, panels, view preferences); this class
composes them and owns initialisation.

Both :class:`~weave.canvas_menu.ContextMenuProvider` and
:class:`~weave.canvas_states.DefaultInteractionState` use this mixin so that every
command is implemented exactly once.

ContextMenuProvider inherits from it directly.
DefaultInteractionState accesses it via ``canvas._context_menu_provider``.
"""

from weave.canvas.commands import (
    FileCommandsMixin,
    EditCommandsMixin,
    PanelCommandsMixin,
    ViewCommandsMixin,
    HAS_NODE_COMPONENTS,  # noqa: F401 — re-exported for existing importers
    HAS_SERIALIZER,       # noqa: F401 — re-exported for existing importers
)


class CanvasCommandsMixin(
    FileCommandsMixin,
    EditCommandsMixin,
    PanelCommandsMixin,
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

        # Undo / Redo — owned by the Canvas (document-level concern).
        # Attach one for plain scenes that were not constructed as a
        # weave Canvas (tests, embedding).
        if getattr(canvas, 'undo_manager', None) is None:
            from weave.canvas.undo_manager import UndoManager
            canvas.undo_manager = UndoManager(canvas, self._get_registry_map)
