# -*- coding: utf-8 -*-
"""Session layouts (docs/NODE_GROUPS_PLAN.md §9).

Up to nine named panel layouts live in the graph file.  Applying one
closes every panel and reopens its own where they were; it is chrome,
so it neither dirties the document nor enters the undo history.  Adding,
replacing and editing layouts are undoable edits of the file.  The
layout applied last is the active one, and a load applies it.
"""

from __future__ import annotations

import json
from pathlib import Path

import pytest

pytest.importorskip("PySide6.QtWidgets", reason="Qt required")

from PySide6.QtCore import QEvent, Qt  # noqa: E402
from PySide6.QtGui import QKeyEvent  # noqa: E402

from interaction_harness import pump  # noqa: E402
from lace import DockWidgetArea  # noqa: E402
from test_group_ops import _quiet  # noqa: E402
import test_group_panel  # noqa: E402
from test_group_panel import _inspector, _mirror  # noqa: E402

from weave.canvas.commands.layouts import MAX_LAYOUTS  # noqa: E402
from weave.canvas.layouts_dialog import ManageLayoutsDialog  # noqa: E402
from weave.group.ops import find_group  # noqa: E402

#: The window, canvas and group of ``test_group_panel``.
host = test_group_panel.host


def _static(commands, node):
    return commands._static_docks.get(commands._node_uuid_str(node))


def _node(canvas, uid):
    return next(i for i in canvas.items() if getattr(i, "unique_id", None) == uid)


def _add(commands, name: str) -> bool:
    """Add a layout, then let the undo macro close (one user action)."""
    added = commands.add_layout(name)
    pump(5)
    return added


def _mirrored(commands) -> set:
    """The unique ids of the nodes with an open (not closed) mirror."""
    return {dock.node.unique_id for dock in commands._static_docks.values()
            if not dock.is_closed()}


def _two_layouts(commands, group, sink):
    """“Group” mirrors the group; “Sink” mirrors the sink and has an
    inspector."""
    _mirror(commands, group)
    assert _add(commands, "Group")
    commands.cmd_close_all_panels()
    commands.cmd_mirror_node(sink)
    _inspector(commands)
    pump(20)
    assert _add(commands, "Sink")


# ── Applying ─────────────────────────────────────────────────────────

def test_applying_a_layout_reopens_its_panels_and_closes_the_rest(host):
    commands, canvas, group, *_rest, sink = host
    _two_layouts(commands, group, sink)

    assert commands.apply_layout("Group")
    pump(20)
    assert _mirrored(commands) == {group.unique_id}
    assert not commands.dynamic_docks
    assert commands.active_layout == "Group"

    assert commands.apply_layout("Sink")
    pump(20)
    assert _mirrored(commands) == {sink.unique_id}
    assert len(commands.dynamic_docks) == 1
    assert commands.active_layout == "Sink"


def test_a_layout_puts_panels_where_they_were(host):
    commands, canvas, group, *_rest, sink = host
    canvas_dock = commands._get_canvas_dock()
    manager = commands._get_dock_manager()
    commands.cmd_mirror_node(sink)
    pump(20)
    manager.add_dock_widget(DockWidgetArea.center, _static(commands, sink),
                            target_area=canvas_dock.dock_area_widget())
    pump(20)
    _add(commands, "Tabbed")
    commands.cmd_close_all_panels()
    commands.cmd_mirror_node(sink)                # back at its default place
    pump(20)
    assert _static(commands, sink).dock_area_widget() is not canvas_dock.dock_area_widget()

    commands.apply_layout("Tabbed")
    pump(20)
    assert _static(commands, sink).dock_area_widget() is canvas_dock.dock_area_widget()
    assert not canvas_dock.is_closed()


def test_applying_is_not_an_edit(host):
    commands, canvas, group, *_rest, sink = host
    _two_layouts(commands, group, sink)
    canvas.undo_manager.mark_clean()
    depth = len(canvas.undo_manager._undo_stack)
    commands.apply_layout("Group")
    pump(20)
    assert not canvas.undo_manager.is_dirty
    assert len(canvas.undo_manager._undo_stack) == depth


def test_ctrl_number_applies_a_layout(host):
    commands, canvas, group, *_rest, sink = host
    _two_layouts(commands, group, sink)

    def press(key):
        canvas.keyPressEvent(QKeyEvent(QEvent.Type.KeyPress, key,
                                       Qt.KeyboardModifier.ControlModifier))
        pump(20)

    press(Qt.Key.Key_1)
    assert commands.active_layout == "Group"
    assert _mirrored(commands) == {group.unique_id}
    press(Qt.Key.Key_2)
    assert commands.active_layout == "Sink"
    press(Qt.Key.Key_9)                           # no ninth layout: nothing
    assert commands.active_layout == "Sink"
    assert _mirrored(commands) == {sink.unique_id}


# ── A layout whose node is gone ─────────────────────────────────────

def test_a_deleted_nodes_panel_is_skipped(host):
    commands, canvas, group, *_rest, sink = host
    _mirror(commands, group)
    commands.cmd_mirror_node(sink)
    pump(20)
    _add(commands, "Both")
    commands.cmd_close_all_panels()
    canvas.clearSelection()
    sink.setSelected(True)
    commands.cmd_delete_selected()
    _quiet(canvas)
    pump(20)

    assert commands.apply_layout("Both")
    pump(20)
    assert _mirrored(commands) == {group.unique_id}
    assert not commands._get_canvas_dock().is_closed()


def test_a_deleted_nodes_panel_comes_back_with_the_node(host):
    commands, canvas, group, *_rest, sink = host
    commands.cmd_mirror_node(sink)
    pump(20)
    _add(commands, "Sink")
    commands.cmd_close_all_panels()
    canvas.clearSelection()
    sink.setSelected(True)
    commands.cmd_delete_selected()
    _quiet(canvas)
    commands.apply_layout("Sink")
    pump(20)
    assert not commands._static_docks

    canvas.undo_manager.undo()                    # the node is back…
    _quiet(canvas)
    commands.apply_layout("Sink")                 # …and so is its panel
    pump(20)
    assert _mirrored(commands) == {sink.unique_id}


def test_a_pinned_inspector_on_a_deleted_node_follows_selection(host):
    commands, canvas, group, *_rest, sink = host
    dock = _inspector(commands)
    canvas.clearSelection()
    sink.setSelected(True)
    pump(20)
    dock.panel._header.set_pin_checked(True)
    dock.panel._on_pin_toggled(True)
    _add(commands, "Pinned")
    commands.cmd_close_all_panels()
    canvas.clearSelection()
    sink.setSelected(True)
    commands.cmd_delete_selected()
    _quiet(canvas)

    commands.apply_layout("Pinned")
    pump(20)
    [inspector] = commands.dynamic_docks
    assert not inspector.panel.is_pinned


# ── The list ────────────────────────────────────────────────────────

def test_at_most_nine_layouts(host):
    commands, *_rest = host
    for n in range(MAX_LAYOUTS):
        assert _add(commands, f"L{n}")
    assert not commands.can_add_layout()
    assert not _add(commands, "one too many")
    assert len(commands.layout_names) == MAX_LAYOUTS


def test_names_are_unique_and_not_empty(host):
    commands, *_rest = host
    assert _add(commands, "A")
    assert not _add(commands, "A")
    assert not _add(commands, "  ")
    assert commands.layout_names == ["A"]


def test_replace_current_saves_over_the_active_layout(host):
    commands, canvas, group, *_rest, sink = host
    _mirror(commands, group)
    _add(commands, "View")
    commands.cmd_mirror_node(sink)
    pump(20)
    commands.cmd_replace_current_layout()
    pump(5)
    commands.cmd_close_all_panels()
    commands.apply_layout("View")
    pump(20)
    assert _mirrored(commands) == {group.unique_id, sink.unique_id}


def test_list_edits_are_undoable_and_dirty(host):
    commands, canvas, group, *_rest = host
    canvas.undo_manager.mark_clean()
    _add(commands, "A")
    assert canvas.undo_manager.is_dirty
    _add(commands, "B")
    canvas.undo_manager.undo()
    pump(5)
    assert commands.layout_names == ["A"]
    assert commands.active_layout == "A"
    canvas.undo_manager.undo()
    pump(5)
    assert commands.layout_names == []
    assert commands.active_layout is None
    canvas.undo_manager.redo()
    pump(5)
    assert commands.layout_names == ["A"]


def test_the_manage_dialog_renames_duplicates_moves_and_removes(host):
    commands, canvas, group, *_rest, sink = host
    _two_layouts(commands, group, sink)           # “Sink” is active
    dialog = ManageLayoutsDialog(commands.layout_names, commands.active_layout,
                                 MAX_LAYOUTS)
    try:
        assert dialog.rename(1, "Detail")
        assert not dialog.rename(0, "Detail")     # taken
        assert not dialog.rename(0, " ")
        dialog.list.setCurrentRow(1)
        dialog.duplicate()                        # “Detail copy” at row 2
        dialog.list.setCurrentRow(2)
        dialog.move(-1)
        dialog.move(-1)                           # the copy goes first
        dialog.list.setCurrentRow(1)              # “Group”
        dialog.remove()
        entries = dialog.result_entries()
    finally:
        dialog.deleteLater()
    assert [name for name, *_ in entries] == ["Detail copy", "Detail"]

    commands.edit_layouts(entries)
    pump(5)
    assert commands.layout_names == ["Detail copy", "Detail"]
    assert commands.active_layout == "Detail"     # the original, renamed
    commands.apply_layout("Detail copy")
    pump(20)
    assert _mirrored(commands) == {sink.unique_id}

    canvas.undo_manager.undo()                    # one step
    assert commands.layout_names == ["Group", "Sink"]


def test_the_dialog_stops_duplicating_at_the_limit():
    dialog = ManageLayoutsDialog(["A", "B"], None, 2)
    try:
        dialog.list.setCurrentRow(0)
        assert not dialog.duplicate_button.isEnabled()
        dialog.duplicate()
        assert dialog.list.count() == 2
    finally:
        dialog.deleteLater()


def test_removing_the_active_layout_clears_it(host):
    commands, *_rest = host
    _add(commands, "A")
    _add(commands, "B")
    commands.edit_layouts([("A", 0, False)])
    assert commands.active_layout is None


# ── The file ────────────────────────────────────────────────────────

def test_a_load_applies_the_active_layout(host, tmp_path):
    commands, canvas, group, *_rest, sink = host
    _two_layouts(commands, group, sink)
    commands.apply_layout("Group")
    pump(20)
    commands.cmd_mirror_node(sink)               # open at save time, not in “Group”
    pump(20)
    path = tmp_path / "graph.json"
    commands.save_file(str(path))
    data = json.loads(Path(path).read_text(encoding="utf-8"))
    assert [e["name"] for e in data["panels"]["layouts"]] == ["Group", "Sink"]
    assert data["panels"]["active_layout"] == "Group"

    commands._clear_canvas_silent()
    commands._clear_layouts()
    _quiet(canvas)
    commands.load_file(str(path))
    _quiet(canvas)
    pump(50)
    assert commands.layout_names == ["Group", "Sink"]
    assert commands.active_layout == "Group"
    assert _mirrored(commands) == {group.unique_id}
    assert not canvas.undo_manager.is_dirty

    commands.apply_layout("Sink")                # the loaded nodes answer
    pump(20)
    assert _mirrored(commands) == {sink.unique_id}
    assert _static(commands, _node(canvas, sink.unique_id)) is not None


def test_a_file_without_layouts_clears_them(host, tmp_path):
    commands, canvas, *_rest = host
    path = tmp_path / "plain.json"
    commands.save_file(str(path))
    assert "layouts" not in json.loads(Path(path).read_text(encoding="utf-8"))["panels"]
    _add(commands, "A")
    commands.load_file(str(path))
    _quiet(canvas)
    assert commands.layout_names == []
    assert commands.active_layout is None


def test_new_clears_the_layouts(host):
    commands, *_rest = host
    _add(commands, "A")
    commands.cmd_new()
    assert commands.layout_names == []


def test_a_file_with_bad_layouts_keeps_the_good_ones(host, tmp_path):
    commands, canvas, group, *_rest = host
    _mirror(commands, group)
    _add(commands, "Good")
    path = tmp_path / "graph.json"
    commands.save_file(str(path))
    data = json.loads(Path(path).read_text(encoding="utf-8"))
    good = data["panels"]["layouts"][0]
    data["panels"]["layouts"] = (
        [good, dict(good), {"name": "", "panels": {}}, {"name": "x"}, "junk"]
        + [{"name": f"L{n}", "panels": good["panels"]} for n in range(12)])
    data["panels"]["active_layout"] = "missing"
    Path(path).write_text(json.dumps(data), encoding="utf-8")

    commands.load_file(str(path))
    _quiet(canvas)
    pump(30)
    assert commands.layout_names == ["Good"] + [f"L{n}" for n in range(MAX_LAYOUTS - 1)]
    assert commands.active_layout is None
    # No active layout: the panels as saved.
    assert _mirrored(commands) == {group.unique_id}


def test_the_autosave_snapshot_carries_the_layouts(host, tmp_path):
    from weave.canvas.recovery import restore_snapshot
    from weave.canvas.session import SessionAutosave

    commands, canvas, group, *_rest = host
    _mirror(commands, group)
    _add(commands, "Group")
    autosave = SessionAutosave(canvas, commands=commands, directory=tmp_path)
    try:
        snapshot = autosave.snapshot()
        assert snapshot is not None
        commands._clear_layouts()
        assert restore_snapshot(snapshot, canvas, commands)
        _quiet(canvas)
        pump(30)
        assert commands.layout_names == ["Group"]
        assert commands.active_layout == "Group"
        loaded = find_group(canvas, group.unique_id)
        assert _static(commands, loaded).panel.node is loaded
    finally:
        autosave.stop()
        autosave.discard()


# ── The menu ────────────────────────────────────────────────────────

def test_the_menu_lists_the_layouts(host):
    from PySide6.QtWidgets import QMenu

    commands, *_rest = host
    _add(commands, "A")
    _add(commands, "B")
    menu = QMenu()
    commands._build_layouts_submenu(menu)
    [sub] = [a.menu() for a in menu.actions() if a.menu()]
    texts = [a.text() for a in sub.actions() if not a.isSeparator()]
    assert texts == ["Add Layout…", "Replace “B”", "Manage Layouts…", "A", "B"]
    checked = [a.text() for a in sub.actions() if a.isChecked()]
    assert checked == ["B"]
    assert sub.actions()[-2].shortcut().toString() == "Ctrl+1"
