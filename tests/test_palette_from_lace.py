# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Node widgets take their surface colours from Lace (palette_bridge).

Weave's built-in themes are Lace themes of the same name, and the widgets
inside nodes are drawn by LaceStyle, so a node field must look like a
field in a Lace panel -- not Weave's own fixed 20 % darkening, which made
light-theme fields a mid-grey slab.
"""

import pytest
from lace.color_science import to_oklch
from lace.dock_custom_theme import DOCK_THEMES
from lace.dock_theme import DockStyleCategory
from PySide6.QtGui import QColor, QPalette
from PySide6.QtWidgets import QApplication

from weave.themes import palette_bridge as pb
from weave.themes.basic_themes import BASIC_THEMES
from weave.themes.styles import StyleManager

ROLES = {
    QPalette.ColorRole.Base: "input_bg",
    QPalette.ColorRole.AlternateBase: "alternate_base",
    QPalette.ColorRole.Button: "button_bg",
    QPalette.ColorRole.Light: "color_light",
    QPalette.ColorRole.Mid: "color_mid",
    QPalette.ColorRole.Dark: "color_dark",
}


@pytest.fixture
def manager():
    QApplication.instance() or QApplication([])
    sm = StyleManager.instance()
    previous = sm.current_theme
    yield sm
    sm.apply_theme(previous)


def _rgb(color):
    return [color.red(), color.green(), color.blue()]


@pytest.mark.parametrize("name", list(BASIC_THEMES))
def test_node_surfaces_are_lace_panel_tokens(manager, name):
    manager.apply_theme(name)
    panel = DOCK_THEMES[name][DockStyleCategory.PANEL]
    colors = pb.resolve_theme_colors()
    assert _rgb(colors.body_bg) == list(panel["bg_normal"])[:3]
    pal = pb.build_theme_palette(window_color=colors.body_bg, colors=colors)
    for role, token in ROLES.items():
        assert _rgb(pal.color(role)) == list(panel[token])[:3], (name, token)


@pytest.mark.parametrize("name", ["light", "midnight"])
def test_a_different_body_keeps_lace_field_depth(manager, name):
    # A selected or custom-coloured node: the field sits the same OKLCH
    # step from the body as Lace's field sits from Lace's panel.
    manager.apply_theme(name)
    panel = DOCK_THEMES[name][DockStyleCategory.PANEL]
    want = to_oklch(panel["input_bg"])[0] - to_oklch(panel["bg_normal"])[0]
    body = QColor(120, 140, 170)
    field = pb.resolve_node_colors(QColor(0, 90, 200), body).input_bg
    got = to_oklch(_rgb(field) + [255])[0] - to_oklch(_rgb(body) + [255])[0]
    assert got == pytest.approx(want, abs=0.01)


def test_light_fields_are_not_darker_than_the_body(manager):
    # What prompted this: light-theme fields were a mid-grey slab.
    manager.apply_theme("light")
    colors = pb.resolve_theme_colors()
    assert to_oklch(_rgb(colors.input_bg) + [255])[0] >= \
        to_oklch(_rgb(colors.body_bg) + [255])[0]


def test_a_theme_lace_does_not_know_keeps_weave_derivation(monkeypatch):
    monkeypatch.setattr(pb, "_lace_panel", lambda name: None)
    body = QColor(40, 44, 52)
    roles = pb.surface_roles(body)
    assert roles["input_bg"] == QColor(body).darker(120)
