# -*- coding: utf-8 -*-
"""Icons rasterise at 2x per axis and still lay out at their logical size.

At 1x every SVG icon blurred on a scaled screen (125 %) and on a zoomed
canvas. The loader now renders ``ICON_OVERSAMPLE`` times the logical size
per axis with the matching device pixel ratio; anything that measures an
icon must use its logical (device-independent) size.
"""
from __future__ import annotations

import pytest
from PySide6.QtCore import QSize
from PySide6.QtWidgets import QApplication

SVG = (b'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">'
       b'<circle cx="12" cy="12" r="8" fill="none" stroke="#000" '
       b'stroke-width="1.5"/></svg>')


@pytest.fixture(scope="module")
def qapp():
    yield QApplication.instance() or QApplication([])


def test_render_is_oversampled_but_logically_sized(qapp) -> None:
    from weave.themes.icon_loader import ICON_OVERSAMPLE, SvgIconLoader
    assert ICON_OVERSAMPLE == 2
    pixmap = SvgIconLoader._render_svg(SVG, 16)
    assert pixmap.size() == QSize(32, 32)
    assert pixmap.devicePixelRatio() == 2
    assert pixmap.deviceIndependentSize().toSize() == QSize(16, 16)
    # the SVG fills the whole pixmap, not its native 24 px corner
    image = pixmap.toImage()
    assert image.pixelColor(31, 16).alpha() == 0          # outside the ring
    assert max(image.pixelColor(x, 16).alpha() for x in range(26, 30)) > 0


def test_an_invalid_svg_is_a_transparent_logical_square(qapp) -> None:
    from weave.themes.icon_loader import SvgIconLoader
    pixmap = SvgIconLoader._render_svg(b"not svg", 10)
    assert pixmap.deviceIndependentSize().toSize() == QSize(10, 10)
    assert pixmap.toImage().pixelColor(5, 5).alpha() == 0


def test_a_qicon_keeps_the_sharp_pixmap(qapp) -> None:
    """A button asking for 16 px on a 2x device gets the 32 px render,
    not a 16 px one scaled up."""
    from weave.themes.icon_loader import SvgIconLoader
    from weave.themes.themed_icons import icon_from_pixmap
    icon = icon_from_pixmap(SvgIconLoader._render_svg(SVG, 16))
    sharp = icon.pixmap(QSize(16, 16), 2.0)
    assert sharp.size() == QSize(32, 32)
