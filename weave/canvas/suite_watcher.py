# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Watching a suite's files and reloading it when they change
(``docs/HOT_RELOAD_PLAN.md`` §3.8, Phase 4).

Phase 3 gave the session a reload verb.  This is the thing that saves
the plugin author from clicking it: turn watching on for one suite, and
every save of one of its files reloads it.

**Opt in, per suite, off by default.**  Watching is a development
convenience with a real cost — every save rebuilds live nodes — so it is
never on for a suite the user did not ask about, and it is never on for
the whole plugin tree at once.

Two behaviours matter more than they look:

* **Debounce.** A single "save" from an editor is several filesystem
  events — a write, a rename, sometimes a delete and a re-create — and a
  formatter or a multi-file refactor spreads them over a second or two.
  Reloading per event would reload a half-written suite.  The timer is
  restarted by each event, so the reload happens once the writes stop.
* **Re-arming.** ``QFileSystemWatcher`` drops a path when the file it
  points at is replaced rather than modified, which is exactly what
  "atomic save" means in most editors.  Paths are therefore re-added
  after every batch, and directories are watched alongside files so a
  brand-new module is noticed at all.
"""

from __future__ import annotations

from pathlib import Path
from typing import Callable, Dict, List, Optional, Set

from PySide6.QtCore import QFileSystemWatcher, QObject, QTimer, Signal

from weave.engine.suite_loader import SuiteInfo, find_suite
from weave.logger import get_logger

log = get_logger("SuiteWatcher")

#: How long the writes have to stop before a reload fires.  Long enough
#: to cover an editor's write-then-rename and a formatter running after
#: it; short enough to feel like it happened on save.
DEBOUNCE_MS = 400

#: Suffixes worth reloading for.  A suite's ``.json`` or ``.qss`` may
#: matter to the plugin, but it is not code, and reloading on it would
#: rebuild every live node for a change Python never sees.
WATCHED_SUFFIXES = (".py",)


class SuiteWatcher(QObject):
    """Watches opted-in suites and says when one has settled.

    Emits :attr:`suite_changed` with the suite name.  Deliberately does
    *not* reload anything itself: the reload needs a canvas and an undo
    manager, which belong to the caller, and a watcher that owns the
    decision is a watcher that cannot be tested without one.
    """

    suite_changed = Signal(str)

    def __init__(self, parent: Optional[QObject] = None,
                 debounce_ms: int = DEBOUNCE_MS) -> None:
        super().__init__(parent)
        self._watcher = QFileSystemWatcher(self)
        self._watcher.fileChanged.connect(self._on_path_event)
        self._watcher.directoryChanged.connect(self._on_path_event)

        self._roots: Dict[str, Path] = {}
        self._timers: Dict[str, QTimer] = {}
        self._debounce_ms = debounce_ms

    # ── the switch ────────────────────────────────────────────────────

    def watch(self, name: str, root: Optional[Path] = None) -> bool:
        """Start watching the suite *name*.

        Args:
            name: Suite name as :func:`discover_suites` reports it.
            root: Its directory, when the caller already has it.

        Returns:
            Whether anything is now being watched — ``False`` for a
            suite that does not exist or holds no source files.
        """
        if name in self._roots:
            return True

        if root is None:
            info: Optional[SuiteInfo] = find_suite(name)
            if info is None:
                log.warning("Cannot watch '%s': no suite by that name", name)
                return False
            root = Path(info.path)

        paths = _paths_under(root)
        if not paths:
            log.warning("Cannot watch '%s': no source files under %s",
                        name, root)
            return False

        self._roots[name] = Path(root)
        self._watcher.addPaths([str(p) for p in paths])
        log.info("Watching '%s' (%d path(s)) — saves will reload it",
                 name, len(paths))
        return True

    def unwatch(self, name: str) -> None:
        """Stop watching *name*.  Unknown names are not an error."""
        root = self._roots.pop(name, None)
        if root is None:
            return
        timer = self._timers.pop(name, None)
        if timer is not None:
            timer.stop()
            timer.deleteLater()

        # Only drop paths no other watched suite claims — suites can nest
        # under a shared parent directory.
        still_wanted: Set[str] = set()
        for other in self._roots.values():
            still_wanted.update(str(p) for p in _paths_under(other))
        stale = [p for p in self._watcher.files() + self._watcher.directories()
                 if p not in still_wanted]
        if stale:
            self._watcher.removePaths(stale)
        log.info("No longer watching '%s'", name)

    def is_watching(self, name: str) -> bool:
        return name in self._roots

    def watched(self) -> List[str]:
        return sorted(self._roots)

    def stop(self) -> None:
        """Stop watching everything.  Safe to call twice."""
        for name in list(self._roots):
            self.unwatch(name)

    # ── the plumbing ──────────────────────────────────────────────────

    def _on_path_event(self, path: str) -> None:
        changed = Path(path)
        for name, root in self._roots.items():
            if _is_under(changed, root):
                self._arm(name)

    def _arm(self, name: str) -> None:
        """Restart the debounce timer for *name*."""
        timer = self._timers.get(name)
        if timer is None:
            timer = QTimer(self)
            timer.setSingleShot(True)
            timer.timeout.connect(lambda n=name: self._settled(n))
            self._timers[name] = timer
        timer.start(self._debounce_ms)

    def _settled(self, name: str) -> None:
        root = self._roots.get(name)
        if root is None:                 # unwatched while the timer ran
            return

        # An atomic save replaces the file, which silently drops it from
        # the watcher; re-adding is what makes the *second* save fire.
        # New files land here too.
        current = {str(p) for p in _paths_under(root)}
        known = set(self._watcher.files()) | set(self._watcher.directories())
        missing = sorted(current - known)
        if missing:
            self._watcher.addPaths(missing)

        log.info("'%s' settled — reloading", name)
        self.suite_changed.emit(name)


# ---------------------------------------------------------------------------
# Path helpers
# ---------------------------------------------------------------------------

def _paths_under(root: Path) -> List[Path]:
    """Every source file under *root*, plus the directories holding them.

    Directories are watched as well as files because a file that does
    not exist yet cannot be watched, and a new module is the change a
    plugin author most wants noticed.
    """
    root = Path(root)
    if not root.is_dir():
        return []

    found: List[Path] = [root]
    for path in root.rglob("*"):
        if path.is_dir():
            if path.name != "__pycache__":
                found.append(path)
        elif path.suffix in WATCHED_SUFFIXES:
            found.append(path)
    return found


def _is_under(path: Path, root: Path) -> bool:
    try:
        path.relative_to(root)
    except ValueError:
        return False
    return True


# ---------------------------------------------------------------------------
# The session-level convenience
# ---------------------------------------------------------------------------

def connect_to_reload(watcher: SuiteWatcher,
                      canvas,
                      registry=None,
                      undo_manager=None,
                      on_report: Optional[Callable[[object], None]] = None):
    """Wire *watcher* to the Phase 3 reload for *canvas*.

    The reload refuses itself when the canvas is mid-gesture or a node
    will not stop computing, so a save at a bad moment is a no-op with a
    reason, not a broken session.

    Args:
        watcher: The watcher to connect.
        canvas: The scene whose nodes get swapped.
        registry: Registry to update; the session registry by default.
        undo_manager: Where to record the swap.
        on_report: Called with each ``SuiteReport``, for a status bar or
            a log line.  Reports are logged either way.

    Returns:
        The connected slot, so a caller can disconnect it again.
    """
    from weave.canvas.hot_reload import reload_suite_into_session

    def _reload(name: str) -> None:
        report = reload_suite_into_session(name, canvas, registry,
                                           undo_manager=undo_manager)
        for line in report.summary_lines():
            log.info(line)
        if on_report is not None:
            on_report(report)

    watcher.suite_changed.connect(_reload)
    return _reload
