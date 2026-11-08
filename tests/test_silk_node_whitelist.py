# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Silk's graph-authoring whitelist: a tree in Browse Nodes' levels.

The ToolBox's "Allowed node classes" dialog lists node classes the way the
canvas's Browse Nodes menu does -- category, its direct nodes, then its
subcategories -- so a class is where the user already looks for it. A node
row is ticked or not; a level row is ticked, unticked or partly ticked and
ticks everything below it. The right-click menu selects all, none or the
inverse, over the whole tree or one level, and only over what the filter
shows. The value stays a plain list of class names (D71).
"""
from __future__ import annotations

import pytest

pytest.importorskip("PySide6.QtWidgets", reason="Qt required")

from PySide6.QtCore import Qt  # noqa: E402
from PySide6.QtWidgets import QApplication  # noqa: E402

CHECKED = Qt.CheckState.Checked
PARTIAL = Qt.CheckState.PartiallyChecked
UNCHECKED = Qt.CheckState.Unchecked


@pytest.fixture(scope="module")
def qapp():
    return QApplication.instance() or QApplication([])


@pytest.fixture
def probes(qapp):
    """Three probe classes in a category of their own: one placed
    directly in it, two in a subcategory."""
    from weave.registry import NODE_REGISTRY

    def probe(name, display, sub=None):
        return type(name, (), {"node_class": "ZZ Probe", "node_subclass": sub,
                               "node_name": display})

    classes = [probe("ProbeDirect", "Direct"),
               probe("ProbeTwo", "Bravo", "Kit"),
               probe("ProbeOne", "Alpha", "Kit")]
    for cls in classes:
        NODE_REGISTRY.register(cls)
    yield classes
    for cls in classes:
        NODE_REGISTRY.unregister(cls.__name__)


def _picker(value=()):
    from weave.plugins.silk.widgets.node_whitelist import NodeWhitelistWidget
    picker = NodeWhitelistWidget()
    picker.set_value(list(value))
    return picker


def _level(picker, path):
    from weave.plugins.silk.widgets.node_whitelist import _LEVEL_ROLE
    return next(i for i in picker._level_items() if i.data(0, _LEVEL_ROLE) == path)


def _shape(item):
    """A level as ``(text, [child shapes])``, a node as its class name."""
    name = item.data(0, Qt.ItemDataRole.UserRole)
    if name is not None:
        return name
    return (item.text(0), [_shape(item.child(i)) for i in range(item.childCount())])


def test_the_levels_are_the_browse_nodes_levels(probes):
    picker = _picker()
    assert _shape(_level(picker, "ZZ Probe")) == (
        "ZZ Probe", ["ProbeDirect", ("Kit", ["ProbeOne", "ProbeTwo"])]
    ), "direct nodes first, then subcategories; nodes by display name"
    top = [picker._tree.topLevelItem(i).text(0)
           for i in range(picker._tree.topLevelItemCount())]
    assert top == sorted(top), "categories in the menu's order"


def test_a_level_ticks_its_nodes_and_shows_partly_ticked(probes):
    picker = _picker()
    seen = []
    picker.value_changed.connect(seen.append)
    kit = _level(picker, "ZZ Probe/Kit")
    kit.setCheckState(0, CHECKED)                     # a click on the level
    assert picker.get_value() == ["ProbeOne", "ProbeTwo"]
    assert len(seen) == 1, "one tick of a level is one value change"
    category = _level(picker, "ZZ Probe")
    assert category.checkState(0) == PARTIAL, "two of its three nodes"
    assert category.text(1) == "2 / 3" and kit.text(1) == "2 / 2"

    category.setCheckState(0, CHECKED)                # from partly: the rest
    assert picker.get_value() == ["ProbeDirect", "ProbeOne", "ProbeTwo"]
    category.setCheckState(0, UNCHECKED)
    assert picker.get_value() == []
    assert kit.checkState(0) == UNCHECKED


def test_a_node_row_has_two_states_and_updates_its_levels(probes):
    picker = _picker()
    one = next(leaf for leaf in picker._leaves(_level(picker, "ZZ Probe/Kit"))
               if leaf.data(0, Qt.ItemDataRole.UserRole) == "ProbeOne")
    assert not one.flags() & Qt.ItemFlag.ItemIsUserTristate
    one.setCheckState(0, CHECKED)
    assert picker.get_value() == ["ProbeOne"]
    assert _level(picker, "ZZ Probe/Kit").checkState(0) == PARTIAL


def test_the_menu_selects_all_none_and_the_inverse(probes):
    picker = _picker(["ProbeOne"])
    menu = picker._create_menu()
    texts = [a.text() for a in menu.actions() if a.text()]
    assert texts[:3] == ["Select All", "Select None", "Invert Selection"]
    menu = picker._create_menu(_level(picker, "ZZ Probe/Kit"))
    assert "Invert in “Kit”" in [a.text() for a in menu.actions()]

    picker.invert_checked(_level(picker, "ZZ Probe/Kit"))
    assert picker.get_value() == ["ProbeTwo"], "only inside that level"
    picker.check_all()
    assert {"ProbeDirect", "ProbeOne", "ProbeTwo"} <= set(picker.get_value())
    assert set(picker.get_value()) == picker.registered_names(), (
        "Select All names every class shown, one by one -- not a wildcard")
    picker.check_none()
    assert picker.get_value() == []


def test_bulk_selection_acts_on_what_the_filter_shows(probes):
    picker = _picker()
    picker._filter.setText("alpha")
    assert _level(picker, "ZZ Probe").isHidden() is False
    picker.check_all()
    assert picker.get_value() == ["ProbeOne"]
    picker._filter.setText("")
    assert not any(leaf.isHidden() for leaf in picker._leaves())


def test_a_ticked_class_that_left_the_registry_is_listed_and_can_be_dropped(probes):
    from weave.plugins.silk.widgets.node_whitelist import MISSING_LEVEL
    picker = _picker(["ProbeOne", "GoneNode"])
    assert picker.missing() == ["GoneNode"]
    gone = _level(picker, "\0missing")
    assert gone.text(0) == MISSING_LEVEL and _shape(gone)[1] == ["GoneNode"]
    gone.child(0).setCheckState(0, UNCHECKED)
    assert picker.get_value() == ["ProbeOne"], "unticking it drops it"


def test_a_reload_keeps_ticks_and_open_levels(probes):
    picker = _picker(["ProbeTwo"])
    _level(picker, "ZZ Probe").setExpanded(True)
    _level(picker, "ZZ Probe/Kit").setExpanded(True)
    picker.reload()
    assert picker.get_value() == ["ProbeTwo"]
    assert _level(picker, "ZZ Probe/Kit").isExpanded()
