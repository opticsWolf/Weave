# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

ViewCommandsMixin
-----------------
Workspace presentation preferences: grid type, trace style, snapping.
All routed through StyleManager so every subscriber stays in sync,
and persisted as workspace preferences.
"""

from weave.canvas.canvas_grid import GridType
from weave.themes.stylemanager import StyleManager, StyleCategory

from weave.canvas.commands.base import CommandsBase, log


class ViewCommandsMixin(CommandsBase):
    """Grid / trace-style / snapping preference commands."""

    def cmd_set_grid_type(self, grid_type: GridType) -> None:
        """
        Switch the canvas grid to *grid_type* and repaint immediately.

        The new value is pushed through StyleManager so the canvas cache,
        any serializers, and any other style subscribers all stay in sync.
        The choice is persisted as a workspace preference.
        """
        sm = StyleManager.instance()
        sm.update(StyleCategory.CANVAS, grid_type=grid_type.value)
        sm.persist_workspace_prefs()

        self._repaint_views()
        log.debug(f"Grid type changed to: {grid_type.name}")

    def cmd_set_trace_style(self, connection_type: str) -> None:
        """
        Switch the trace connection style to *connection_type* and repaint.

        Accepted values match the keys understood by NodeTrace / DragTrace:
        ``"bezier"``, ``"straight"``, ``"angular"``.

        The new value is pushed through StyleManager so all registered
        NodeTrace and DragTrace instances receive an ``on_style_changed``
        notification and rebuild their paths automatically.
        The choice is persisted as a workspace preference.
        """
        sm = StyleManager.instance()
        sm.update(StyleCategory.TRACE, connection_type=connection_type)
        sm.persist_workspace_prefs()

        self._repaint_views()
        log.debug(f"Trace style changed to: {connection_type!r}")

    def cmd_toggle_snapping(self) -> None:
        """Toggle grid snapping and persist the preference."""
        sm = StyleManager.instance()
        current = sm.get(StyleCategory.CANVAS, "snapping_enabled", True)
        sm.update(StyleCategory.CANVAS, snapping_enabled=not current)
        sm.persist_workspace_prefs()
        log.debug(f"Snapping toggled to: {not current}")

    def _repaint_views(self) -> None:
        """Force an immediate repaint on every attached viewport."""
        try:
            for view in self._canvas.views():
                view.viewport().update()
        except Exception:
            pass
