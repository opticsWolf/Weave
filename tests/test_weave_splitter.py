# -*- coding: utf-8 -*-
"""
Tests for :mod:`weave.widgets.weave_splitter`.

Everything here renders the widget inside a stand-in node body and
asserts on pixels, because every property that matters — how thick the
groove is, whether it follows the theme, whether the gutter composites —
is a painting outcome.  A test that only read the constants back would
pass while the grip rendered wrong.

Panes are blank ``QWidget``s rather than labels: label text lands in the
scan line and reads as "something was painted here", which is how an
early version of this file reported a black groove.
"""

from __future__ import annotations

import pytest

from PySide6.QtCore import Qt
from PySide6.QtGui import QColor, QPalette, QPixmap
from PySide6.QtWidgets import QVBoxLayout, QWidget

from weave.themes.palette_bridge import secure_node_transparency
from weave.widgets.weave_splitter import WeaveSplitter, WeaveSplitterHandle

BODY = (255, 0, 255)      # the node body
MID = (0, 200, 0)         # the resting groove
HIGHLIGHT = (255, 140, 0)  # the hovered groove


@pytest.fixture(scope="module")
def qapp_or_skip():
    from PySide6.QtWidgets import QApplication
    app = QApplication.instance() or QApplication([])
    yield app


def _body(orientation=Qt.Orientation.Horizontal, cls=WeaveSplitter,
          secure: bool = True):
    host = QWidget()
    host.resize(300, 140)
    host.setAutoFillBackground(True)
    pal = host.palette()
    pal.setColor(QPalette.ColorRole.Window, QColor(*BODY))
    pal.setColor(QPalette.ColorRole.Mid, QColor(*MID))
    pal.setColor(QPalette.ColorRole.Highlight, QColor(*HIGHLIGHT))
    host.setPalette(pal)
    lay = QVBoxLayout(host)
    lay.setContentsMargins(4, 4, 4, 4)
    splitter = cls(orientation)
    splitter.addWidget(QWidget())
    splitter.addWidget(QWidget())
    lay.addWidget(splitter)
    if secure:
        secure_node_transparency(host)
    host.show()
    return host, splitter


def _probe(host, splitter):
    """Scan across the groove, strictly inside the handle rect.

    Returns (painted_px, centre_colour, gutter_px).  Staying inside the
    rect is what keeps neighbouring pane content out of the result.
    """
    pixmap = QPixmap(host.size())
    pixmap.fill(Qt.GlobalColor.transparent)
    host.render(pixmap)
    img = pixmap.toImage()

    handle = splitter.handle(1)
    geo = handle.geometry()
    origin = handle.mapTo(host, geo.topLeft() - geo.topLeft())
    horizontal = splitter.orientation() == Qt.Orientation.Horizontal
    span = geo.width() if horizontal else geo.height()
    across = (geo.height() if horizontal else geo.width()) // 2

    painted, centre = 0, None
    for step in range(span):
        px = (img.pixelColor(origin.x() + step, origin.y() + across)
              if horizontal
              else img.pixelColor(origin.x() + across, origin.y() + step))
        rgb = (px.red(), px.green(), px.blue())
        if rgb != BODY:
            painted += 1
            if centre is None or abs(step - span // 2) < 1:
                centre = rgb
    return painted, centre, span


# ══════════════════════════════════════════════════════════════════════
# Weight
# ══════════════════════════════════════════════════════════════════════

@pytest.mark.parametrize("orientation", [Qt.Orientation.Horizontal,
                                         Qt.Orientation.Vertical])
def test_the_groove_is_a_hairline_not_a_bar(qapp_or_skip, orientation):
    """The gutter is the grab area; the groove only marks it.

    Pinned as a fraction of the gutter rather than an absolute px count,
    so retuning both constants together stays legal and only a groove
    that dominates its gutter fails.
    """
    host, splitter = _body(orientation)
    qapp_or_skip.processEvents()
    painted, _, span = _probe(host, splitter)

    assert painted > 0, "no groove was painted at all"
    assert painted <= span // 3, (
        f"groove is {painted}px in a {span}px gutter — too heavy"
    )


def test_both_orientations_get_the_same_weight(qapp_or_skip):
    host_h, split_h = _body(Qt.Orientation.Horizontal)
    host_v, split_v = _body(Qt.Orientation.Vertical)
    qapp_or_skip.processEvents()

    assert _probe(host_h, split_h)[0] == _probe(host_v, split_v)[0]


def test_the_constants_are_the_tuning_surface(qapp_or_skip):
    """A caller retunes by subclassing, not by reimplementing paint."""

    class Chunky(WeaveSplitterHandle):
        GROOVE_WIDTH = 6

    class ChunkySplitter(WeaveSplitter):
        HANDLE_WIDTH = 20

        def createHandle(self):  # noqa: N802
            return Chunky(self.orientation(), self)

    host, splitter = _body(cls=ChunkySplitter)
    qapp_or_skip.processEvents()
    painted, _, span = _probe(host, splitter)

    assert span == 20
    assert painted > WeaveSplitterHandle.GROOVE_WIDTH


# ══════════════════════════════════════════════════════════════════════
# Theme
# ══════════════════════════════════════════════════════════════════════

def test_the_groove_paints_the_mid_role(qapp_or_skip):
    host, splitter = _body()
    qapp_or_skip.processEvents()

    assert _probe(host, splitter)[1] == MID


def test_the_groove_follows_a_theme_switch(qapp_or_skip):
    """The reported bug: the grip froze at Qt's default grey.

    The cause was not in this widget.  A node body sheets its
    containers, and a sheet on a QSplitter replaces the palette it would
    otherwise pass down to its handles — so the handle stopped seeing
    the theme at all.  Splitters are exempt from the sheet for this
    reason; this test fails if that exemption is ever withdrawn.
    """
    host, splitter = _body()
    qapp_or_skip.processEvents()
    before = _probe(host, splitter)[1]

    switched = (0, 0, 255)
    pal = host.palette()
    pal.setColor(QPalette.ColorRole.Mid, QColor(*switched))
    host.setPalette(pal)
    qapp_or_skip.processEvents()

    assert before == MID
    assert _probe(host, splitter)[1] == switched, (
        "the groove is stale — the handle is not seeing the new palette"
    )


def test_the_theme_reaches_the_handle_inside_a_node_body(qapp_or_skip):
    """Same check, stated against the filter rather than the paint.

    If a future change sheets splitters again this fails immediately,
    with a clearer cause than a colour mismatch.
    """
    host, splitter = _body()
    qapp_or_skip.processEvents()

    handle = splitter.handle(1)
    assert splitter.styleSheet() == "", "the splitter got sheeted"
    assert handle.palette().color(QPalette.ColorRole.Mid).getRgb()[:3] == MID


def test_hover_takes_the_highlight_role(qapp_or_skip):
    host, splitter = _body()
    qapp_or_skip.processEvents()
    assert _probe(host, splitter)[1] == MID

    handle = splitter.handle(1)
    handle._hovered = True
    handle.update()
    qapp_or_skip.processEvents()

    assert _probe(host, splitter)[1] == HIGHLIGHT


# ══════════════════════════════════════════════════════════════════════
# Node body compositing
# ══════════════════════════════════════════════════════════════════════

def test_the_gutter_composites_around_the_groove(qapp_or_skip):
    """Everything either side of the groove is node body."""
    host, splitter = _body()
    qapp_or_skip.processEvents()
    painted, _, span = _probe(host, splitter)

    assert painted < span, "the whole gutter is painted — it is opaque"


def test_it_is_a_plain_qsplitter_otherwise(qapp_or_skip):
    """Stock behaviour is not disturbed: sizes, collapsing, stretch."""
    host, splitter = _body()
    splitter.setStretchFactor(0, 2)
    splitter.setSizes([100, 50])
    qapp_or_skip.processEvents()

    assert splitter.count() == 2
    assert splitter.handleWidth() == WeaveSplitter.HANDLE_WIDTH
    assert sum(splitter.sizes()) > 0
    assert isinstance(splitter.handle(1), WeaveSplitterHandle)
