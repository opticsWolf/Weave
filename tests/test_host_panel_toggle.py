# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

Layouts -> Dock Panels, the host-dock toggles: the way back from a closed
dock.

A dock the user closes is written into the persisted layout as
``"closed": true`` and restored that way on the next run, with no dock
area at all.  Before the toggle existed that was terminal -- nothing in
the UI offered to re-open it.  These tests pin the three things the
toggle has to get right: which docks it offers, that it excludes the
canvas's own dock (the menu lives on the canvas), and that re-opening an
orphaned dock puts it back in an area rather than in a floating window.
"""

from __future__ import annotations

import pytest

QT = pytest.importorskip("PySide6.QtWidgets", reason="Qt required")

from PySide6.QtCore import QPointF  # noqa: E402
from PySide6.QtWidgets import (  # noqa: E402
    QApplication, QMainWindow, QMenu, QTextEdit,
)

from lace import DockManager, DockWidget, DockWidgetArea  # noqa: E402

import weave.library  # noqa: E402,F401 -- populate the node registry
from weave.canvas import Canvas  # noqa: E402
from weave.canvas.view import CanvasView  # noqa: E402
from weave.dockadapter import NodeDockAdapter  # noqa: E402


@pytest.fixture(scope="module")
def qapp() -> QApplication:
    return QApplication.instance() or QApplication([])


def _build_host() -> tuple:
    """A window laid out the way ``weave_gui_example_app`` lays it out.

    Canvas dock in the centre, a "Log" dock at the bottom carrying a
    ``weave_home_area``.  Returns (window, manager, commands, log_dock),
    where *commands* is the canvas's ContextMenuProvider -- the object
    that both owns the cmd_* methods and builds the menu calling them.
    """
    window = QMainWindow()
    manager = DockManager(window)
    window.setCentralWidget(manager._root)
    window.dock_manager = manager

    canvas = Canvas()
    view = CanvasView(canvas)
    canvas_dock = DockWidget("Canvas", window)
    canvas_dock.set_widget(view)
    manager.add_dock_widget(DockWidgetArea.center, canvas_dock)

    log_dock = DockWidget("Log", window)
    log_dock.set_widget(QTextEdit())
    log_dock.weave_home_area = DockWidgetArea.bottom
    manager.add_dock_widget(DockWidgetArea.bottom, log_dock)

    return window, manager, canvas._context_menu_provider, log_dock


def test_host_docks_offers_the_log_and_not_the_canvas(qapp):
    _win, _mgr, commands, log_dock = _build_host()

    docks = commands.host_docks()
    assert docks == [log_dock], (
        "the host's own docks are exactly what the toggles cover -- the "
        "canvas dock is not offered, because closing it would take the "
        "menu that offers it"
    )


def test_inspectors_are_not_offered_as_host_docks(qapp):
    """Inspectors have their own commands; they must not appear twice."""
    _win, mgr, commands, log_dock = _build_host()

    inspector = NodeDockAdapter.create_dynamic("Inspector", commands._canvas)
    mgr.add_dock_widget(DockWidgetArea.left, inspector)
    inspector.show_dock()

    assert commands.host_docks() == [log_dock]


def test_toggle_closes_and_reopens_a_live_dock(qapp):
    _win, _mgr, commands, log_dock = _build_host()
    assert not log_dock.is_closed()

    commands.cmd_toggle_host_panel(log_dock, False)
    assert log_dock.is_closed()

    commands.cmd_toggle_host_panel(log_dock, True)
    assert not log_dock.is_closed()


# The shape of a layout that orphans a dock: the log is gone from the
# splitter entirely and survives only as a closed entry in widget_states.
# Copied from a real stored layout -- an ordinary close keeps the dock in
# its area, so this state is reached some other way (a floating container
# closed, a dock removed before the save), and it is the state that left
# the log pane unreachable.
ORPHANING_LAYOUT = """{
 "type": "LaceDockingSystem", "schema": 1, "version": 0,
 "containers": [{"id": "main", "is_main": true, "data": {
   "type": "Container", "floating": false, "geometry": "",
   "root_splitter": {"type": "Splitter", "orientation": "-", "count": 1,
     "sizes": [1400],
     "children": [{"type": "Area", "tabs": 1, "current": "Canvas",
       "widgets": [{"type": "Widget", "name": "Canvas", "closed": false}]}]}}}],
 "sidebars": {"pinned_widgets": {}, "overlay_sizes": {},
   "active_widget": null, "sidebar_areas": [],
   "settings": {"auto_show_on_hover": true, "animations_enabled": true,
                "keep_open": false}},
 "container_geometries": {},
 "widget_states": {"Canvas": {"closed": false}, "Log": {"closed": true}}
}"""


def _orphan_the_log(manager, log_dock) -> None:
    """Put *log_dock* into the unreachable state, via a real restore."""
    assert NodeDockAdapter.restore_layout(manager, ORPHANING_LAYOUT)
    assert log_dock.is_closed(), "the restore must honour the closed flag"
    assert log_dock.dock_area_widget() is None, (
        "premise of these tests: this layout leaves the log unassigned"
    )


def test_reopening_a_dock_orphaned_by_a_restore_redocks_it(qapp):
    """The case that motivated the toggle.

    ``toggle_view(True)`` on an unassigned dock would open it in a
    floating window; the toggle has to re-attach it first.
    """
    _win, mgr, commands, log_dock = _build_host()
    _orphan_the_log(mgr, log_dock)

    commands.cmd_toggle_host_panel(log_dock, True)

    assert not log_dock.is_closed()
    assert log_dock.dock_area_widget() is not None, (
        "a re-opened dock must land in an area, not in a floating window"
    )
    assert not log_dock.is_floating()


def test_an_orphaned_dock_is_still_offered_by_the_menu(qapp):
    """The toggle is worthless if the dock drops out of the listing."""
    _win, mgr, commands, log_dock = _build_host()
    _orphan_the_log(mgr, log_dock)

    assert commands.host_docks() == [log_dock]


def test_a_dock_without_a_home_area_still_reopens(qapp):
    """``weave_home_area`` is optional; the fallback must be an area too."""
    _win, mgr, commands, log_dock = _build_host()
    del log_dock.weave_home_area
    _orphan_the_log(mgr, log_dock)

    commands.cmd_toggle_host_panel(log_dock, True)

    assert not log_dock.is_closed()
    assert log_dock.dock_area_widget() is not None


def test_a_normal_close_keeps_the_dock_in_its_area(qapp):
    """Contrast to the orphan case, so the two paths stay distinguishable."""
    _win, _mgr, commands, log_dock = _build_host()

    commands.cmd_toggle_host_panel(log_dock, False)
    assert log_dock.is_closed()
    assert log_dock.dock_area_widget() is not None

    commands.cmd_toggle_host_panel(log_dock, True)
    assert not log_dock.is_closed()


def _dock_panel_actions(commands) -> list:
    """The Layouts → Dock Panels submenu's actions.

    The parent QMenu is kept alive for the call: letting it fall out of
    scope deletes the submenu with it, and every question asked of the
    actions afterwards raises.
    """
    menu = QMenu()
    commands._build_layouts_submenu(menu)
    layouts = menu.actions()[0].menu()
    docks = layouts.actions()[0].menu()
    assert docks.title() == "Dock Panels"
    actions = list(docks.actions())
    menu.deleteLater()
    return actions


def test_the_log_is_listed_under_dock_panels(qapp):
    """Host docks are listed by their bare title, checkable; the canvas
    is not listed."""
    _win, _mgr, commands, _log = _build_host()

    actions = _dock_panel_actions(commands)

    assert [a.text() for a in actions] == ["Log"]
    assert actions[0].isCheckable()


def test_host_docks_follow_weaves_panels_under_a_separator(qapp):
    _win, _mgr, commands, _log = _build_host()
    commands.cmd_add_dynamic_panel()

    actions = _dock_panel_actions(commands)

    assert [a.text() for a in actions if not a.isSeparator()] == ["Inspector", "Log"]
    assert actions[1].isSeparator()
    commands.cmd_close_all_panels()


def test_the_log_check_state_tracks_the_dock(qapp):
    """An entry that reports the wrong state is worse than no entry."""
    _win, _mgr, commands, log_dock = _build_host()

    assert _dock_panel_actions(commands)[-1].isChecked()

    commands.cmd_toggle_host_panel(log_dock, False)
    assert not _dock_panel_actions(commands)[-1].isChecked()


def test_unchecking_the_log_hides_it_and_checking_shows_it(qapp):
    _win, _mgr, commands, log_dock = _build_host()

    _dock_panel_actions(commands)[-1].setChecked(False)
    assert log_dock.is_closed()
    _dock_panel_actions(commands)[-1].setChecked(True)
    assert not log_dock.is_closed()


def test_plugins_sits_above_browse_nodes(qapp):
    """Menu order: Plugins... is reached before the Browse Nodes tree."""
    _win, _mgr, commands, _log = _build_host()

    menu = commands.create_menu(QPointF(0.0, 0.0))
    labels = [a.text() for a in menu.actions()]

    assert "Plugins..." in labels and "Browse Nodes" in labels
    assert labels.index("Plugins...") < labels.index("Browse Nodes")


def test_the_log_keeps_recording_while_its_dock_is_closed(qapp):
    """Hiding the pane must not cost records.

    ``LogPane`` unsubscribes from the logger in ``closeEvent``, and the
    worry is that closing the dock delivers one.  It does not: Lace hides
    the dock's area and tab, and a QCloseEvent is not propagated to
    children, so the pane stays subscribed and the buffer stays whole.
    """
    import logging

    from weave.logger import get_logger, set_log_level
    from weave.logpane import LogPane

    _win, mgr, commands, _log_dock = _build_host()
    pane = LogPane()
    dock = DockWidget("Records", None)
    dock.set_widget(pane)
    mgr.add_dock_widget(DockWidgetArea.bottom, dock)

    set_log_level(logging.DEBUG)
    try:
        log = get_logger("HiddenLogProbe")
        log.info("before")
        commands.cmd_toggle_host_panel(dock, False)
        assert dock.is_closed()
        log.info("during")
        commands.cmd_toggle_host_panel(dock, True)
        log.info("after")
    finally:
        set_log_level(logging.INFO)

    text = pane._text.toPlainText()
    assert "before" in text and "after" in text
    assert "during" in text, (
        "a record emitted while the dock was closed must still be there "
        "when it is re-opened"
    )
