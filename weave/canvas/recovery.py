# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

Crash recovery (``docs/HOT_RELOAD_PLAN.md`` §3.12, Phase 5).

A snapshot that outlived its process is an unfinished session.  This
module offers it back.

**Recovery is offered, never performed.**  Each recoverable session is
shown with the file it came from, its age and what wrote it, and the
user picks one of three answers: *Recover* (load the snapshot, keep the
dirty mark, leave the file on disk untouched), *Open the saved file
instead* (the last clean state), or *Discard*.  Fail-closed and never
surprising — recovery never writes to the user's file, and declining
costs nothing but the snapshot.

Recovery after a relaunch is this same path with the prompt suppressed:
the user asked for the restart, so the answer is implicit.

Not preserved, and worth saying plainly: the **undo history** (a
snapshot restores a state, not a past), live Python object state inside
nodes, and in-flight computes — recovery restarts those rather than
resuming them.
"""

from __future__ import annotations

import json
from dataclasses import dataclass, field
from pathlib import Path
from typing import List, Optional

from PySide6.QtCore import Qt
from PySide6.QtWidgets import (
    QAbstractItemView, QDialog, QDialogButtonBox, QHBoxLayout, QLabel,
    QPushButton, QTreeWidget, QTreeWidgetItem, QVBoxLayout,
)

from weave.canvas.session import commands_for
from weave.engine.session_snapshot import (
    Snapshot, delete_session, discover_recoverable,
)
from weave.logger import get_logger

log = get_logger("SessionRecovery")

__all__ = [
    "RecoveryChoice",
    "RecoveryDialog",
    "restore_snapshot",
    "offer_recovery",
    "recover_from_handoff",
]


@dataclass
class RecoveryChoice:
    """What the user decided, and about which session."""

    action: str                       # "recover" | "open" | "discard" | "later"
    snapshot: Optional[Snapshot] = None
    restored: bool = False
    #: Suites this start must not load, set when the relaunch loop guard
    #: tripped (§3.11).  A host that ignores it will loop.
    quarantine: List[str] = field(default_factory=list)


# ─────────────────────────────── the restore ──────────────────────────────


def restore_snapshot(snapshot: Snapshot, canvas, commands=None) -> bool:
    """Put *snapshot* on *canvas*.  Returns whether it loaded.

    The graph travels through the same serializer a file load uses — so
    the same five-outcome ladder applies, and a snapshot containing
    ghosts recovers *ghosts* rather than silently losing them (§3.2 is
    load-bearing here).  ``origin_path`` is restored as the document's
    path but nothing is written to it: the session comes back exactly as
    unsaved as it was.
    """
    provider = commands if commands is not None else commands_for(canvas)
    if provider is None:
        log.error("Cannot recover: this canvas has no file commands")
        return False

    serializer = provider._get_serializer()
    if serializer is None:
        log.error("Cannot recover: serializer unavailable")
        return False

    try:
        provider._clear_canvas_silent()
        serializer.deserialize(json.dumps(snapshot.graph), canvas,
                               provider._get_view())
    except Exception:                   # noqa: BLE001 — a failed recovery
        # must leave the user with an empty canvas and an explanation,
        # not a traceback into an unknown half-built state.
        log.exception("Recovering session %s failed", snapshot.session_id)
        provider._load_report = None
        return False

    provider._load_report = getattr(serializer, "last_report", None)
    provider._current_filepath = snapshot.origin_path

    manager = getattr(canvas, "undo_manager", None)
    if manager is not None:
        # A snapshot restores a state, not a past: the history starts
        # here.  The dirty mark, however, travels — a recovered session
        # with unsaved edits still has unsaved edits.
        manager.clear()
        manager.wire_existing_nodes()
        manager.snapshot_widget_baselines()
        if snapshot.dirty:
            manager.mark_dirty()
        else:
            manager.mark_clean()

    if hasattr(canvas, "update"):
        canvas.update()
    log.info("Recovered session %s (%d nodes)",
             snapshot.session_id, snapshot.node_count)
    return True


# ─────────────────────────────── the prompt ───────────────────────────────


class RecoveryDialog(QDialog):
    """Lists unfinished sessions and asks what to do with one."""

    def __init__(self, snapshots: List[Snapshot], parent=None) -> None:
        super().__init__(parent)
        self._snapshots = list(snapshots)
        self.choice = RecoveryChoice(action="later")

        self.setWindowTitle("Unfinished sessions")
        self.setMinimumSize(560, 300)

        layout = QVBoxLayout(self)

        headline = QLabel(
            "Weave closed unexpectedly with work in progress.  Nothing "
            "has been written to your files.", self)
        headline.setWordWrap(True)
        headline.setTextFormat(Qt.TextFormat.PlainText)
        layout.addWidget(headline)

        self._tree = QTreeWidget(self)
        self._tree.setColumnCount(4)
        self._tree.setHeaderLabels(["Session", "Last change", "Nodes", "State"])
        self._tree.setRootIsDecorated(False)
        self._tree.setAlternatingRowColors(True)
        self._tree.setSelectionMode(
            QAbstractItemView.SelectionMode.SingleSelection)
        for snapshot in self._snapshots:
            item = QTreeWidgetItem([
                snapshot.label,
                snapshot.age_text,
                str(snapshot.node_count),
                "unsaved changes" if snapshot.dirty else "matches the file",
            ])
            item.setData(0, Qt.ItemDataRole.UserRole, snapshot)
            if snapshot.origin_path:
                item.setToolTip(0, snapshot.origin_path)
            item.setToolTip(3, f"written by {snapshot.reason}")
            self._tree.addTopLevelItem(item)
        if self._snapshots:
            self._tree.setCurrentItem(self._tree.topLevelItem(0))
        layout.addWidget(self._tree)

        buttons = QHBoxLayout()
        self._recover = QPushButton("Recover", self)
        self._recover.setToolTip(
            "Bring the session back as it was, unsaved changes included.  "
            "Your file on disk is not touched.")
        self._recover.setDefault(True)
        self._recover.clicked.connect(lambda: self._answer("recover"))
        buttons.addWidget(self._recover)

        self._open = QPushButton("Open the saved file instead", self)
        self._open.setToolTip("Discard the unsaved work and open the last "
                              "state that was written to disk.")
        self._open.clicked.connect(lambda: self._answer("open"))
        buttons.addWidget(self._open)

        self._discard = QPushButton("Discard", self)
        self._discard.clicked.connect(lambda: self._answer("discard"))
        buttons.addWidget(self._discard)
        buttons.addStretch(1)

        box = QDialogButtonBox(QDialogButtonBox.StandardButton.Close, self)
        box.rejected.connect(self.reject)
        buttons.addWidget(box)
        layout.addLayout(buttons)

        self._tree.itemSelectionChanged.connect(self._sync_buttons)
        self._sync_buttons()

    def selected(self) -> Optional[Snapshot]:
        items = self._tree.selectedItems()
        if not items:
            return None
        return items[0].data(0, Qt.ItemDataRole.UserRole)

    def _sync_buttons(self) -> None:
        snapshot = self.selected()
        self._recover.setEnabled(snapshot is not None)
        self._discard.setEnabled(snapshot is not None)
        # There is nothing to open when the session was never saved.
        self._open.setEnabled(bool(snapshot and snapshot.origin_path
                                   and Path(snapshot.origin_path).exists()))

    def _answer(self, action: str) -> None:
        self.choice = RecoveryChoice(action=action, snapshot=self.selected())
        self.accept()


def offer_recovery(canvas, parent=None, directory=None, *,
                   snapshot: Optional[Snapshot] = None,
                   prompt: bool = True,
                   commands=None) -> RecoveryChoice:
    """Offer any unfinished session back, and act on the answer.

    With *snapshot* given and *prompt* false this is the relaunch path:
    restore that one, no question asked.  Otherwise every recoverable
    session is listed and the user chooses.  Returns what happened; a
    caller that ignores it has still done no harm, because nothing here
    writes to a user file.
    """
    if snapshot is not None:
        candidates = [snapshot]
    else:
        candidates = discover_recoverable(directory)
    if not candidates:
        return RecoveryChoice(action="later")

    if prompt:
        dialog = RecoveryDialog(candidates, parent)
        dialog.exec()
        choice = dialog.choice
    else:
        choice = RecoveryChoice(action="recover", snapshot=candidates[0])

    chosen = choice.snapshot
    if chosen is None or choice.action == "later":
        return choice

    if choice.action == "recover":
        choice.restored = restore_snapshot(chosen, canvas, commands)
        if choice.restored:
            # The session is live again and its own autosave owns the
            # file from here; keeping the old one would offer the same
            # work back a second time.
            delete_session(chosen.session_id, directory)
        return choice

    if choice.action == "open":
        provider = commands if commands is not None else commands_for(canvas)
        if provider is not None and chosen.origin_path:
            provider.cmd_open_recent(chosen.origin_path)
            choice.restored = True
        delete_session(chosen.session_id, directory)
        return choice

    delete_session(chosen.session_id, directory)
    return choice


def recover_from_handoff(canvas, commands=None) -> Optional[RecoveryChoice]:
    """Restore the session this process was relaunched with (§3.11).

    Returns None for an ordinary start, so a host can call it
    unconditionally and fall through to :func:`offer_recovery` for the
    crash case.  No prompt: the user asked for the restart, so the
    answer is implicit.

    When the loop guard has tripped — several relaunches in a short
    window, which is what one crashing plugin plus auto-load looks
    like — the session still comes back, but the caller is told through
    ``choice.snapshot.quarantine`` which suites this start must not
    load.  Coming back with the graph and without the suite beats not
    coming back at all.
    """
    from weave.engine.relaunch import loop_tripped, read_handoff

    handoff = read_handoff()
    if handoff is None:
        return None

    choice = RecoveryChoice(action="recover", snapshot=handoff)
    if loop_tripped(handoff):
        choice.quarantine = list(handoff.quarantine)
        log.error("Relaunch loop guard tripped; this start must not load: %s",
                  ", ".join(choice.quarantine) or "(nothing was named)")

    choice.restored = restore_snapshot(handoff, canvas, commands)
    if choice.restored and handoff.path is not None:
        delete_session(handoff.session_id, handoff.path.parent)
    return choice
