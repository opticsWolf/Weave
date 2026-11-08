# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Open panels are part of the document (docs/NODE_GROUPS_PLAN.md §9).

A save writes the open mirrors and inspectors, their pane layouts and
the dock layout into the graph file's ``"panels"`` section; a load
reopens them in place.  The autosave snapshot carries the same section,
so a recovered session gets its panels back too.

A group's dock panel keeps its own pane sizes: they survive an edit of
the group and a reload, and the group's layout and the dock's never
write to each other.
"""

from __future__ import annotations

import json
from pathlib import Path

import pytest

pytest.importorskip("PySide6.QtWidgets", reason="Qt required")

from interaction_harness import pump  # noqa: E402
from lace import DockWidgetArea  # noqa: E402
from test_group_ops import _quiet  # noqa: E402
import test_group_panel  # noqa: E402
from test_group_panel import _inspector, _mirror, _select, _view  # noqa: E402

from weave.group.edit import GroupEdit  # noqa: E402
from weave.group.model import SplitNode, adopt_sizes  # noqa: E402
from weave.group.ops import find_group  # noqa: E402

#: The window, canvas and group of ``test_group_panel``.
host = test_group_panel.host


def _round_trip(commands, canvas, tmp_path) -> dict:
    """Save to a file, clear the canvas (closing every panel), load."""
    path = tmp_path / "graph.json"
    commands.save_file(str(path))
    commands._clear_canvas_silent()
    _quiet(canvas)
    pump(30)
    assert not commands.dynamic_docks and not commands._static_docks
    commands.load_file(str(path))
    _quiet(canvas)
    pump(50)
    return json.loads(Path(path).read_text(encoding="utf-8"))


def _node(canvas, uid):
    return next(i for i in canvas.items() if getattr(i, "unique_id", None) == uid)


def _static(commands, node):
    return commands._static_docks.get(commands._node_uuid_str(node))


def _pin(dock):
    dock.panel._header.set_pin_checked(True)
    dock.panel._on_pin_toggled(True)


def _shares(splitter) -> list:
    sizes = splitter.sizes()
    total = sum(sizes)
    return [s / total for s in sizes]


# ── The file reopens its panels ─────────────────────────────────────

def test_a_file_reopens_mirrors_and_inspectors(host, tmp_path):
    commands, canvas, group, _src, _dbl, _extra, sink = host
    _mirror(commands, group)
    commands.cmd_mirror_node(sink)
    pinned = _inspector(commands)
    _select(canvas, group)
    _pin(pinned)
    _inspector(commands)                       # a second one, following selection
    canvas.clearSelection()
    names = sorted(d.objectName() for d in commands.dynamic_docks)

    data = _round_trip(commands, canvas, tmp_path)

    assert data["meta"]["version"] == "4.3"
    assert {"dynamic", "static", "layout"} <= set(data["panels"])
    loaded = find_group(canvas, group.unique_id)
    assert _static(commands, loaded).panel.node is loaded
    loaded_sink = _node(canvas, sink.unique_id)
    assert _static(commands, loaded_sink).panel.node is loaded_sink
    assert sorted(d.objectName() for d in commands.dynamic_docks) == names
    [kept] = [d for d in commands.dynamic_docks if d.panel.is_pinned]
    assert kept.panel.node is loaded


def test_panels_come_back_where_they_were(host, tmp_path):
    commands, canvas, group, *_rest, sink = host
    canvas_dock = commands._get_canvas_dock()
    manager = commands._get_dock_manager()
    _mirror(commands, group)
    commands.cmd_mirror_node(sink)
    pump(20)
    # The sink's mirror moves into the canvas's area, as a tab.
    manager.add_dock_widget(DockWidgetArea.center, _static(commands, sink),
                            target_area=canvas_dock.dock_area_widget())
    pump(20)
    assert _static(commands, sink).dock_area_widget() is canvas_dock.dock_area_widget()

    _round_trip(commands, canvas, tmp_path)

    loaded_sink = _node(canvas, sink.unique_id)
    group_dock = _static(commands, find_group(canvas, group.unique_id))
    assert _static(commands, loaded_sink).dock_area_widget() is canvas_dock.dock_area_widget()
    assert group_dock.dock_area_widget() is not canvas_dock.dock_area_widget()
    assert not group_dock.is_closed() and not canvas_dock.is_closed()


def test_the_window_is_found_with_the_canvas_tab_behind(host):
    # Lace parks a tab that is not current without a parent, so the
    # view's window() is the canvas dock itself.
    commands, _canvas, _group, *_rest, sink = host
    canvas_dock = commands._get_canvas_dock()
    window = commands._get_main_window()
    commands.cmd_mirror_node(sink)
    commands._get_dock_manager().add_dock_widget(
        DockWidgetArea.center, _static(commands, sink),
        target_area=canvas_dock.dock_area_widget())
    pump(20)
    assert commands._get_view().window() is not window
    assert commands._get_main_window() is window


def test_a_hidden_panel_stays_hidden(host, tmp_path):
    commands, canvas, group, *_rest = host
    _mirror(commands, group).hide_dock()
    pump(20)
    data = _round_trip(commands, canvas, tmp_path)
    assert data["panels"]["static"][0]["hidden"] is True
    dock = _static(commands, find_group(canvas, group.unique_id))
    assert dock is not None and dock.is_closed()


def test_a_file_without_panels_leaves_the_docks_alone(host, tmp_path):
    commands, canvas, *_rest = host
    canvas_dock = commands._get_canvas_dock()
    data = _round_trip(commands, canvas, tmp_path)
    assert data["panels"] == {"dynamic": [], "static": []}
    assert not commands.dynamic_docks and not commands._static_docks
    assert not canvas_dock.is_closed()


def test_the_autosave_snapshot_carries_the_panels(host, tmp_path):
    from weave.canvas.recovery import restore_snapshot
    from weave.canvas.session import SessionAutosave

    commands, canvas, group, *_rest = host
    _mirror(commands, group)
    autosave = SessionAutosave(canvas, commands=commands, directory=tmp_path)
    try:
        snapshot = autosave.snapshot()
        assert snapshot is not None
        [entry] = snapshot.graph["panels"]["static"]
        assert entry["group_uuid"] == group.unique_id

        assert restore_snapshot(snapshot, canvas, commands)
        _quiet(canvas)
        pump(30)
        loaded = find_group(canvas, group.unique_id)
        assert loaded is not group
        assert _static(commands, loaded).panel.node is loaded
    finally:
        autosave.stop()
        autosave.discard()


# ── A group's dock keeps its own pane sizes ─────────────────────────

def _drag(splitter, first_share: float) -> list:
    total = sum(splitter.sizes())
    rest = (total - int(total * first_share)) // (splitter.count() - 1)
    splitter.setSizes([int(total * first_share)] + [rest] * (splitter.count() - 1))
    pump(30)
    return _shares(splitter)


def test_dock_sizes_survive_an_edit_of_the_group(host):
    commands, canvas, group, src, *_rest = host
    dock = _mirror(commands, group)
    group_sizes = group.current_spec().layout.to_dict()
    dragged = _drag(_view(dock).root, 0.2)

    spec = group.current_spec()
    spec.captions = False
    rebuilt = commands.cmd_edit_group(group, GroupEdit(spec=spec))
    _quiet(canvas)
    pump(30)

    assert dock.panel.node is rebuilt
    assert _shares(_view(dock).root) == pytest.approx(dragged, abs=0.03)
    # Nothing written back to the group.
    assert rebuilt.current_spec().layout.to_dict() == group_sizes


def test_the_groups_sizes_do_not_reach_the_dock(host):
    commands, canvas, group, *_rest = host
    dock = _mirror(commands, group)
    dock_shares = _shares(_view(dock).root)
    _drag(group.group_body.root, 0.8)
    assert _shares(_view(dock).root) == pytest.approx(dock_shares, abs=0.01)


def test_dock_sizes_are_saved_with_the_file(host, tmp_path):
    commands, canvas, group, *_rest = host
    dock = _mirror(commands, group)
    group_sizes = group.current_spec().layout.to_dict()
    dragged = _drag(_view(dock).root, 0.25)

    data = _round_trip(commands, canvas, tmp_path)

    assert "group_layout" in data["panels"]["static"][0]
    loaded = find_group(canvas, group.unique_id)
    assert _shares(_view(_static(commands, loaded)).root) == pytest.approx(dragged, abs=0.03)
    assert loaded.current_spec().layout.to_dict() == group_sizes


# ── adopt_sizes ─────────────────────────────────────────────────────

def _tree(sizes, inner=(50, 50)):
    return SplitNode.split("h", [
        SplitNode.split("v", [SplitNode.leaf("a"), SplitNode.leaf("b")], list(inner)),
        SplitNode.leaf("c"),
    ], list(sizes))


def test_adopt_sizes_takes_sizes_of_the_same_shape():
    result = adopt_sizes(_tree((10, 10)), _tree((30, 70), inner=(1, 3)))
    assert result.sizes == [30, 70] and result.children[0].sizes == [1, 3]


def test_adopt_sizes_keeps_the_layout_on_another_shape():
    other = SplitNode.split("v", [SplitNode.leaf("a"), SplitNode.leaf("b"),
                                  SplitNode.leaf("c")], [1, 2, 3])
    layout = _tree((10, 20))
    assert adopt_sizes(layout, other) == layout
    assert adopt_sizes(layout, None) == layout


def test_adopt_sizes_after_a_member_left():
    # "b" left: the saved tree is pruned to the same shape first.
    layout = SplitNode.split("h", [SplitNode.leaf("a"), SplitNode.leaf("c")], [1, 1])
    result = adopt_sizes(layout, _tree((30, 70)))
    assert result.sizes == [30, 70]
