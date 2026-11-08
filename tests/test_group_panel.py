# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

A group in a dock (docs/NODE_GROUPS_PLAN.md phase 7).

A panel bound to a group shows the group's layout with a member panel
in each pane, synced both ways like any node panel.  An edit rebuilds
the group under the same UUID and the panel follows it; ungrouping or
deleting the group closes a mirror.  Panel state saves a group panel by
the group's UUID.
"""

from __future__ import annotations

import pytest

pytest.importorskip("PySide6.QtWidgets", reason="Qt required")

from interaction_harness import pump  # noqa: E402
from lace import DockManager, DockWidget, DockWidgetArea  # noqa: E402
from PySide6.QtWidgets import QMainWindow  # noqa: E402
from test_group_ops import _Double, _quiet, _Sink, _Source  # noqa: E402

from weave.canvas import Canvas  # noqa: E402
from weave.canvas.view import CanvasView  # noqa: E402
from weave.engine.enums import NodeState  # noqa: E402
from weave.group.edit import GroupEdit  # noqa: E402
from weave.group.model import restrict_spec  # noqa: E402
from weave.group.ops import find_group, group_nodes  # noqa: E402
from weave.group.panel import GroupPanel  # noqa: E402
from weave.group.splitter import WeaveGroupSplitter  # noqa: E402
from weave.node.port_utils import ConnectionFactory  # noqa: E402

REGISTRY = {cls.__name__: cls for cls in (_Source, _Double, _Sink)}


@pytest.fixture
def host():
    """Window + Lace manager + canvas: Source → Double → Sink and a
    second Source; both Sources and the Double grouped."""
    window = QMainWindow()
    manager = DockManager(window)
    window.setCentralWidget(manager._root)
    window.dock_manager = manager
    canvas = Canvas()
    view = CanvasView(canvas)
    canvas_dock = DockWidget("Canvas", window)
    canvas_dock.set_widget(view)
    manager.add_dock_widget(DockWidgetArea.center, canvas_dock)
    window.resize(1200, 800)
    window.show()
    commands = canvas._context_menu_provider
    commands._get_registry_map = lambda: dict(REGISTRY)

    src, dbl, extra, sink = _Source(), _Double(), _Source(), _Sink()
    canvas.add_node(src, (0, 0))
    canvas.add_node(dbl, (300, 20))
    canvas.add_node(extra, (0, 250))
    canvas.add_node(sink, (800, 0))
    ConnectionFactory.create(canvas, src.outputs[0], dbl.inputs[0])
    ConnectionFactory.create(canvas, dbl.outputs[0], sink.inputs[0])
    pump(50)
    group = group_nodes(canvas, [src, dbl, extra])
    pump(50)
    _quiet(canvas)
    canvas.undo_manager.clear()
    yield commands, canvas, group, src, dbl, extra, sink
    commands.cmd_close_all_panels()
    canvas.undo_manager.clear()
    window.close()
    pump(20)


def _mirror(commands, group):
    commands.cmd_mirror_node(group)
    pump(20)
    return commands._static_docks[commands._node_uuid_str(group)]


def _view(dock) -> GroupPanel:
    view = dock.panel.group_view
    assert isinstance(view, GroupPanel)
    return view


# ── The mirror ──────────────────────────────────────────────────────

def test_mirroring_a_group_shows_every_members_widgets(host):
    commands, _canvas, group, src, dbl, extra, _sink = host
    dock = _mirror(commands, group)
    view = _view(dock)
    assert dock.panel.node is group and dock.panel.is_static
    assert set(view.panels) == {src.unique_id, dbl.unique_id, extra.unique_id}
    for uid, member in group.members.items():
        panel = view.panel(uid)
        assert panel.node is member and not panel.is_static
        assert not panel._header.isVisibleTo(panel)        # the caption instead
        assert view.captions[uid].text() == member.header.full_title()
        assert view.captions[uid].icon.has_icon()
    assert set(view.panel(src.unique_id)._mirrors) == {"value"}
    assert set(view.panel(dbl.unique_id)._mirrors) == {"note"}
    # The group's layout, restacking inside the dock.
    assert isinstance(view.root, WeaveGroupSplitter)
    assert view.root.to_tree().members() == group.spec.layout.members()
    assert dock.windowTitle() == group.header.full_title()
    assert dock.objectName() == f"weave:group_panel:{group.unique_id}"


def test_mirroring_again_shows_the_same_dock(host):
    commands, _canvas, group, *_rest = host
    dock = _mirror(commands, group)
    assert commands.has_static_panel(group)
    assert _mirror(commands, group) is dock


def test_edits_sync_both_ways(host):
    commands, _canvas, group, src, dbl, _extra, _sink = host
    view = _view(_mirror(commands, group))
    spin = view.panel(src.unique_id)._mirrors["value"]
    spin.setValue(42)
    pump(50)
    assert src.spin.value() == 42
    dbl.edit.setText("from the node")
    pump(50)
    assert view.panel(dbl.unique_id)._mirrors["note"].text() == "from the node"


def test_captions_follow_member_state(host):
    commands, _canvas, group, src, *_rest = host
    view = _view(_mirror(commands, group))
    caption = view.captions[src.unique_id]
    assert caption.tint() is None
    src.set_state(NodeState.DISABLED)
    assert caption.tint() == group.state_tint(NodeState.DISABLED)
    src.set_state(NodeState.NORMAL)
    assert caption.tint() is None


def test_captions_follow_the_spec(host):
    commands, _canvas, group, src, *_rest = host
    spec = group.current_spec()
    spec.captions = False
    rebuilt = commands.cmd_edit_group(group, GroupEdit(spec=spec))
    _quiet(_canvas)
    view = _view(_mirror(commands, rebuilt))
    assert not view.captions[src.unique_id].isVisibleTo(view)


# ── Following the group ─────────────────────────────────────────────

def _tab_icon(group):
    from weave.dockadapter import tab_icon_color
    from weave.node.icons import get_node_icon_provider, header_icon_stroke, icon_class_of

    return get_node_icon_provider().for_tab(
        icon_class_of(group), tab_icon_color(), header_icon_stroke(group._config))


def _strongest_pixel(icon):
    from PySide6.QtCore import QSize

    img = icon.pixmap(QSize(16, 16), 1.0).toImage()
    return max((img.pixelColor(x, y) for x in range(16) for y in range(16)),
               key=lambda c: c.alpha())


def test_the_mirror_tab_shows_the_node_icon(host):
    commands, canvas, group, src, dbl, extra, _sink = host
    dock = _mirror(commands, group)
    expected = _tab_icon(group)
    assert expected is not None and not dock.icon().isNull()
    assert dock.icon().cacheKey() == expected.cacheKey()

    # An edited group is a new node: its mirror keeps the icon.
    spec = restrict_spec(group.current_spec(), [src.unique_id, dbl.unique_id])
    commands.cmd_edit_group(group, GroupEdit(spec=spec, removed=[extra.unique_id]))
    _quiet(canvas)
    pump(20)
    assert dock.icon().cacheKey() == expected.cacheKey()


def test_a_tab_icon_takes_the_tab_text_colour(host):
    from lace import DockStyleCategory, get_dock_style_manager

    commands, _canvas, group, *_ = host
    dock = _mirror(commands, group)
    text = get_dock_style_manager().get(DockStyleCategory.TAB, "text_active")
    pixel = _strongest_pixel(dock.icon())
    assert pixel.alpha() > 200
    assert all(abs(a - b) <= 3 for a, b in zip(pixel.getRgb()[:3], text.getRgb()[:3],
                                               strict=True))


def test_an_inspector_tab_shows_the_eye(host):
    from weave.dockadapter import INSPECTOR_ICON, tab_icon_color
    from weave.node.icons import get_node_icon_provider, header_icon_stroke

    commands, canvas, group, *_ = host
    dock = _inspector(commands)
    eye = get_node_icon_provider().for_tab_file(
        INSPECTOR_ICON, tab_icon_color(), header_icon_stroke(group._config))
    assert eye is not None and dock.icon().cacheKey() == eye.cacheKey()
    _select(canvas, group)
    pump(20)
    assert dock.panel.node is group and dock.icon().cacheKey() == eye.cacheKey()


def test_a_tab_icon_renders_at_the_size_and_scale_asked(host):
    from PySide6.QtCore import QSize

    from weave.group.node import GroupNode
    from weave.node.icons import get_node_icon_provider

    icon = get_node_icon_provider().for_tab(GroupNode, "#ffffff", 1.5)
    assert icon is not None
    for scale, px in ((1.0, 16), (1.25, 20), (2.0, 32)):
        pixmap = icon.pixmap(QSize(16, 16), scale)
        assert (pixmap.width(), pixmap.devicePixelRatio()) == (px, scale)
        # Drawn, not blank.
        img = pixmap.toImage()
        assert any(img.pixelColor(x, y).alpha() > 0
                   for x in range(px) for y in range(px))


def test_the_mirror_follows_an_edit(host):
    commands, canvas, group, src, dbl, extra, _sink = host
    dock = _mirror(commands, group)
    spec = restrict_spec(group.current_spec(), [src.unique_id, dbl.unique_id])
    rebuilt = commands.cmd_edit_group(group, GroupEdit(spec=spec, removed=[extra.unique_id]))
    _quiet(canvas)
    pump(20)
    assert rebuilt is not group and rebuilt.unique_id == group.unique_id
    assert dock.panel.node is rebuilt and dock.panel.is_static
    assert set(_view(dock).panels) == {src.unique_id, dbl.unique_id}
    assert commands._static_docks[commands._node_uuid_str(rebuilt)] is dock
    assert not dock.is_closed()

    # Undo rebuilds it again, with the member back.
    canvas.undo_manager.undo()
    _quiet(canvas)
    pump(20)
    restored = find_group(canvas, group.unique_id)
    assert dock.panel.node is restored
    assert extra.unique_id in _view(dock).panels


def test_ungrouping_closes_the_mirror(host):
    commands, canvas, group, src, *_rest = host
    dock = _mirror(commands, group)
    commands.cmd_ungroup(group)
    _quiet(canvas)
    pump(20)
    assert not commands.has_static_panel(group)
    assert dock.panel.node is None
    src.spin.setValue(9)                     # the released panels are quiet
    pump(20)


def test_deleting_the_group_closes_the_mirror(host):
    commands, canvas, group, *_rest = host
    _mirror(commands, group)
    group.setSelected(True)
    commands.cmd_delete_selected()
    _quiet(canvas)
    pump(20)
    assert not commands.has_static_panel(group)


def test_removing_the_panel_releases_the_members(host):
    commands, _canvas, group, src, *_rest = host
    dock = _mirror(commands, group)
    member_panel = _view(dock).panel(src.unique_id)
    commands.cmd_remove_static_panel(group)
    pump(20)
    assert member_panel.node is None
    assert not commands.has_static_panel(group)


# ── The inspector ───────────────────────────────────────────────────

def _inspector(commands):
    commands.cmd_add_dynamic_panel()
    pump(20)
    return commands.dynamic_docks[-1]


def _select(canvas, item):
    canvas.clearSelection()
    item.setSelected(True)
    pump(30)


def test_the_inspector_shows_a_selected_group(host):
    commands, canvas, group, src, _dbl, _extra, sink = host
    dock = _inspector(commands)
    _select(canvas, group)
    assert dock.panel.node is group and src.unique_id in _view(dock).panels
    _select(canvas, sink)
    assert dock.panel.node is sink and dock.panel.group_view is None


def test_a_pinned_inspector_follows_an_edit(host):
    commands, canvas, group, src, dbl, extra, sink = host
    dock = _inspector(commands)
    _select(canvas, group)
    dock.panel._header.set_pin_checked(True)
    dock.panel._on_pin_toggled(True)
    spec = restrict_spec(group.current_spec(), [src.unique_id, dbl.unique_id])
    rebuilt = commands.cmd_edit_group(group, GroupEdit(spec=spec, removed=[extra.unique_id]))
    _quiet(canvas)
    _select(canvas, sink)
    assert dock.panel.node is rebuilt and dock.panel.is_pinned
    assert set(_view(dock).panels) == {src.unique_id, dbl.unique_id}


# ── Panel state ─────────────────────────────────────────────────────

def test_panel_state_saves_a_group_by_its_uuid(host):
    commands, canvas, group, *_rest = host
    dock = _mirror(commands, group)
    dock.setWindowTitle("My group")
    state = commands.get_panel_state()
    [entry] = state["static"]
    assert entry["kind"] == "group" and entry["group_uuid"] == group.unique_id
    assert entry["title"] == "My group" and entry["hidden"] is False
    assert entry["group_layout"]["orientation"] in ("h", "v")

    commands.cmd_close_all_panels()
    pump(20)
    assert not commands.has_static_panel(group)
    commands.restore_panel_state(state, {})
    pump(20)
    dock = commands._static_docks[commands._node_uuid_str(group)]
    assert dock.panel.node is group and dock.windowTitle() == "My group"


def test_a_pinned_inspector_on_a_group_is_restored(host):
    commands, canvas, group, *_rest = host
    dock = _inspector(commands)
    _select(canvas, group)
    dock.panel._header.set_pin_checked(True)
    dock.panel._on_pin_toggled(True)
    state = commands.get_panel_state()
    assert state["dynamic"][0]["pinned_group_uuid"] == group.unique_id
    commands.cmd_close_all_panels()
    pump(20)
    canvas.clearSelection()
    commands.restore_panel_state(state, {})
    pump(20)
    dock = commands.dynamic_docks[-1]
    assert dock.panel.node is group and dock.panel.is_pinned


def test_a_group_panel_is_restored_from_a_file(host):
    import json

    from weave.canvas.serializer import GraphSerializer

    commands, canvas, group, *_rest = host
    _mirror(commands, group)
    state = commands.get_panel_state()
    data = GraphSerializer(REGISTRY).serialize(canvas)
    commands.cmd_close_all_panels()
    commands.cmd_clear_canvas()
    _quiet(canvas)
    pump(20)
    assert find_group(canvas, group.unique_id) is None

    GraphSerializer(REGISTRY).deserialize(data, canvas)
    pump(50)
    _quiet(canvas)
    commands.restore_panel_state(json.loads(json.dumps(state)), {})
    pump(20)
    loaded = find_group(canvas, group.unique_id)
    dock = commands._static_docks[commands._node_uuid_str(loaded)]
    assert dock.panel.node is loaded
    assert set(_view(dock).panels) == set(loaded.members)
