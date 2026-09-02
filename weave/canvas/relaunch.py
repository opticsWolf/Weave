# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

Relaunching Weave from inside Weave (``docs/HOT_RELOAD_PLAN.md`` §3.11,
Phase 6) — the session half.

``weave/engine/relaunch.py`` knows how to spawn a replacement and wait
for it.  This module knows what has to be true before that is allowed
to happen, in the order §3.11 sets out, because each step prevents a
specific failure:

1. **Request** — carries a ``reason`` the user sees.
2. **Quiesce** — refused while a node is computing, an interaction is
   in flight, or a registered owner says releasing it now would
   interrupt something (a plan write mid-transaction, say); the §3.8
   rule, widened to the owners that are not nodes.
3. **Snapshot** — the session, unsaved edits and dirty flag included,
   with ``reason: "relaunch"`` (§3.12's artefact, not a second one).
4. **Validate** — a suite the restart exists *because of* is checked
   out-of-process first, and one that fails is **quarantined in the
   handoff** rather than allowed to block the restart.
5. **Release** — every ``ShutdownRegistry`` participant lets go, before
   anything else starts: overlapping processes mean double VRAM,
   orphaned servers and two writers on a file whose whole concurrency
   model is one writer per process.
6. **Spawn** and **handshake** — bounded.
7. **Exit** — only after the child says it is up.

**Who may trigger it.**  A human, always.  A programmatic caller
*requests*: :func:`request_relaunch` returns immediately and queues,
because a relaunch destroys the calling thread and a mid-run relaunch
has no coherent semantics.  Weave owns the queue and the human
confirmation.
"""

from __future__ import annotations

from dataclasses import dataclass, field
from pathlib import Path
from typing import List, Optional, Sequence

from PySide6.QtCore import QObject, Signal

from weave.canvas.hot_reload import interaction_in_flight, quiesce
from weave.engine.relaunch import (
    HANDOFF_ENV, SpawnResult, handoff_count, spawn_replacement,
)
from weave.engine.session_snapshot import (
    Snapshot, new_session_id, write_snapshot,
)
from weave.engine.shutdown import RELAUNCH, get_shutdown_registry
from weave.logger import get_logger

log = get_logger("Relaunch")

__all__ = [
    "RelaunchOutcome",
    "relaunch_session",
    "request_relaunch",
    "pending_request",
    "clear_request",
    "relaunch_requests",
]


@dataclass
class RelaunchOutcome:
    """What a relaunch attempt did, and whether the caller may quit."""

    ok: bool = False
    reason: str = ""
    note: str = ""
    handoff: Optional[Path] = None
    quarantined: List[str] = field(default_factory=list)
    spawn: Optional[SpawnResult] = None

    def summary_lines(self) -> List[str]:
        lines = [f"Restart ({self.reason}): "
                 f"{'starting' if self.ok else 'not started'}"]
        if self.note:
            lines.append(f"  {self.note}")
        for name in self.quarantined:
            lines.append(f"  quarantined: {name}")
        if self.spawn is not None and self.spawn.detail:
            lines.append(f"  the replacement said: {self.spawn.detail}")
        return lines


# ───────────────────────────── the request queue ──────────────────────────


class _RelaunchRequests(QObject):
    """Queued relaunch requests, and a signal a host can listen to."""

    requested = Signal(str)

    def __init__(self) -> None:
        super().__init__()
        self._pending: Optional[str] = None

    def request(self, reason: str) -> str:
        self._pending = reason
        log.info("Relaunch requested: %s", reason)
        self.requested.emit(reason)
        return "queued"

    def pending(self) -> Optional[str]:
        return self._pending

    def clear(self) -> None:
        self._pending = None


_REQUESTS: Optional[_RelaunchRequests] = None


def relaunch_requests() -> _RelaunchRequests:
    """The queue, built on first use.

    Lazily, because a module-level ``QObject`` would be constructed at
    import time — before the host has made its ``QApplication``.
    """
    global _REQUESTS
    if _REQUESTS is None:
        _REQUESTS = _RelaunchRequests()
    return _REQUESTS


def request_relaunch(reason: str) -> str:
    """Ask for a relaunch.  Returns ``"queued"`` and never blocks.

    A programmatic caller does not get to restart the application
    underneath itself: a relaunch destroys the calling thread, and a
    mid-run relaunch has no coherent semantics.  The request is queued
    and a human confirms it.
    """
    return relaunch_requests().request(reason)


def pending_request() -> Optional[str]:
    """The queued reason, if a caller has asked for a relaunch."""
    return relaunch_requests().pending()


def clear_request() -> None:
    relaunch_requests().clear()


# ─────────────────────────────── the sequence ─────────────────────────────


def relaunch_session(canvas, reason: str, *,
                     autosave=None,
                     validate: Sequence[str] = (),
                     directory: Optional[Path] = None,
                     argv: Optional[Sequence[str]] = None,
                     commands=None,
                     quit_app: bool = True) -> RelaunchOutcome:
    """Restart Weave, coming back to this session.

    Nothing is released and nothing is spawned until the session is
    quiesced and its snapshot is safely on disk.  If the replacement
    fails to start, **this session stays alive** and the outcome names
    the handoff file, so the work is recoverable either way.

    One honest limit: the release step runs before the spawn, as it
    must, so a session kept alive by a failed spawn has already let go
    of its pools and servers.  It holds the user's graph — which is what
    matters — but it is a session to save from and restart, and the
    outcome says so.
    """
    from weave.canvas.session import commands_for

    provider = commands if commands is not None else commands_for(canvas)

    busy = interaction_in_flight(canvas)
    if busy:
        return RelaunchOutcome(reason=reason,
                               note=f"{busy}; nothing was changed")

    nodes = [item for item in canvas.items() if hasattr(item, "get_state")]
    refused = quiesce(nodes)
    if refused:
        names = ", ".join(sorted({type(n).__name__ for n in refused}))
        return RelaunchOutcome(
            reason=reason,
            note=f"still computing, nothing was changed: {names}")

    # The same rule, for the owners that are not nodes.  Releasing a
    # ledger mid-transaction is not something to do to somebody when
    # the alternative is to ask again in a second.
    occupied = get_shutdown_registry().busy()
    if occupied:
        return RelaunchOutcome(
            reason=reason,
            note=f"{'; '.join(occupied)}; nothing was changed")

    quarantined = _validate(validate)

    handoff = _write_handoff(canvas, provider, reason, quarantined, directory)
    if handoff is None:
        return RelaunchOutcome(
            reason=reason,
            note="the session could not be written to disk, so the restart "
                 "was not attempted")

    # The autosave snapshot would be offered back beside the handoff, as
    # if this process had crashed.  The handoff carries the same work.
    if autosave is not None:
        autosave.stop()
        autosave.discard()

    get_shutdown_registry().run(reason=RELAUNCH)

    result = spawn_replacement(handoff, argv=argv)
    outcome = RelaunchOutcome(ok=result.ok, reason=reason, note=result.note,
                              handoff=handoff, quarantined=quarantined,
                              spawn=result)
    if not result.ok:
        log.error("Relaunch failed; this session was kept. Handoff at %s",
                  handoff)
        return outcome

    clear_request()
    if quit_app:
        from PySide6.QtWidgets import QApplication
        app = QApplication.instance()
        if app is not None:
            app.quit()
    return outcome


def _validate(names: Sequence[str]) -> List[str]:
    """Check each suite out-of-process; return the ones to quarantine.

    A suite that fails validation must not be able to block the restart:
    the restart is often the very thing that would fix it.  It travels
    in the handoff as quarantined instead, and the next process says so
    rather than importing it.
    """
    if not names:
        return []

    from weave.engine.validation import validate_suite

    quarantined: List[str] = []
    for name in names:
        report = validate_suite(name)
        if not report.ok:
            log.warning("Quarantining '%s' for the restart: %s",
                        name, report.note or "it did not validate")
            quarantined.append(name)
    return quarantined


def _write_handoff(canvas, provider, reason: str,
                   quarantined: List[str],
                   directory: Optional[Path]) -> Optional[Path]:
    """The §3.12 snapshot, with a relaunch's two additions."""
    import json

    if provider is None:
        log.error("Cannot hand off: this canvas has no file commands")
        return None
    serializer = provider._get_serializer()
    if serializer is None:
        log.error("Cannot hand off: serializer unavailable")
        return None

    try:
        graph = json.loads(serializer.serialize(canvas, provider._get_view()))
    except Exception:                   # noqa: BLE001 — reported, not raised
        log.exception("Could not serialise the session for the handoff")
        return None

    manager = getattr(canvas, "undo_manager", None)
    snapshot = Snapshot(
        session_id=new_session_id(),
        graph=graph,
        origin_path=provider.current_filepath,
        dirty=bool(manager.is_dirty) if manager is not None else True,
        reason="relaunch",
        quarantine=list(quarantined),
        # The loop guard's counter: how many relaunches led here.  A
        # restart that keeps restarting is how one crashing plugin turns
        # into an application nobody can start.
        relaunch_count=handoff_count() + 1,
    )
    return write_snapshot(snapshot, directory)


def relaunch_env_note() -> str:
    """One line for a log: whether this process came from a relaunch."""
    import os
    handoff = os.environ.get(HANDOFF_ENV)
    return f"relaunched from {handoff}" if handoff else "started normally"
