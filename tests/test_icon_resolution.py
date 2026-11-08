# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Icons rasterise at 2x per axis and still lay out at their logical size.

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


def _icon():
    from weave.themes.icon_loader import SvgIconLoader
    from weave.themes.themed_icons import icon_from_pixmap
    return icon_from_pixmap(SvgIconLoader._render_svg(SVG, 16))


@pytest.mark.parametrize("scale", [1.0, 1.25, 2.0])
def test_a_style_request_gets_the_full_render(qapp, scale) -> None:
    """A style asks at the screen scale, never the canvas zoom: at 1.25
    it used to get the 32 px render shrunk to 20 px, which a zoomed
    canvas then stretched. It now gets all 32 px at the same logical
    size, so the zoomed painter scales real detail."""
    sharp = _icon().pixmap(QSize(16, 16), scale)
    assert sharp.size() == QSize(32, 32)
    assert sharp.deviceIndependentSize().toSize() == QSize(16, 16)


def test_a_denser_screen_gets_the_full_render_at_logical_size(qapp) -> None:
    """Past the render's own ratio Qt hands out the largest pixmap as is
    (it never upscales an icon); the logical size stays right."""
    pixmap = _icon().pixmap(QSize(16, 16), 3.0)
    assert pixmap.size() == QSize(32, 32)
    assert pixmap.deviceIndependentSize().toSize() == QSize(16, 16)


def test_the_icon_engine_survives_copies_and_collection(qapp) -> None:
    """The engine is a Python object owned by Qt: copies, a detach and
    a garbage collection must leave every icon usable."""
    import gc
    from PySide6.QtGui import QIcon
    copies = []
    for _ in range(20):
        icon = _icon()
        copies.append(QIcon(icon))
        del icon
    gc.collect()
    for icon in copies:
        assert not icon.isNull()
        assert icon.pixmap(QSize(16, 16), 1.25).size() == QSize(32, 32)
        disabled = icon.pixmap(QSize(16, 16), 1.25, QIcon.Mode.Disabled)
        assert disabled.size() == QSize(32, 32)
