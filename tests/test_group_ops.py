# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Grouping and ungrouping on the live canvas (docs/NODE_GROUPS_PLAN.md
phase 2).

A group hides its members and shows their own widget cores, moved into
its body; ungrouping puts every member back where the group says it
belongs, with its widgets, values and traces.  The members stay live
nodes throughout, so evaluation and the widgets' interaction policies
are unchanged.
"""

from __future__ import annotations

import pytest

pytest.importorskip("PySide6.QtWidgets", reason="Qt required")

import shiboken6  # noqa: E402
from interaction_harness import make_canvas_and_view, pump  # noqa: E402
from PySide6.QtCore import QDeadlineTimer, QPointF  # noqa: E402
from PySide6.QtWidgets import QFormLayout, QLineEdit, QSpinBox  # noqa: E402

from weave.canvas.core import Canvas  # noqa: E402
from weave.group.commands import GroupNodesCommand, UngroupCommand  # noqa: E402
from weave.group.model import GroupSpecError  # noqa: E402
from weave.group.node import GroupNode  # noqa: E402
from weave.group.ops import find_group, group_nodes, groups_on, ungroup  # noqa: E402
from weave.node.base import BaseControlNode  # noqa: E402
from weave.node.port_utils import ConnectionFactory  # noqa: E402
from weave.widgetcore import PortRole, WidgetCore  # noqa: E402


class _Source(BaseControlNode):  # noqa: WV101 -- a test fixture, not a library node
    def __init__(self):
        super().__init__("Source")
        self.add_output("out", datatype="any")
        form = QFormLayout()
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)
        self.spin = QSpinBox()
        self.spin.setRange(0, 1000)
        self.spin.setValue(3)
        form.addRow("Value:", self.spin)
        self._widget_core.register_widget(
            "value", self.spin, role=PortRole.INTERNAL, datatype="int",
            add_to_layout=False)
        self.set_content_widget(self._widget_core)

    def compute(self, inputs):
        return {"out": self.spin.value()}


class _Double(BaseControlNode):  # noqa: WV101 -- a test fixture, not a library node
    def __init__(self):
        super().__init__("Double")
        self.add_input("in", datatype="any")
        self.add_output("out", datatype="any")
        form = QFormLayout()
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)
        self.edit = QLineEdit("note")
        form.addRow("Note:", self.edit)
        self._widget_core.register_widget(
            "note", self.edit, role=PortRole.INTERNAL, datatype="str",
            add_to_layout=False)
        self.set_content_widget(self._widget_core)

    def compute(self, inputs):
        return {"out": (inputs.get("in") or 0) * 2}


class _Sink(BaseControlNode):  # noqa: WV101 -- a test fixture, not a library node
    def __init__(self):
        super().__init__("Sink")
        self.add_input("in", datatype="any")

    def compute(self, inputs):
        return {}


def _quiet(canvas, limit_ms=3000):
    """Let the undo manager close its macros and finish restoring."""
    manager = canvas.undo_manager
    deadline = QDeadlineTimer(limit_ms)
    while ((manager._in_macro or manager._restoring or manager._quiescence_pending)
           and not deadline.hasExpired()):
        pump(20)


@pytest.fixture
def rig():
    """Source → Double → Sink; Source and Double side by side, to group."""
    canvas, view = make_canvas_and_view()
    src, dbl, sink = _Source(), _Double(), _Sink()
    canvas.add_node(src, (0, 0))
    canvas.add_node(dbl, (300, 20))
    canvas.add_node(sink, (700, 0))
    inner = ConnectionFactory.create(canvas, src.outputs[0], dbl.inputs[0])
    outer = ConnectionFactory.create(canvas, dbl.outputs[0], sink.inputs[0])
    pump(100)
    _quiet(canvas)
    canvas.undo_manager.clear()
    yield canvas, view, src, dbl, sink, inner, outer
    canvas.undo_manager.clear()
    view.close()


def _proxy_of(node):
    return node._widget_core.get_proxy()


# ── Grouping ────────────────────────────────────────────────────────

def test_grouping_hides_members_and_shows_their_widgets(rig):
    canvas, _view, src, dbl, _sink, inner, outer = rig
    group = group_nodes(canvas, [dbl, src])
    pump(50)

    assert isinstance(group, GroupNode) and groups_on(canvas) == [group]
    assert group.spec.members[0] == src.unique_id            # reading order
    assert group.pos() == QPointF(0, 0)                      # bounding box
    assert not src.isVisible() and not dbl.isVisible()
    assert src._group is group and dbl._group is group
    # The cores moved, not cloned: same objects, now in the group's proxy.
    assert _proxy_of(src) is group.widget_host._proxy
    assert _proxy_of(dbl) is group.widget_host._proxy
    assert group.group_body.pane(src.unique_id).content() == [src._widget_core]
    assert src._widget_core.isVisible() and src.spin.isVisible()
    # Wires between members hide; wires to the outside stay.
    assert not inner.isVisible()
    assert outer.isVisible()
    # The group is selected; the members can't be.
    assert group.isSelected() and not src.isSelected()


class _Painter:
    """Records the blocks the minimap draws; everything else is a no-op."""

    def __init__(self) -> None:
        self.blocks: list = []

    def drawRoundedRect(self, rect, *_radii) -> None:
        self.blocks.append(rect)

    def __getattr__(self, _name):
        return lambda *a, **k: None


def test_the_minimap_draws_the_group_not_its_members(rig):
    from weave.canvas.minimap import CanvasMinimap

    canvas, view, src, dbl, sink, _i, _o = rig
    minimap = CanvasMinimap(view)
    try:
        before = _Painter()
        minimap._draw_blocks(before)
        assert len(before.blocks) == 3

        group = group_nodes(canvas, [src, dbl])
        pump(20)
        after = _Painter()
        minimap._draw_blocks(after)
        assert after.blocks == [n.sceneBoundingRect() for n in canvas.items()
                                if n in (group, sink)]
    finally:
        minimap.cleanup()
        minimap.deleteLater()


def test_group_is_titled_from_members_and_coloured_like_the_first(rig):
    canvas, _view, src, dbl, _sink, _i, _o = rig
    src.set_header_color_by_index(2)
    group = group_nodes(canvas, [src, dbl])
    assert group.header.full_title() == "Group: Source + Double"
    assert group.get_header_color_index() == 2


def test_the_group_takes_the_top_left_members_colour_whatever_the_order(rig):
    canvas, _view, src, dbl, _sink, _i, _o = rig          # src is top-left
    src.set_header_color_by_index(2)
    dbl.set_header_color_by_index(4)
    group = group_nodes(canvas, [dbl, src])
    assert group.get_header_color_index() == 2


def test_grouping_gives_the_members_the_groups_colour_undoably(rig):
    canvas, _view, src, dbl, _sink, _i, _o = rig
    commands = canvas._context_menu_provider
    src.set_header_color_by_index(2)
    dbl.set_header_color_by_index(4)
    dbl.setSelected(True)                                 # selection order is not
    src.setSelected(True)                                 # what decides
    group = commands.cmd_group_selected()
    _quiet(canvas)
    assert group.get_header_color_index() == 2
    assert dbl.get_header_color_index() == 2 and src.get_header_color_index() == 2

    assert canvas.undo_manager.undo()                     # one step, colours too
    _quiet(canvas)
    assert groups_on(canvas) == []
    assert dbl.get_header_color_index() == 4 and src.get_header_color_index() == 2

    assert canvas.undo_manager.redo()
    _quiet(canvas)
    assert groups_on(canvas)[0].get_header_color_index() == 2
    assert dbl.get_header_color_index() == 2


def test_recolouring_the_group_recolours_its_members(rig):
    canvas, _view, src, dbl, _sink, _i, _o = rig
    commands = canvas._context_menu_provider
    src.setSelected(True)
    dbl.setSelected(True)
    group = commands.cmd_group_selected()
    _quiet(canvas)
    old = group.get_header_color_index()

    commands._on_change_header_color_by_index([group], 5)
    _quiet(canvas)
    assert [n.get_header_color_index() for n in (group, src, dbl)] == [5, 5, 5]
    assert group.current_spec().header_color_index == 5

    assert canvas.undo_manager.undo()
    _quiet(canvas)
    assert [n.get_header_color_index() for n in (group, src, dbl)] == [old, old, old]

    assert canvas.undo_manager.redo()
    _quiet(canvas)
    commands.cmd_ungroup(groups_on(canvas)[0])
    _quiet(canvas)
    assert src.get_header_color_index() == 5 and dbl.get_header_color_index() == 5


def test_body_splits_like_the_canvas(rig):
    canvas, _view, src, dbl, _sink, _i, _o = rig
    group = group_nodes(canvas, [src, dbl])
    tree = group.group_body.to_tree()
    assert tree.orientation == "h"
    assert tree.members() == [src.unique_id, dbl.unique_id]


def test_what_cannot_be_grouped_is_refused(rig):
    canvas, _view, src, dbl, sink, _i, _o = rig
    with pytest.raises(GroupSpecError):
        group_nodes(canvas, [src])
    group = group_nodes(canvas, [src, dbl])
    with pytest.raises(GroupSpecError):
        group_nodes(canvas, [src, sink])                     # already grouped
    with pytest.raises(GroupSpecError):
        group_nodes(canvas, [group, sink])                   # a group itself


# ── Ungrouping ──────────────────────────────────────────────────────

def test_ungroup_restores_everything(rig):
    canvas, _view, src, dbl, _sink, inner, outer = rig
    src_proxy, dbl_proxy = _proxy_of(src), _proxy_of(dbl)
    src_pos, dbl_pos = src.pos(), dbl.pos()
    group = group_nodes(canvas, [src, dbl])
    pump(50)
    # Edited while grouped: the value is the widget's, so it stays.
    src.spin.setValue(42)
    dbl.edit.setText("changed")

    spec = ungroup(canvas, group)
    pump(50)

    assert spec.uuid == group.unique_id and groups_on(canvas) == []
    # Removed from the canvas and deleted (Canvas.remove_node); the
    # members and their widgets live on.
    assert not shiboken6.isValid(group)
    assert src.isVisible() and dbl.isVisible()
    assert src._group is None and dbl._group is None
    assert src.pos() == src_pos and dbl.pos() == dbl_pos
    assert _proxy_of(src) is src_proxy and _proxy_of(dbl) is dbl_proxy
    assert src.widget_host._widget.layout().indexOf(src._widget_core) == 0
    assert src._widget_core.isVisible()
    assert inner.isVisible() and outer.isVisible()
    assert src.spin.value() == 42 and dbl.edit.text() == "changed"


def test_moving_the_group_takes_the_members_along(rig):
    canvas, _view, src, dbl, _sink, _i, _o = rig
    group = group_nodes(canvas, [src, dbl])
    group.setPos(100, 50)
    # Hidden members follow, so their saved position is right too.
    assert src.pos() == QPointF(100, 50)
    assert dbl.pos() == QPointF(400, 70)
    ungroup(canvas, group)
    assert src.pos() == QPointF(100, 50)
    assert dbl.pos() == QPointF(400, 70)


def test_regrouping_from_a_spec_restores_the_layout(rig):
    canvas, _view, src, dbl, _sink, _i, _o = rig
    group = group_nodes(canvas, [src, dbl])
    group.setPos(40, 40)
    spec = ungroup(canvas, group)
    again = group_nodes(canvas, [src, dbl], spec)
    assert again.unique_id == spec.uuid
    assert again.pos() == QPointF(40, 40)
    assert again.group_body.to_tree().members() == spec.layout.members()
    assert _proxy_of(src) is again.widget_host._proxy


# ── Evaluation ──────────────────────────────────────────────────────

def test_evaluation_is_unchanged_while_grouped(rig):
    canvas, _view, src, dbl, sink, _i, _o = rig
    assert dbl.request_data("out") == 6
    group_nodes(canvas, [src, dbl])
    pump(50)
    assert dbl.request_data("out") == 6
    src.spin.setValue(10)
    src.set_dirty("test")
    pump(100)
    assert dbl.request_data("out") == 20


# ── Undo ────────────────────────────────────────────────────────────

def test_group_and_ungroup_undo_and_redo(rig):
    canvas, _view, src, dbl, _sink, inner, _o = rig
    commands = canvas._context_menu_provider
    manager = canvas.undo_manager
    src.setSelected(True)
    dbl.setSelected(True)

    group = commands.cmd_group_selected()
    _quiet(canvas)
    assert isinstance(manager._undo_stack[-1], GroupNodesCommand)
    uuid = group.unique_id

    assert manager.undo()
    _quiet(canvas)
    assert find_group(canvas, uuid) is None
    assert src.isVisible() and inner.isVisible()

    assert manager.redo()
    _quiet(canvas)
    group = find_group(canvas, uuid)
    assert group is not None and not src.isVisible() and not inner.isVisible()
    assert _proxy_of(src) is group.widget_host._proxy

    commands.cmd_ungroup(group)
    _quiet(canvas)
    assert isinstance(manager._undo_stack[-1], UngroupCommand)
    assert find_group(canvas, uuid) is None

    assert manager.undo()
    _quiet(canvas)
    group = find_group(canvas, uuid)
    assert group is not None and _proxy_of(dbl) is group.widget_host._proxy

    assert manager.redo()
    _quiet(canvas)
    assert find_group(canvas, uuid) is None and dbl.isVisible()


def test_deleting_a_group_deletes_its_members(rig):
    canvas, _view, src, dbl, sink, _i, _o = rig
    group = group_nodes(canvas, [src, dbl])
    canvas._context_menu_provider.cmd_delete(group)
    _quiet(canvas)
    nodes = canvas._node_manager.nodes
    assert group not in nodes and src not in nodes and dbl not in nodes
    assert sink in nodes


def test_undoing_a_group_delete_brings_back_the_group(rig, monkeypatch):
    canvas, _view, src, dbl, _sink, _i, _o = rig
    commands = canvas._context_menu_provider
    monkeypatch.setattr(commands, "_get_registry_map",
                        lambda: {"_Source": _Source, "_Double": _Double, "_Sink": _Sink})
    src.spin.setValue(7)
    group = group_nodes(canvas, [src, dbl])
    group.setPos(60, 60)
    uuid, src_id = group.unique_id, src.unique_id
    commands.cmd_delete(group)
    _quiet(canvas)

    assert canvas.undo_manager.undo()
    _quiet(canvas)
    group = find_group(canvas, uuid)
    assert group is not None and group.pos() == QPointF(60, 60)
    # The restored member is a new instance, grouped, with its value.
    member = group.members[src_id]
    assert member is not src and not member.isVisible()
    assert member.spin.value() == 7
    assert member._widget_core.get_proxy() is group.widget_host._proxy


# Duplicating a group: tests/test_group_persistence.py (phase 6).


# ── The menu ────────────────────────────────────────────────────────

def _menu_texts(canvas, item):
    from PySide6.QtWidgets import QMenu
    menu = QMenu()
    canvas._context_menu_provider._build_node_actions(menu, item)
    return [a.text() for a in menu.actions()]


def test_menu_offers_group_and_ungroup(rig):
    canvas, _view, src, dbl, _sink, _i, _o = rig
    assert "Group 2 Nodes" not in _menu_texts(canvas, src)   # single node
    src.setSelected(True)
    dbl.setSelected(True)
    assert "Group 2 Nodes" in _menu_texts(canvas, src)
    group = canvas._context_menu_provider.cmd_group_selected()
    texts = _menu_texts(canvas, group)
    assert "Ungroup" in texts and "Mirror to Panel" in texts   # phase 7


# ── Interaction ─────────────────────────────────────────────────────

def test_member_widgets_keep_their_interaction_inside_the_group(rig):
    canvas, _view, src, dbl, _sink, _i, _o = rig
    group = group_nodes(canvas, [src, dbl])
    pump(100)
    proxy = group.widget_host._proxy
    root = proxy.widget()
    centre = dbl.edit.rect().center()
    scene_pos = proxy.mapToScene(QPointF(dbl.edit.mapTo(root, centre)))

    core = group._widget_core
    assert core.is_interactive_at(scene_pos)
    binding = core.get_binding_at(scene_pos)
    assert binding is not None and binding.widget is dbl.edit
    # The canvas sees an interactive widget click on the group, so a
    # press there goes to the widget instead of dragging the group.
    from weave.canvas.states.utils import ItemResolver
    assert ItemResolver.resolve_node_at(canvas, scene_pos) is group   # not the hidden member
    state = canvas._current_state
    assert state._is_interactive_widget_click(scene_pos)


def test_a_drag_in_a_member_editor_does_not_move_the_group(rig):
    from interaction_harness import drag
    canvas, _view, src, dbl, _sink, _i, _o = rig
    group = group_nodes(canvas, [src, dbl])
    pump(100)
    proxy = group.widget_host._proxy
    centre = dbl.edit.rect().center()
    start = proxy.mapToScene(QPointF(dbl.edit.mapTo(proxy.widget(), centre)))
    before = group.pos()
    drag(canvas, start, start + QPointF(40, 30))
    assert group.pos() == before
    # Outside the widgets, on the header, the group drags as a node.
    header = group.mapToScene(QPointF(group._width / 2, 8))
    drag(canvas, header, header + QPointF(40, 30))
    assert group.pos() != before


def test_member_content_changes_refit_the_group(rig):
    canvas, _view, src, dbl, _sink, _i, _o = rig
    group = group_nodes(canvas, [src, dbl])
    pump(50)
    height = group._total_height
    extra = QLineEdit("more")
    dbl._widget_core.layout().addRow("More:", extra)
    for _ in range(5):
        extra2 = QLineEdit("x")
        dbl._widget_core.layout().addRow("x:", extra2)
    pump(100)
    assert group._total_height > height


def test_headless_canvas_groups_too():
    canvas = Canvas()
    a, b = _Source(), _Double()
    canvas.add_node(a, (0, 0))
    canvas.add_node(b, (0, 200))
    group = group_nodes(canvas, [a, b])
    assert group.group_body.to_tree().orientation == "v"
    ungroup(canvas, group)
    assert a.isVisible() and b.isVisible()
