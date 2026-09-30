# -*- coding: utf-8 -*-
"""Weave themes built from Lace's basic palettes (docs/LACE_BASIC_THEMES_PLAN.md)."""

import pytest
from lace.dock_custom_theme import THEME_SPECS

from weave.themes.basic_themes import (
    BASIC_NAMES,
    GEOMETRY_BASIC,
    GEOMETRY_NEO,
    PREVIEW_THEMES,
    build_basic_theme,
)
from weave.themes.core_theme import StyleCategory
from weave.themes.custom_theme import THEMES

C, N, P, T = (StyleCategory.CANVAS, StyleCategory.NODE,
              StyleCategory.PORT, StyleCategory.TRACE)


def test_every_basic_name_is_a_lace_palette():
    for name in BASIC_NAMES:
        assert name in THEME_SPECS and f"{name}_neo" in THEME_SPECS


def test_previews_are_offered_beside_the_existing_themes():
    for name in PREVIEW_THEMES:
        assert THEMES[name] is PREVIEW_THEMES[name]
    for name in ("dark", "light", "midnight", "warm"):
        assert name in THEMES


@pytest.mark.parametrize("name", BASIC_NAMES)
@pytest.mark.parametrize("neo", [False, True])
def test_palette_comes_from_lace(name, neo):
    theme = build_basic_theme(name, neo)
    spec = THEME_SPECS[f"{name}_neo"]
    assert theme[C]["bg_color"][:3] == list(spec.base)[:3]
    assert theme[N]["body_bg"][:3] == list(spec.surface)[:3]
    assert theme[N]["header_bg"][:3] == list(spec.accent)[:3]
    assert theme[N]["outline_color"][3] == 255     # neo border, never the
                                                    # transparent classic one


@pytest.mark.parametrize("name", BASIC_NAMES)
@pytest.mark.parametrize("neo", [False, True])
def test_solid_body_gradient_header(name, neo):
    node = build_basic_theme(name, neo)[N]
    assert node["body_gradient_enabled"] is False
    assert node["header_gradient_enabled"] is True


@pytest.mark.parametrize("neo", [False, True])
def test_geometry_is_the_preset(neo):
    geometry = GEOMETRY_NEO if neo else GEOMETRY_BASIC
    theme = build_basic_theme("mocha", neo)
    for category, values in geometry.items():
        for key, value in values.items():
            assert theme[category][key] == value


def test_neo_is_heavier_than_basic():
    b, n = GEOMETRY_BASIC, GEOMETRY_NEO
    assert n[N]["radius"] > b[N]["radius"]
    assert n[N]["border_width"] > b[N]["border_width"]
    assert n[P]["radius"] > b[P]["radius"]
    assert n[P]["inner_radius"] > b[P]["inner_radius"]
    assert n[T]["width"] > b[T]["width"]


def test_header_palette_is_twelve_distinct_opaque_colours():
    palette = build_basic_theme("mocha", False)[N]["header_color_palette"]
    assert len(palette) == 12
    assert len({tuple(c) for c in palette}) == 12
    assert all(c[3] == 255 for c in palette)
