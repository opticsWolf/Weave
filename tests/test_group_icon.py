# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

The group's header icon (its own, or a member's chosen in the dialog)
and the captions' look: the node header's unselected title style.
"""

from __future__ import annotations

import json

import pytest

pytest.importorskip("PySide6.QtWidgets", reason="Qt required")

from interaction_harness import pump  # noqa: E402
from PySide6.QtGui import QFont  # noqa: E402
from test_group_dialog import Rig  # noqa: E402
from test_group_model import _built, _problems, _spec  # noqa: E402
from test_group_ops import rig as ops_rig  # noqa: E402,F401
from test_group_ops import _quiet  # noqa: E402

from weave.group.model import GroupSpec, rename_spec, restrict_spec  # noqa: E402
from weave.group.node import GroupNode  # noqa: E402
from weave.group.ops import group_nodes  # noqa: E402
from weave.group.panel import GroupPanel  # noqa: E402
from weave.node.icons import get_node_icon_provider, icon_class_of  # noqa: E402
from weave.panel.core import NodePanel  # noqa: E402


@pytest.fixture
def rig():
    r = Rig()
    yield r
    r.manager.clear()
    r.view.close()


# ── The spec ────────────────────────────────────────────────────────

def test_a_new_spec_shows_the_group_icon_and_round_trips_a_choice():
    spec = _built()
    assert spec.icon is None
    spec.icon = "b"
    assert GroupSpec.from_dict(json.loads(json.dumps(spec.to_dict()))) == spec
    data = spec.to_dict()
    del data["icon"]
    assert GroupSpec.from_dict(data).icon is None


def test_the_icon_must_be_a_members():
    assert "icon" in _problems(_spec(icon="nobody"))


def test_restricting_or_renaming_follows_the_icons_member():
    spec = _built()
    spec.icon = "b"
    assert restrict_spec(spec, ["a", "b"]).icon == "b"
    assert restrict_spec(spec, ["a"]).icon is None
    assert rename_spec(spec, {"a": "x", "b": "y"}).icon == "y"


# ── The header ──────────────────────────────────────────────────────

def test_a_new_group_has_the_group_icon(ops_rig):  # noqa: F811
    canvas, _view, src, dbl, _sink, _inner, _outer = ops_rig
    group = group_nodes(canvas, [src, dbl])
    pump(30)
    assert GroupNode.node_icon == "stack-2"
    assert group.icon_class() is GroupNode is icon_class_of(group)
    assert get_node_icon_provider().for_header_pixmap(GroupNode, "#000000", 16, 1.5) is not None
    assert group.header._icon_reserved() > 0
    assert icon_class_of(src) is type(src)


def test_a_dynamic_panel_shows_the_groups_icon(ops_rig):  # noqa: F811
    canvas, _view, src, dbl, _sink, _inner, _outer = ops_rig
    group = group_nodes(canvas, [src, dbl])
    pump(30)
    panel = NodePanel()
    panel.bind_node(group, static=False)
    assert panel._header._current_node_cls is GroupNode
    panel.unbind()
    panel.deleteLater()


# ── The dialog ──────────────────────────────────────────────────────

def test_the_dialog_offers_the_group_icon_then_each_members(rig):
    dialog = rig.dialog()
    assert dialog.icon_choices() == [None] + dialog.kept()
    assert dialog.icon_combo.currentIndex() == 0
    assert dialog.icon_combo.itemText(0) == "Group"
    assert not dialog.icon_combo.itemIcon(0).isNull()


def test_choosing_a_members_icon_applies_and_undoes(rig):
    dialog = rig.dialog()
    dialog.icon_combo.setCurrentIndex(dialog.icon_choices().index(rig.viewer.unique_id))
    assert dialog.edit().spec.icon == rig.viewer.unique_id
    rig.apply(dialog)
    assert rig.live().spec.icon == rig.viewer.unique_id
    assert rig.live().icon_class() is type(rig.viewer)
    assert rig.live().current_spec().icon == rig.viewer.unique_id
    rig.undo()
    assert rig.live().spec.icon is None
    assert rig.live().icon_class() is GroupNode
    rig.redo()
    assert rig.live().icon_class() is type(rig.viewer)
    again = rig.dialog()
    assert again.icon_combo.currentData() == rig.viewer.unique_id


def test_removing_the_icons_member_falls_back_to_the_group_icon(rig):
    dialog = rig.dialog()
    dialog.set_icon(rig.counter.unique_id)
    dialog.remove_member(rig.counter.unique_id)
    assert rig.counter.unique_id not in dialog.icon_choices()
    assert dialog.icon_combo.currentIndex() == 0
    assert dialog.edit().spec.icon is None


# ── Captions ────────────────────────────────────────────────────────

def _header_font(node) -> QFont:
    cfg = node._config
    font = QFont(cfg['font_family'], cfg['font_size'])
    font.setWeight(cfg['font_weight'])
    font.setItalic(cfg['font_italic'])
    return font


def test_captions_use_the_headers_unselected_title_style(ops_rig):  # noqa: F811
    canvas, _view, src, dbl, _sink, _inner, _outer = ops_rig
    group = group_nodes(canvas, [src, dbl])
    pump(30)
    group.setSelected(True)
    pump(10)
    expected = _header_font(group)
    for uid in (src.unique_id, dbl.unique_id):
        caption = group.group_body.pane(uid).caption
        assert caption.title.font() == expected
        assert caption.title.font().bold() == expected.bold()
    panel = GroupPanel(group)
    assert all(c.title.font() == expected for c in panel.captions.values())
    panel.release()
    panel.deleteLater()
    _quiet(canvas)
