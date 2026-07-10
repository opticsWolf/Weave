# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

FileCommandsMixin
-----------------
Document lifecycle: new / save / open, the recent-file history
(persisted via QSettings), and the cached GraphSerializer.
"""

import os
from typing import Optional, List, Any

from PySide6.QtWidgets import QFileDialog
from PySide6.QtCore import QSettings

from weave.canvas.commands.base import (
    CommandsBase, HAS_SERIALIZER, GraphSerializer, log,
)


class FileCommandsMixin(CommandsBase):
    """File I/O commands and recent-file history."""

    # File dialog filter for node graph files
    FILE_FILTER = "Node Graph (*.json);;All Files (*)"

    def _init_file_commands(self) -> None:
        """Initialise file-management state. Called by ``_init_commands``."""
        self._current_filepath: Optional[str] = None
        self._serializer: Optional[Any] = None

        # File history
        self._file_history: List[str] = []
        self._max_history_items: int = 10
        self._settings = QSettings("opticsWolf", "Weave")
        self._load_file_history()

    # =========================================================================
    # PUBLIC COMMAND API
    # =========================================================================

    def cmd_new(self) -> None:
        """Create a new blank canvas with default settings."""
        from weave.themes.stylemanager import StyleManager

        if hasattr(self._canvas, '_node_manager'):
            self._canvas._node_manager.clear_all()

        self._canvas.clearSelection()

        style_manager = StyleManager.instance()
        current_theme = style_manager.current_theme
        if current_theme:
            style_manager.apply_theme_and_prefs(current_theme)

        self._canvas.update()
        self._undo_manager.clear()
        log.info("New canvas created with default settings")

    def cmd_save(self) -> None:
        """Save the current graph. Opens Save As dialog if no path is set."""
        if self._current_filepath:
            self._do_save(self._current_filepath)
        else:
            self.cmd_save_as()

    def cmd_save_as(self) -> None:
        """Open a Save As dialog and save to the chosen path."""
        view = self._get_view()
        parent_widget = view if view else None

        start_dir = os.path.dirname(self._current_filepath) if self._current_filepath else ""

        filepath, _ = QFileDialog.getSaveFileName(
            parent_widget,
            "Save Node Graph",
            start_dir,
            self.FILE_FILTER,
        )

        if filepath:
            if not os.path.splitext(filepath)[1]:
                filepath += ".json"
            self._do_save(filepath)

    def cmd_open(self) -> None:
        """Open a file dialog and load the selected graph."""
        view = self._get_view()
        parent_widget = view if view else None

        start_dir = os.path.dirname(self._current_filepath) if self._current_filepath else ""

        filepath, _ = QFileDialog.getOpenFileName(
            parent_widget,
            "Open Node Graph",
            start_dir,
            self.FILE_FILTER,
        )

        if filepath:
            self._clear_canvas_silent()
            self._do_load(filepath)

    def cmd_open_recent(self, filepath: str) -> None:
        """Load a file from recent history by path."""
        if os.path.exists(filepath):
            self._clear_canvas_silent()
            self._do_load(filepath)

    def cmd_open_recent_by_index(self, index: int) -> None:
        """Load a file from recent history by zero-based index."""
        if 0 <= index < len(self._file_history):
            self.cmd_open_recent(self._file_history[index])

    # =========================================================================
    # BACKWARD-COMPATIBLE ALIASES (used by existing action connections)
    # =========================================================================

    def _on_new(self) -> None:
        self.cmd_new()

    def _on_save(self) -> None:
        self.cmd_save()

    def _on_save_as(self) -> None:
        self.cmd_save_as()

    def _on_load(self) -> None:
        self.cmd_open()

    def _on_load_recent_file(self, filepath: str) -> None:
        self.cmd_open_recent(filepath)

    # =========================================================================
    # FILE OPERATIONS — INTERNALS
    # =========================================================================

    @property
    def current_filepath(self) -> Optional[str]:
        """The file path of the currently loaded/saved graph, or None."""
        return self._current_filepath

    @current_filepath.setter
    def current_filepath(self, path: Optional[str]) -> None:
        self._current_filepath = path

    def save(self) -> None:
        """Public API: save the current graph (programmatic access)."""
        self.cmd_save()

    def save_as(self) -> None:
        """Public API: save to a new path."""
        self.cmd_save_as()

    def load(self) -> None:
        """Public API: load via file dialog."""
        self.cmd_open()

    def load_file(self, filepath: str) -> None:
        """Public API: load from a specific path."""
        self._do_load(filepath)

    def save_file(self, filepath: str) -> None:
        """Public API: save to a specific path."""
        self._do_save(filepath)

    def _do_save(self, filepath: str) -> None:
        serializer = self._get_serializer()
        if serializer is None:
            log.warning("Cannot save: serializer unavailable.")
            return

        success = serializer.save_to_file(
            filepath,
            self._canvas,
            view=self._get_view(),
        )

        if success:
            self._current_filepath = filepath
            self._add_to_file_history(filepath)
            log.info(f"Graph saved to: {filepath}")
        else:
            log.error(f"Save failed: {filepath}")

    def _do_load(self, filepath: str) -> None:
        serializer = self._get_serializer()
        if serializer is None:
            log.warning("Cannot load: serializer unavailable.")
            return

        success = serializer.load_from_file(
            filepath,
            self._canvas,
            view=self._get_view(),
        )

        if success:
            self._current_filepath = filepath
            self._add_to_file_history(filepath)
            self._undo_manager.clear()
            self._undo_manager.wire_existing_nodes()
            self._undo_manager.snapshot_widget_baselines()
            log.info(f"Graph loaded from: {filepath}")
        else:
            log.error(f"Load failed: {filepath}")

    def _clear_canvas_silent(self) -> None:
        """Remove all managed nodes and close all panels."""
        self.cmd_close_all_panels()
        if hasattr(self._canvas, '_node_manager'):
            self._canvas._node_manager.clear_all()
        self._canvas.clearSelection()

    def _get_serializer(self) -> Optional[Any]:
        """Lazily create and cache a GraphSerializer."""
        if self._serializer is not None:
            return self._serializer

        if not HAS_SERIALIZER or GraphSerializer is None:
            return None

        self._serializer = GraphSerializer(self._get_registry_map())
        return self._serializer

    # ── File history ─────────────────────────────────────────────────────────

    def _load_file_history(self) -> None:
        history = self._settings.value("file_history", [])
        if isinstance(history, list):
            self._file_history = [f for f in history if os.path.exists(f)]
        else:
            self._file_history = []

    def _save_file_history(self) -> None:
        self._settings.setValue("file_history", self._file_history)

    def _add_to_file_history(self, filepath: str) -> None:
        if filepath in self._file_history:
            self._file_history.remove(filepath)
        self._file_history.insert(0, filepath)
        if len(self._file_history) > self._max_history_items:
            self._file_history = self._file_history[:self._max_history_items]
        self._save_file_history()
