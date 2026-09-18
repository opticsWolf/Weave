# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

Dock-layout persistence: save-on-close, restore-on-install.

Round-trips a Lace layout through a file-backed QSettings between two
independent window/manager setups — the real sequence minus the
process boundary — plus the refusal paths (no blob, garbage blob) and
the close-event hook.
"""

from __future__ import annotations

from pathlib import Path

import pytest

QT = pytest.importorskip("PySide6.QtWidgets", reason="Qt required")

from PySide6.QtCore import QCoreApplication, QSettings  # noqa: E402
from PySide6.QtGui import QCloseEvent  # noqa: E402
from PySide6.QtWidgets import QApplication, QGraphicsScene, QMainWindow  # noqa: E402

from lace import DockManager, DockWidgetArea  # noqa: E402

from weave.dockadapter import NodeDockAdapter  # noqa: E402
from weave.dock_persistence import (  # noqa: E402
    DockLayoutPersistence,
    install_dock_layout_persistence,
)


@pytest.fixture(scope="module")
def qapp() -> QApplication:
    return QApplication.instance() or QApplication([])


@pytest.fixture()
def ini_path(tmp_path: Path) -> Path:
    return tmp_path / "layout.ini"


def _build_window() -> tuple:
    """A QMainWindow hosting a Lace DockManager, as the example app does."""
    window = QMainWindow()
    manager = DockManager(window)
    window.setCentralWidget(manager._root)
    return window, manager


def _add_docks(manager: DockManager) -> tuple:
    d1 = NodeDockAdapter.create_dynamic("Inspector", QGraphicsScene())
    d2 = NodeDockAdapter.create_dynamic("Inspector (2)", QGraphicsScene())
    manager.add_dock_widget(DockWidgetArea.left, d1)
    manager.add_dock_widget(DockWidgetArea.left, d2,
                            target_area=d1.dock_area_widget())
    d1.show_dock()
    d2.show_dock()
    return d1, d2


def test_round_trip_reopens_the_saved_state(qapp, ini_path):
    settings = QSettings(str(ini_path), QSettings.Format.IniFormat)

    win1, mgr1 = _build_window()
    d1, d2 = _add_docks(mgr1)
    # Make the two docks distinguishable: close the second one.
    d2.close_dock()
    persistence1 = install_dock_layout_persistence(win1, mgr1, settings=settings)
    persistence1.save()   # the close-event hook does this in a real run
    assert ini_path.exists(), "layout blob was not written"

    # An independent second setup — same dock identity (objectName),
    # everything open by default.
    win2, mgr2 = _build_window()
    e1, e2 = _add_docks(mgr2)
    assert not e1.is_closed() and not e2.is_closed()

    persistence2 = install_dock_layout_persistence(win2, mgr2,
                                                   settings=settings)
    assert persistence2.restore() is True
    assert e1.is_closed() is False, "open dock must reopen"
    assert e2.is_closed() is True, "closed dock must stay closed"


def test_restore_with_no_saved_blob_is_false(qapp, ini_path):
    win, mgr = _build_window()
    _add_docks(mgr)
    persistence = install_dock_layout_persistence(
        win, mgr, settings=QSettings(str(ini_path), QSettings.Format.IniFormat))
    # Installer already restored (nothing stored); explicit re-check.
    assert persistence.restore() is False


def test_restore_with_garbage_blob_is_false_and_non_destructive(qapp, ini_path):
    settings = QSettings(str(ini_path), QSettings.Format.IniFormat)
    settings.setValue("dock/layout", "{not json at all")
    settings.sync()

    win, mgr = _build_window()
    d1, d2 = _add_docks(mgr)
    persistence = install_dock_layout_persistence(win, mgr, settings=settings)
    assert persistence.restore() is False
    # Docks are untouched: both still open, still attached.
    assert not d1.is_closed() and not d2.is_closed()


def test_close_event_saves_the_layout(qapp, ini_path):
    settings = QSettings(str(ini_path), QSettings.Format.IniFormat)
    win, mgr = _build_window()
    _add_docks(mgr)
    persistence = DockLayoutPersistence(win, mgr, settings=settings)

    # A close event must persist the layout — even when some other
    # handler later cancels the close (the filter never consumes it).
    QCoreApplication.sendEvent(win, QCloseEvent())
    assert settings.value("dock/layout") is not None

    # And the event was not consumed: the window still receives it.
    win.show()
    assert not persistence._stopped


def test_stop_removes_the_filter(qapp, ini_path):
    settings = QSettings(str(ini_path), QSettings.Format.IniFormat)
    win, mgr = _build_window()
    _add_docks(mgr)
    persistence = DockLayoutPersistence(win, mgr, settings=settings)
    persistence.stop()
    persistence.stop()  # idempotent

    before = settings.value("dock/layout")
    QCoreApplication.sendEvent(win, QCloseEvent())
    assert settings.value("dock/layout") == before
