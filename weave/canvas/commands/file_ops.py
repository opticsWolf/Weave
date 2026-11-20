# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

FileCommandsMixin
-----------------
Document lifecycle: new / save / open, the recent-file history
(persisted via QSettings), and the cached GraphSerializer.
"""

import os
from typing import Any, Callable, List, Optional

from PySide6.QtWidgets import QFileDialog, QMessageBox
from weave.app_settings import app_settings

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
        #: Called with the new path (None: untitled) when it changes.
        self._filepath_listeners: List[Callable[[Optional[str]], None]] = []
        self._serializer: Optional[Any] = None

        #: Report from the most recent load.  A load that degraded or
        #: ghosted anything leaves the document *protected*: saving it
        #: over the original needs an explicit confirmation, because a
        #: silent re-save is exactly how a temporary loss becomes a
        #: permanent one (HOT_RELOAD_PLAN §3.2).
        self._load_report: Optional[Any] = None

        # File history
        self._file_history: List[str] = []
        self._max_history_items: int = 10
        self._settings = app_settings()
        self._load_file_history()

    # =========================================================================
    # PUBLIC COMMAND API
    # =========================================================================

    def cmd_new(self) -> None:
        """Create a new blank canvas with default settings."""
        from weave.themes.styles import StyleManager

        if hasattr(self._canvas, '_node_manager'):
            self._canvas._node_manager.clear_all()

        self._canvas.clearSelection()

        style_manager = StyleManager.instance()
        current_theme = style_manager.current_theme
        if current_theme:
            style_manager.apply_theme_and_prefs(current_theme)

        self._canvas.update()
        # A new document has no file and no history.  Leaving the old
        # path in place meant the next Save silently overwrote the file
        # the user had opened *before* choosing New.
        self.current_filepath = None
        self._load_report = None
        clear_layouts = getattr(self, "_clear_layouts", None)
        if callable(clear_layouts):
            clear_layouts()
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
    def is_dirty(self) -> bool:
        """Whether this document has edits the file does not have.

        Derived from the undo history rather than tracked by hand — see
        ``UndoManager.is_dirty``.  Weave had no such flag at all before
        Phase 5, which is why it would let a window close on an hour of
        unsaved work without a word.
        """
        return self._undo_manager.is_dirty

    @property
    def current_filepath(self) -> Optional[str]:
        """The file path of the currently loaded/saved graph, or None."""
        return self._current_filepath

    @current_filepath.setter
    def current_filepath(self, path: Optional[str]) -> None:
        if path == self._current_filepath:
            return
        self._current_filepath = path
        for listener in list(self._filepath_listeners):
            listener(path)

    def add_filepath_listener(self, fn: Callable[[Optional[str]], None]) -> None:
        """Call *fn* with the new path whenever the document's file
        changes (save as, open, New, a recovered session)."""
        self._filepath_listeners.append(fn)

    def remove_filepath_listener(self, fn: Callable[[Optional[str]], None]) -> None:
        if fn in self._filepath_listeners:
            self._filepath_listeners.remove(fn)

    def save(self) -> None:
        """Public API: save the current graph (programmatic access)."""
        self.cmd_save()

    def save_as(self) -> None:
        """Public API: save to a new path."""
        self.cmd_save_as()

    def load(self) -> None:
        """Public API: load via file dialog."""
        self.cmd_open()

    def load_file(self, filepath: str, *, quiet: bool = False) -> None:
        """Public API: load from a specific path.

        Clears the canvas and closes the open panels first, as File →
        Open does: the file replaces the document, and a node or panel
        (pinned ones included) left over would outlive the document it
        belonged to.

        *quiet* is for a load no person asked for (the control API's
        ``session.load``): no summary dialog, which would wait on a
        person who may not be there, and no Recent Files entry. The
        caller reads :attr:`_load_report` instead.
        """
        self._clear_canvas_silent()
        self._do_load(filepath, quiet=quiet)

    def save_file(self, filepath: str) -> None:
        """Public API: save to a specific path."""
        self._do_save(filepath)

    def _do_save(self, filepath: str) -> None:
        serializer = self._get_serializer()
        if serializer is None:
            log.warning("Cannot save: serializer unavailable.")
            return

        if not self._confirm_protected_save(filepath):
            log.info("Save cancelled by the user (protected load).")
            return

        success = serializer.save_to_file(
            filepath,
            self._canvas,
            view=self._get_view(),
        )

        if success:
            self.current_filepath = filepath
            self._add_to_file_history(filepath)
            # The document and the file now agree; the dirty flag is
            # derived from this mark (HOT_RELOAD_PLAN §3.12).
            self._undo_manager.mark_clean()
            log.info(f"Graph saved to: {filepath}")
        else:
            log.error(f"Save failed: {filepath}")

    def _do_load(self, filepath: str, *, quiet: bool = False) -> None:
        serializer = self._get_serializer()
        if serializer is None:
            log.warning("Cannot load: serializer unavailable.")
            return

        success = serializer.load_from_file(
            filepath,
            self._canvas,
            view=self._get_view(),
        )

        self._load_report = getattr(serializer, "last_report", None)

        if success:
            self.current_filepath = filepath
            if not quiet:
                self._add_to_file_history(filepath)
            self._undo_manager.clear()
            self._undo_manager.wire_existing_nodes()
            self._undo_manager.snapshot_widget_baselines()
            self._undo_manager.mark_clean()
            log.info(f"Graph loaded from: {filepath}")
            if not quiet:
                self._show_load_summary()
        else:
            log.error(f"Load failed: {filepath}")

    # ── Load reporting & protected save ──────────────────────────────────────

    def _show_load_summary(self) -> None:
        """Tell the user, once, what the load could not do exactly.

        One summary rather than one log line per node: in a 200-node
        graph the per-node form is invisible, which is how the current
        bug goes unnoticed.  A clean load says nothing at all.
        """
        report = self._load_report
        if report is None or getattr(report, "is_clean", True):
            return

        counts = report.counts
        headline = ", ".join(
            f"{n} {name}" for name, n in counts.items()
            if name not in ("exact", "compatible")
        )
        box = QMessageBox(self._get_parent_widget())
        box.setIcon(QMessageBox.Icon.Warning)
        box.setWindowTitle("Graph loaded with changes")
        box.setText(
            f"This graph did not match the installed nodes exactly "
            f"({headline}).\n\n"
            f"Nothing was lost: affected nodes keep their data and their "
            f"connections, and are marked on the canvas."
        )
        box.setDetailedText("\n".join(report.summary_lines()))
        box.exec()

    def _confirm_protected_save(self, filepath: str) -> bool:
        """Ask before writing a graph that did not fully load.

        The data of a ghosted or degraded node survives a re-save
        (§3.3), so this is not about loss of content — it is about the
        user knowingly writing a file whose nodes this session could not
        run.  Saving to a *different* path is not a destructive act and
        is not gated.
        """
        report = self._load_report
        if report is None or getattr(report, "is_clean", True):
            return True
        if filepath != self._current_filepath:
            return True

        affected = getattr(report, "needs_attention", [])
        names = ", ".join(sorted({r.cls_name for r in affected})) or "unknown"
        box = QMessageBox(self._get_parent_widget())
        box.setIcon(QMessageBox.Icon.Warning)
        box.setWindowTitle("Overwrite a graph that loaded with changes?")
        box.setText(
            f"This graph contains nodes this session could not fully "
            f"restore: {names}.\n\n"
            f"Their data and connections are written back unchanged, but "
            f"the file will be re-saved by a session that cannot run them."
        )
        box.setStandardButtons(
            QMessageBox.StandardButton.Save | QMessageBox.StandardButton.Cancel
        )
        box.setDefaultButton(QMessageBox.StandardButton.Cancel)
        return box.exec() == QMessageBox.StandardButton.Save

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
