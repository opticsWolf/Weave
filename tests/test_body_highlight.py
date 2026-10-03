# -*- coding: utf-8 -*-
"""A selected node's body on near-white themes.

``hl_body_bg`` lightens a selected body.  The light themes' bodies sit
near white (``light``: ``#f9f9fc``, HSL lightness 251), so the lift
clipped to white and the node went flat.  It is now eased above
lightness 240 and turned into a slight darkening above 244.
"""

from __future__ import annotations

import pytest

pytest.importorskip("PySide6.QtWidgets", reason="Qt required")

from PySide6.QtGui import QColor  # noqa: E402

from weave.node.enums import body_highlight_offset  # noqa: E402
from weave.themes.core_theme import NodeStyleSchema  # noqa: E402


def _with_lightness(lightness: int) -> QColor:
    return QColor.fromHsl(230, 40, lightness)


def test_the_default_lift_is_six():
    assert NodeStyleSchema().hl_body_bg == 6


@pytest.mark.parametrize("lightness, expected", [
    (26, 6),        # dark body: the theme's lift
    (212, 6),       # neutral / caramel
    (240, 6),       # the edge itself is not eased
    (241, 3),
    (244, 3),
    (245, -3),
    (248, -3),      # cream (#fcf9f3)
    (251, -3),      # light (#f9f9fc)
    (255, -3),
])
def test_the_lift_eases_then_inverts_near_white(lightness, expected):
    assert body_highlight_offset(_with_lightness(lightness), 6) == expected


def test_a_smaller_lift_is_not_raised_by_the_ease():
    assert body_highlight_offset(_with_lightness(242), 2) == 2


@pytest.mark.parametrize("offset", [0, -4])
def test_a_darkening_theme_is_left_alone(offset):
    assert body_highlight_offset(_with_lightness(254), offset) == offset


def test_a_selected_near_white_body_does_not_clip_to_white(qapp):
    from weave.library.basic import IntInputNode

    node = IntInputNode()
    body = QColor("#fdfdfe")                            # lightness 253
    node.set_node_colors(body_bg=body)

    node._update_colors(True)
    selected = node.body._bg_color
    node._update_colors(False)

    assert selected.name() != "#ffffff"
    assert selected.getHsl()[2] == body.getHsl()[2] - 3
    assert node.body._bg_color.name() == body.name()


@pytest.fixture
def qapp():
    from PySide6.QtWidgets import QApplication
    return QApplication.instance() or QApplication([])
