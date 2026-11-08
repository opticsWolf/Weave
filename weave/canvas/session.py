# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

The session side of snapshots (``docs/HOT_RELOAD_PLAN.md`` §3.12,
Phase 5) — autosave, the window-modified marker, and the close guard.

``weave/engine/session_snapshot.py`` owns the artefact and its I/O and
knows nothing about Qt.  This module is the half that watches a live
canvas: it decides *when* a snapshot is worth writing, keeps the window
title honest about unsaved work, and makes closing a modified session
ask rather than discard.

Three rules shape the autosave timing, and each answers a specific way
a naive timer gets it wrong:

* **Debounced off the change, not periodic.**  A session nobody is
  touching writes nothing at all.  A burst of edits writes once, when
  the burst stops.
* **With a ceiling.**  Continuous editing would otherwise starve the
  idle timer forever, so a write also happens if one has been owed for
  ``ceiling_ms``.
* **Never during an open macro.**  A snapshot of a half-applied
  compound edit is worse than no snapshot, so a write that lands inside
  one re-arms instead.
* **Once per state.**  The undo history's ``generation`` names the state
  the snapshot holds (the revision cannot: it is a depth, shared by
  different states), so a write due for the state already on disk is
  skipped (C1).

It does *not* wait for compute.  Workers mutate node values, not graph
structure, and a snapshot taken mid-compute restores a graph that
simply recomputes.
"""

from __future__ import annotations

import json
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Callable, Optional

from PySide6.QtCore import QEvent, QObject, QTimer
from PySide6.QtWidgets import QMessageBox

from weave.engine.session_snapshot import (
    Snapshot, delete_session, new_session_id, write_snapshot,
)
from weave.engine.shutdown import get_shutdown_registry
from weave.logger import get_logger

log = get_logger("SessionAutosave")

__all__ = [
    "IDLE_MS",
    "CEILING_MS",
    "SessionAutosave",
    "bind_window_modified",
    "bind_window_title",
    "confirm_unsaved_changes",
    "install_close_guard",
    "install_session_persistence",
    "SessionPersistence",
    "commands_for",
]

#: Quiet for this long after an edit, and the snapshot is written.
IDLE_MS = 2000

#: ...and written anyway once a write has been owed for this long.
CEILING_MS = 30000


def commands_for(canvas) -> Optional[Any]:
    """The object holding this canvas's file commands, or None.

    Historically the command mixins live on the context-menu provider;
    a host that wires its own is found through ``canvas.commands``.
    """
    for attr in ("commands", "_context_menu_provider"):
        provider = getattr(canvas, attr, None)
        if provider is not None and hasattr(provider, "current_filepath"):
            return provider
    return None


class SessionAutosave(QObject):
    """Writes this window's session snapshot when it is worth writing."""

    def __init__(self, canvas, *, commands=None,
                 session_id: Optional[str] = None,
                 directory: Optional[Path] = None,
                 idle_ms: int = IDLE_MS,
                 ceiling_ms: int = CEILING_MS,
                 parent: Optional[QObject] = None) -> None:
        super().__init__(parent)
        self._canvas = canvas
        self._commands = commands if commands is not None else commands_for(canvas)
        self.session_id = session_id or new_session_id()
        self._directory = directory
        self._participant = None
        self._stopped = False
        # The history generation the snapshot on disk holds (None: none).
        self._written_generation: Optional[int] = None

        self._idle = QTimer(self)
        self._idle.setSingleShot(True)
        self._idle.setInterval(idle_ms)
        self._idle.timeout.connect(self._write_due)

        self._ceiling = QTimer(self)
        self._ceiling.setSingleShot(True)
        self._ceiling.setInterval(ceiling_ms)
        self._ceiling.timeout.connect(self._write_due)

        manager = self._undo_manager()
        if manager is not None:
            manager.add_change_listener(self._on_change)

        # Clean shutdown deletes the snapshot, which is precisely what
        # makes a surviving one mean "this process did not get here".
        self._participant = get_shutdown_registry().register(
            f"session snapshot {self.session_id}", self._release)

    # ── wiring ────────────────────────────────────────────────────────────

    def _undo_manager(self):
        return getattr(self._canvas, "undo_manager", None)

    def _on_change(self, manager) -> None:
        if self._stopped:
            return
        if not manager.is_dirty:
            # The session matches the file again — through a save, or
            # through undoing back to it.  A snapshot of it would only
            # invite an offer to "recover" work that is already on disk.
            self._idle.stop()
            self._ceiling.stop()
            self.discard()
            self._written_generation = None
            return

        self._idle.start()
        if not self._ceiling.isActive():
            self._ceiling.start()

    def _write_due(self) -> None:
        manager = self._undo_manager()
        if manager is not None and manager.in_macro:
            # Mid-compound-edit: come back when it has closed.
            self._idle.start()
            return
        self._idle.stop()
        self._ceiling.stop()
        generation = getattr(manager, "generation", None)
        if generation is not None and generation == self._written_generation:
            return                      # this state is the one on disk
        if self.write_now() is not None and generation is not None:
            self._written_generation = generation

    # ── the payload ───────────────────────────────────────────────────────

    def snapshot(self, reason: str = "autosave") -> Optional[Snapshot]:
        """Build the snapshot for the canvas as it stands, or None.

        None means the graph could not be serialised, which is reported
        once and then left alone: a session that cannot autosave is
        still a session.
        """
        provider = self._commands
        serializer = None
        if provider is not None:
            serializer = provider._get_serializer()
        if serializer is None:
            log.warning("No serializer available; nothing to snapshot")
            return None

        view = None
        try:
            view = provider._get_view() if provider is not None else None
            graph = json.loads(serializer.serialize(self._canvas, view))
        except Exception as exc:            # noqa: BLE001 — see docstring
            log.error("Could not serialise the session: %r", exc)
            return None

        manager = self._undo_manager()
        return Snapshot(
            session_id=self.session_id,
            graph=graph,
            origin_path=(provider.current_filepath
                         if provider is not None else None),
            dirty=bool(manager.is_dirty) if manager is not None else True,
            # The serializer keeps view state inside ``graph``; the field
            # stays for the window and dock layout a host adds to it.
            view={},
            reason=reason,
        )

    def write_now(self, reason: str = "autosave") -> Optional[Path]:
        """Write a snapshot immediately, whatever the timers think."""
        snapshot = self.snapshot(reason)
        if snapshot is None:
            return None
        path = write_snapshot(snapshot, self._directory)
        if path is not None:
            log.debug("Session snapshot written to %s", path)
        return path

    def discard(self) -> None:
        """Remove this session's snapshot and its ring."""
        delete_session(self.session_id, self._directory)

    # ── teardown ──────────────────────────────────────────────────────────

    def _release(self, timeout_s: float) -> bool:
        """Shutdown participant: a clean exit leaves no snapshot behind."""
        self.discard()
        return True

    def stop(self) -> None:
        """Detach from the canvas.  Leaves the snapshot on disk.

        Stopping is not the same as exiting cleanly — a window being
        torn down for a relaunch wants its snapshot kept.  Deleting is
        ``discard()``, and the shutdown registry calls it.
        """
        if self._stopped:
            return
        self._stopped = True
        self._idle.stop()
        self._ceiling.stop()
        manager = self._undo_manager()
        if manager is not None:
            manager.remove_change_listener(self._on_change)
        if self._participant is not None:
            get_shutdown_registry().unregister(self._participant)
            self._participant = None


# ───────────────────────── the window-modified marker ─────────────────────


def bind_window_modified(window, canvas) -> Callable[[], None]:
    """Keep *window*'s modified marker in step with the dirty flag.

    Qt renders it from a ``[*]`` placeholder in the window title, so a
    title without one shows nothing — which is a host decision, not an
    error, and is logged rather than corrected.  The marker is only set
    while the title has the placeholder (checked each time: a host may
    retitle its window), since Qt warns on every call otherwise.

    Returns a callable that unbinds again.
    """
    manager = getattr(canvas, "undo_manager", None)
    if manager is None:
        return lambda: None

    if "[*]" not in window.windowTitle():
        log.debug("Window title has no [*] placeholder; the modified "
                  "marker will not be visible")

    def _sync(mgr) -> None:
        try:
            if "[*]" in window.windowTitle():
                window.setWindowModified(mgr.is_dirty)
        except RuntimeError:            # the window went away first
            manager.remove_change_listener(_sync)

    manager.add_change_listener(_sync)
    _sync(manager)
    return lambda: manager.remove_change_listener(_sync)


def bind_window_title(window, canvas) -> Callable[[], None]:
    """Show the document's file name in *window*'s title.

    The title becomes ``"<file name>[*] — <host title>"`` (``Untitled``
    before the first save), where the host title is the one the window
    had when bound, without its own ``[*]``.  The ``[*]`` lets the
    modified marker show (:func:`bind_window_modified`).  It follows
    Save As, Open, New and a recovered session.

    Returns a callable that unbinds again and gives the window back its
    host title.
    """
    provider = commands_for(canvas)
    if provider is None or not hasattr(provider, "add_filepath_listener"):
        return lambda: None
    original = window.windowTitle()
    host_title = original.replace("[*]", "").strip()

    def _sync(path: Optional[str]) -> None:
        name = Path(path).name if path else "Untitled"
        title = f"{name}[*] — {host_title}" if host_title else f"{name}[*]"
        try:
            window.setWindowTitle(title)
        except RuntimeError:            # the window went away first
            provider.remove_filepath_listener(_sync)

    def _unbind() -> None:
        provider.remove_filepath_listener(_sync)
        try:
            window.setWindowTitle(original)
        except RuntimeError:
            pass

    provider.add_filepath_listener(_sync)
    _sync(provider.current_filepath)
    return _unbind


# ─────────────────────────── closing a modified session ───────────────────


def confirm_unsaved_changes(canvas, parent=None, *,
                            what: str = "closing") -> str:
    """Ask about unsaved work.  Returns "save", "discard" or "cancel".

    Returns "discard" without asking when there is nothing to lose.
    Today Weave lets a window close on an hour of unsaved edits without
    a word; this is the whole of the fix.
    """
    manager = getattr(canvas, "undo_manager", None)
    if manager is None or not manager.is_dirty:
        return "discard"

    provider = commands_for(canvas)
    path = getattr(provider, "current_filepath", None) if provider else None
    name = Path(path).name if path else "this session"

    box = QMessageBox(parent)
    box.setIcon(QMessageBox.Icon.Warning)
    box.setWindowTitle("Unsaved changes")
    box.setText(f"{name} has changes that are not saved.")
    box.setInformativeText(f"Save them before {what}?")
    box.setStandardButtons(
        QMessageBox.StandardButton.Save
        | QMessageBox.StandardButton.Discard
        | QMessageBox.StandardButton.Cancel
    )
    box.setDefaultButton(QMessageBox.StandardButton.Save)

    answer = box.exec()
    if answer == QMessageBox.StandardButton.Save:
        return "save"
    if answer == QMessageBox.StandardButton.Discard:
        return "discard"
    return "cancel"


class _CloseGuard(QObject):
    """Turns a close on a modified session into a question."""

    def __init__(self, window, canvas, autosave=None) -> None:
        super().__init__(window)
        self._window = window
        self._canvas = canvas
        self._autosave = autosave

    def eventFilter(self, watched, event) -> bool:  # noqa: N802 — Qt
        if watched is not self._window or event.type() != QEvent.Type.Close:
            return False

        answer = confirm_unsaved_changes(self._canvas, self._window)
        if answer == "cancel":
            event.ignore()
            return True

        if answer == "save":
            provider = commands_for(self._canvas)
            if provider is not None:
                provider.cmd_save()
            manager = getattr(self._canvas, "undo_manager", None)
            if manager is not None and manager.is_dirty:
                # The save was cancelled (or failed).  Cancelling the
                # close is the only reading that does not lose the work.
                event.ignore()
                return True

        if self._autosave is not None:
            # The user has answered for this session; leaving a snapshot
            # behind would offer it back as if the process had crashed.
            self._autosave.stop()
            self._autosave.discard()
        return False


def install_close_guard(window, canvas, autosave=None) -> QObject:
    """Ask before *window* closes on unsaved work.

    Returns the guard so a host can remove it again; it is parented to
    the window, so forgetting to is not a leak.
    """
    guard = _CloseGuard(window, canvas, autosave)
    window.installEventFilter(guard)
    return guard


# ─────────────────────────── the one call a host makes ────────────────────


@dataclass
class SessionPersistence:
    """What ``install_session_persistence`` wired up, so it can be undone."""

    autosave: SessionAutosave
    guard: QObject
    unbind_marker: Callable[[], None]
    unbind_title: Callable[[], None] = lambda: None

    def stop(self) -> None:
        self.unbind_marker()
        self.unbind_title()
        self.autosave.stop()


def install_session_persistence(window, canvas, *,
                                directory: Optional[Path] = None,
                                recover: bool = True,
                                parent=None) -> SessionPersistence:
    """Autosave, the file name and modified marker in the window title,
    and the close guard, in one call.

    The whole of §3.12 from a host's point of view.  Call it once per
    window, after the canvas has its command provider.  Recovery is
    offered first — before this window's own autosave starts, so the
    session being recovered cannot be overwritten by the empty one
    replacing it.
    """
    if recover:
        from weave.canvas.recovery import offer_recovery
        offer_recovery(canvas, parent or window, directory)

    autosave = SessionAutosave(canvas, directory=directory, parent=window)
    guard = install_close_guard(window, canvas, autosave)
    # The title first: it puts in the [*] the marker shows in.
    unbind_title = bind_window_title(window, canvas)
    unbind = bind_window_modified(window, canvas)
    return SessionPersistence(autosave, guard, unbind, unbind_title)
