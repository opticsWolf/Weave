# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Starting a Weave session in a host application.

Phases 5 and 6 each landed a host-facing API — shutdown handlers,
autosave, crash recovery, the relaunch handoff, the ready handshake —
and left the *order* they have to be called in written down in prose.
Prose is not a caller.  A host that installs autosave before it checks
for a handoff overwrites the session it was relaunched to restore; one
that never calls :func:`report_ready` makes its parent wait out the
handshake timeout and report a failure that did not happen; one that
ignores ``choice.quarantine`` reloads the suite that just crashed it and
loops.

So this module is the sequence, once, as code:

1. **Shutdown handlers**, before anything can register with them.
2. **The handoff**, if this process was relaunched — restored with no
   prompt, because the user asked for the restart.
3. **Crash recovery** otherwise, offered and never performed.
4. **Autosave**, last, so nothing it writes can precede a restore.
5. **Ready**, once the window exists and the graph is back — the signal
   the parent process is holding its exit for.

Everything here is optional for an embedding host that wants to wire the
pieces itself; nothing here is required *by* the pieces.

    from weave.bootstrap import wire_session

    app = QApplication(sys.argv)
    window, canvas = build_your_ui()
    session = wire_session(app, window, canvas, suites=["silk"])
"""

from __future__ import annotations

from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Callable, List, Optional, Sequence

from weave.logger import get_logger

log = get_logger("Bootstrap")

__all__ = ["WeaveSession", "wire_session"]


@dataclass
class WeaveSession:
    """What :func:`wire_session` wired, and what it found on the way in."""

    persistence: Any = None
    #: The dock-layout persistence, when a dock manager was handed in.
    dock_layout: Any = None
    #: The recovery decision, when there was something to recover.
    recovered: Any = None
    #: True when this process was started by another Weave's relaunch.
    relaunched: bool = False
    #: Suites the loop guard says this start must not load (§3.11).
    quarantine: List[str] = field(default_factory=list)
    #: ``SuiteReport`` per suite actually loaded.
    loaded: List[Any] = field(default_factory=list)
    _disconnect: Optional[Callable[[], None]] = None

    def stop(self) -> None:
        """Unwire everything, leaving the canvas running."""
        if self._disconnect is not None:
            self._disconnect()
            self._disconnect = None
        if self.persistence is not None:
            self.persistence.stop()
            self.persistence = None
        if self.dock_layout is not None:
            self.dock_layout.stop()
            self.dock_layout = None


def wire_session(app, window, canvas, *,
                  suites: Sequence[str] = (),
                  directory: Optional[Path] = None,
                  dock_manager: Any = None,
                  recover: bool = True,
                  relaunch_on_request: bool = True,
                  parent=None) -> WeaveSession:
    """Wire a host's window and canvas into a Weave session.

    Call once, after the canvas has its command provider and before the
    event loop starts.  Pass ``dock_manager`` once the window's docks
    all exist to also persist the dock layout (restored at install,
    saved on close) — the dock chrome is the one part of a session the
    canvas-side autosave does not cover.  Returns a
    :class:`WeaveSession` describing what happened; a host that wants a
    different policy for any single step can call the underlying
    functions itself instead.
    """
    from weave.canvas.session import commands_for, install_session_persistence
    from weave.engine.shutdown import install_shutdown_handlers

    # 1. The registry first: a participant that registers before the
    #    handlers exist is still released (registration is checked), but
    #    an owner built during startup would otherwise install only the
    #    atexit tier and Qt's graceful one would never be connected.
    install_shutdown_handlers(app)

    provider = commands_for(canvas)
    session = WeaveSession()

    # 1b. The dock chrome: restore the last saved layout now (docks must
    #     already exist — Lace re-attaches by objectName) and save it on
    #     close.  Before any restore below: a recovered graph brings its
    #     own panels and the dock layout they were saved in, and the
    #     app-wide layout applied after it would move them again.
    if dock_manager is not None:
        # Sidebars before the restore: it re-pins the panels that were
        # pinned, onto the sides allowed by then.
        enable = getattr(provider, "enable_sidebar_pinning", None)
        if callable(enable):
            enable(dock_manager)
        from weave.dock_persistence import install_dock_layout_persistence
        session.dock_layout = install_dock_layout_persistence(
            window, dock_manager, parent=parent)

    # 2 and 3.  A handoff is not a crash: it is restored without asking,
    #    and it is the *only* candidate, so the crash listing never has
    #    a chance to offer the same work twice.
    if recover:
        session.recovered, session.relaunched = _restore(
            canvas, provider, window, directory, parent)
        if session.recovered is not None:
            session.quarantine = list(session.recovered.quarantine)

    # 4. Autosave last.  Installed with ``recover=False`` because
    #    recovery has already happened above — letting it run its own
    #    would re-offer a session that is already on the canvas.
    session.persistence = install_session_persistence(
        window, canvas, directory=directory, recover=False, parent=parent)
    if provider is not None:
        # ``cmd_restart_weave`` discards this window's autosave snapshot
        # before it hands off; without the reference it would leave one
        # behind and the replacement would offer it back as a crash.
        provider._autosave = session.persistence.autosave

    session.loaded = _load_suites(suites, session.quarantine, provider)
    session.loaded += _load_pinned(suites, session.quarantine, provider)

    if relaunch_on_request and provider is not None:
        session._disconnect = _wire_relaunch_requests(provider)

    # 5. Ready, only now: a process that reported at import time would
    #    tell its parent it is up and then die building its UI, and the
    #    parent would already have exited.
    from weave.engine.relaunch import report_ready
    report_ready()

    log.info("Weave session installed (%s)", _describe(session))
    return session


# ─────────────────────────────────── steps ────────────────────────────────


def _restore(canvas, provider, window, directory, parent):
    """The handoff if there is one, otherwise the crash prompt.

    Returns the choice (or None when there was nothing to decide) and
    whether it came from a relaunch.
    """
    from weave.canvas.recovery import offer_recovery, recover_from_handoff

    choice = recover_from_handoff(canvas, provider)
    if choice is not None:
        if not choice.restored:
            log.error("The relaunch handoff did not load; starting empty")
        return choice, True

    choice = offer_recovery(canvas, parent or window, directory,
                            commands=provider)
    return (choice if choice.action != "later" else None), False


def _load_suites(suites: Sequence[str], quarantine: Sequence[str],
                 provider) -> List[Any]:
    """Load *suites*, skipping any the loop guard named.

    Skipping is the whole point of the quarantine: the alternative is a
    start that loads the suite that just took the process down, and does
    it again on the next start, forever.
    """
    if not suites:
        return []
    if provider is None:
        log.error("Cannot load suites: this canvas has no command provider")
        return []

    reports = []
    for name in suites:
        if name in quarantine:
            log.warning("Skipping '%s': quarantined by the relaunch loop "
                        "guard.  Load it by hand once it is fixed.", name)
            continue
        reports.append(provider.cmd_load_suite(name))
    return reports


def _pinned_suites(suites: Sequence[str],
                   quarantine: Sequence[str]) -> List[str]:
    """Agent-authored suites a human approved, byte for byte.

    Silk's business, not Weave's: the pin file records which suites a
    person approved and the SHA-256 of every file they approved, so an
    edit between two starts means the next load asks again. Weave only
    asks the question -- and only when Silk is in this session at all.
    """
    if "silk" not in suites:
        return []
    try:
        from weave.plugins.silk.functions.suite_pins import autoload_names

        return autoload_names(quarantine=quarantine)
    except Exception as exc:  # noqa: BLE001 -- a start never dies of this
        log.warning("Could not read the approved-plugin pins (%s); "
                    "nothing will be auto-loaded.", exc)
        return []


def _load_pinned(suites: Sequence[str], quarantine: Sequence[str],
                 provider) -> List[Any]:
    """Load the suites a human already approved unchanged.

    Separate from :func:`_load_suites` because the two have different
    authority: that one loads what this process was *told* to load, this
    one loads what a person approved in an earlier session and has not
    edited since. A failure here is a warning, never a failed start.
    """
    names = [n for n in _pinned_suites(suites, quarantine)
             if n not in set(suites)]
    if not names or provider is None:
        return []
    log.info("Loading %d approved plugin suite(s): %s",
             len(names), ", ".join(names))
    reports = []
    for name in names:
        try:
            reports.append(provider.cmd_load_suite(name))
        except Exception as exc:  # noqa: BLE001
            log.error("Approved plugin '%s' did not load (%s)", name, exc)
    return reports


def _wire_relaunch_requests(provider) -> Callable[[], None]:
    """Give a queued relaunch request somewhere to land.

    ``request_relaunch`` deliberately only queues — a programmatic
    caller does not get to restart the application underneath itself.
    Without this connection the queue is a place requests go to be
    forgotten; with it, one reaches the confirmation a human answers.
    """
    from weave.canvas.relaunch import relaunch_requests

    requests = relaunch_requests()

    def _on_request(reason: str) -> None:
        provider.cmd_restart_weave(reason)

    requests.requested.connect(_on_request)
    return lambda: requests.requested.disconnect(_on_request)


def _describe(session: WeaveSession) -> str:
    parts = ["relaunched" if session.relaunched else "started normally"]
    if session.recovered is not None and not session.relaunched:
        parts.append(f"recovery: {session.recovered.action}")
    if session.quarantine:
        parts.append("quarantined: " + ", ".join(session.quarantine))
    if session.loaded:
        parts.append(f"{len(session.loaded)} suite(s) loaded")
    if session.dock_layout is not None:
        parts.append("dock layout restored")
    return "; ".join(parts)
