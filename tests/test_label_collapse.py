# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

Collapsing button labels (``weave.widgets.label_collapse``).

A labelled icon button in a scroll area offers its icon-only width as
its minimum, so a narrow pane squeezes it instead of scrolling; below
its labelled width it paints the icon alone.  Outside a scroll area
the minimum stays labelled -- a node is born at its content's minimum
and must not be born with bare icons.
"""

from __future__ import annotations

import pytest

QT = pytest.importorskip("PySide6.QtWidgets", reason="Qt required")

from PySide6.QtCore import QPoint, Qt  # noqa: E402
from PySide6.QtWidgets import (  # noqa: E402
    QApplication, QHBoxLayout, QScrollArea, QToolTip, QWidget,
)

from weave.library.sync_tool_button.widgets.sync_tool_button import (  # noqa: E402
    SyncToolButton,
)
from weave.panel.mirror_contracts import wire_display_properties  # noqa: E402
from weave.widgets.label_collapse import LabelCollapse  # noqa: E402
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
    QApplication.processEvents()
    return area


def _labelled_width(buttons):
    return sum(b.sizeHint().width() for b in buttons)


def _scrolls_sideways(area):
    return area.horizontalScrollBar().maximum() > 0


# ── in a scroll area ─────────────────────────────────────────────────

def test_a_narrow_pane_collapses_the_row_instead_of_scrolling(qapp):
    row, buttons = _bar()
    area = _pane(row, 900)
    assert not any(b.is_collapsed() for b in buttons)

    area.resize(_labelled_width(buttons) // 2, 80)
    qapp.processEvents()

    assert all(b.is_collapsed() for b in buttons)
    assert not _scrolls_sideways(area)
    assert [b.text() for b in buttons] == list(LABELS)   # label kept
    area.close()


def test_the_labels_return_with_the_room(qapp):
    row, buttons = _bar()
    area = _pane(row, NARROW)
    assert all(b.is_collapsed() for b in buttons)

    area.resize(900, 80)
    qapp.processEvents()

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
    assert all(b.minimumSizeHint() == b.sizeHint() for b in buttons)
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

def test_outside_a_scroll_area_the_floor_stays_labelled(qapp):
    """A node sizes itself to its content's minimum: labels, not icons."""
    row, buttons = _bar()
    row.show()
    qapp.processEvents()
    assert row.minimumSizeHint().width() >= _labelled_width(buttons)
    assert not any(b.is_collapsed() for b in buttons)
    row.close()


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
    qapp.processEvents()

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
    assert buttons[1].sizeHint().width() > buttons[1].width()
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


# ── the label-to-icon maps ───────────────────────────────────────────

@pytest.mark.parametrize("label", LABELS)
def test_a_toolbar_label_has_its_icon_in_both_maps(qapp, label):
    """A bar keeps its icons whichever button class builds it."""
    assert SyncButton.SEMANTIC_MAP[label][0] == (
        SyncToolButton.SEMANTIC_MAP[label][0])
    for cls in (SyncButton, SyncToolButton):
        assert not cls(initial_text=label).icon().isNull()
