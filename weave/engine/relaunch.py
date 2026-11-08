# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Process replacement (``docs/HOT_RELOAD_PLAN.md`` §3.11, Phase 6) — the
Qt-free half: the handoff, the spawn, the handshake and the loop guard.

Reload cannot touch ``weave/`` itself (§0), so the remedy for a core
change was "quit, and start it again by hand" — which silently costs
the session: the open graph, the unsaved edits, the layout.  Relaunch
makes that a supported operation, and by being process *replacement* it
is the one mechanism with no reload hazards at all: a clean interpreter
has no mixed generations, no stale ``Enum`` identities, no leaked
handles.

Three rules are load-bearing, and each prevents a specific failure:

* **Release before spawn.**  The pool, a model server holding VRAM and
  a port, a ledger whose concurrency model is one writer per process —
  overlapping processes mean double VRAM, orphaned servers and two
  writers on one file.  The caller runs the ``ShutdownRegistry`` first;
  this module never spawns on its own.
* **Handshake before exit.**  A child that dies on startup — a bad
  plugin, a missing dependency — must leave the old session *alive*,
  with an error.  Fail-closed, the same default as everywhere else
  here.
* **The loop guard is not optional.**  Auto-load plus one crashing
  plugin equals an application that cannot boot, whose only remedy is
  hand-editing JSON.  The handoff counts relaunches; past a small
  number in a short window the next process starts clean, with the
  suites it was told to load quarantined and a report saying which and
  why.

The handoff *is* a session snapshot (§3.12), not a relaunch-only file:
one writer, one reader, three triggers.  Relaunch's only additions are
``reason: "relaunch"`` and naming the file in the child's environment.
"""

from __future__ import annotations

import os
import subprocess
import sys
import time
from dataclasses import dataclass, field
from datetime import datetime, timezone
from pathlib import Path
from typing import List, Optional, Sequence

from weave.engine.session_snapshot import Snapshot, read_snapshot
from weave.logger import get_logger

log = get_logger("Relaunch")

__all__ = [
    "HANDOFF_ENV",
    "READY_ENV",
    "LOOP_WINDOW_S",
    "LOOP_LIMIT",
    "SpawnResult",
    "spawn_replacement",
    "report_ready",
    "read_handoff",
    "handoff_count",
    "loop_tripped",
]

#: Names the handoff snapshot in the child's environment.
HANDOFF_ENV = "WEAVE_RELAUNCH_HANDOFF"

#: Where the child touches a file to say it is up.  A file rather than a
#: socket: the parent is about to exit, so the signal has to survive the
#: child outliving the handshake, and a path needs no port and no
#: firewall exception.
READY_ENV = "WEAVE_RELAUNCH_READY"

#: How long the parent waits for the child to say it is up.
HANDSHAKE_TIMEOUT_S = 45.0

#: A relaunch inside this window of the last one counts towards the loop.
LOOP_WINDOW_S = 90.0

#: ...and this many consecutive ones is a loop, not a workflow.
LOOP_LIMIT = 3


@dataclass
class SpawnResult:
    """What happened when the replacement process was started."""

    ok: bool = False
    pid: Optional[int] = None
    note: str = ""
    #: Whatever the child wrote before dying, when it did.
    detail: str = ""

    @property
    def should_exit(self) -> bool:
        """Whether the parent may now quit.

        Only a child that reported ready earns this.  A parent that
        exits on hope leaves the user with nothing.
        """
        return self.ok


# ─────────────────────────────── the child ────────────────────────────────


def report_ready() -> None:
    """Tell the parent this process is up.

    Called by the host once the window exists and the session is
    usable — not at import time, which would report success for a
    process that is about to fail while building its UI.  A no-op when
    this process was not spawned by a relaunch.
    """
    path = os.environ.get(READY_ENV)
    if not path:
        return
    try:
        Path(path).write_text(str(os.getpid()), encoding="utf-8")
        log.info("Reported ready to the previous process")
    except OSError as exc:
        # The parent will time out and stay alive.  Fail-closed is the
        # right side to land on: two windows beats none.
        log.error("Could not report ready (%s)", exc)


def read_handoff() -> Optional[Snapshot]:
    """The snapshot this process was relaunched with, if it was.

    Returns None for an ordinary start, so a host can call it
    unconditionally.
    """
    path = os.environ.get(HANDOFF_ENV)
    if not path:
        return None
    snapshot = read_snapshot(Path(path))
    if snapshot is None:
        log.warning("The handoff at %s could not be read; starting clean",
                    path)
    return snapshot


def handoff_count(window_s: float = LOOP_WINDOW_S) -> int:
    """How many relaunches led to this process.  0 for a fresh start.

    An *old* handoff does not count: a restart an hour after the last
    one is a new decision, not the third step of a loop.  Only a recent
    chain accumulates, which is what the guard is looking for.
    """
    snapshot = read_handoff()
    if snapshot is None or snapshot.reason != "relaunch":
        return 0
    written = snapshot.written_time
    if written is None:
        return snapshot.relaunch_count
    age = (datetime.now(timezone.utc) - written).total_seconds()
    return snapshot.relaunch_count if age <= window_s else 0


def loop_tripped(snapshot: Optional[Snapshot], *,
                 window_s: float = LOOP_WINDOW_S,
                 limit: int = LOOP_LIMIT) -> bool:
    """Whether this start is one relaunch too many.

    A host that gets True starts **clean**: it loads none of the suites
    the handoff named, reports which and why, and lets a person decide.
    Without this, one crashing plugin plus auto-load is an application
    that cannot be started at all.
    """
    if snapshot is None or snapshot.reason != "relaunch":
        return False
    if snapshot.relaunch_count < limit:
        return False

    written = snapshot.written_time
    if written is None:
        return True
    age = (datetime.now(timezone.utc) - written).total_seconds()
    tripped = age <= window_s
    if tripped:
        log.error("Relaunch loop guard tripped: %d relaunches within %.0fs",
                  snapshot.relaunch_count, window_s)
    return tripped


# ─────────────────────────────── the parent ───────────────────────────────


@dataclass
class _Handshake:
    path: Path
    deadline: float
    child: subprocess.Popen
    seen: List[str] = field(default_factory=list)


def spawn_replacement(handoff: Path, *,
                      ready_path: Optional[Path] = None,
                      argv: Optional[Sequence[str]] = None,
                      timeout_s: float = HANDSHAKE_TIMEOUT_S,
                      poll: float = 0.2) -> SpawnResult:
    """Start the replacement process and wait, bounded, for it to be up.

    ``sys.orig_argv`` is what makes this a *re*-launch rather than a
    guess: it is the command line this interpreter was actually started
    with, flags included.

    The wait is the contract.  Until the child says it is ready the
    caller must not quit, because a child that dies on startup has to
    leave the old session alive with an error rather than taking the
    user's work with it.
    """
    ready = Path(ready_path) if ready_path is not None else _default_ready(handoff)
    try:
        if ready.exists():
            ready.unlink()
    except OSError:
        pass

    command = list(argv) if argv is not None else _relaunch_argv()
    env = dict(os.environ)
    env[HANDOFF_ENV] = str(handoff)
    env[READY_ENV] = str(ready)

    log.info("Spawning the replacement process: %s", " ".join(command))
    try:
        child = subprocess.Popen(command, env=env, cwd=os.getcwd(),
                                 stdout=subprocess.PIPE,
                                 stderr=subprocess.PIPE, text=True,
                                 **_detach_flags())
    except OSError as exc:
        log.error("Could not start the replacement process: %r", exc)
        return SpawnResult(note=f"the replacement could not be started: {exc}")

    return _await_ready(_Handshake(ready, time.monotonic() + timeout_s, child),
                        poll)


def _await_ready(state: _Handshake, poll: float) -> SpawnResult:
    child = state.child
    while time.monotonic() < state.deadline:
        if state.path.exists():
            log.info("The replacement process reported ready (pid %s)",
                     child.pid)
            return SpawnResult(ok=True, pid=child.pid, note="ready")

        code = child.poll()
        if code is not None:
            detail = _drain(child)
            log.error("The replacement process exited with %s before "
                      "reporting ready", code)
            return SpawnResult(
                pid=child.pid, detail=detail,
                note=(f"the replacement exited with {code} before it was "
                      f"ready; this session was kept"))
        time.sleep(poll)

    log.error("The replacement process did not report ready in time")
    return SpawnResult(
        pid=child.pid,
        note=("the replacement did not report ready in time; this session "
              "was kept"))


def _drain(child: subprocess.Popen) -> str:
    try:
        out, err = child.communicate(timeout=5)
    except Exception:                   # noqa: BLE001 — diagnostics only
        return ""
    return ((err or "") + (out or "")).strip()[-4000:]


def _relaunch_argv() -> List[str]:
    """The command line this interpreter was started with.

    ``sys.orig_argv`` is 3.10+ and the project targets 3.12; the
    fallback exists so an embedded interpreter that does not set it
    still relaunches something sensible rather than nothing.
    """
    argv = list(getattr(sys, "orig_argv", []) or [])
    if argv:
        return argv
    return [sys.executable, *sys.argv]


def _default_ready(handoff: Path) -> Path:
    return handoff.with_name(handoff.stem + ".ready")


def _detach_flags() -> dict:
    """Start the child in its own process group.

    Otherwise a Ctrl+C in the terminal that started the parent, or the
    parent's own death, takes the replacement with it — which turns a
    restart into an exit.
    """
    if sys.platform == "win32":
        return {"creationflags": getattr(subprocess, "DETACHED_PROCESS", 0)
                | getattr(subprocess, "CREATE_NEW_PROCESS_GROUP", 0)}
    return {"start_new_session": True}
