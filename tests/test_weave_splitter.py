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

#: A dark node body (magenta reads dark by luminance) and a light one,
#: so the role choice can be checked in both directions.
BODY = (255, 0, 255)
LIGHT_BODY = (250, 252, 255)
#: Sentinels for the two structural roles the groove chooses between,
#: plus the accent it takes on hover.
DARK_ROLE = (0, 0, 140)
LIGHT_ROLE = (0, 200, 0)
HIGHLIGHT = (255, 140, 0)


@pytest.fixture(scope="module")
def qapp_or_skip():
    from PySide6.QtWidgets import QApplication
    app = QApplication.instance() or QApplication([])
    yield app


def _body(orientation=Qt.Orientation.Horizontal, cls=WeaveSplitter,
          secure: bool = True, body=BODY):
    host = QWidget()
    host.resize(300, 140)
    host.setAutoFillBackground(True)
    pal = host.palette()
    pal.setColor(QPalette.ColorRole.Window, QColor(*body))
    pal.setColor(QPalette.ColorRole.Dark, QColor(*DARK_ROLE))
    pal.setColor(QPalette.ColorRole.Light, QColor(*LIGHT_ROLE))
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


def _probe(host, splitter, body=BODY):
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
        if rgb != body:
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

def test_a_light_body_gets_a_darker_groove(qapp_or_skip):
    """The reported bug.

    Every structural role is derived from ``body_bg`` in a fixed
    direction, so a groove pinned to ``Mid`` — ``lighter(130)`` — landed
    on ``#ffffff`` over Weave's ``#fafcff`` light body: a luminance delta
    of 3, invisible. A light body must reach for ``Dark``.
    """
    host, splitter = _body(body=LIGHT_BODY)
    qapp_or_skip.processEvents()

    assert _probe(host, splitter, body=LIGHT_BODY)[1] == DARK_ROLE


def test_a_dark_body_gets_a_lighter_groove(qapp_or_skip):
    """The mirror case: contrast, not a fixed direction."""
    host, splitter = _body()
    qapp_or_skip.processEvents()

    assert _probe(host, splitter)[1] == LIGHT_ROLE


@pytest.mark.parametrize("body,expected", [(LIGHT_BODY, DARK_ROLE),
                                           (BODY, LIGHT_ROLE)])
def test_the_role_choice_is_overridable(qapp_or_skip, body, expected):
    """``groove_role`` is the documented hook, not ``paintEvent``."""
    host, splitter = _body(body=body)
    qapp_or_skip.processEvents()
    handle = splitter.handle(1)
    assert handle.groove_role() == (
        QPalette.ColorRole.Dark if expected == DARK_ROLE
        else QPalette.ColorRole.Light)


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
    pal.setColor(QPalette.ColorRole.Light, QColor(*switched))
    host.setPalette(pal)
    qapp_or_skip.processEvents()

    assert before == LIGHT_ROLE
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
    assert (handle.palette().color(QPalette.ColorRole.Light).getRgb()[:3]
            == LIGHT_ROLE)


def test_hover_takes_the_highlight_role(qapp_or_skip):
    host, splitter = _body()
    qapp_or_skip.processEvents()
    assert _probe(host, splitter)[1] == LIGHT_ROLE

    handle = splitter.handle(1)
    handle._hovered = True
    handle.update()
    qapp_or_skip.processEvents()

    assert _probe(host, splitter)[1] == HIGHLIGHT


def _luminance(rgb) -> float:
    """Rec. 709, matching ``palette_bridge.is_light``."""
    return 0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2]


@pytest.fixture
def _restore_theme():
    """Applying a theme is global; put the old one back."""
    from weave.themes.styles import StyleManager
    manager = StyleManager.instance()
    previous = manager.current_theme
    yield manager
    try:
        manager.apply_theme(previous)
    except Exception:  # noqa: BLE001 — teardown is best-effort
        pass


def test_every_shipped_theme_gives_the_groove_real_contrast(
        qapp_or_skip, _restore_theme):
    """The requirement, against the themes that actually ship.

    Not a sentinel-palette check: this drives the real
    ``build_theme_palette`` for every registered theme and measures the
    painted pixel against the real body colour.

    The floor is 10, which is what the shipped palettes can actually
    deliver — not a target picked in advance.  ``Light`` is
    ``body_bg.lighter(150)``, and on a near-black body that multiplier
    buys little absolute luminance: midnight manages +12.  The light
    theme, which is what prompted this, clears it five times over at
    -58 where the old fixed-``Mid`` groove scored +3.

    Direction is the substance of the requirement and is asserted for
    every theme; magnitude is a floor against a future palette edit
    collapsing a groove into its body.
    """
    from weave.themes.palette_bridge import (build_theme_palette,
                                             resolve_theme_colors)

    manager = _restore_theme
    thin = []
    for theme in manager.available_themes:
        manager.apply_theme(theme)
        colours = resolve_theme_colors()
        body = QColor(colours.body_bg)
        palette = build_theme_palette(window_color=body)

        host = QWidget()
        host.resize(240, 100)
        host.setAutoFillBackground(True)
        host.setPalette(palette)
        lay = QVBoxLayout(host)
        lay.setContentsMargins(4, 4, 4, 4)
        splitter = WeaveSplitter(Qt.Orientation.Horizontal)
        splitter.addWidget(QWidget())
        splitter.addWidget(QWidget())
        lay.addWidget(splitter)
        secure_node_transparency(host)
        host.show()
        qapp_or_skip.processEvents()

        body_rgb = (body.red(), body.green(), body.blue())
        _, groove, _ = _probe(host, splitter, body=body_rgb)
        if groove is None:
            thin.append(f"{theme}: nothing painted")
            continue
        delta = _luminance(groove) - _luminance(body_rgb)
        # Direction: away from the body, whichever way that is.
        wanted_darker = _luminance(body_rgb) > 128.0
        if wanted_darker and delta >= 0:
            thin.append(f"{theme}: light body but groove is not darker "
                        f"(delta {delta:+.0f})")
        elif not wanted_darker and delta <= 0:
            thin.append(f"{theme}: dark body but groove is not lighter "
                        f"(delta {delta:+.0f})")
        elif abs(delta) < 10:
            thin.append(f"{theme}: delta {delta:+.0f} (groove {groove}, "
                        f"body {body_rgb})")

    assert not thin, "groove too close to the body in: " + "; ".join(thin)


def test_a_light_theme_groove_is_darker_than_its_body(
        qapp_or_skip, _restore_theme):
    """Direction, not just magnitude — the actual ask."""
    from weave.themes.palette_bridge import (build_theme_palette,
                                             resolve_theme_colors)

    manager = _restore_theme
    manager.apply_theme("light")
    colours = resolve_theme_colors()
    body = QColor(colours.body_bg)
    palette = build_theme_palette(window_color=body)

    host = QWidget()
    host.resize(240, 100)
    host.setAutoFillBackground(True)
    host.setPalette(palette)
    lay = QVBoxLayout(host)
    lay.setContentsMargins(4, 4, 4, 4)
    splitter = WeaveSplitter(Qt.Orientation.Horizontal)
    splitter.addWidget(QWidget())
    splitter.addWidget(QWidget())
    lay.addWidget(splitter)
    secure_node_transparency(host)
    host.show()
    qapp_or_skip.processEvents()

    body_rgb = (body.red(), body.green(), body.blue())
    _, groove, _ = _probe(host, splitter, body=body_rgb)
    assert groove is not None, "no groove painted on the light theme"
    assert _luminance(groove) < _luminance(body_rgb), (
        f"light theme groove {groove} is not darker than body {body_rgb}"
    )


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


# ══════════════════════════════════════════════════════════════════════
# Spacing
# ══════════════════════════════════════════════════════════════════════

def _groove_pixels(host, splitter, body=BODY):
    """Two scans of the handle, strictly inside its rect.

    Returns (across, along): each a list of booleans, True where the
    pixel differs from the body.  *across* runs through the gutter at
    mid-length; *along* runs the gutter's full length through the
    groove's centre.
    """
    pixmap = QPixmap(host.size())
    pixmap.fill(Qt.GlobalColor.transparent)
    host.render(pixmap)
    img = pixmap.toImage()

    handle = splitter.handle(1)
    o = handle.mapTo(host, handle.rect().topLeft())
    w, h = handle.width(), handle.height()
    horizontal = splitter.orientation() == Qt.Orientation.Horizontal

    def hit(x, y):
        c = img.pixelColor(o.x() + x, o.y() + y)
        return (c.red(), c.green(), c.blue()) != body

    if horizontal:               # vertical line: across is x, along is y
        across = [hit(x, h // 2) for x in range(w)]
        along = [hit(w // 2, y) for y in range(h)]
    else:                        # horizontal line: across is y, along is x
        across = [hit(w // 2, y) for y in range(h)]
        along = [hit(x, h // 2) for x in range(w)]
    return across, along


@pytest.mark.parametrize("orientation", [Qt.Orientation.Horizontal,
                                         Qt.Orientation.Vertical])
def test_the_groove_has_seven_clear_px_either_side(qapp_or_skip,
                                                   orientation):
    """16 px gutter, 2 px groove, dead centre: 7 + 2 + 7.

    Exact, not "about": an off-by-half centre antialiases the 2 px pen
    across three pixels and leaves 6 and 7, which this catches.
    """
    host, splitter = _body(orientation)
    qapp_or_skip.processEvents()
    across, _ = _groove_pixels(host, splitter)

    assert across == [False] * 7 + [True] * 2 + [False] * 7, across


@pytest.mark.parametrize("orientation", [Qt.Orientation.Horizontal,
                                         Qt.Orientation.Vertical])
def test_the_groove_runs_the_full_length(qapp_or_skip, orientation):
    """No margin along the groove: it meets both ends of the gutter."""
    host, splitter = _body(orientation)
    qapp_or_skip.processEvents()
    _, along = _groove_pixels(host, splitter)

    assert all(along), (
        f"groove leaves {along.index(True)} px clear at the start and "
        f"{along[::-1].index(True)} px at the end"
        if any(along) else "no groove painted")


# ══════════════════════════════════════════════════════════════════════
# Lifetime
# ══════════════════════════════════════════════════════════════════════

def test_a_painted_splitter_outlives_its_python_reference(qapp_or_skip):
    """A splitter held only by its Qt parent survives the collector.

    Paint used to ask the handle for ``self.splitter()``, and in PySide
    6.11 that call re-files the splitter's wrapper under its handle: the
    pair became a garbage cycle, and the next collection deleted the
    splitter with every pane in it.  A widget keeping its splitter in a
    local -- Veil's Material Inspector -- lost its whole body in a
    mirror panel, showing only the status line below it.
    """
    import gc

    import shiboken6

    host, splitter = _body()
    host.render(QPixmap(host.size()))     # paint every handle
    qapp_or_skip.processEvents()
    pane = splitter.widget(0)
    del splitter
    gc.collect()

    assert shiboken6.isValid(pane)
    assert host.layout().count() == 1


def test_the_groove_follows_an_orientation_change(qapp_or_skip):
    """The handle's own orientation drives the groove, kept in step."""
    host, splitter = _body(Qt.Orientation.Horizontal)
    splitter.setOrientation(Qt.Orientation.Vertical)
    qapp_or_skip.processEvents()

    assert splitter.handle(1).orientation() == Qt.Orientation.Vertical
    across, along = _groove_pixels(host, splitter)
    assert sum(along) > len(along) // 2    # a horizontal line now
    assert sum(across) < len(across)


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
    splitter = WeaveSplitter(Qt.Orientation.Horizontal, restack=restack)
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
    splitter = WeaveSplitter(Qt.Orientation.Horizontal)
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
    need 2 x 60 + 16 = 136 px across.  Returns (top-level, splitter).
    """
    from PySide6.QtWidgets import QApplication, QScrollArea

    host = QWidget()
    lay = QVBoxLayout(host)
    lay.setContentsMargins(0, 0, 0, 0)
    splitter = WeaveSplitter(V, restack=True, bounded_only=bounded_only)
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
    splitter = WeaveSplitter(V, restack=True, bounded_only=True)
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
    splitter = WeaveSplitter(H, restack=300)
    for _ in range(3):
        splitter.addWidget(_RigidPane())
    lay.addWidget(splitter)
    host.resize(100, 400)
    host.show()
    qapp_or_skip.processEvents()

    assert splitter.restack_threshold() == 483
    assert splitter.orientation() == V
