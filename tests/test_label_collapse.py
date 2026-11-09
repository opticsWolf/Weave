# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Collapsing button labels (``weave.widgets.label_collapse``).

A labelled icon button offers its icon-only width as its minimum, so
a narrow pane squeezes it instead of scrolling; buttons side by side in
a row drop their labels together when the row's labelled width does not
fit.  ``labelled_minimum_size`` measures the width with the labels kept
-- what a node is born at (``test_label_collapse_node``).
"""

from __future__ import annotations

import pytest

QT = pytest.importorskip("PySide6.QtWidgets", reason="Qt required")

from PySide6.QtCore import QPoint, Qt  # noqa: E402
from PySide6.QtWidgets import (  # noqa: E402
    QApplication, QHBoxLayout, QLineEdit, QScrollArea, QToolTip, QVBoxLayout,
    QWidget,
)

from weave.library.sync_tool_button.widgets.sync_tool_button import (  # noqa: E402
    SyncToolButton,
)
from weave.panel.mirror_contracts import wire_display_properties  # noqa: E402
from weave.widgets.label_collapse import (  # noqa: E402
    LabelCollapse, labelled_minimum_size, labelled_widths,
)
from weave.widgets.sync_button import SyncButton  # noqa: E402

LABELS = ("Add", "Duplicate", "Edit", "Delete")   # iconed in both maps
#: Room for the four icons (about 154 px), not for the labels (about 400).
NARROW = 200


@pytest.fixture(scope="module")
def qapp() -> QApplication:
    return QApplication.instance() or QApplication([])


def _bar(cls=SyncButton, **kw):
    """A row of labelled icon buttons, the way a toolbar row is built."""
    row = QWidget()
    layout = QHBoxLayout(row)
    layout.setContentsMargins(0, 0, 0, 0)
    buttons = [cls(initial_text=label, **kw) for label in LABELS]
    for button in buttons:
        layout.addWidget(button)
    layout.addStretch(1)
    return row, buttons


def _pane(row, width):
    """*row* in a resizable scroll area *width* px wide, shown."""
    area = QScrollArea()
    area.setWidgetResizable(True)
    area.setWidget(row)
    area.resize(width, 80)
    area.show()
    _settle()
    return area


def _settle():
    """The row check runs a pass after the layout: give it the pass."""
    for _ in range(3):
        QApplication.processEvents()


def _labelled_width(buttons):
    return sum(b._labelled_hint().width() for b in buttons)


def _scrolls_sideways(area):
    return area.horizontalScrollBar().maximum() > 0


# ── in a scroll area ─────────────────────────────────────────────────

def test_a_narrow_pane_collapses_the_row_instead_of_scrolling(qapp):
    row, buttons = _bar()
    area = _pane(row, 900)
    assert not any(b.is_collapsed() for b in buttons)

    area.resize(_labelled_width(buttons) // 2, 80)
    _settle()

    assert all(b.is_collapsed() for b in buttons)
    assert not _scrolls_sideways(area)
    assert [b.text() for b in buttons] == list(LABELS)   # label kept
    area.close()


def test_the_labels_return_with_the_room(qapp):
    row, buttons = _bar()
    area = _pane(row, NARROW)
    assert all(b.is_collapsed() for b in buttons)

    area.resize(900, 80)
    _settle()

    assert not any(b.is_collapsed() for b in buttons)
    area.close()


def test_the_icon_only_width_is_the_floor(qapp):
    row, buttons = _bar()
    area = _pane(row, 900)
    for b in buttons:
        assert b.minimumSizeHint().width() < b.sizeHint().width()
        assert b.minimumSizeHint().width() >= b.iconSize().width()
    area.close()


def test_a_panel_set_into_a_scroll_area_later_still_collapses(qapp):
    """The button's parent never changes -- its row moves in whole."""
    row, buttons = _bar()
    row.show()
    qapp.processEvents()
    row.hide()

    area = _pane(row, NARROW)

    assert all(b.is_collapsed() for b in buttons)
    assert not _scrolls_sideways(area)
    area.close()


def test_tool_buttons_collapse_too(qapp):
    row, buttons = _bar(SyncToolButton)
    area = _pane(row, NARROW)
    assert all(b.is_collapsed() for b in buttons)
    assert not _scrolls_sideways(area)
    area.close()


# ── outside one ──────────────────────────────────────────────────────

def test_outside_a_scroll_area_the_floor_is_the_icons_too(qapp):
    row, buttons = _bar()
    row.resize(NARROW, 40)
    row.show()
    _settle()
    assert row.minimumSizeHint().width() < _labelled_width(buttons)
    assert all(b.is_collapsed() for b in buttons)
    row.close()


def test_the_labelled_minimum_is_measured_with_the_labels(qapp):
    """What a node is born at -- and the caches are put back after."""
    row, buttons = _bar()
    outer = QWidget()                    # a container between root and row
    QVBoxLayout(outer).addWidget(row)
    outer.show()
    qapp.processEvents()
    floor = outer.minimumSizeHint().width()
    assert floor < _labelled_width(buttons)

    assert labelled_minimum_size(outer).width() >= _labelled_width(buttons)

    assert outer.minimumSizeHint().width() == floor
    assert all(b.minimumSizeHint().width() < b.sizeHint().width()
               for b in buttons)
    outer.close()


def test_without_collapsing_buttons_it_is_the_plain_minimum(qapp):
    row, _ = _bar(collapsible=False)
    assert labelled_minimum_size(row) == row.minimumSizeHint()


def test_a_longer_label_changes_the_labelled_widths(qapp):
    row, buttons = _bar()
    before = labelled_widths(row)
    buttons[0].set_label("Add a new material")
    assert labelled_widths(row) != before
    assert labelled_widths(row)[0] > before[0]


# ── the row decides together ─────────────────────────────────────────

def _shown(row, width):
    row.resize(width, 40)
    row.show()
    _settle()


def test_a_row_one_pixel_short_drops_every_label(qapp):
    row, buttons = _bar()
    room = labelled_minimum_size(row).width()

    _shown(row, room)
    assert not any(b.is_collapsed() for b in buttons)

    _shown(row, room - 1)
    assert all(b.is_collapsed() for b in buttons)
    for _ in range(5):                   # settled, not flickering
        QApplication.processEvents()
    assert all(b.is_collapsed() for b in buttons)

    _shown(row, room)
    assert not any(b.is_collapsed() for b in buttons)
    row.close()


def test_a_collapsed_row_gives_its_room_to_the_rest(qapp):
    row, buttons = _bar()
    edit = QLineEdit()
    row.layout().insertWidget(0, edit, 1)
    room = labelled_minimum_size(row).width()

    _shown(row, room - 1)

    assert all(b.is_collapsed() for b in buttons)
    assert all(b.width() == b._icon_only_size().width() for b in buttons)
    assert edit.width() > room - _labelled_width(buttons)
    row.close()


def test_a_button_that_may_not_collapse_keeps_its_label_in_the_row(qapp):
    row, buttons = _bar()
    buttons[0].set_collapsible(False)
    room = labelled_minimum_size(row).width()

    _shown(row, room - 1)

    assert not buttons[0].is_collapsed()
    assert buttons[0].width() >= buttons[0].sizeHint().width()
    assert all(b.is_collapsed() for b in buttons[1:])
    row.close()


def test_rows_decide_apart(qapp):
    """Two rows in one panel: only the one short of room collapses."""
    panel = QWidget()
    column = QVBoxLayout(panel)
    column.setContentsMargins(0, 0, 0, 0)
    long_row, short_row = QHBoxLayout(), QHBoxLayout()
    column.addLayout(long_row)
    column.addLayout(short_row)
    longs = [SyncButton(initial_text=label) for label in LABELS]
    shorts = [SyncButton(initial_text=label) for label in LABELS[:2]]
    for b in longs:
        long_row.addWidget(b)
    for b in shorts:
        short_row.addWidget(b)
    long_need = sum(b.sizeHint().width() for b in longs)

    _shown(panel, long_need - 20)

    assert all(b.is_collapsed() for b in longs)
    assert not any(b.is_collapsed() for b in shorts)
    panel.close()


def test_squeezed_anyway_it_paints_icon_only(qapp):
    button = SyncButton(initial_text="Delete")
    button.setFixedWidth(button.minimumSizeHint().width() // 2)
    assert button.is_collapsed()


# ── the switch ───────────────────────────────────────────────────────

def test_off_it_scrolls_like_before(qapp):
    row, buttons = _bar(collapsible=False)
    area = _pane(row, NARROW)
    assert not any(b.is_collapsed() for b in buttons)
    assert _scrolls_sideways(area)
    area.close()


def test_off_a_squeezed_button_keeps_its_label(qapp):
    """Stock QPushButton: clipped text, not a bare icon."""
    button = SyncButton(initial_text="Delete", collapsible=False)
    button.setFixedWidth(20)
    assert not button.is_collapsed()


def test_switching_it_on_later_collapses(qapp):
    row, buttons = _bar(collapsible=False)
    area = _pane(row, NARROW)
    seen = []
    buttons[0].collapsible_changed.connect(seen.append)

    for b in buttons:
        b.set_collapsible(True)
    _settle()

    assert seen == [True]
    assert all(b.is_collapsed() for b in buttons)
    assert not _scrolls_sideways(area)
    area.close()


def test_the_class_default_is_the_switch_for_new_buttons(qapp, monkeypatch):
    assert SyncButton(initial_text="Save").is_collapsible()
    monkeypatch.setattr(SyncButton, "COLLAPSE_LABEL", False)
    assert not SyncButton(initial_text="Save").is_collapsible()
    assert SyncButton(initial_text="Save", collapsible=True).is_collapsible()


def test_the_mixin_default_reaches_every_button(qapp, monkeypatch):
    monkeypatch.setattr(LabelCollapse, "COLLAPSE_LABEL", False)
    assert not SyncButton(initial_text="Save").is_collapsible()
    assert not SyncToolButton(initial_text="Save").is_collapsible()


def test_nothing_to_fall_back_on_means_no_collapse(qapp):
    """No icon, or an explicitly hidden label: stock behaviour."""
    bare = SyncButton(initial_text="Frobnicate")         # no semantic icon
    hidden = SyncButton(initial_text="Delete", show_label=False)
    for button in (bare, hidden):
        button.setFixedWidth(10)
        assert not button.is_collapsed()
        assert button.minimumSizeHint().width() == (
            super(LabelCollapse, button).minimumSizeHint().width())


# ── mirroring and naming ─────────────────────────────────────────────

@pytest.mark.parametrize("cls", [SyncButton, SyncToolButton])
def test_a_mirror_follows_the_switch(qapp, cls):
    source = cls(initial_text="Delete", collapsible=False)
    mirror = cls.__mirror__.clone(source, None)
    assert not mirror.is_collapsible()
    wire_display_properties(cls.__mirror__, source, mirror)

    source.set_collapsible(True)

    assert mirror.is_collapsible()


def test_a_collapsed_button_names_itself(qapp, monkeypatch):
    shown = []
    monkeypatch.setattr(QToolTip, "showText",
                        lambda _pos, text, *_a: shown.append(text))
    row, buttons = _bar()
    area = _pane(row, NARROW)
    delete = buttons[3]
    assert delete.is_collapsed() and not delete.toolTip()

    QApplication.sendEvent(delete, _tooltip_event(delete))

    assert shown == ["Delete"]
    area.close()


def test_an_own_tooltip_wins(qapp, monkeypatch):
    shown = []
    monkeypatch.setattr(QToolTip, "showText",
                        lambda _pos, text, *_a: shown.append(text))
    row, buttons = _bar()
    buttons[3].set_tooltip("Delete the selected material")
    area = _pane(row, NARROW)

    QApplication.sendEvent(buttons[3], _tooltip_event(buttons[3]))

    assert "Delete" not in shown
    area.close()


def _tooltip_event(widget):
    from PySide6.QtGui import QHelpEvent
    from PySide6.QtCore import QEvent
    return QHelpEvent(QEvent.Type.ToolTip, QPoint(2, 2),
                      widget.mapToGlobal(QPoint(2, 2)))


def test_the_label_stays_the_value(qapp):
    """Collapse is paint-only: the mirrored value is still the label."""
    row, buttons = _bar()
    area = _pane(row, NARROW)
    assert buttons[1].is_collapsed()
    assert SyncButton.__mirror__.read_value(buttons[1]) == "Duplicate"
    assert buttons[1].text() == "Duplicate"
    area.close()


def test_a_toolbutton_in_its_icon_only_gallery_is_untouched(qapp):
    """Fixed 32 px and label hidden: the compact gallery's buttons."""
    button = SyncToolButton(initial_text="Add", show_label=False,
                            dimensions=32)
    assert not button.is_collapsed()
    assert button.minimumSizeHint().width() <= 32
    assert button.toolButtonStyle() == Qt.ToolButtonStyle.ToolButtonIconOnly


# ── the gallery ──────────────────────────────────────────────────────

def test_the_gallery_switch_reaches_every_button_and_its_mirror(qapp):
    import shiboken6

    from weave.dockadapter import NodeDockAdapter
    from weave.library.sync_button_test import SyncButtonGalleryNode

    node = SyncButtonGalleryNode()
    dock = NodeDockAdapter.create_static("P", node)
    try:
        mirrors = [w for w in dock.panel._mirrors.values()
                   if isinstance(w, SyncButton)]
        assert len(mirrors) == len(node._buttons) > 0
        assert all(m.is_collapsible() for m in mirrors)

        node._collapse_box.setChecked(False)

        assert not any(b.is_collapsible() for b in node._buttons)
        assert not any(m.is_collapsible() for m in mirrors)
    finally:
        shiboken6.delete(dock)
        shiboken6.delete(node)


def test_the_parent_filter_outlives_the_button_attributes(qapp, capfd):
    """PySide empties a button's attributes while tearing it down, and
    its parent keeps sending events through the filter meanwhile."""
    row, buttons = _bar()
    area = _pane(row, NARROW)
    try:
        capfd.readouterr()
        buttons[0].__dict__.clear()
        row.resize(row.width() + 10, row.height())
        _settle()
        assert "_watched" not in capfd.readouterr().err
    finally:
        area.deleteLater()


# ── the label-to-icon maps ───────────────────────────────────────────

@pytest.mark.parametrize("label", LABELS)
def test_a_toolbar_label_has_its_icon_in_both_maps(qapp, label):
    """A bar keeps its icons whichever button class builds it."""
    assert SyncButton.SEMANTIC_MAP[label][0] == (
        SyncToolButton.SEMANTIC_MAP[label][0])
    for cls in (SyncButton, SyncToolButton):
        assert not cls(initial_text=label).icon().isNull()
