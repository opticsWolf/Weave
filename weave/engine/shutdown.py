# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

The shutdown registry (``docs/HOT_RELOAD_PLAN.md`` §3.11, built in
Phase 5).

Weave already had one working teardown: ``setup_multiprocessing_cleanup``
wires the process pool's graceful shutdown to ``aboutToQuit`` and keeps
an ``atexit`` emergency tier behind it (``node/multiprocess_bridge.py``).
That two-tier shape is proven against Qt teardown; what it is not is
*shared*.  Every later owner of an exclusive resource — a model server
holding VRAM and a port, a ledger whose concurrency model is one writer
per process, the session snapshot that must be deleted to mean "this
process exited cleanly" — needs the same thing, and re-deriving it per
owner is how one of them ends up leaking.

So: participants register a release callable, and the registry calls
them in **reverse registration order** (the last thing built is the
first thing released, the ordering every dependency chain wants) with
the same graceful-then-forceful escalation.  Quit runs it from
``aboutToQuit``; Phase 6's relaunch will run it explicitly before it
spawns the child, because overlapping processes are exactly what the
protocol exists to prevent.

Two rules the callers depend on:

* **Running is idempotent.**  ``aboutToQuit`` and ``atexit`` both fire
  on a normal quit, and a relaunch adds a third caller.  Each
  participant is released once.
* **A failing participant does not stop the rest.**  This code runs
  while the process is going away; an exception here would strand every
  participant registered *before* the one that raised.
"""

from __future__ import annotations

import atexit
import threading
from dataclasses import dataclass, field
from typing import Any, Callable, List, Optional

from weave.logger import get_logger

log = get_logger("Shutdown")

__all__ = [
    "ShutdownParticipant",
    "ShutdownRegistry",
    "get_shutdown_registry",
    "install_shutdown_handlers",
]

#: How long one participant may take to release gracefully.
DEFAULT_TIMEOUT_S = 5.0


@dataclass
class ShutdownParticipant:
    """One registered owner of something that must be let go of."""

    name: str
    release: Callable[[float], Any]
    #: Called only when ``release`` returned falsely or raised.  A
    #: participant with nothing forceful to do simply leaves it None.
    force: Optional[Callable[[], Any]] = None
    timeout_s: float = DEFAULT_TIMEOUT_S
    _done: bool = field(default=False, repr=False)


class ShutdownRegistry:
    """Participants, released once, in reverse registration order."""

    def __init__(self) -> None:
        self._participants: List[ShutdownParticipant] = []
        self._lock = threading.RLock()
        self._ran = False

    # ── registration ──────────────────────────────────────────────────────

    def register(self, name: str, release: Callable[[float], Any], *,
                 force: Optional[Callable[[], Any]] = None,
                 timeout_s: float = DEFAULT_TIMEOUT_S) -> ShutdownParticipant:
        """Register *release*, called with a timeout in seconds.

        ``release`` should return truthily when it finished; anything
        else (including ``None``) is read as "did not finish", which is
        what escalates to *force*.  Registering after the registry has
        already run releases immediately — a participant built during
        teardown still gets let go of.
        """
        participant = ShutdownParticipant(name, release, force, timeout_s)
        with self._lock:
            if self._ran:
                log.debug("Registry already ran; releasing '%s' now", name)
                self._release_one(participant)
                return participant
            self._participants.append(participant)
        return participant

    def unregister(self, participant: ShutdownParticipant) -> None:
        """Drop a participant whose resource is already gone."""
        with self._lock:
            if participant in self._participants:
                self._participants.remove(participant)

    # ── teardown ──────────────────────────────────────────────────────────

    def run(self) -> bool:
        """Release every participant.  Safe to call more than once.

        Returns True when every participant released gracefully.
        """
        with self._lock:
            pending = list(reversed(self._participants))
            self._ran = True

        clean = True
        for participant in pending:
            clean &= self._release_one(participant)
        return clean

    def _release_one(self, participant: ShutdownParticipant) -> bool:
        if participant._done:
            return True
        participant._done = True

        try:
            finished = participant.release(participant.timeout_s)
        except Exception as exc:            # noqa: BLE001 — see module docs
            log.error("Releasing '%s' failed: %r", participant.name, exc)
            finished = False

        if finished:
            return True

        if participant.force is None:
            log.warning("'%s' did not release cleanly", participant.name)
            return False

        log.warning("'%s' did not release cleanly; forcing", participant.name)
        try:
            participant.force()
        except Exception as exc:            # noqa: BLE001
            log.error("Forcing '%s' failed: %r", participant.name, exc)
        return False

    @property
    def has_run(self) -> bool:
        return self._ran

    def reset(self) -> None:
        """Forget everything.  For tests, and for a child after a fork."""
        with self._lock:
            self._participants.clear()
            self._ran = False


_REGISTRY = ShutdownRegistry()


def get_shutdown_registry() -> ShutdownRegistry:
    """The process-wide registry."""
    return _REGISTRY


_ATEXIT_INSTALLED = False
_APP_CONNECTED = False


def install_shutdown_handlers(app=None) -> None:
    """Wire the registry to ``aboutToQuit`` and to ``atexit``.

    Both tiers, for the reason ``multiprocess_bridge`` already found:
    ``aboutToQuit`` is the one that runs while Qt is still alive and can
    do the graceful work, and ``atexit`` is the one that still runs when
    the application never reaches a normal quit.  ``run()`` being
    idempotent is what makes having both harmless.

    The two tiers are tracked *separately* on purpose.  A resource owner
    calls this with no ``app`` when it registers, so the emergency tier
    exists even in a headless or embedded process that never installs
    anything; the host's later call — the one that actually has a
    ``QApplication`` — must still be able to connect the graceful tier.
    A single "already installed" flag would swallow it and leave Qt
    quitting with nobody listening.
    """
    global _ATEXIT_INSTALLED, _APP_CONNECTED

    if app is not None and not _APP_CONNECTED:
        try:
            app.aboutToQuit.connect(_REGISTRY.run)
            _APP_CONNECTED = True
        except (AttributeError, RuntimeError) as exc:
            log.error("Could not connect to aboutToQuit: %r", exc)

    if not _ATEXIT_INSTALLED:
        atexit.register(_REGISTRY.run)
        _ATEXIT_INSTALLED = True
