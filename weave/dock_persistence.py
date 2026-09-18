# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

Dock-layout persistence — save a Lace layout on close, restore it at boot
==========================================================================

The docking system (Lace) knows how to serialise itself —
``DockManager.save_state()`` / ``restore_state()`` produce and consume a
single JSON blob covering areas, splits, tabification, floating windows
and sidebars — but nothing in a plain host remembers the blob between
runs.  :class:`NodeDockAdapter` exposes the two calls
(:meth:`~NodeDockAdapter.save_layout` / ``restore_layout``); this module
adds the *remembering*: a QSettings-backed persistence service wired the
way Weave's other persistence is.

Mechanism, deliberately small:

* **Restore on install.**  Lace's deserializer re-attaches docks by
  ``objectName`` — see ``tests/test_dock_identity.py`` for why that is
  the identity that must hold — and *safely ignores* references to
  docks that do not exist, so installing after the host has created
  its docks is the only ordering rule.  A blob that fails to parse,
  was written by a different Lace schema, or names only missing docks
  restores nothing and the host's default layout stands.
* **Save on close.**  An ``eventFilter`` on the window watches
  ``QEvent.Close`` and writes the layout first thing — unconditionally,
  before any unsaved-changes dialog a session close-guard may raise:
  the layout save is instant, non-interactive, and correct even if the
  close is then cancelled (the visible layout *is* the saved one).
  The filter never consumes the event, so other close handling runs
  untouched.
* **Window geometry alongside.**  Lace's state covers floating
  containers but not the host's own frame, so the main-window geometry
  rides along in a companion key (opt-out via
  ``persist_window_geometry=False``).

Settings go to ``QSettings("opticsWolf", "Weave")`` — the same store
the file-ops recent history and the theme manager already use — under
``dock/layout`` (``dock/layout_window`` for the geometry).  A custom
``QSettings`` may be injected for tests or alternate stores.

Hosts normally get this through :func:`weave.bootstrap.wire_session`
(``dock_manager=...``); the installer is exported for hosts that wire
persistence themselves.
"""

from __future__ import annotations

from typing import Any, Optional

from PySide6.QtCore import QEvent, QObject, QSettings
from PySide6.QtWidgets import QWidget

from weave.dockadapter import NodeDockAdapter
from weave.logger import get_logger

log = get_logger("DockPersistence")

__all__ = ["DockLayoutPersistence", "install_dock_layout_persistence"]

DEFAULT_ORG: str = "opticsWolf"
DEFAULT_APP: str = "Weave"


class DockLayoutPersistence(QObject):
    """Save-on-close / restore-on-install for a Lace dock layout.

    Install once per window, after its docks are created (the restore
    matches docks by ``objectName``; docks created later keep their
    defaults).  The returned object owns the event filter; call
    :meth:`stop` to remove it (``wire_session`` does this on teardown).
    """

    def __init__(
        self,
        window: QWidget,
        dock_manager: Any,
        *,
        settings: Optional[QSettings] = None,
        key: str = "dock/layout",
        persist_window_geometry: bool = True,
        parent: Optional[QObject] = None,
    ) -> None:
        super().__init__(parent or window)
        self._window = window
        self._dock_manager = dock_manager
        self._settings = (
            settings if settings is not None
            else QSettings(DEFAULT_ORG, DEFAULT_APP)
        )
        self._key = key
        self._geometry_key = f"{key}_window"
        self._persist_geometry = persist_window_geometry
        self._stopped = False
        window.installEventFilter(self)

    # ── the two directions ────────────────────────────────────────────

    def save(self) -> bool:
        """Write the current layout (and window geometry) to settings.

        Returns True when the blob was written.  A Lace serialise error
        is logged and reported as False, leaving the previous blob —
        a stale layout beats no layout.
        """
        try:
            blob = NodeDockAdapter.save_layout(self._dock_manager)
        except Exception:  # noqa: BLE001 — Lace raises LayoutError subclasses
            log.exception("Serialising the dock layout failed")
            return False
        self._settings.setValue(self._key, blob)
        if self._persist_geometry:
            self._settings.setValue(
                self._geometry_key, self._window.saveGeometry()
            )
        self._settings.sync()
        return True

    def restore(self) -> bool:
        """Apply a previously saved layout, if one is stored.

        Returns True when a stored blob was restored.  A missing,
        unparseable or schema-mismatched blob restores nothing (and the
        window geometry is still applied first, when present).
        """
        if self._persist_geometry:
            geometry = self._settings.value(self._geometry_key)
            if geometry is not None:
                self._window.restoreGeometry(geometry)
        blob = self._settings.value(self._key)
        if not blob:
            log.debug("No stored dock layout under '%s'", self._key)
            return False
        ok = NodeDockAdapter.restore_layout(self._dock_manager, blob)
        if not ok:
            log.warning(
                "Stored dock layout was refused (schema/version mismatch "
                "or unparseable) — keeping the current layout."
            )
        return ok

    # ── lifecycle ─────────────────────────────────────────────────────

    def eventFilter(self, watched, event) -> bool:  # noqa: N802 — Qt
        if (
            watched is self._window
            and event.type() == QEvent.Type.Close
            and not self._stopped
        ):
            # Save first thing, before any unsaved-changes dialog other
            # filters may raise; never consume the event.
            self.save()
        return False

    def stop(self) -> None:
        """Unhook the close filter (idempotent)."""
        if self._stopped:
            return
        self._stopped = True
        self._window.removeEventFilter(self)
        self._settings.sync()


def install_dock_layout_persistence(
    window: QWidget,
    dock_manager: Any,
    *,
    settings: Optional[QSettings] = None,
    key: str = "dock/layout",
    persist_window_geometry: bool = True,
    parent: Optional[QObject] = None,
) -> DockLayoutPersistence:
    """Install save-on-close and immediately :meth:`restore`.

    Call once per window, after its docks are created — restore
    re-attaches the docks that exist at that moment and safely ignores
    references it cannot resolve.
    """
    persistence = DockLayoutPersistence(
        window, dock_manager,
        settings=settings, key=key,
        persist_window_geometry=persist_window_geometry,
        parent=parent,
    )
    persistence.restore()
    return persistence
