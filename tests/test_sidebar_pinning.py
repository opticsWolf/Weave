# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Dock panels pin to a left or right sidebar (docs/NODE_GROUPS_PLAN.md §9).

Every dock panel can be pinned: Weave's inspectors and mirrors and the
host's docks, the Log and the canvas.  A pin is part of the dock
layout, so it rides along wherever the layout goes: a named session
layout, the graph file, the autosave snapshot and the app-wide layout
restored at start.
"""

from __future__ import annotations

import json
from pathlib import Path

import pytest

pytest.importorskip("PySide6.QtWidgets", reason="Qt required")

from lace import DockWidgetArea, DockWidgetFeature  # noqa: E402

from interaction_harness import pump  # noqa: E402
from test_group_ops import _quiet  # noqa: E402
import test_group_panel  # noqa: E402
from test_group_panel import _inspector, _mirror  # noqa: E402
import test_host_panel_toggle  # noqa: E402
from test_host_panel_toggle import _build_host  # noqa: E402
from test_session_layouts import _add  # noqa: E402

from weave.group.ops import find_group  # noqa: E402

#: The window, canvas and group of ``test_group_panel``.
host = test_group_panel.host
qapp = test_host_panel_toggle.qapp

LEFT, RIGHT = DockWidgetArea.left, DockWidgetArea.right


def _static(commands, node):
    return commands._static_docks.get(commands._node_uuid_str(node))


def _node(canvas, uid):
    return next(i for i in canvas.items() if getattr(i, "unique_id", None) == uid)


def _pins(commands) -> dict:
    """{dock title: side} for every pinned dock."""
    manager = commands._get_dock_manager()
    return {dock.windowTitle(): area for dock, area in manager.pinned_dock_widgets().items()}


def _tabs(commands) -> int:
    """Sidebar tab buttons, shown or not: a leftover tab is a bug."""
    sidebars = commands._get_dock_manager().sidebar_manager._sidebars
    return sum(len(bar._buttons) for bar in sidebars.values())


def _pin(commands, dock, area):
    assert commands._get_dock_manager().pin_dock_widget(dock, area)
    pump(20)


def _mirror_sink(commands, sink):
    commands.cmd_mirror_node(sink)
    pump(20)
    return _static(commands, sink)


# ── Turning it on ───────────────────────────────────────────────────

def test_pinning_uses_the_left_and_right_sidebars_only(host):
    commands, canvas, group, *_rest, sink = host
    manager = commands._get_dock_manager()
    assert manager.sidebar_areas() == frozenset({LEFT, RIGHT})

    dock = _mirror_sink(commands, sink)
    assert manager.pin_dock_widget(dock)            # the closest allowed side
    assert manager.pinned_dock_widgets()[dock] in (LEFT, RIGHT)
    manager.unpin_dock_widget(dock)
    assert manager.pin_dock_widget(dock, DockWidgetArea.bottom)
    assert manager.pinned_dock_widgets()[dock] in (LEFT, RIGHT)


def test_inspectors_and_mirrors_are_pinnable(host):
    commands, canvas, group, *_rest = host
    for dock in (_inspector(commands), _mirror(commands, group)):
        assert dock.features() & DockWidgetFeature.pinnable


def test_host_docks_and_the_canvas_are_pinnable(qapp):
    _win, manager, commands, log_dock = _build_host()
    assert commands.enable_sidebar_pinning(manager)
    canvas_dock = commands._get_canvas_dock()
    for dock in (log_dock, canvas_dock):
        assert dock.features() & DockWidgetFeature.pinnable
    assert manager.pin_dock_widget(canvas_dock, LEFT)
    assert manager.pinned_dock_widgets() == {canvas_dock: LEFT}
    assert canvas_dock not in commands.host_docks(), "still not in Dock Panels"


# ── Named layouts ───────────────────────────────────────────────────

def test_a_layout_brings_a_pin_back(host):
    commands, canvas, group, *_rest, sink = host
    _pin(commands, _mirror_sink(commands, sink), RIGHT)
    assert _add(commands, "Pinned")
    commands.cmd_close_all_panels()
    _mirror_sink(commands, sink)
    assert _add(commands, "Docked")

    commands.apply_layout("Pinned")
    pump(20)
    assert _pins(commands) == {"Sink": RIGHT}
    assert _tabs(commands) == 1

    commands.apply_layout("Docked")
    pump(20)
    assert _pins(commands) == {}
    assert _tabs(commands) == 0
    assert _static(commands, sink).dock_area_widget() is not None

    commands.apply_layout("Pinned")                 # and again: one tab
    commands.apply_layout("Pinned")
    pump(20)
    assert _pins(commands) == {"Sink": RIGHT}
    assert _tabs(commands) == 1


def test_a_hidden_pinned_mirror_stays_hidden_through_a_layout(host):
    commands, canvas, group, *_rest, sink = host
    dock = _mirror_sink(commands, sink)
    _pin(commands, dock, LEFT)
    commands.cmd_set_dock_panel_visible(dock, False)
    pump(20)
    assert _add(commands, "Hidden")
    commands.cmd_close_all_panels()

    commands.apply_layout("Hidden")
    pump(20)
    dock = _static(commands, sink)
    assert _pins(commands) == {"Sink": LEFT}
    assert dock.is_closed() and dock.panel.node is sink


# ── The file ────────────────────────────────────────────────────────

def _round_trip(commands, canvas, tmp_path) -> dict:
    path = tmp_path / "graph.json"
    commands.save_file(str(path))
    commands._clear_canvas_silent()
    _quiet(canvas)
    pump(30)
    assert _pins(commands) == {} and _tabs(commands) == 0
    commands.load_file(str(path))
    _quiet(canvas)
    pump(50)
    return json.loads(Path(path).read_text(encoding="utf-8"))


def test_a_pinned_mirror_survives_save_and_load(host, tmp_path):
    commands, canvas, group, *_rest, sink = host
    _pin(commands, _mirror_sink(commands, sink), RIGHT)
    _pin(commands, _mirror(commands, group), LEFT)

    data = _round_trip(commands, canvas, tmp_path)

    assert set(data["panels"]["layout"]["sidebars"]["pinned_widgets"].values()) == {"left", "right"}
    loaded_sink = _node(canvas, sink.unique_id)
    loaded_group = find_group(canvas, group.unique_id)
    manager = commands._get_dock_manager()
    pins = manager.pinned_dock_widgets()
    assert pins[_static(commands, loaded_sink)] == RIGHT
    assert pins[_static(commands, loaded_group)] == LEFT
    assert _tabs(commands) == 2


def test_loading_a_file_without_pins_leaves_no_tabs(host, tmp_path):
    commands, canvas, group, *_rest, sink = host
    plain = tmp_path / "plain.json"
    commands.save_file(str(plain))
    _pin(commands, _mirror_sink(commands, sink), RIGHT)

    commands.load_file(str(plain))
    _quiet(canvas)
    pump(30)
    assert _pins(commands) == {} and _tabs(commands) == 0
    assert commands.node_dock_panels() == []


def test_load_file_closes_docked_panels_too(host, tmp_path):
    commands, canvas, group, *_rest, sink = host
    plain = tmp_path / "plain.json"
    commands.save_file(str(plain))
    _mirror_sink(commands, sink)
    commands.cmd_add_dynamic_panel()
    pump(20)
    assert len(commands.node_dock_panels()) == 2
    before = sum(1 for i in canvas.items() if hasattr(i, "unique_id"))

    commands.load_file(str(plain))
    _quiet(canvas)
    pump(30)
    assert commands.node_dock_panels() == []
    # The file replaces the graph rather than adding a second copy.
    assert sum(1 for i in canvas.items() if hasattr(i, "unique_id")) == before


def test_the_autosave_snapshot_carries_a_pin(host, tmp_path):
    from weave.canvas.recovery import restore_snapshot
    from weave.canvas.session import SessionAutosave

    commands, canvas, group, *_rest = host
    _pin(commands, _mirror(commands, group), LEFT)
    autosave = SessionAutosave(canvas, commands=commands, directory=tmp_path)
    try:
        snapshot = autosave.snapshot()
        assert snapshot is not None
        assert restore_snapshot(snapshot, canvas, commands)
        _quiet(canvas)
        pump(30)
        loaded = find_group(canvas, group.unique_id)
        dock = _static(commands, loaded)
        assert dock.panel.node is loaded
        assert commands._get_dock_manager().pinned_dock_widgets() == {dock: LEFT}
        assert _tabs(commands) == 1
    finally:
        autosave.stop()
        autosave.discard()


# ── Showing, hiding, closing ────────────────────────────────────────

def test_dock_panels_hides_and_shows_a_pinned_mirror(host):
    commands, canvas, *_rest, sink = host
    dock = _mirror_sink(commands, sink)
    _pin(commands, dock, LEFT)

    commands.cmd_set_dock_panel_visible(dock, False)
    pump(20)
    assert dock.is_closed() and dock.panel.node is sink
    assert _pins(commands) == {"Sink": LEFT}

    commands.cmd_set_dock_panel_visible(dock, True)
    pump(20)
    assert not dock.is_closed() and dock.panel.node is sink
    assert _pins(commands) == {"Sink": LEFT}
    assert dock.dock_area_widget() is None, "shown in its sidebar, not docked"


def test_mirroring_a_pinned_node_again_keeps_it_pinned(host):
    commands, canvas, *_rest, sink = host
    dock = _mirror_sink(commands, sink)
    _pin(commands, dock, RIGHT)
    commands.cmd_mirror_node(sink)
    pump(20)
    assert _static(commands, sink) is dock
    assert _pins(commands) == {"Sink": RIGHT}
    assert dock.dock_area_widget() is None


def test_show_all_and_hide_all_keep_pins(host):
    commands, canvas, *_rest, sink = host
    dock = _mirror_sink(commands, sink)
    _pin(commands, dock, RIGHT)
    commands.cmd_hide_all_panels()
    pump(20)
    assert dock.is_closed()
    commands.cmd_show_all_panels()
    pump(20)
    assert not dock.is_closed()
    assert _pins(commands) == {"Sink": RIGHT} and _tabs(commands) == 1


def test_closing_pinned_panels_leaves_no_tabs(host):
    commands, canvas, group, *_rest, sink = host
    _pin(commands, _mirror_sink(commands, sink), RIGHT)
    _pin(commands, _inspector(commands), LEFT)
    commands.cmd_close_all_panels()
    pump(20)
    assert _pins(commands) == {} and _tabs(commands) == 0
    # The next restore must not trip over them.
    _mirror_sink(commands, sink)
    assert _add(commands, "After")
    commands.apply_layout("After")
    pump(20)


def test_toggling_a_pinned_host_dock_keeps_it_pinned(qapp):
    _win, manager, commands, log_dock = _build_host()
    commands.enable_sidebar_pinning(manager)
    assert manager.pin_dock_widget(log_dock, RIGHT)
    commands.cmd_set_dock_panel_visible(log_dock, False)
    assert log_dock.is_closed()
    commands.cmd_set_dock_panel_visible(log_dock, True)
    assert not log_dock.is_closed()
    assert manager.pinned_dock_widgets() == {log_dock: RIGHT}
    assert log_dock.dock_area_widget() is None


# ── App start ───────────────────────────────────────────────────────

def test_app_start_restores_a_pinned_host_dock(qapp, tmp_path, monkeypatch):
    """The app-wide layout (saved on close, restored by wire_session)
    brings the Log back pinned where it was."""
    from weave.bootstrap import wire_session
    from weave.dock_persistence import DockLayoutPersistence
    from weave.engine import session_snapshot as ss

    monkeypatch.setattr("weave.app_settings._ini_path",
                        str(tmp_path / "dock_layout.ini"))
    monkeypatch.setenv(ss.SESSION_DIR_ENV, str(tmp_path))

    win1, mgr1, commands1, log1 = _build_host()
    commands1.enable_sidebar_pinning(mgr1)
    assert mgr1.pin_dock_widget(log1, RIGHT)
    DockLayoutPersistence(win1, mgr1).save()

    win2, mgr2, commands2, log2 = _build_host()
    session = wire_session(None, win2, commands2._canvas, directory=tmp_path,
                           dock_manager=mgr2)
    try:
        pump(20)
        assert mgr2.sidebar_areas() == frozenset({LEFT, RIGHT})
        assert mgr2.pinned_dock_widgets() == {log2: RIGHT}
    finally:
        session.stop()
        win1.deleteLater()
        win2.deleteLater()
