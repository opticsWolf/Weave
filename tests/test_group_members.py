# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

What a group takes from its live members: each caption's icon (as the
member's header draws it), the spare height for a member that stretches,
and the member's ports when it adds or removes some while grouped.
"""

from __future__ import annotations

import pytest

pytest.importorskip("PySide6.QtWidgets", reason="Qt required")

from interaction_harness import pump  # noqa: E402
from PySide6.QtWidgets import QFormLayout, QLabel, QTableWidget, QWidget  # noqa: E402
from test_group_ops import _Double, _quiet, _Sink, _Source, rig  # noqa: E402,F401
from test_group_ports import _toggle_minimize  # noqa: E402

from weave.group.body import MemberPane  # noqa: E402
from weave.group.ops import group_nodes, ungroup  # noqa: E402
from weave.node.base import BaseControlNode  # noqa: E402
from weave.node.icons import get_node_icon_provider  # noqa: E402
from weave.widgetcore import WidgetCore  # noqa: E402


class _Table(BaseControlNode):  # noqa: WV101 -- a test fixture, not a library node
    def __init__(self):
        super().__init__("Table")
        self.add_input("in", datatype="any")
        form = QFormLayout()
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)
        self.table = QTableWidget(4, 2)
        form.addRow(self.table)
        self.set_content_widget(self._widget_core)

    def compute(self, inputs):
        return {}


@pytest.fixture
def grouped(rig):  # noqa: F811 -- the shared rig fixture
    canvas, view, src, dbl, sink, _inner, _outer = rig
    group = group_nodes(canvas, [src, dbl])
    pump(50)
    return canvas, view, group, src, dbl, sink


def _aliased(group):
    return {(a._stands_for.node.unique_id, a._stands_for.name, a._stands_for.is_output)
            for a in group.alias_ports()}


# ── Caption icons ───────────────────────────────────────────────────

def test_a_caption_shows_the_providers_header_icon(grouped):
    _canvas, _view, group, src, _dbl, _sink = grouped
    caption = group.group_body.pane(src.unique_id).caption
    assert caption.icon.has_icon() and caption.icon.isVisible()
    # The provider's own header pixmap, in the title's colour: the same
    # (cached) pixmap at the provider's resolution, no other path.
    title = caption.title
    color = title.palette().color(title.foregroundRole()).name()
    icon = caption.icon
    expected = get_node_icon_provider().for_header_pixmap(
        type(src), color, icon._size, icon._stroke)
    assert icon.pixmap().cacheKey() == expected.cacheKey()
    assert icon.width() == icon.height() == icon._size >= 10


def test_a_class_without_an_icon_shows_none(grouped):
    _canvas, _view, group, src, _dbl, _sink = grouped
    caption = group.group_body.pane(src.unique_id).caption
    caption.set_icon(None, 16, 1.5)
    assert not caption.icon.has_icon() and caption.icon.isHidden()


# ── Stretching members ──────────────────────────────────────────────

def test_a_stretching_member_takes_the_spare_height(rig):  # noqa: F811
    canvas, _view, src, _dbl, _sink, _inner, _outer = rig
    table = _Table()
    canvas.add_node(table, (0, 300))
    pump(50)
    group = group_nodes(canvas, [src, table])
    pump(50)
    pane = group.group_body.pane(table.unique_id)
    layout = pane.layout()
    index = layout.indexOf(table._widget_core)
    assert layout.stretch(index) == 1
    assert all(layout.itemAt(i).spacerItem() is None for i in range(layout.count()))
    # A plain member keeps its widgets at the top, over a stretch.
    plain = group.group_body.pane(src.unique_id).layout()
    assert plain.itemAt(plain.count() - 1).spacerItem() is not None


def test_a_table_in_a_form_fills_its_pane():
    core = QWidget()                        # a widget core: a form, no policy of its own
    form = QFormLayout(core)
    form.addRow("Rows:", QLabel("4"))
    table = QTableWidget(4, 2)
    form.addRow(table)
    pane = MemberPane("m", "Member")
    pane.adopt([core])
    pane.resize(200, 600)
    pane.show()
    pump(10)
    assert table.geometry().bottom() > 450


# ── Members whose ports change ──────────────────────────────────────

def test_a_port_a_member_adds_shows_on_the_group(grouped):
    _canvas, _view, group, _src, dbl, _sink = grouped
    count = len(group.outputs)
    dbl.add_output("extra", datatype="any")
    pump(20)
    assert (dbl.unique_id, "extra", True) in _aliased(group)
    assert len(group.outputs) == count + 1
    assert group.outputs[-1]._stands_for is dbl.find_port("extra", is_output=True)
    assert dbl.find_port("extra", is_output=True)._alias is group.outputs[-1]
    assert any(e.port == "extra" for e in group.current_spec().ports)


def test_existing_entries_keep_their_label_and_place(grouped):
    _canvas, _view, group, _src, dbl, _sink = grouped
    first = group.outputs[0]
    group.entry_of(first).label = "Result"
    group.sync_ports()                      # nothing new: nothing rebuilt
    assert group.outputs[0] is first
    dbl.add_input("more", datatype="any")
    pump(20)
    assert group.entry_of(group.outputs[0]).label == "Result"
    assert group.inputs[-1]._stands_for is dbl.find_port("more", is_output=False)


def test_a_port_a_member_removes_leaves_the_group(grouped):
    _canvas, _view, group, _src, dbl, _sink = grouped
    dbl.add_output("extra", datatype="any")
    pump(20)
    dbl.remove_port("extra", is_output=True)
    pump(20)
    assert (dbl.unique_id, "extra", True) not in _aliased(group)
    assert not any(e.port == "extra" for e in group.spec.ports)
    assert all(a._stands_for.node is not None for a in group.alias_ports())


def test_a_burst_of_changes_syncs_once(grouped):
    _canvas, _view, group, _src, dbl, _sink = grouped
    calls = []
    original = group.sync_ports
    group.sync_ports = lambda: calls.append(1) or original()
    for i in range(4):
        dbl.add_output(f"o{i}", datatype="any")
    pump(20)
    assert calls == [1]
    assert {f"o{i}" for i in range(4)} <= {p for _m, p, _o in _aliased(group)}


def test_a_minimized_group_keeps_new_ports_hidden(grouped):
    _canvas, _view, group, _src, dbl, _sink = grouped
    _toggle_minimize(group)
    dbl.add_output("extra", datatype="any")
    pump(20)
    assert not group.outputs[-1].isVisible()
    _toggle_minimize(group)
    assert group.outputs[-1].isVisible()


def test_ungrouping_after_a_port_change_restores_the_member(grouped):
    canvas, _view, group, _src, dbl, _sink = grouped
    dbl.add_output("extra", datatype="any")
    pump(20)
    ungroup(canvas, group)
    _quiet(canvas)
    port = dbl.find_port("extra", is_output=True)
    assert port is not None and port._alias is None
    dbl.add_output("late", datatype="any")  # the gone group must not react
    pump(20)
