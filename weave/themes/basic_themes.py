# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

Weave themes built from Lace's *Basics* palettes.

A theme is a Lace palette crossed with one of two node geometries:

* **Basic** — Lace's classic 4px chassis: tight radii, thin lines, small
  ports.  Used by ``<name>``.
* **Neo** — Lace's 10px card chassis: round cards, heavier lines, big
  ports.  Used by ``<name>_neo``.

Both draw a solid node body and keep the header gradient.  The palettes
are read from ``lace.dock_custom_theme.THEME_SPECS`` rather than copied,
so a lace-dock bump carries palette changes into the canvas as well as
the dock chrome.  See ``docs/LACE_BASIC_THEMES_PLAN.md``.
"""

import colorsys
import math
from dataclasses import dataclass
from typing import Any, Dict, List, Sequence

from lace.dock_custom_theme import THEME_SPECS

from weave.themes.core_theme import StyleCategory

ThemeDict = Dict[StyleCategory, Dict[str, Any]]

#: Lace's basic palettes, dark to light.
BASIC_NAMES = (
    "midnight", "dark", "mocha", "slate",
    "caramel", "neutral", "cream", "light",
)


# ══════════════════════════════════════════════════════════════════════════════
# Geometry presets
# ══════════════════════════════════════════════════════════════════════════════

_SHARED: ThemeDict = {
    StyleCategory.NODE: {
        "body_gradient_enabled": False,
        "header_gradient_enabled": True,
        "header_bottom_line_enabled": True,
        # The grip keeps its own colour, only nudged toward the node's
        # outline (header-derived) colour.
        "resize_handle_tint_enabled": True,
        "resize_handle_tint_source": "outline",
        "resize_handle_tint_strength": 0.25,
    },
}

GEOMETRY_BASIC: ThemeDict = {
    StyleCategory.NODE: {
        "radius": 4,
        "border_width": 1.0,
        "header_height": 24,
        "header_gradient_shift": -12,
        "header_bottom_line_width": 2.0,
        "sel_border_width": 1.5,
        "sel_border_offset": 2.0,
        "sel_glow_width": 6.0,
        "hover_glow_width": 4.0,
        "shadow_offset": 2.0,
        "shadow_blur_radius": 5.0,
        # The grip traces the body's corner: same radius, arc centred on the
        # corner's centre (the offset runs along the diagonal, hence √2).
        # A 4px arc alone is a speck, so the straight legs carry the length.
        "resize_handle_radius": 4,
        "resize_handle_width": 2.0,
        "resize_handle_hover_width": 2.5,
        "resize_handle_offset": -4 * math.sqrt(2),
        "resize_handle_extend": 8,
        "connection_thickness": 2,
    },
    StyleCategory.PORT: {     # the dark theme's (BASE_DEFAULTS) port size
        "radius": 8,
        "inner_radius": 4,
        "offset": 1,
    },
    StyleCategory.TRACE: {
        "width": 2.0,
        "outline_width": 0.75,
        "drag_width": 1.5,
    },
    StyleCategory.MINIMAP: {
        "corner_radius": 4,
        "border_width": 1.0,
        "lens_corner_radius": 2,
        "node_radius": 1.0,
    },
}

GEOMETRY_NEO: ThemeDict = {
    StyleCategory.NODE: {
        "radius": 10,
        "border_width": 2.0,
        "header_height": 28,
        "header_gradient_shift": -22,
        "header_bottom_line_width": 3.0,
        "sel_border_width": 2.0,
        "sel_border_offset": 3.0,
        "sel_glow_width": 10.0,
        "hover_glow_width": 7.0,
        "shadow_offset": 4.0,
        "shadow_blur_radius": 10.0,
        "resize_handle_radius": 10,
        "resize_handle_width": 3.0,
        "resize_handle_hover_width": 3.5,
        "resize_handle_offset": -14,
        "resize_handle_extend": 3,
        "connection_thickness": 3,
    },
    StyleCategory.PORT: {
        "radius": 9,
        "inner_radius": 5,
        "offset": 3,
    },
    StyleCategory.TRACE: {
        "width": 3.5,
        "outline_width": 1.25,
        "drag_width": 2.5,
    },
    StyleCategory.MINIMAP: {
        "corner_radius": 10,
        "border_width": 1.5,
        "lens_corner_radius": 4,
        "node_radius": 3.0,
    },
}


# ══════════════════════════════════════════════════════════════════════════════
# Palette
# ══════════════════════════════════════════════════════════════════════════════

@dataclass(frozen=True)
class Palette:
    """The five Lace colours a basic theme is built from (RGBA lists)."""
    base: List[int]
    surface: List[int]
    border: List[int]
    accent: List[int]
    text: List[int]
    is_light: bool


def _rgba(value: Sequence[int]) -> List[int]:
    rgba = [int(v) for v in value[:4]]
    return rgba + [255] * (4 - len(rgba))


def palette_of(name: str) -> Palette:
    """Lace's palette for basic theme *name*.

    Read from the ``_neo`` spec: the classic spec's border is transparent
    (classic draws no inactive edge), the neo one keeps the real colour.
    """
    spec = THEME_SPECS[f"{name}_neo"]
    return Palette(
        base=_rgba(spec.base),
        surface=_rgba(spec.surface),
        border=_rgba(spec.border),
        accent=_rgba(spec.accent),
        text=_rgba(spec.text),
        is_light=bool(spec.is_light),
    )


def _mix(a: Sequence[int], b: Sequence[int], t: float, alpha: int = 255) -> List[int]:
    """*a* moved fraction *t* toward *b*, with an explicit alpha."""
    return [round(a[i] + (b[i] - a[i]) * t) for i in range(3)] + [alpha]


def _with_alpha(c: Sequence[int], alpha: int) -> List[int]:
    return [int(c[0]), int(c[1]), int(c[2]), alpha]


def _hue_palette(accent: Sequence[int], count: int = 12) -> List[List[int]]:
    """*count* header colours at the accent's saturation and value, evenly
    spaced in hue starting from the accent itself."""
    h, s, v = colorsys.rgb_to_hsv(accent[0] / 255, accent[1] / 255, accent[2] / 255)
    out = []
    for i in range(count):
        r, g, b = colorsys.hsv_to_rgb((h + i / count) % 1.0, s, v)
        out.append([round(r * 255), round(g * 255), round(b * 255), 255])
    return out


def _colours(p: Palette) -> ThemeDict:
    """The palette-driven (geometry-free) half of a theme."""
    light = p.is_light
    ink = [20, 22, 26, 255] if light else [240, 242, 246, 255]
    shade = [0, 0, 0]
    return {
        StyleCategory.CANVAS: {
            "bg_color": list(p.base),
            "grid_color": _mix(p.base, p.border, 0.55),
        },
        StyleCategory.NODE: {
            "header_bg": list(p.accent),
            "header_color_palette": _hue_palette(p.accent),
            "body_bg": list(p.surface),
            "outline_color": list(p.border),
            "title_text_color": ink,
            "body_text_color": list(p.text),
            "sel_border_color": _mix(p.accent, [0, 0, 0] if light else [255, 255, 255], 0.2),
            "hover_glow_color": _with_alpha(p.text, 200),
            "resize_handle_color": _mix(p.border, p.text, 0.3),
            "resize_handle_hover_color": _mix(p.border, p.text, 0.6),
            "minimize_btn_normal_color": _with_alpha(p.text, 192),
            "minimize_btn_hover_color": _with_alpha(p.text, 230),
            "minimize_btn_minimized_color": _with_alpha(p.text, 160),
            "header_bottom_line_shift": -30 if light else 40,
            "hl_title_bright": -25 if light else 25,
        },
        StyleCategory.PORT: {
            "inner_color": list(p.base),
            "label_color": _mix(p.text, p.surface, 0.2),
            "label_connected_color_shift": -40 if light else 40,
        },
        StyleCategory.TRACE: {
            "outline_color": shade + [32 if light else 64],
            "shadow_color": shade + [24 if light else 48],
            "drag_color": _with_alpha(p.text, 200),
            "drag_outline_color": _with_alpha(p.base, 64),
            "drag_shadow_color": _with_alpha(p.base, 48),
        },
        StyleCategory.MINIMAP: {
            "bg_color": _with_alpha(p.surface, 200),
            "border_color": list(p.border),
            "lens_fill_color": _with_alpha(p.accent, 40),
            "lens_border_color": _with_alpha(p.accent, 110),
            "node_color": _mix(p.border, p.text, 0.25),
            "icon_hover_color": _with_alpha(p.text, 30),
            "active_icon_color": _mix(p.text, p.surface, 0.3),
            "text_color": _mix(p.text, p.surface, 0.3),
            "snap_color": _with_alpha(p.accent, 140),
        },
    }


def _merge(*layers: ThemeDict) -> ThemeDict:
    out: ThemeDict = {}
    for layer in layers:
        for category, values in layer.items():
            out.setdefault(category, {}).update(values)
    return out


def build_basic_theme(name: str, neo: bool) -> ThemeDict:
    """The Weave theme for Lace basic palette *name* on the Basic or Neo
    geometry."""
    geometry = GEOMETRY_NEO if neo else GEOMETRY_BASIC
    return _merge(_colours(palette_of(name)), _SHARED, geometry)


#: Themes offered while the direction is reviewed (plan stage 0).  Stage 1
#: replaces this with all of BASIC_NAMES in both geometries.
PREVIEW_THEMES: Dict[str, ThemeDict] = {
    "mocha": build_basic_theme("mocha", neo=False),
    "mocha_neo": build_basic_theme("mocha", neo=True),
}
