# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Groups across saves, reloads and copies (docs/NODE_GROUPS_PLAN.md
phase 6).

A saved group is its spec, in the file's ``"groups"`` list; the members
are saved as ordinary nodes.  Loading groups whatever members came back,
so a file without groups, a ghost member or a missing one all load.  Hot
reload and rehydration rebuild members under a group, and duplicating a
group duplicates its members, grouped the same way.
"""

from __future__ import annotations

import json

import pytest

pytest.importorskip("PySide6.QtWidgets", reason="Qt required")

from interaction_harness import make_canvas_and_view, pump  # noqa: E402
from test_group_ops import _Double, _quiet, _Sink, _Source  # noqa: E402
from test_hot_reload import SUITE_V2, suite  # noqa: E402,F401 -- suite is a fixture

from weave.canvas.serializer import GraphSerializer  # noqa: E402
from weave.engine import suite_loader  # noqa: E402
from weave.group.edit import _normal  # noqa: E402
from weave.group.model import SPEC_VERSION  # noqa: E402
from weave.group.ops import find_group, group_nodes, groups_on, ungroup  # noqa: E402
from weave.node.port_utils import ConnectionFactory  # noqa: E402
from weave.registry.core import NodeRegistry  # noqa: E402

REGISTRY = {cls.__name__: cls for cls in (_Source, _Double, _Sink)}


def _views():
    made = []

    def make():
        canvas, view = make_canvas_and_view()
        # Undo rebuilds nodes from the app's registry; the fixtures aren't in it.
        canvas._context_menu_provider._get_registry_map = lambda: dict(REGISTRY)
        made.append((canvas, view))
        return canvas
    yield make
    for canvas, view in made:
        canvas.undo_manager.clear()
        view.close()


@pytest.fixture
def new_canvas():
    yield from _views()


@pytest.fixture
def rig(new_canvas):
    """Source → Double → Sink, plus a second Source; the two Sources and
    the Double grouped."""
    canvas = new_canvas()
    src, dbl, sink, extra = _Source(), _Double(), _Sink(), _Source()
    canvas.add_node(src, (0, 0))
    canvas.add_node(dbl, (300, 20))
    canvas.add_node(extra, (0, 250))
    canvas.add_node(sink, (800, 0))
    ConnectionFactory.create(canvas, src.outputs[0], dbl.inputs[0])
    ConnectionFactory.create(canvas, dbl.outputs[0], sink.inputs[0])
    src.spin.setValue(5)
    pump(50)
    group = group_nodes(canvas, [src, dbl, extra])
    pump(50)
    _quiet(canvas)
    canvas.undo_manager.clear()
    return canvas, group, src, dbl, sink, extra


def _save(canvas) -> dict:
    return json.loads(GraphSerializer(REGISTRY).serialize(canvas))


def _load(canvas, data: dict, registry=None):
    serializer = GraphSerializer(registry or REGISTRY)
    report = serializer.deserialize(json.dumps(data), canvas)
    pump(100)
    _quiet(canvas)
    return report


def _node(canvas, uid):
    from weave.canvas.undo_commands import build_node_index
    return build_node_index(canvas)[uid]


# ── Save and load ───────────────────────────────────────────────────

def test_a_saved_group_loads_as_it_was(rig, new_canvas):
    canvas, group, src, dbl, _sink, extra = rig
    # Edit everything the spec holds, the way the dialog would.
    spec = ungroup(canvas, group)
    spec.captions = False
    spec.title = "My group"
    spec.ports[0].label = "Renamed"
    # Hidden: a port wired to nothing (one wired outside can't be).
    next(e for e in spec.ports if e.member == extra.unique_id).visible = False
    spec.pos = (40.0, -30.0)
    group = group_nodes(canvas, [src, dbl, extra], spec)
    pump(50)
    saved = group.current_spec()

    data = _save(canvas)
    assert data["meta"]["version"] == GraphSerializer.FORMAT_VERSION == "4.3"
    assert [g["uuid"] for g in data["groups"]] == [saved.uuid]
    assert saved.uuid not in {n["id"] for n in data["nodes"]}, "the group is no node record"

    target = new_canvas()
    report = _load(target, data)
    assert report.is_clean
    [loaded] = groups_on(target)
    assert _normal(loaded.current_spec()) == _normal(saved)
    assert loaded.header.full_title() == "My group"
    for uid, member in loaded.members.items():
        assert not member.isVisible()
        assert (member.pos().x(), member.pos().y()) == loaded.member_pos(uid)
    # The members' own values came through, in their panes.
    assert loaded.members[src.unique_id].spin.value() == 5
    assert loaded.members[src.unique_id].spin.parent() is not None


def _shares(splitter) -> list:
    sizes = splitter.sizes()
    return [s / sum(sizes) for s in sizes]


def test_dragged_splitter_sizes_load_as_they_were(rig, new_canvas):
    canvas, group, *_ = rig
    root = group.group_body.root
    total = sum(root.sizes())
    root.setSizes([int(total * 0.7)] + [int(total * 0.3 / (root.count() - 1))]
                  * (root.count() - 1))
    pump(30)
    before = _shares(root)
    assert before[0] == pytest.approx(0.7, abs=0.05)

    target = new_canvas()
    _load(target, _save(canvas))
    [loaded] = groups_on(target)
    pump(30)
    assert loaded.group_body.to_tree().orientation == group.group_body.to_tree().orientation
    assert _shares(loaded.group_body.root) == pytest.approx(before, abs=0.03)


def test_a_minimized_group_loads_minimized(rig, new_canvas):
    canvas, group, *_ = rig
    group.toggle_minimize()
    pump(30)
    target = new_canvas()
    _load(target, _save(canvas))
    [loaded] = groups_on(target)
    assert loaded.is_minimized


def test_a_resave_writes_the_same_groups(rig, new_canvas):
    canvas, *_ = rig
    first = _save(canvas)
    target = new_canvas()
    _load(target, first)
    again = _save(target)
    assert again["groups"] == first["groups"]
    assert len(again["nodes"]) == len(first["nodes"])


def test_a_file_without_groups_loads_its_nodes_ungrouped(rig, new_canvas):
    canvas, group, src, dbl, _sink, extra = rig
    places = {uid: group.member_pos(uid) for uid in group.members}
    data = _save(canvas)
    data["meta"]["version"] = "4.0"
    del data["groups"]

    target = new_canvas()
    report = _load(target, data)
    assert report.is_clean
    assert groups_on(target) == []
    for uid, place in places.items():
        node = _node(target, uid)
        assert node.isVisible() and getattr(node, "_group", None) is None
        assert (node.pos().x(), node.pos().y()) == place


def test_a_grouped_file_computes_the_same(rig, new_canvas):
    canvas, group, src, dbl, _sink, _extra = rig
    assert dbl.request_data("out") == 10
    data = _save(canvas)

    target = new_canvas()
    _load(target, data)
    assert groups_on(target)
    loaded = _node(target, dbl.unique_id)
    assert loaded.request_data("out") == 10

    # And without its groups, the same.
    del data["groups"]
    plain = new_canvas()
    _load(plain, data)
    assert _node(plain, dbl.unique_id).request_data("out") == 10


def test_a_missing_member_is_left_out(rig, new_canvas):
    canvas, group, src, dbl, _sink, extra = rig
    data = _save(canvas)
    data["nodes"] = [n for n in data["nodes"] if n["id"] != extra.unique_id]

    target = new_canvas()
    report = _load(target, data)
    [loaded] = groups_on(target)
    assert set(loaded.members) == {src.unique_id, dbl.unique_id}
    assert extra.unique_id not in loaded.spec.layout.members()
    assert all(e.member != extra.unique_id for e in loaded.spec.ports)
    assert any("without 1 missing member" in n for n in report.group_notes)


def test_a_group_left_with_one_member_is_not_restored(rig, new_canvas):
    canvas, group, src, dbl, _sink, extra = rig
    data = _save(canvas)
    gone = {dbl.unique_id, extra.unique_id}
    data["nodes"] = [n for n in data["nodes"] if n["id"] not in gone]

    target = new_canvas()
    report = _load(target, data)
    assert groups_on(target) == []
    assert _node(target, src.unique_id).isVisible()
    assert any("not restored" in n for n in report.group_notes)
    assert not report.is_clean


def test_a_group_from_a_newer_version_leaves_its_members_ungrouped(rig, new_canvas):
    canvas, *_ = rig
    data = _save(canvas)
    data["groups"][0]["version"] = SPEC_VERSION + 1

    target = new_canvas()
    report = _load(target, data)
    assert groups_on(target) == []
    assert len(report.group_notes) == 1
    assert all(_node(target, n["id"]).isVisible() for n in data["nodes"])


# ── Ghost members ───────────────────────────────────────────────────

def test_a_ghost_member_keeps_its_place_and_comes_back(rig, new_canvas):
    from weave.canvas.rehydrate import rehydrate_placeholders

    canvas, group, src, dbl, _sink, _extra = rig
    data = _save(canvas)
    without_double = {k: v for k, v in REGISTRY.items() if v is not _Double}

    target = new_canvas()
    _load(target, data, without_double)
    [loaded] = groups_on(target)
    ghost = loaded.members[dbl.unique_id]
    assert getattr(ghost, "is_ghost", False)
    assert loaded.group_body.pane(dbl.unique_id) is not None

    # Saved again, the group and the ghost's record are unchanged.
    resaved = json.loads(GraphSerializer(without_double).serialize(target))
    assert resaved["groups"] == data["groups"]
    as_ghost = loaded.current_spec()

    # The class arrives: the ghost is rebuilt inside its group.
    report = rehydrate_placeholders(target, REGISTRY, GraphSerializer(REGISTRY))
    pump(100)
    _quiet(target)
    assert report.revived == ["_Double"]
    [regrouped] = groups_on(target)
    assert _normal(regrouped.current_spec()) == _normal(as_ghost)
    real = regrouped.members[dbl.unique_id]
    assert isinstance(real, _Double) and not real.isVisible()
    assert real.request_data("out") == 10


# ── Hot reload ──────────────────────────────────────────────────────

def test_hot_reloading_a_members_suite_keeps_the_group(suite, new_canvas):  # noqa: F811
    from weave.canvas.hot_reload import reload_suite_into_session

    registry = NodeRegistry()
    suite_loader.load_suite(suite.name, registry)
    cls = registry.get_node_class("ReloadableNode")
    canvas = new_canvas()
    up, down = cls(), cls()
    canvas.add_node(up, (0.0, 0.0))
    canvas.add_node(down, (320.0, 0.0))
    ConnectionFactory.create(canvas, up.outputs[0], down.inputs[0],
                             validate=False, trigger_compute=False)
    up._widget_core.apply_port_value("count", 42)
    group = group_nodes(canvas, [up, down])
    pump(50)
    _quiet(canvas)
    before = group.current_spec()
    canvas.undo_manager.clear()

    suite.write(SUITE_V2)
    report = reload_suite_into_session(suite.name, canvas, registry,
                                       undo_manager=canvas.undo_manager)
    pump(50)
    assert report.ok and report.committed and report.swapped == 2

    group = find_group(canvas, before.uuid)
    assert group is not None
    new_up = group.members[up.unique_id]
    assert type(new_up).REVISION == 2 and new_up is not up
    assert not new_up.isVisible()
    assert new_up._widget_core.get_port_value("count") == 42
    # The internal wire is back and hidden; the new port shows on the group.
    [trace] = new_up.outputs[0].connected_traces
    assert not trace.isVisible()
    exposed = {(e.member, e.port) for e in group.spec.ports}
    assert (up.unique_id, "extra") in exposed
    assert (group.pos().x(), group.pos().y()) == before.pos

    # Undo puts the old code back, still grouped.
    canvas.undo_manager.undo()
    pump(50)
    group = find_group(canvas, before.uuid)
    assert group is not None
    assert type(group.members[up.unique_id]).REVISION == 1
    # As it was, but for its height: it grew for the new port and, like
    # any resized node, keeps it.
    after = _normal(group.current_spec())
    assert after.pop("size")[1] >= before.size[1]
    expected = _normal(before)
    del expected["size"]
    assert after == expected


# ── Duplicate and delete ────────────────────────────────────────────

def test_duplicating_a_group_copies_its_members_grouped(rig):
    canvas, group, src, dbl, sink, extra = rig
    commands = canvas._context_menu_provider
    manager = canvas.undo_manager
    original = group.current_spec()

    commands.cmd_duplicate(group)
    pump(50)
    _quiet(canvas)

    groups = groups_on(canvas)
    assert len(groups) == 2
    [copy] = [g for g in groups if g.unique_id != original.uuid]
    assert set(copy.members).isdisjoint(original.members)
    assert len(copy.members) == 3
    assert copy.isSelected() and not group.isSelected()
    spec = copy.current_spec()
    assert spec.pos != original.pos
    assert [p.port for p in spec.ports] == [p.port for p in original.ports]
    assert spec.layout.members() == spec.members
    # The copy computes on its own: its Source → Double wire was copied.
    copy_src = next(m for m in copy.members.values()
                    if isinstance(m, _Source) and m.outputs[0].connected_traces)
    copy_dbl = next(m for m in copy.members.values() if isinstance(m, _Double))
    assert copy_dbl.inputs[0].connected_traces[0].source.node is copy_src
    assert copy_src.spin.value() == 5
    assert not copy_dbl.outputs[0].connected_traces, "no wire out of the copy set"

    # One undo step removes the copy entirely.
    assert manager.undo()
    pump(50)
    _quiet(canvas)
    assert [g.unique_id for g in groups_on(canvas)] == [original.uuid]
    for uid in copy.spec.members:
        assert uid not in {getattr(n, "unique_id", None) for n in canvas._node_manager.nodes}

    assert manager.redo()
    pump(50)
    _quiet(canvas)
    assert len(groups_on(canvas)) == 2


def test_duplicating_a_group_with_other_nodes(rig):
    canvas, group, src, dbl, sink, extra = rig
    group.setSelected(True)
    sink.setSelected(True)
    count = len(canvas._node_manager.nodes)
    canvas._context_menu_provider.cmd_duplicate_selected()
    pump(50)
    _quiet(canvas)
    # Three members, the sink and a group node more.
    assert len(canvas._node_manager.nodes) == count + 5
    assert len(groups_on(canvas)) == 2


def test_deleting_a_group_deletes_its_members_and_undo_restores_it(rig):
    canvas, group, src, dbl, sink, extra = rig
    uuid = group.unique_id
    members = set(group.members)
    canvas._context_menu_provider.cmd_delete(group)
    pump(50)
    _quiet(canvas)
    left = {getattr(n, "unique_id", None) for n in canvas._node_manager.nodes}
    assert groups_on(canvas) == [] and not (members & left)

    assert canvas.undo_manager.undo()
    pump(50)
    _quiet(canvas)
    restored = find_group(canvas, uuid)
    assert restored is not None and set(restored.members) == members
