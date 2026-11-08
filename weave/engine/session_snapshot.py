# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Session snapshots (``docs/HOT_RELOAD_PLAN.md`` §3.12, Phase 5).

One artefact, one writer, one reader, three triggers.  Autosave writes a
snapshot on a timer, Phase 6's relaunch will write one and name it in
the child's environment, and startup reads any snapshot whose owning
process died.  This module is the artefact and its I/O — Qt-free on
purpose, so the writer works from a headless session and the reader
works before any window exists.

Two decisions worth keeping in view while reading:

* **The snapshot never lives beside the user's file.**  A sibling
  ``.weave.autosave`` pollutes a directory the user owns, breaks on
  read-only and synced folders, and turns "recover" into a question
  about a file the user can see and did not create.  Snapshots live
  under ``~/.weave/sessions`` and are addressed by session id, which is
  per *window*, so two open Weave windows never fight over one file.

* **A snapshot that still exists at startup means the process that
  owned it did not shut down cleanly.**  Clean shutdown deletes it
  (through the ``ShutdownRegistry``), so crash detection needs no
  heartbeat, no lock file and no timer.  ``pid`` and ``written_at``
  only sharpen the message.
"""

from __future__ import annotations

import json
import os
import sys
import uuid
from dataclasses import dataclass, field, asdict
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Dict, List, Optional, Sequence

from weave.logger import get_logger

log = get_logger("SessionSnapshot")

__all__ = [
    "SESSION_DIR_ENV",
    "SNAPSHOT_VERSION",
    "Snapshot",
    "session_dir",
    "new_session_id",
    "write_snapshot",
    "read_snapshot",
    "read_session",
    "discover_recoverable",
    "delete_session",
    "pid_is_alive",
]

#: Override for the snapshot directory.  Tests set it; so can a packaged
#: build that keeps its state somewhere other than the home directory.
SESSION_DIR_ENV = "WEAVE_SESSION_DIR"

#: Bumped when a field changes meaning.  A snapshot from a future
#: version is skipped rather than half-read.
SNAPSHOT_VERSION = 1

#: How many superseded snapshots to keep per session.  Not version
#: control and not a backup of the user's file — just enough that a
#: write interrupted mid-``replace`` still leaves something readable.
RING_DEPTH = 2

_REASONS = ("autosave", "relaunch", "quarantine")


def session_dir() -> Path:
    """``~/.weave/sessions``, or ``$WEAVE_SESSION_DIR`` if set."""
    override = os.environ.get(SESSION_DIR_ENV)
    if override:
        return Path(override)
    return Path.home() / ".weave" / "sessions"


def new_session_id() -> str:
    """An id for one window's snapshots, sortable by creation time."""
    stamp = datetime.now(timezone.utc).strftime("%Y%m%d-%H%M%S")
    return f"{stamp}-{uuid.uuid4().hex[:8]}"


def _weave_version() -> str:
    try:
        from weave.__about__ import __version__
        return str(__version__)
    except Exception:                       # noqa: BLE001 — never fatal
        return "unknown"


@dataclass
class Snapshot:
    """What one window was showing, and where it came from."""

    session_id: str
    #: The ``GraphSerializer`` output, parsed — the same content a save
    #: would write.  Kept as an object rather than an embedded string so
    #: a snapshot is readable and diffable on its own.
    graph: Dict[str, Any] = field(default_factory=dict)
    #: The user's file, or None for a session that was never saved.
    origin_path: Optional[str] = None
    #: Whether ``graph`` differs from what ``origin_path`` holds.
    dirty: bool = True
    #: Viewport, window geometry, dock layout.
    view: Dict[str, Any] = field(default_factory=dict)
    reason: str = "autosave"
    pid: int = 0
    written_at: str = ""
    weave_version: str = ""
    #: Suites the next start must not load — Phase 6's loop guard writes
    #: it, and startup is expected to honour it.
    quarantine: List[str] = field(default_factory=list)
    #: Phase 6's loop guard again: how many relaunches led here.
    relaunch_count: int = 0
    version: int = SNAPSHOT_VERSION
    #: Where this was read from.  Not serialised.
    path: Optional[Path] = field(default=None, repr=False, compare=False)

    # ── derived ───────────────────────────────────────────────────────────

    @property
    def written_time(self) -> Optional[datetime]:
        try:
            return datetime.fromisoformat(self.written_at)
        except (TypeError, ValueError):
            return None

    @property
    def age_text(self) -> str:
        """A human phrase for the recovery prompt, never used as logic."""
        when = self.written_time
        if when is None:
            return "at an unknown time"
        seconds = max(0.0, (datetime.now(timezone.utc) - when).total_seconds())
        if seconds < 90:
            return "less than a minute ago"
        minutes = int(seconds // 60)
        if minutes < 90:
            return f"{minutes} minutes ago"
        hours = int(minutes // 60)
        if hours < 36:
            return f"{hours} hours ago"
        return f"{int(hours // 24)} days ago"

    @property
    def label(self) -> str:
        """What to call this session in a list the user reads."""
        if self.origin_path:
            return Path(self.origin_path).name
        return "Untitled session"

    @property
    def node_count(self) -> int:
        nodes = self.graph.get("nodes") if isinstance(self.graph, dict) else None
        return len(nodes) if isinstance(nodes, list) else 0

    def to_json(self) -> str:
        data = asdict(self)
        data.pop("path", None)
        return json.dumps(data, indent=2)


def _snapshot_path(session_id: str, directory: Optional[Path] = None) -> Path:
    return (directory or session_dir()) / f"{session_id}.json"


def _ring_path(session_id: str, index: int,
               directory: Optional[Path] = None) -> Path:
    return (directory or session_dir()) / f"{session_id}.prev{index}.json"


def _is_ring(path: Path) -> bool:
    return ".prev" in path.stem


# ───────────────────────────────── writing ────────────────────────────────


def write_snapshot(snapshot: Snapshot,
                   directory: Optional[Path] = None) -> Optional[Path]:
    """Write *snapshot* atomically.  Returns the path, or None on failure.

    Atomic by the pattern the codebase already uses — write ``.tmp``,
    then ``Path.replace()`` (``node/port_registry.py``) — because the
    entire point of this file is surviving a process that stops
    mid-write.  The previous snapshot is rotated into the ring first, so
    a process that dies between the rotate and the replace still leaves
    a readable one behind.
    """
    root = directory or session_dir()
    snapshot.pid = snapshot.pid or os.getpid()
    snapshot.written_at = datetime.now(timezone.utc).isoformat()
    snapshot.weave_version = snapshot.weave_version or _weave_version()
    if snapshot.reason not in _REASONS:
        log.warning("Unknown snapshot reason %r", snapshot.reason)

    target = _snapshot_path(snapshot.session_id, root)
    scratch = target.with_suffix(".tmp")

    try:
        root.mkdir(parents=True, exist_ok=True)
        scratch.write_text(snapshot.to_json(), encoding="utf-8")
        _rotate(snapshot.session_id, root)
        scratch.replace(target)
    except OSError as exc:
        # A session that cannot autosave is still a session: say so once
        # and let the user keep working.
        log.error("Could not write the session snapshot (%s)", exc)
        return None

    snapshot.path = target
    return target


def _rotate(session_id: str, root: Path) -> None:
    """Shift the existing snapshots one place down the ring."""
    if RING_DEPTH <= 0:
        return
    oldest = _ring_path(session_id, RING_DEPTH, root)
    try:
        if oldest.exists():
            oldest.unlink()
        for index in range(RING_DEPTH - 1, 0, -1):
            older = _ring_path(session_id, index, root)
            if older.exists():
                older.replace(_ring_path(session_id, index + 1, root))
        current = _snapshot_path(session_id, root)
        if current.exists():
            current.replace(_ring_path(session_id, 1, root))
    except OSError as exc:
        # Rotation is a convenience; failing it must not lose the write.
        log.debug("Snapshot rotation skipped (%s)", exc)


def delete_session(session_id: str, directory: Optional[Path] = None) -> None:
    """Remove a session's snapshot and its ring.

    Called on clean shutdown — which is what makes a *surviving*
    snapshot mean "this process did not get here".
    """
    root = directory or session_dir()
    paths = [_snapshot_path(session_id, root)]
    paths += [_ring_path(session_id, i, root) for i in range(1, RING_DEPTH + 1)]
    paths.append(_snapshot_path(session_id, root).with_suffix(".tmp"))
    for path in paths:
        try:
            path.unlink()
        except FileNotFoundError:
            pass
        except OSError as exc:
            log.warning("Could not remove %s (%s)", path.name, exc)


# ───────────────────────────────── reading ────────────────────────────────


def read_snapshot(path: Path) -> Optional[Snapshot]:
    """Parse one snapshot file.  Returns None if it is unusable."""
    try:
        data = json.loads(Path(path).read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as exc:
        log.warning("Unreadable session snapshot %s (%s)", path, exc)
        return None
    if not isinstance(data, dict):
        return None

    version = data.get("version", 0)
    if version > SNAPSHOT_VERSION:
        # Half-reading a future payload is how a recovery silently drops
        # whatever the newer version added.
        log.warning("Skipping snapshot %s written by a newer Weave", path)
        return None

    if "session_id" not in data:
        # The session directory is a place a user can open; a JSON file
        # that wandered in is not a snapshot and must not be read as one.
        log.debug("Ignoring %s: not a session snapshot", path.name)
        return None

    known = {f for f in Snapshot.__dataclass_fields__ if f != "path"}
    try:
        snapshot = Snapshot(**{k: v for k, v in data.items() if k in known})
    except TypeError as exc:
        log.warning("Malformed session snapshot %s (%s)", path, exc)
        return None
    snapshot.path = Path(path)
    return snapshot


def read_session(session_id: str,
                 directory: Optional[Path] = None) -> Optional[Snapshot]:
    """The newest readable snapshot for *session_id*, ring included."""
    root = directory or session_dir()
    candidates = [_snapshot_path(session_id, root)]
    candidates += [_ring_path(session_id, i, root)
                   for i in range(1, RING_DEPTH + 1)]
    for path in candidates:
        if path.exists():
            snapshot = read_snapshot(path)
            if snapshot is not None:
                return snapshot
    return None


def discover_recoverable(directory: Optional[Path] = None,
                         skip_pids: Sequence[int] = ()) -> List[Snapshot]:
    """Snapshots whose owning process is gone, newest first.

    A snapshot whose ``pid`` is still alive belongs to a *running*
    second window and is skipped: offering to recover a session someone
    is currently editing is worse than offering nothing.  The known
    limit is pid reuse — an unrelated process that inherited the number
    makes a genuine crash look live.  That is logged rather than guessed
    at, because the failure mode of guessing wrong is recovering over a
    live window's session.
    """
    root = directory or session_dir()
    if not root.is_dir():
        return []

    skip = {os.getpid(), *skip_pids}
    found: List[Snapshot] = []
    for path in sorted(root.glob("*.json")):
        if _is_ring(path):
            continue
        snapshot = read_snapshot(path)
        if snapshot is None:
            continue
        if snapshot.pid in skip or pid_is_alive(snapshot.pid):
            log.debug("Snapshot %s belongs to a live process (%s)",
                      path.name, snapshot.pid)
            continue
        found.append(snapshot)

    found.sort(key=lambda s: s.written_at, reverse=True)
    return found


def pid_is_alive(pid: int) -> bool:
    """Whether a process with *pid* exists, without touching it.

    ``os.kill(pid, 0)`` is the POSIX idiom and is a *probe* there.  On
    Windows it is not: CPython's ``os.kill`` opens the process and calls
    ``TerminateProcess`` for any signal other than the two console
    events, so the obvious portable-looking line would kill the very
    process it was asked about.  Windows gets an explicit query instead.
    """
    if pid <= 0:
        return False

    if sys.platform == "win32":
        import ctypes
        query_limited_information = 0x1000
        still_active = 259
        kernel32 = ctypes.windll.kernel32
        handle = kernel32.OpenProcess(
            query_limited_information, False, int(pid))
        if not handle:
            return False
        try:
            code = ctypes.c_ulong()
            if not kernel32.GetExitCodeProcess(handle, ctypes.byref(code)):
                return True         # it exists; we simply cannot ask
            return code.value == still_active
        finally:
            kernel32.CloseHandle(handle)

    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return True                 # someone else's, but alive
    except OSError:
        return False
    return True
