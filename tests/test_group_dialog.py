# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

The group's configuration dialog (docs/NODE_GROUPS_PLAN.md phase 5).

Each edit goes through the dialog's own controls, is applied with
``cmd_edit_group`` and undone and redone as one step.
"""

from __future__ import annotations

import pytest

pytest.importorskip("PySide6.QtWidgets", reason="Qt required")

from interaction_harness import make_canvas_and_view, pump  # noqa: E402
from PySide6.QtCore import Qt  # noqa: E402
from PySide6.QtWidgets import QFormLayout, QLabel  # noqa: E402
from test_group_ops import _Double, _menu_texts, _quiet, _Sink, _Source  # noqa: E402

from weave.group.dialog import EXPOSED, FROM_OUTSIDE, GroupConfigDialog  # noqa: E402
from weave.group.edit import REMOVED_GAP  # noqa: E402
from weave.group.model import PortRef  # noqa: E402
from weave.group.ops import find_group, group_nodes  # noqa: E402
from weave.node.base import BaseControlNode  # noqa: E402
from weave.node.port_utils import ConnectionFactory  # noqa: E402
from weave.widgetcore import WidgetCore  # noqa: E402


class _Counter(BaseControlNode):  # noqa: WV101 -- a test fixture, not a library node
    def __init__(self):
        super().__init__("Counter")
        self.add_output("count", datatype="int")
        form = QFormLayout()
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)
        form.addRow(QLabel("counts"))
        self.set_content_widget(self._widget_core)

    def compute(self, inputs):
        return {"count": 1}


class _Viewer(BaseControlNode):  # noqa: WV101 -- a test fixture, not a library node
    def __init__(self):
        super().__init__("Viewer")
        self.add_input("image", datatype="QPixmap")
        self.add_input("scale", datatype="float")
        form = QFormLayout()
        self._widget_core = WidgetCore(layout=form)
        self._widget_core.set_node(self)
        form.addRow(QLabel("shows"))
        self.set_content_widget(self._widget_core)

    def compute(self, inputs):
        return {}


class Rig:
    """Source → Double → Sink, with Counter and Viewer; the first four
    grouped.  Feed (outside) drives Viewer.scale."""

    def __init__(self):
        self.canvas, self.view = make_canvas_and_view()
        c = self.canvas
        self.src, self.dbl, self.sink = _Source(), _Double(), _Sink()
        self.counter, self.viewer, self.feed = _Counter(), _Viewer(), _Source()
        c.add_node(self.src, (0, 0))
        c.add_node(self.dbl, (300, 0))
        c.add_node(self.counter, (0, 250))
        c.add_node(self.viewer, (300, 250))
        c.add_node(self.sink, (800, 0))
        c.add_node(self.feed, (-400, 250))
        ConnectionFactory.create(c, self.src.outputs[0], self.dbl.inputs[0])
        ConnectionFactory.create(c, self.dbl.outputs[0], self.sink.inputs[0])
        ConnectionFactory.create(c, self.feed.outputs[0], self.viewer.inputs[1], validate=False)
        pump(50)
        self.group = group_nodes(c, [self.src, self.dbl, self.counter, self.viewer])
        self.uuid = self.group.unique_id
        pump(50)
        _quiet(c)
        c.undo_manager.clear()

    @property
    def manager(self):
        return self.canvas.undo_manager

    def live(self):
        return find_group(self.canvas, self.uuid)

    def dialog(self, **kw) -> GroupConfigDialog:
        return GroupConfigDialog(self.live(), **kw)

    def apply(self, dialog):
        result = self.canvas._context_menu_provider.cmd_edit_group(self.live(), dialog.edit())
        pump(30)
        _quiet(self.canvas)
        return result

    def undo(self):
        assert self.manager.undo()
        pump(30)
        _quiet(self.canvas)

    def redo(self):
        assert self.manager.redo()
        pump(30)
        _quiet(self.canvas)

    def ref(self, node, port, is_output):
        return PortRef(node.unique_id, port, is_output)

    def entry(self, node, port, is_output):
        group = self.live()
        return next((e for e in group.spec.ports
                     if e.ref == self.ref(node, port, is_output)), None)

    def alias(self, node, port, is_output):
        group = self.live()
        return next((p for p in group.alias_ports()
                     if group.entry_of(p).ref == self.ref(node, port, is_output)), None)

    def sources(self, port):
        return [(t.source.node, t.source.name) for t in port.connected_traces]


@pytest.fixture
def rig():
    r = Rig()
    yield r
    r.manager.clear()
    r.view.close()


# ── The ports tab ───────────────────────────────────────────────────

def test_rows_list_exposed_ports_then_internal_ones(rig):
    dialog = rig.dialog()
    rows = dialog.rows()
    internal = [rig.ref(rig.src, "out", True), rig.ref(rig.dbl, "in", False)]
    assert rows[-2:] == internal
    assert rig.ref(rig.viewer, "scale", False) in rows[:-2]
    assert dialog.port_table.rowCount() == len(rows) == 6
    # An internal input names its source; its show box is off.
    dbl_in = rig.ref(rig.dbl, "in", False)
    choices = dialog.source_choices(dbl_in)
    assert choices[dialog.source_combo(dbl_in).currentIndex()] == (rig.src.unique_id, "out")
    assert not dialog.show_check(rig.ref(rig.dbl, "in", False)).isEnabled()


def test_incompatible_outputs_are_not_offered(rig):
    dialog = rig.dialog()
    image = [s for s in dialog.sources_for(rig.viewer.unique_id, "image")]
    scale = [s for s in dialog.sources_for(rig.viewer.unique_id, "scale")]
    count = (rig.counter.unique_id, "count")
    assert count not in image                       # int → QPixmap: no
    assert count in scale                           # int → float: yes
    assert all(member != rig.viewer.unique_id for member, _ in scale)   # not itself
    assert count not in dialog.source_choices(rig.ref(rig.viewer, "image", False))
    assert count in dialog.source_choices(rig.ref(rig.viewer, "scale", False))


def test_a_port_wired_outside_cannot_be_hidden(rig):
    dialog = rig.dialog()
    out = rig.ref(rig.dbl, "out", True)
    check = dialog.show_check(out)
    assert check.isChecked() and not check.isEnabled()
    dialog.set_visible(out, False)                  # refused by the model too
    assert dialog.edit().spec.ports[[e.ref for e in dialog.edit().spec.ports].index(out)].visible


def test_hiding_a_free_port_applies_and_undoes(rig):
    dialog = rig.dialog()
    ref = rig.ref(rig.counter, "count", True)
    check = dialog.show_check(ref)
    assert check.isEnabled()
    check.setChecked(False)
    rig.apply(dialog)
    assert not rig.entry(rig.counter, "count", True).visible
    assert not rig.alias(rig.counter, "count", True).isVisible()
    assert len(rig.manager._undo_stack) == 1
    rig.undo()
    assert rig.alias(rig.counter, "count", True).isVisible()
    rig.redo()
    assert not rig.alias(rig.counter, "count", True).isVisible()


def test_renaming_a_port_applies_and_undoes(rig):
    dialog = rig.dialog()
    ref = rig.ref(rig.viewer, "image", False)
    edit = dialog.label_edit(ref)
    edit.setText("Picture")
    edit.editingFinished.emit()
    rig.apply(dialog)
    assert rig.entry(rig.viewer, "image", False).label == "Picture"
    rig.undo()
    assert rig.entry(rig.viewer, "image", False).label is None


def test_reordering_ports_applies_and_undoes(rig):
    group = rig.live()
    before = [e.ref for e in group.spec.ports_on(False)]
    dialog = rig.dialog()
    dialog.select_row(before[-1])
    dialog.up_button.click()
    after = [e.ref for e in dialog.edit().spec.ports_on(False)]
    assert after == before[:-2] + [before[-1], before[-2]]
    rig.apply(dialog)
    assert [e.ref for e in rig.live().spec.ports_on(False)] == after
    inputs = [rig.live().entry_of(p).ref for p in rig.live().alias_ports()
              if not p.is_output]
    assert inputs == after                          # the ports follow
    rig.undo()
    assert [e.ref for e in rig.live().spec.ports_on(False)] == before


# ── Internal wiring ─────────────────────────────────────────────────

def test_wiring_an_input_inside_applies_and_undoes(rig):
    dialog = rig.dialog()
    image = rig.ref(rig.viewer, "image", False)
    dialog.choose_source(image, (rig.src.unique_id, "out"))
    assert image not in [e.ref for e in dialog.edit().spec.ports]   # no longer exposed
    rig.apply(dialog)
    port = rig.viewer.inputs[0]
    assert rig.sources(port) == [(rig.src, "out")]
    assert not port.connected_traces[0].isVisible()                 # internal: hidden
    assert rig.entry(rig.viewer, "image", False) is None
    assert len(rig.manager._undo_stack) == 1

    rig.undo()
    assert rig.sources(rig.viewer.inputs[0]) == []
    assert rig.entry(rig.viewer, "image", False) is not None
    rig.redo()
    assert rig.sources(rig.viewer.inputs[0]) == [(rig.src, "out")]


def test_setting_an_input_back_to_exposed_unwires_it(rig):
    dialog = rig.dialog()
    ref = rig.ref(rig.dbl, "in", False)
    dialog.source_combo(ref).setCurrentIndex(0)                     # (exposed)
    rig.apply(dialog)
    assert rig.sources(rig.dbl.inputs[0]) == []
    assert rig.entry(rig.dbl, "in", False) is not None
    # src.out is free now, so it is exposed as well.
    assert rig.entry(rig.src, "out", True) is not None
    rig.undo()
    assert rig.sources(rig.dbl.inputs[0]) == [(rig.src, "out")]
    assert rig.entry(rig.dbl, "in", False) is None


def test_wiring_inside_replaces_an_outside_wire(rig):
    dialog = rig.dialog()
    scale = rig.ref(rig.viewer, "scale", False)
    combo = dialog.source_combo(scale)
    assert combo.itemText(0) == EXPOSED + FROM_OUTSIDE
    assert "⚠" in combo.toolTip()
    dialog.choose_source(scale, (rig.counter.unique_id, "count"))
    rig.apply(dialog)
    assert rig.sources(rig.viewer.inputs[1]) == [(rig.counter, "count")]
    rig.undo()
    assert rig.sources(rig.viewer.inputs[1]) == [(rig.feed, "out")]
    assert rig.alias(rig.viewer, "scale", False).isVisible()


def test_going_back_to_the_original_choice_is_no_change(rig):
    dialog = rig.dialog()
    scale = rig.ref(rig.viewer, "scale", False)
    dialog.choose_source(scale, (rig.counter.unique_id, "count"))
    assert dialog.edit().inputs
    dialog.choose_source(scale, None)
    assert dialog.edit().inputs == {}
    assert dialog.show_check(scale).isChecked()
    assert rig.apply(dialog) is rig.live()
    assert len(rig.manager._undo_stack) == 0


# ── Layout ──────────────────────────────────────────────────────────

def test_captions_and_orientation_apply_and_undo(rig):
    from weave.group.model import splits_of
    before = rig.live().spec.layout.orientation
    dialog = rig.dialog()
    dialog.tabs.setCurrentIndex(1)
    dialog.captions_check.setChecked(False)
    combo = dialog.orientation_combos()[0]
    flipped = "v" if before == "h" else "h"
    combo.setCurrentIndex(combo.findData(flipped))
    rig.apply(dialog)
    group = rig.live()
    assert group.spec.captions is False
    assert not group.group_body.pane(rig.src.unique_id).caption.isVisibleTo(group.group_body)
    assert splits_of(group.current_spec().layout)[0].orientation == flipped
    rig.undo()
    group = rig.live()
    assert group.spec.captions is True
    assert group.current_spec().layout.orientation == before


def test_reset_layout_infers_from_the_members(rig):
    from weave.group.layout import infer_layout
    dialog = rig.dialog()
    dialog.orientation_combos()[0].setCurrentIndex(
        1 - dialog.orientation_combos()[0].currentIndex())
    dialog.reset_button.click()
    spec = dialog.edit().spec
    sizes = {m: (rig.live().members[m]._width, rig.live().members[m]._total_height)
             for m in spec.members}
    rects = {m: (*spec.offsets[m], *sizes[m]) for m in spec.members}
    assert spec.layout == infer_layout(rects)


# ── Members ─────────────────────────────────────────────────────────

def test_removing_a_member_applies_and_undoes(rig):
    group = rig.live()
    bottom = group.pos().y() + group._total_height
    dialog = rig.dialog()
    dialog.tabs.setCurrentIndex(2)
    items = [dialog.member_list.item(k) for k in range(dialog.member_list.count())]
    viewer_item = next(i for i in items if i.data(Qt.ItemDataRole.UserRole) == rig.viewer.unique_id)
    dialog.member_list.setCurrentItem(viewer_item)
    dialog.remove_button.click()
    assert rig.viewer.unique_id not in [r.member for r in dialog.rows()]
    rig.apply(dialog)

    group = rig.live()
    assert set(group.members) == {rig.src.unique_id, rig.dbl.unique_id, rig.counter.unique_id}
    assert rig.viewer.isVisible() and rig.viewer._group is None
    assert rig.viewer.pos().y() == pytest.approx(bottom + REMOVED_GAP)
    # The outside wire now ends at the viewer itself.
    assert rig.sources(rig.viewer.inputs[1]) == [(rig.feed, "out")]

    rig.undo()
    group = rig.live()
    assert rig.viewer.unique_id in group.members and not rig.viewer.isVisible()
    rig.redo()
    assert rig.viewer.isVisible() and len(rig.live().members) == 3


def test_removing_a_member_exposes_the_ports_it_was_wired_to(rig):
    dialog = rig.dialog()
    dialog.remove_member(rig.src.unique_id)
    # dbl.in was fed by src; src is outside now.
    assert rig.ref(rig.dbl, "in", False) in [e.ref for e in dialog.edit().spec.ports]
    rig.apply(dialog)
    assert rig.alias(rig.dbl, "in", False).isVisible()
    assert rig.dbl.inputs[0].connected_traces[0].isVisible()


def test_removing_down_to_one_member_dissolves(rig):
    dialog = rig.dialog()
    for node in (rig.dbl, rig.counter, rig.viewer):
        dialog.remove_member(node.unique_id)
    assert "dissolves" in dialog.members_note.text()
    assert rig.apply(dialog) is None
    assert rig.live() is None
    assert all(n.isVisible() for n in (rig.src, rig.dbl, rig.counter, rig.viewer))
    rig.undo()
    assert rig.live() is not None and len(rig.live().members) == 4


def test_the_ungroup_button_dissolves_in_one_step(rig):
    dialog = rig.dialog()
    dialog.ungroup_button.click()
    assert dialog.result() == dialog.DialogCode.Accepted
    assert rig.apply(dialog) is None and rig.live() is None
    rig.undo()
    assert rig.live() is not None


# ── Opening it ──────────────────────────────────────────────────────

def test_the_menu_and_the_button_open_the_dialog(rig, monkeypatch):
    texts = _menu_texts(rig.canvas, rig.live())
    assert "Configure Group…" in texts

    opened = []

    def fake_exec(dialog):
        opened.append(dialog)
        dialog.captions_check.setChecked(False)
        return 1

    monkeypatch.setattr(GroupConfigDialog, "exec", fake_exec)
    rig.live().group_button.click()
    pump(50)
    _quiet(rig.canvas)
    assert len(opened) == 1
    assert rig.live().spec.captions is False


def test_cancel_changes_nothing(rig, monkeypatch):
    monkeypatch.setattr(GroupConfigDialog, "exec", lambda dialog: 0)
    rig.canvas._context_menu_provider.cmd_configure_group(rig.live())
    assert len(rig.manager._undo_stack) == 0
