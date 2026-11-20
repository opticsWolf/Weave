# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

A selected node's body on near-white themes.

``hl_body_bg`` lightens a selected body.  The light themes' bodies sit
near white (``light``: ``#f9f9fc``, HSL lightness 251), so the lift
clipped to white and the node went flat.  Above lightness 244 the
body now darkens by 4 instead.
"""

from __future__ import annotations

import pytest

pytest.importorskip("PySide6.QtWidgets", reason="Qt required")

from PySide6.QtGui import QColor  # noqa: E402

from weave.node.enums import body_highlight_offset  # noqa: E402
from weave.themes.core_theme import NodeStyleSchema  # noqa: E402


def _with_lightness(lightness: int) -> QColor:
    return QColor.fromHsl(230, 40, lightness)


def test_the_default_lift_is_five():
    assert NodeStyleSchema().hl_body_bg == 5


@pytest.mark.parametrize("lightness, expected", [
    (26, 5),        # dark body: the theme's lift
    (212, 5),       # neutral / caramel
    (244, 5),       # the edge itself is not inverted
    (245, -4),
    (248, -4),      # cream (#fcf9f3)
    (251, -4),      # light (#f9f9fc)
    (255, -4),
])
def test_the_lift_inverts_near_white(lightness, expected):
    assert body_highlight_offset(_with_lightness(lightness), 5) == expected


@pytest.mark.parametrize("offset", [0, -4])
def test_a_darkening_theme_is_left_alone(offset):
    assert body_highlight_offset(_with_lightness(254), offset) == offset


def test_a_selected_near_white_body_does_not_clip_to_white(qapp):
    from weave.library.basic import IntInputNode
    from weave.spec.registration import canvas_class

    node = canvas_class(IntInputNode)()
    body = QColor("#fdfdfe")                            # lightness 253
    node.set_node_colors(body_bg=body)

    node._update_colors(True)
    selected = node.body._bg_color
    node._update_colors(False)

    assert selected.name() != "#ffffff"
    assert selected.getHsl()[2] == body.getHsl()[2] - 4
    assert node.body._bg_color.name() == body.name()


@pytest.fixture
def qapp():
    from PySide6.QtWidgets import QApplication
    return QApplication.instance() or QApplication([])
