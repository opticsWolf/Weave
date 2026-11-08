# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Tests for :mod:`weave.widgets.weave_splitter`.

The grip is Lace's: ``WeaveSplitter`` paints nothing itself, so these
render it under ``LaceStyle`` inside a stand-in node body and check the
pixels against what Lace draws -- a centred pill, faint at rest, accent
on hover, following the palette, the gutter around it transparent.

Panes are blank ``QWidget``s rather than labels: label text lands in the
scan line and reads as "something was painted here".
"""

from __future__ import annotations

import pytest

from PySide6.QtCore import QPointF, Qt
from PySide6.QtGui import QColor, QHoverEvent, QPalette, QPixmap
from PySide6.QtWidgets import (QApplication, QSplitterHandle, QStyle,
                               QVBoxLayout, QWidget)

from weave.themes.palette_bridge import secure_node_transparency
from weave.themes.widget_style import create_widget_style
from weave.widgets.weave_splitter import WeaveSplitter

#: A mid-dark node body, its text, and the accent Lace's grip takes on hover.
BODY = (60, 40, 90)
TEXT = (240, 240, 240)
ACCENT = (255, 140, 0)


@pytest.fixture(scope="module")
def qapp_or_skip():
    app = QApplication.instance() or QApplication([])
    yield app


def _lace(host: QWidget):
    """Put *host* and everything in it under one LaceStyle.

    ``setStyle`` does not reach existing children, so each gets it.
    """
    style = create_widget_style(parent=host)
    host.setStyle(style)
    for child in host.findChildren(QWidget):
        child.setStyle(style)
    return style


def _body(orientation=Qt.Orientation.Horizontal, *, body=BODY,
          size=(300, 140)):
    host = QWidget()
    host.resize(*size)
    host.setAutoFillBackground(True)
    pal = host.palette()
    pal.setColor(QPalette.ColorRole.Window, QColor(*body))
    pal.setColor(QPalette.ColorRole.WindowText, QColor(*TEXT))
    pal.setColor(QPalette.ColorRole.Highlight, QColor(*ACCENT))
    pal.setColor(QPalette.ColorRole.Accent, QColor(*ACCENT))
    host.setPalette(pal)
    lay = QVBoxLayout(host)
    lay.setContentsMargins(4, 4, 4, 4)
    splitter = WeaveSplitter(orientation)
    splitter.addWidget(QWidget())
    splitter.addWidget(QWidget())
    lay.addWidget(splitter)
    secure_node_transparency(host)
    _lace(host)
    host.show()
    QApplication.processEvents()
    return host, splitter


def _grip(host, splitter, body=BODY):
    """The handle's painted pixels: (count, centre colour, rows, cols).

    *rows* / *cols* are the sets of handle-local y / x that carry paint.
    """
    pixmap = QPixmap(host.size())
    pixmap.fill(Qt.GlobalColor.transparent)
    host.render(pixmap)
    img = pixmap.toImage()
    handle = splitter.handle(1)
    o = handle.mapTo(host, handle.rect().topLeft())
    rows, cols, count = set(), set(), 0
    for y in range(handle.height()):
        for x in range(handle.width()):
            c = img.pixelColor(o.x() + x, o.y() + y)
            if (c.red(), c.green(), c.blue()) != body:
                count += 1
                rows.add(y)
                cols.add(x)
    c = img.pixelColor(o.x() + handle.width() // 2, o.y() + handle.height() // 2)
    return count, (c.red(), c.green(), c.blue()), rows, cols


# ══════════════════════════════════════════════════════════════════════
# The grip is Lace's
# ══════════════════════════════════════════════════════════════════════

def test_the_handles_are_stock_handles(qapp_or_skip):
    """No Weave paint: the style draws a plain ``QSplitterHandle``."""
    _host, splitter = _body()
    assert type(splitter.handle(1)) is QSplitterHandle


def test_the_gutter_is_lace_s_width(qapp_or_skip):
    host, splitter = _body()
    style = splitter.style()
    assert splitter.handleWidth() == style.pixelMetric(
        QStyle.PixelMetric.PM_SplitterWidth, None, splitter)


@pytest.mark.parametrize("orientation", [Qt.Orientation.Horizontal,
                                         Qt.Orientation.Vertical])
def test_lace_draws_a_centred_grip(qapp_or_skip, orientation):
    """Lace's pill: centred, shorter than a long handle, clear across."""
    host, splitter = _body(orientation)
    handle = splitter.handle(1)
    count, _, rows, cols = _grip(host, splitter)
    assert count > 0, "no grip was painted at all"
    horizontal = orientation == Qt.Orientation.Horizontal
    along, across = (rows, cols) if horizontal else (cols, rows)
    length = handle.height() if horizontal else handle.width()
    width = handle.width() if horizontal else handle.height()
    assert len(along) < length, "the grip runs the whole handle"
    assert len(across) < width, "the grip fills the whole gutter"
    mid_along = (min(along) + max(along)) / 2
    assert abs(mid_along - (length - 1) / 2) <= 1


def test_the_grip_follows_the_palette(qapp_or_skip):
    """A theme switch is a palette change; the grip goes with it."""
    host, splitter = _body()
    before = _grip(host, splitter)[1]

    pal = host.palette()
    pal.setColor(QPalette.ColorRole.WindowText, QColor(0, 255, 255))
    host.setPalette(pal)
    QApplication.processEvents()

    assert _grip(host, splitter)[1] != before, (
        "the grip is stale -- the handle is not seeing the new palette")


def test_the_splitter_is_never_sheeted(qapp_or_skip):
    """A sheet would hand the handles a style palette, not the theme's."""
    _host, splitter = _body()
    assert splitter.styleSheet() == ""


def test_hover_takes_the_accent(qapp_or_skip):
    host, splitter = _body()
    rest = _grip(host, splitter)[1]
    handle = splitter.handle(1)
    centre = QPointF(handle.rect().center())
    QApplication.sendEvent(handle, QHoverEvent(
        QHoverEvent.Type.HoverEnter, centre, centre, QPointF(-1, -1)))
    QApplication.processEvents()
    hovered = _grip(host, splitter)[1]
    assert hovered != rest
    # Lace holds the accent to a contrast floor, so it may shift a little.
    assert hovered[0] > hovered[2], hovered


def test_the_gutter_composites_around_the_grip(qapp_or_skip):
    """Everything beside the grip is node body."""
    host, splitter = _body()
    handle = splitter.handle(1)
    count = _grip(host, splitter)[0]
    assert count < handle.width() * handle.height()


@pytest.mark.parametrize("body", [(250, 252, 255), (20, 22, 26)])
def test_the_grip_shows_on_light_and_dark_bodies(qapp_or_skip, body):
    host, splitter = _body(body=body)
    assert _grip(host, splitter, body=body)[0] > 0


def test_it_is_a_plain_qsplitter_otherwise(qapp_or_skip):
    """Stock behaviour is not disturbed: sizes, collapsing, stretch."""
    host, splitter = _body()
    splitter.setStretchFactor(0, 2)
    splitter.setSizes([100, 50])
    QApplication.processEvents()

    assert splitter.count() == 2
    assert sum(splitter.sizes()) > 0


# ══════════════════════════════════════════════════════════════════════
# Lifetime
# ══════════════════════════════════════════════════════════════════════

def test_a_painted_splitter_outlives_its_python_reference(qapp_or_skip):
    """A splitter held only by its Qt parent survives the collector.

    Weave's own handle paint once asked for ``self.splitter()``, and in
    PySide 6.11 that call re-files the splitter's wrapper under its
    handle: the pair became a garbage cycle, and the next collection
    deleted the splitter with every pane in it.  The stock handle has no
    Python paint, but the guard stays.
    """
    import gc

    import shiboken6

    host, splitter = _body()
    host.render(QPixmap(host.size()))     # paint every handle
    QApplication.processEvents()
    pane = splitter.widget(0)
    del splitter
    gc.collect()

    assert shiboken6.isValid(pane)
    assert host.layout().count() == 1


def test_the_grip_follows_an_orientation_change(qapp_or_skip):
    host, splitter = _body(Qt.Orientation.Horizontal)
    splitter.setOrientation(Qt.Orientation.Vertical)
    QApplication.processEvents()

    assert splitter.handle(1).orientation() == Qt.Orientation.Vertical
    _, _, rows, cols = _grip(host, splitter)
    assert len(cols) > len(rows)        # a horizontal pill now


class _Splitter16(WeaveSplitter):
    """The restacking tests' arithmetic assumes a 16 px gutter; pinned
    here so it does not depend on the style the test runs under."""

    def __init__(self, *args, **kwargs):
        super().__init__(*args, **kwargs)
        self.setHandleWidth(16)


# ══════════════════════════════════════════════════════════════════════
# Restacking
# ══════════════════════════════════════════════════════════════════════

class _Pane(QWidget):
    """A pane that wants 150 x 100 and needs 60 x 40."""

    def sizeHint(self):  # noqa: N802
        from PySide6.QtCore import QSize
        return QSize(150, 100)

    def minimumSizeHint(self):  # noqa: N802
        from PySide6.QtCore import QSize
        return QSize(60, 40)


def _restacking(restack=True, panes=3, width=800):
    """A shown host whose width drives a horizontal restacking splitter.

    Wanted side by side: 3 x 150 + 2 x 16 = 482 px.
    """
    host = QWidget()
    lay = QVBoxLayout(host)
    lay.setContentsMargins(0, 0, 0, 0)
    splitter = _Splitter16(Qt.Orientation.Horizontal, restack=restack)
    for _ in range(panes):
        splitter.addWidget(_Pane())
    lay.addWidget(splitter)
    host.resize(width, 400)
    host.show()
    return host, splitter


def _width(app, host, splitter, width):
    host.resize(width, host.height())
    app.processEvents()
    return splitter.orientation()


H, V = Qt.Orientation.Horizontal, Qt.Orientation.Vertical


def test_restacks_when_the_panes_are_cramped(qapp_or_skip):
    host, splitter = _restacking()
    flips = []
    splitter.restacked.connect(flips.append)
    qapp_or_skip.processEvents()
    assert splitter.restack_threshold() == 482
    assert splitter.orientation() == H

    assert _width(qapp_or_skip, host, splitter, 400) == V
    assert splitter.is_restacked()
    assert splitter.preferred_orientation() == H
    assert splitter.handle(1).orientation() == V   # the groove turns too
    assert flips == [True]


def test_returns_only_with_room_to_spare(qapp_or_skip):
    host, splitter = _restacking(width=400)
    qapp_or_skip.processEvents()
    assert splitter.is_restacked()

    assert _width(qapp_or_skip, host, splitter, 500) == V   # < 482 + 40
    assert _width(qapp_or_skip, host, splitter, 530) == H
    assert _width(qapp_or_skip, host, splitter, 500) == H   # >= 482


def test_a_number_is_a_fixed_threshold(qapp_or_skip):
    host, splitter = _restacking(restack=600, width=700)
    qapp_or_skip.processEvents()
    assert splitter.restack_threshold() == 600

    assert _width(qapp_or_skip, host, splitter, 590) == V
    assert _width(qapp_or_skip, host, splitter, 630) == V
    assert _width(qapp_or_skip, host, splitter, 640) == H


def test_the_threshold_never_sits_at_the_panes_floor(qapp_or_skip):
    """Held at its own minimum width, a splitter must still restack.

    Side by side the panes need 3 x 60 + 2 x 16 = 212 px; a threshold
    at or below that could never be crossed from inside a scroll area
    that keeps the splitter at least that wide.
    """
    _host, splitter = _restacking(restack=100)
    qapp_or_skip.processEvents()

    assert splitter.restack_threshold() == 213


def _shares(sizes):
    return [round(s / sum(sizes), 2) for s in sizes]


def test_each_orientation_keeps_its_sizes(qapp_or_skip):
    """As proportions: the resize has rescaled them before the flip."""
    host, splitter = _restacking()
    qapp_or_skip.processEvents()
    splitter.setSizes([500, 150, 118])
    wide = _shares(splitter.sizes())

    _width(qapp_or_skip, host, splitter, 400)
    splitter.setSizes([250, 80, 38])
    tall = _shares(splitter.sizes())
    _width(qapp_or_skip, host, splitter, 800)
    assert _shares(splitter.sizes()) == pytest.approx(wide, abs=0.02)

    _width(qapp_or_skip, host, splitter, 400)
    assert _shares(splitter.sizes()) == pytest.approx(tall, abs=0.02)


def test_turning_restack_off_returns_it(qapp_or_skip):
    host, splitter = _restacking(width=400)
    qapp_or_skip.processEvents()
    assert splitter.is_restacked()

    splitter.set_restack(False)

    assert splitter.orientation() == H
    assert _width(qapp_or_skip, host, splitter, 300) == H


def test_an_explicit_orientation_becomes_the_preferred_one(qapp_or_skip):
    host, splitter = _restacking(width=800)
    qapp_or_skip.processEvents()

    splitter.setOrientation(V)

    assert splitter.preferred_orientation() == V
    assert not splitter.is_restacked()


def test_off_by_default(qapp_or_skip):
    host, splitter = _restacking(restack=False, width=200)
    qapp_or_skip.processEvents()

    assert splitter.restack_threshold() is None
    assert splitter.orientation() == H


def test_an_unshown_splitter_decides_nothing(qapp_or_skip):
    """Before its first layout a widget is 100 x 30 -- not a real size."""
    splitter = _Splitter16(Qt.Orientation.Horizontal)
    for _ in range(3):
        splitter.addWidget(_Pane())
    splitter.resize(100, 30)

    splitter.set_restack(True)            # decides at once when shown

    assert splitter.orientation() == H


class _SizeHintingPane(QWidget):
    """Hints at whatever width it has, as a pyqtgraph view does."""

    def sizeHint(self):  # noqa: N802
        from PySide6.QtCore import QSize
        return QSize(max(self.width(), 150), 100)

    def minimumSizeHint(self):  # noqa: N802
        from PySide6.QtCore import QSize
        return QSize(60, 40)


def test_a_pane_hinting_its_own_size_still_lets_it_return(qapp_or_skip):
    """Stacked at full width, such a pane would raise the sum past any
    width; the threshold measured side by side is held instead."""
    host, splitter = _restacking(panes=2)
    splitter.addWidget(_SizeHintingPane())
    qapp_or_skip.processEvents()

    assert _width(qapp_or_skip, host, splitter, 400) == V
    held = splitter.restack_threshold()
    assert _width(qapp_or_skip, host, splitter, 1200) == H
    assert held < 1200


# ── saved state ──────────────────────────────────────────────────────

def _saved_stacked(app):
    """A state saved while restacked, and the stacked shares in it."""
    host, splitter = _restacking(width=400)
    app.processEvents()
    assert splitter.is_restacked()
    splitter.setSizes([250, 80, 38])
    return splitter.saveState(), _shares(splitter.sizes())


def test_a_state_saved_stacked_restores_side_by_side_with_room(qapp_or_skip):
    state, _ = _saved_stacked(qapp_or_skip)
    host, splitter = _restacking(width=800)
    qapp_or_skip.processEvents()
    flips = []
    splitter.restacked.connect(flips.append)

    assert splitter.restoreState(state)

    assert splitter.orientation() == H
    assert not splitter.is_restacked()
    assert flips == []                  # it never showed stacked


def test_a_state_saved_stacked_never_sticks_without_restack(qapp_or_skip):
    """With restack off nothing would ever turn it back."""
    state, _ = _saved_stacked(qapp_or_skip)
    host, splitter = _restacking(restack=False, width=400)
    qapp_or_skip.processEvents()

    splitter.restoreState(state)

    assert splitter.orientation() == H


def test_a_state_saved_stacked_keeps_its_sizes_for_the_stacked_way(
        qapp_or_skip):
    state, tall = _saved_stacked(qapp_or_skip)
    host, splitter = _restacking(width=800)
    qapp_or_skip.processEvents()
    splitter.restoreState(state)

    assert _width(qapp_or_skip, host, splitter, 400) == V
    assert _shares(splitter.sizes()) == pytest.approx(tall, abs=0.02)


def test_a_cramped_splitter_restacks_after_a_restore(qapp_or_skip):
    host, wide = _restacking(width=800)
    qapp_or_skip.processEvents()
    state = wide.saveState()
    host, splitter = _restacking(width=400)
    qapp_or_skip.processEvents()
    assert splitter.is_restacked()

    splitter.restoreState(state)

    assert splitter.orientation() == V


def test_a_bad_state_changes_nothing(qapp_or_skip):
    host, splitter = _restacking(width=400)
    qapp_or_skip.processEvents()

    assert not splitter.restoreState(b"not a splitter state")

    assert splitter.is_restacked()


# ── only where the space is bounded ──────────────────────────────────

def _stacked(width, height, *, bounded_only=False, in_scroll_area=False):
    """A shown vertical restacking splitter of two panes.

    Wanted stacked: 2 x 100 + 16 = 216 px tall; side by side the panes
    want 2 x 150 + 16 = 316 px across (and need 2 x 60 + 16 = 136).
    Returns (top-level, splitter).
    """
    from PySide6.QtWidgets import QApplication, QScrollArea

    host = QWidget()
    lay = QVBoxLayout(host)
    lay.setContentsMargins(0, 0, 0, 0)
    splitter = _Splitter16(V, restack=True, bounded_only=bounded_only)
    for _ in range(2):
        splitter.addWidget(_Pane())
    lay.addWidget(splitter)
    top = host
    if in_scroll_area:
        top = QScrollArea()
        top.setWidgetResizable(True)
        top.setWidget(host)
    top.resize(width, height)
    top.show()
    QApplication.processEvents()
    return top, splitter


def test_by_default_it_restacks_where_the_host_grows_too(qapp_or_skip):
    """The control: a plain host (a node body) restacks without the flag."""
    _top, splitter = _stacked(800, 150)
    assert splitter.orientation() == H


def test_bounded_only_keeps_its_way_where_the_host_grows(qapp_or_skip):
    _top, splitter = _stacked(800, 150, bounded_only=True)
    assert splitter.orientation() == V
    assert not splitter.is_restacked()


def test_bounded_only_restacks_in_a_scroll_area(qapp_or_skip):
    _top, splitter = _stacked(800, 150, bounded_only=True,
                              in_scroll_area=True)
    assert splitter.orientation() == H
    assert splitter.is_bounded_only()


def test_leaving_the_scroll_area_returns_it(qapp_or_skip):
    area, splitter = _stacked(800, 150, bounded_only=True,
                              in_scroll_area=True)
    assert splitter.is_restacked()

    host = area.takeWidget()
    host.resize(800, 150)
    host.show()
    qapp_or_skip.processEvents()

    assert splitter.orientation() == V


def test_switching_bounded_only_on_returns_it(qapp_or_skip):
    _top, splitter = _stacked(800, 150)
    assert splitter.is_restacked()

    splitter.set_bounded_only(True)

    assert splitter.orientation() == V


def test_never_side_by_side_where_the_panes_do_not_fit(qapp_or_skip):
    """Short but also narrower than the panes' 136 px across: stay put."""
    area, splitter = _stacked(110, 150, in_scroll_area=True)
    assert splitter.width() < 136
    assert splitter.orientation() == V

    area.resize(400, 150)
    qapp_or_skip.processEvents()
    assert splitter.orientation() == H


def test_side_by_side_only_at_the_panes_preferred_widths(qapp_or_skip):
    """Room for the panes' minimums (136) but not their hints (316) is
    not enough: a node born short would turn every pane to its least."""
    _top, splitter = _stacked(250, 150)
    assert 136 < splitter.width() < 316
    assert splitter.orientation() == V


def test_narrowing_turns_a_side_by_side_restack_back(qapp_or_skip):
    """Short, it went side by side when widened; narrowed again past the
    hysteresis it stacks, though it is no taller."""
    top, splitter = _stacked(400, 150)
    assert splitter.orientation() == H

    top.resize(316 - WeaveSplitter.RESTACK_HYSTERESIS + 10, 150)
    qapp_or_skip.processEvents()
    assert splitter.orientation() == H          # inside the hysteresis

    top.resize(316 - WeaveSplitter.RESTACK_HYSTERESIS - 10, 150)
    qapp_or_skip.processEvents()
    assert splitter.orientation() == V


def test_stacking_needs_no_room_across(qapp_or_skip):
    """The guard is one-way: a side-by-side splitter still stacks.

    (A node, whose height is still the side-by-side floor when it
    stacks, is the sharper case -- test_splitter_restack_node.)
    """
    host, splitter = _restacking(width=100)
    qapp_or_skip.processEvents()
    assert splitter.orientation() == V


def _overflowing(height):
    """A vertical restacking splitter in content fixed at 600 px tall.

    Like a panel laid out at its preferred height: the viewport shrinks,
    the content keeps its size and scrolls, the splitter never resizes.
    """
    from PySide6.QtWidgets import QApplication, QScrollArea

    host = QWidget()
    lay = QVBoxLayout(host)
    lay.setContentsMargins(0, 0, 0, 0)
    splitter = _Splitter16(V, restack=True, bounded_only=True)
    for _ in range(2):
        splitter.addWidget(_Pane())
    lay.addWidget(splitter)
    host.setFixedSize(600, 600)
    area = QScrollArea()
    area.setWidget(host)
    area.resize(640, height)
    area.show()
    QApplication.processEvents()
    return area, splitter


def test_it_measures_what_the_viewport_shows(qapp_or_skip):
    _area, splitter = _overflowing(150)
    assert splitter.height() == 600          # its own size says roomy
    assert splitter.orientation() == H


def test_a_viewport_shrinking_alone_restacks_it(qapp_or_skip):
    area, splitter = _overflowing(700)
    assert splitter.orientation() == V

    area.resize(640, 150)                    # the content stays 600 tall
    qapp_or_skip.processEvents()

    assert splitter.height() == 600
    assert splitter.orientation() == H


class _RigidPane(_Pane):
    """Hints 150 wide, but its policy never lets a layout go below that."""

    def __init__(self):
        super().__init__()
        from PySide6.QtWidgets import QSizePolicy
        self.setSizePolicy(QSizePolicy.Policy.Minimum,
                           QSizePolicy.Policy.Preferred)


def test_the_floor_counts_panes_that_cannot_shrink(qapp_or_skip):
    """Held at 3 x 150 + 2 x 16 = 482 px by its panes' policy, a splitter
    with a 300 px threshold must still restack -- its floor is 482, not
    the 212 their minimum size hints add up to."""
    host = QWidget()
    lay = QVBoxLayout(host)
    lay.setContentsMargins(0, 0, 0, 0)
    splitter = _Splitter16(H, restack=300)
    for _ in range(3):
        splitter.addWidget(_RigidPane())
    lay.addWidget(splitter)
    host.resize(100, 400)
    host.show()
    qapp_or_skip.processEvents()

    assert splitter.restack_threshold() == 483
    assert splitter.orientation() == V
