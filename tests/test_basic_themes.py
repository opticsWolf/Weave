# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Weave themes built from Lace's basic palettes (docs/LACE_BASIC_THEMES_PLAN.md)."""

import colorsys

import pytest
from lace.color_science import contrast_ratio, relative_luminance
from lace.dock_custom_theme import THEME_GROUPS, THEME_SPECS

from weave.themes.basic_themes import (
    BASIC_NAMES,
    BASIC_THEMES,
    GEOMETRY_BASIC,
    GEOMETRY_NEO,
    GRID_CONTRAST,
    GRIP_REST,
    GRIP_REST_LIGHT,
    _outline_of,
    mix_rgb,
    TITLE_INK,
    build_basic_theme,
    per_basic_theme,
    theme_name,
)
from weave.themes.core_theme import BASE_DEFAULTS, StyleCategory
from weave.themes.custom_theme import THEMES
from weave.themes.warm_palettes import WARM_HEADER_PALETTE, WARM_TRACE_PALETTE

C, N, P, T = (StyleCategory.CANVAS, StyleCategory.NODE,
              StyleCategory.PORT, StyleCategory.TRACE)

ALL = [(name, neo) for neo in (False, True) for name in BASIC_NAMES]
all_themes = pytest.mark.parametrize("name,neo", ALL, ids=[theme_name(*a) for a in ALL])


def _hsv(c):
    return colorsys.rgb_to_hsv(c[0] / 255, c[1] / 255, c[2] / 255)


def _lum(c):
    return 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]


def test_weave_themes_are_exactly_the_lace_basics():
    lace = set(THEME_GROUPS["Basics"]) | set(THEME_GROUPS["Basics Neo"])
    assert set(BASIC_THEMES) == lace
    assert set(THEMES) == lace
    assert "warm" not in THEMES


def test_theme_order_follows_lace():
    assert list(THEMES) == list(THEME_GROUPS["Basics"]) + list(THEME_GROUPS["Basics Neo"])


@all_themes
def test_palette_comes_from_lace(name, neo):
    theme = THEMES[theme_name(name, neo)]
    spec = THEME_SPECS[f"{name}_neo"]
    assert theme[C]["bg_color"][:3] == list(spec.base)[:3]
    assert theme[N]["body_bg"][:3] == list(spec.surface)[:3]
    assert theme[N]["body_text_color"][:3] == list(spec.text)[:3]
    assert theme[N]["header_bg"] == theme[N]["header_color_palette"][0]
    assert theme[N]["outline_color"][3] == 255     # neo border, never the
                                                    # transparent classic one


@all_themes
def test_solid_body_gradient_header(name, neo):
    node = THEMES[theme_name(name, neo)][N]
    assert node["body_gradient_enabled"] is False
    assert node["header_gradient_enabled"] is True


@all_themes
def test_geometry_is_the_preset(name, neo):
    geometry = GEOMETRY_NEO if neo else GEOMETRY_BASIC
    theme = THEMES[theme_name(name, neo)]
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


@all_themes
def test_header_palette_is_twelve_distinct_opaque_colours(name, neo):
    palette = THEMES[theme_name(name, neo)][N]["header_color_palette"]
    assert len(palette) == 12
    assert len({tuple(c) for c in palette}) == 12
    assert all(c[3] == 255 for c in palette)


@all_themes
def test_title_reads_on_every_header(name, neo):
    theme = THEMES[theme_name(name, neo)]
    assert theme[N]["title_text_color"] == TITLE_INK
    for c in theme[N]["header_color_palette"]:
        assert contrast_ratio(TITLE_INK, c) >= 3.0


@all_themes
def test_body_text_reads_on_the_body(name, neo):
    node = THEMES[theme_name(name, neo)][N]
    if THEME_SPECS[name].is_light:
        assert _lum(node["body_text_color"]) < _lum(node["body_bg"])
    else:
        assert _lum(node["body_text_color"]) > _lum(node["body_bg"])


@all_themes
def test_grid_has_the_same_visible_contrast(name, neo):
    canvas = THEMES[theme_name(name, neo)][C]
    ratio = contrast_ratio(canvas["grid_color"], canvas["bg_color"])
    assert GRID_CONTRAST <= ratio <= 1.35


def _grip_seen(node, key):
    """Worst (body, outline) contrast of a grip colour over every header."""
    from weave.themes.basic_themes import _SHARED
    tint = _SHARED[N]["resize_handle_tint_strength"]
    body = node["body_bg"]
    outs = [_outline_of(h) for h in node["header_color_palette"]]
    seen = [mix_rgb(node[key], o, tint) for o in outs]
    return (min(contrast_ratio(s, body) for s in seen),
            min(contrast_ratio(s, o) for s, o in zip(seen, outs, strict=True)))


@all_themes
def test_grip_stands_off_body_and_outline(name, neo):
    node = THEMES[theme_name(name, neo)][N]
    rest_body, rest_out = _grip_seen(node, "resize_handle_color")
    hover_body, _ = _grip_seen(node, "resize_handle_hover_color")
    assert hover_body > rest_body * 1.2          # hover is a further step
    if THEME_SPECS[name].is_light:
        # Light bodies and dark outlines squeeze the grip between them:
        # the body target holds, and hover never jumps to the text colour.
        assert rest_body >= GRIP_REST_LIGHT[0]
        assert hover_body < 6.0
    else:
        assert rest_body >= GRIP_REST[0] and rest_out >= GRIP_REST[1]


@pytest.mark.parametrize("name", [n for n in BASIC_NAMES if THEME_SPECS[n].is_light])
def test_traces_stand_off_light_grounds(name):
    theme = THEMES[name]
    ground = theme[C]["bg_color"]
    for c in theme[T]["trace_color_palette"]:
        if relative_luminance(c) > relative_luminance(ground):
            assert contrast_ratio(c, ground) >= 1.4
        else:
            assert contrast_ratio(c, ground) >= 1.8


def test_slate_yellows_stay_yellow():
    # Darkening a yellow on slate's mid ground gives olive; it goes up instead.
    traces = THEMES["slate"][T]["trace_color_palette"]
    for index in (58, 59, 64):          # DateTime, String, Enum
        h, s, v = colorsys.rgb_to_hsv(*(x / 255 for x in traces[index][:3]))
        assert 40 <= h * 360 <= 60 and v == 1.0 and s > 0.8


def _mean_saturation(theme):
    sats = [_hsv(c)[1] for c in THEMES[theme][T]["trace_color_palette"]]
    chromatic = [s for s in sats if s > 0.25]
    return sum(chromatic) / len(chromatic)


@pytest.mark.parametrize("neo", [False, True])
def test_mid_and_light_traces_are_lifted(neo):
    sat = {n: _mean_saturation(theme_name(n, neo))
           for n in ("dark", "slate", "caramel", "neutral", "cream", "light")}
    # slate / caramel most, neutral / cream / light a little, dark not.
    assert min(sat["slate"], sat["caramel"]) >         max(sat["neutral"], sat["cream"], sat["light"])
    assert min(sat["neutral"], sat["cream"], sat["light"]) > sat["dark"] + 0.03


def test_mocha_headers_sit_between_mocha_and_warm():
    first = THEMES["mocha"][N]["header_color_palette"][0]
    accent = THEME_SPECS["mocha_neo"].accent
    for i in range(3):
        lo, hi = sorted((accent[i], WARM_HEADER_PALETTE[0][i]))
        assert lo - 1 <= first[i] <= hi + 1
    assert first[:3] not in (list(accent)[:3], WARM_HEADER_PALETTE[0][:3])


def test_mocha_traces_keep_the_type_hue_and_blend_toward_warm():
    base = BASE_DEFAULTS[T]["trace_color_palette"]
    traces = THEMES["mocha"][T]["trace_color_palette"]
    assert len(traces) == len(base)
    for i in (24, 59, 125, 166, 207):             # Bool, String, Int, Float, List
        h, s, _ = _hsv(traces[i])
        hb, sb, _ = _hsv(base[i])
        _, sw, _ = _hsv(WARM_TRACE_PALETTE[i])
        assert abs(h - hb) < 0.02
        assert min(sb, sw) - 0.01 <= s <= max(sb, sw) + 0.01


@pytest.mark.parametrize("name", ["mocha", "dark", "midnight"])
@pytest.mark.parametrize("key,cat", [("header_color_palette", N), ("trace_color_palette", T)])
def test_neo_colours_are_more_vibrant(name, key, cat):
    basic = build_basic_theme(name, False)[cat][key]
    neo = build_basic_theme(name, True)[cat][key]
    # Near-greys can round to the same 8-bit colour; judge real colours.
    chromatic = [(b, n) for b, n in zip(basic, neo, strict=True) if _hsv(b)[1] > 0.25]
    assert chromatic
    assert all(_hsv(n)[1] > _hsv(b)[1] for b, n in chromatic)


def test_per_basic_theme_covers_every_theme():
    seen = per_basic_theme(lambda name, p, neo: {"name": name, "neo": neo})
    assert set(seen) == set(THEMES)
    assert seen["cream_neo"] == {"name": "cream", "neo": True}


def test_custom_categories_have_every_theme():
    from weave.library.code.widgets.code_syntax.styles import _CODESYNTAX_THEME_OVERRIDES
    assert set(_CODESYNTAX_THEME_OVERRIDES) == set(THEMES)
    assert _CODESYNTAX_THEME_OVERRIDES["cream"]["keyword_color"] != \
        _CODESYNTAX_THEME_OVERRIDES["dark"].get("keyword_color")
    assert _CODESYNTAX_THEME_OVERRIDES["mocha"]["keyword_color"] == [240, 140, 70, 255]


def test_every_registered_category_covers_every_theme():
    # The registrations that ship with Weave, imported so they register.
    import weave.library.code.widgets.code_syntax.styles  # noqa: F401
    import weave.library.pyqt_theme_plot  # noqa: F401
    import weave.widgets.example_custom_widget  # noqa: F401
    from weave.themes.style_registry import _theme_overrides_for, get_registered

    registered = set(get_registered())
    assert {c.name for c in registered} >= {
        "CODESYNTAX", "PLOTSTYLE", "STATUS_BADGE", "SIMPLE_PANEL"}
    for theme in THEMES:
        assert set(_theme_overrides_for(theme)) >= registered, theme


@all_themes
def test_plot_series_stand_off_the_ground(name, neo):
    from weave.library.pyqt_theme_plot import (
        _PLOTSTYLE_THEME_OVERRIDES, SERIES_CONTRAST, SERIES_COUNT)

    style = _PLOTSTYLE_THEME_OVERRIDES[theme_name(name, neo)]
    series = style["series_colors"]
    assert len(series) == SERIES_COUNT and style["primary_line_color"] == series[0]
    assert all(contrast_ratio(c[:3], style["bg_color"][:3]) >= SERIES_CONTRAST
               for c in series)
    hues = [round(_hsv(c)[0] * 360) for c in series]
    assert len(set(hues)) == SERIES_COUNT
    # Neighbours sit far apart on the hue circle.
    gaps = [min(abs(a - b), 360 - abs(a - b)) for a, b in zip(hues, hues[1:], strict=False)]
    assert min(gaps) > 90
    assert style["line_width"] == (2.5 if neo else 2.0)
