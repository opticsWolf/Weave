# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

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
from typing import Any, Callable, Dict, List, Sequence

from lace.color_science import contrast_ratio, relative_luminance
from lace.dock_custom_theme import THEME_SPECS

from weave.themes.core_theme import BASE_DEFAULTS, StyleCategory
from weave.themes.warm_palettes import WARM_HEADER_PALETTE, WARM_TRACE_PALETTE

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
        # Outline from the header, as the schema default (the grip
        # colours are chosen against it).
        "use_header_color_for_outline": True,
        "outline_derive_lightness": -25,
        "outline_derive_saturation": -25,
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
        # The group's inner outline sits 4.25px in, past the 4px radius:
        # concentric, its corners would be square.
        "group_outline_radius_extra": 1.0,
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
        "group_outline_radius_extra": 0.0,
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


def mix_rgb(a: Sequence[int], b: Sequence[int], t: float, alpha: int = 255) -> List[int]:
    """*a* moved fraction *t* toward *b*, with an explicit alpha."""
    return [round(a[i] + (b[i] - a[i]) * t) for i in range(3)] + [alpha]


def with_alpha(c: Sequence[int], alpha: int) -> List[int]:
    return [int(c[0]), int(c[1]), int(c[2]), alpha]


def hue_palette(accent: Sequence[int], count: int = 12) -> List[List[int]]:
    """*count* header colours at the accent's saturation and value, evenly
    spaced in hue starting from the accent itself."""
    h, s, v = colorsys.rgb_to_hsv(accent[0] / 255, accent[1] / 255, accent[2] / 255)
    out = []
    for i in range(count):
        r, g, b = colorsys.hsv_to_rgb((h + i / count) % 1.0, s, v)
        out.append([round(r * 255), round(g * 255), round(b * 255), 255])
    return out


def _hsv(c: Sequence[int]):
    return colorsys.rgb_to_hsv(c[0] / 255, c[1] / 255, c[2] / 255)


def _rgb(h: float, s: float, v: float, alpha: int = 255) -> List[int]:
    r, g, b = colorsys.hsv_to_rgb(h % 1.0, max(0.0, min(1.0, s)), max(0.0, min(1.0, v)))
    return [round(r * 255), round(g * 255), round(b * 255), alpha]


#: Below this HSV saturation a colour counts as grey: its hue is noise.
_GREY = 0.08


def _blend_hsv(a: Sequence[int], b: Sequence[int], t: float,
               keep_hue: bool = False) -> List[int]:
    """*a* moved fraction *t* toward *b* in HSV, hue along the short arc.
    ``keep_hue`` holds *a*'s hue and blends only saturation and value."""
    ha, sa, va = _hsv(a)
    hb, sb, vb = _hsv(b)
    if sa < _GREY or sb < _GREY:
        return mix_rgb(a, b, t)
    if keep_hue:
        h = ha
    else:
        dh = (hb - ha + 0.5) % 1.0 - 0.5
        h = ha + dh * t
    return _rgb(h, sa + (sb - sa) * t, va + (vb - va) * t)


def _vivid(c: Sequence[int]) -> List[int]:
    """*c* a notch more saturated and brighter: the neo look."""
    h, s, v = _hsv(c)
    if s < _GREY:
        return _rgba(c)
    return _rgb(h, s * _NEO_SATURATION, v * _NEO_VALUE, _rgba(c)[3])


def _calm(c: Sequence[int]) -> List[int]:
    """*c* with room left for neo's lift: saturation held under
    1 / ``_NEO_SATURATION``, so a fully saturated palette (Lace ``dark``)
    still reads a notch calmer on the Basic geometry than on Neo."""
    h, s, v = _hsv(c)
    cap = 1.0 / _NEO_SATURATION
    if s <= cap:
        return _rgba(c)
    return _rgb(h, cap, v, _rgba(c)[3])


def geometry_tone(colours: List[List[int]], neo: bool) -> List[List[int]]:
    return [_vivid(c) if neo else _calm(c) for c in colours]


#: Neo's lift over basic for header and trace colours.
_NEO_SATURATION = 1.12
_NEO_VALUE = 1.03

#: Palettes whose header and trace colours blend toward the warm theme's,
#: and by how much.
_WARM_BLEND = {"mocha": 0.5}

#: Trace saturation lift per palette (before the geometry tone and the
#: light-ground darkening).  Mid and light canvases mute the traces —
#: they are darkened to stand off the ground — so these palettes start
#: from more saturated colours.
_TRACE_VIVID = {
    "slate": 1.3, "caramel": 1.3,
    "neutral": 1.15, "cream": 1.15, "light": 1.15,
}


def _saturate(c: Sequence[int], factor: float) -> List[int]:
    """*c* with its saturation scaled by *factor* (capped at 1); greys
    stay grey."""
    h, s, v = _hsv(c)
    if s < _GREY:
        return _rgba(c)
    return _rgb(h, min(1.0, s * factor), v, _rgba(c)[3])


#: Node titles are light on every basic theme: all eight Lace accents are
#: mid-dark, whatever the ground.
TITLE_INK = [240, 242, 246, 255]

#: Minimum title-on-header contrast (bold title text, WCAG "large").
_TITLE_CONTRAST = 3.0


def _readable(c: Sequence[int], ink: Sequence[int] = TITLE_INK) -> List[int]:
    """*c* darkened (HSV value) until *ink* reads on it: rotating the
    accent's hue to yellow or green at the same value gives a header far
    lighter than the accent."""
    h, s, v = _hsv(c)
    out = _rgba(c)
    while contrast_ratio(ink, out) < _TITLE_CONTRAST and v > 0.2:
        v -= 0.02
        out = _rgb(h, s, v, out[3])
    return out


def _header_palette(name: str, p: Palette, neo: bool) -> List[List[int]]:
    colours = hue_palette(p.accent)
    t = _WARM_BLEND.get(name)
    if t is not None:
        colours = [_blend_hsv(a, b, t) for a, b in zip(colours, WARM_HEADER_PALETTE, strict=True)]
    return [_readable(c) for c in geometry_tone(colours, neo)]


def _trace_palette(name: str, neo: bool) -> List[List[int]]:
    """Trace colours by port-type index.  Each index keeps the default
    palette's hue, so types stay recognisable; the warm blend moves only
    saturation and value (warm's own hues drift off the type colours)."""
    base = BASE_DEFAULTS[StyleCategory.TRACE]["trace_color_palette"]
    t = _WARM_BLEND.get(name)
    if t is None:
        colours = [_rgba(c) for c in base]
    else:
        # Warm carries 259 entries against the default's 256; the tail
        # past the default's last index has no port type to colour.
        colours = [_blend_hsv(c, w, t, keep_hue=True)
                   for c, w in zip(base, WARM_TRACE_PALETTE, strict=False)]
    lift = _TRACE_VIVID.get(name)
    if lift is not None:
        colours = [_saturate(c, lift) for c in colours]
    return geometry_tone(colours, neo)


#: Grid-on-canvas contrast, as Weave's original dark theme had it (1.34).
#: Lace's borders sit only a step off the base (1.07–1.2:1), too faint
#: for 2px dots.
GRID_CONTRAST = 1.335


def _grid_colour(p: Palette) -> List[int]:
    """The canvas base moved toward the text colour until the grid reaches
    ``GRID_CONTRAST`` — the same visibility on every ground, in its tint."""
    for i in range(1, 401):
        c = mix_rgb(p.base, p.text, i / 400)
        if contrast_ratio(c, p.base) >= GRID_CONTRAST:
            return c
    return mix_rgb(p.base, p.text, 1.0)


#: Resize-grip contrast, (against the body, against the node outline), at
#: rest and on hover.  The grip runs along the body corner and across the
#: outline, so it has to stand off both — for every header colour, since
#: the outline is derived from the header.  On light themes the outline
#: can sit on either side of the grip; where no step reaches both, the
#: body target wins and the grip stops there.  Hover is always a further step than rest, by at least
#: ``GRIP_HOVER_STEP`` on the body.
GRIP_REST = (3.5, 1.6)
#: Light bodies wash a thin grip out at the same ratio: a stronger rest.
GRIP_REST_LIGHT = (4.2, 1.6)
GRIP_HOVER = (5.0, 1.3)
GRIP_HOVER_STEP = 1.25


def _outline_of(header: Sequence[int]) -> List[int]:
    """The outline a node derives from *header* (as
    ``NodeConfigMixin._derive_outline_color`` does, in HSL)."""
    node = _SHARED[StyleCategory.NODE]
    h, l, s = colorsys.rgb_to_hls(*(v / 255 for v in header[:3]))
    l = min(1.0, max(0.0, l + node["outline_derive_lightness"] / 255))
    s = min(1.0, max(0.0, s + node["outline_derive_saturation"] / 255))
    return [round(v * 255) for v in colorsys.hls_to_rgb(h, l, s)] + [255]


_GRIP_STEPS = 200


def _grip_contrast(p: Palette, outlines: Sequence[Sequence[int]],
                   step: int) -> tuple:
    """(worst contrast on the body, worst contrast on an outline) of the
    grip *step*/``_GRIP_STEPS`` of the way from body to text, as drawn:
    after its runtime tint toward each outline."""
    tint = _SHARED[StyleCategory.NODE]["resize_handle_tint_strength"]
    grip = mix_rgb(p.surface, p.text, step / _GRIP_STEPS)
    seen = [mix_rgb(grip, o, tint) for o in outlines]
    return (min(contrast_ratio(s, p.surface) for s in seen),
            min(contrast_ratio(s, o) for s, o in zip(seen, outlines, strict=True)))


def _grip_step(p: Palette, outlines: Sequence[Sequence[int]],
               target: Sequence[float], first: int = 1) -> int:
    """The first step from *first* on that reaches *target* (on the body,
    on the outlines); where none does, the first that reaches the body
    target alone — never a jump past the outline to the text colour."""
    body_only = None
    for i in range(first, _GRIP_STEPS + 1):
        on_body, on_outline = _grip_contrast(p, outlines, i)
        if on_body >= target[0]:
            if on_outline >= target[1]:
                return i
            if body_only is None:
                body_only = i
    return _GRIP_STEPS if body_only is None else body_only


def _grip_colours(p: Palette, outlines: Sequence[Sequence[int]]) -> Dict[str, List[int]]:
    """Rest and hover grip colours: body toward text, far enough to stand
    off the body and every outline (``GRIP_REST`` / ``GRIP_REST_LIGHT`` /
    ``GRIP_HOVER``)."""
    rest = _grip_step(p, outlines, GRIP_REST_LIGHT if p.is_light else GRIP_REST)
    on_body = _grip_contrast(p, outlines, rest)[0]
    hover_target = (max(GRIP_HOVER[0], on_body * GRIP_HOVER_STEP), GRIP_HOVER[1])
    hover = _grip_step(p, outlines, hover_target, first=min(rest + 1, _GRIP_STEPS))
    return {
        "resize_handle_color": mix_rgb(p.surface, p.text, rest / _GRIP_STEPS),
        "resize_handle_hover_color": mix_rgb(p.surface, p.text, hover / _GRIP_STEPS),
    }


def _colours(p: Palette) -> ThemeDict:
    """The palette-driven (geometry-free) half of a theme."""
    light = p.is_light
    shade = [0, 0, 0]
    return {
        StyleCategory.CANVAS: {
            "bg_color": list(p.base),
            "grid_color": _grid_colour(p),
        },
        StyleCategory.NODE: {
            "body_bg": list(p.surface),
            "outline_color": list(p.border),
            "title_text_color": list(TITLE_INK),
            "body_text_color": list(p.text),
            "sel_border_color": mix_rgb(p.accent, [0, 0, 0] if light else [255, 255, 255], 0.2),
            "hover_glow_color": with_alpha(p.text, 200),
            "minimize_btn_normal_color": with_alpha(p.text, 192),
            "minimize_btn_hover_color": with_alpha(p.text, 230),
            "minimize_btn_minimized_color": with_alpha(p.text, 160),
            "header_bottom_line_shift": -30 if light else 40,
            "hl_title_bright": 25,          # the title ink is light everywhere
        },
        StyleCategory.PORT: {
            "inner_color": list(p.base),
            "label_color": mix_rgb(p.text, p.surface, 0.2),
            "label_connected_color_shift": -40 if light else 40,
        },
        StyleCategory.TRACE: {
            "outline_color": shade + [32 if light else 64],
            "shadow_color": shade + [24 if light else 48],
            "drag_color": with_alpha(p.text, 200),
            "drag_outline_color": with_alpha(p.base, 64),
            "drag_shadow_color": with_alpha(p.base, 48),
        },
        StyleCategory.MINIMAP: {
            "bg_color": with_alpha(p.surface, 200),
            "border_color": list(p.border),
            "lens_fill_color": with_alpha(p.accent, 40),
            "lens_border_color": with_alpha(p.accent, 110),
            "node_color": mix_rgb(p.border, p.text, 0.25),
            "icon_hover_color": with_alpha(p.text, 30),
            "active_icon_color": mix_rgb(p.text, p.surface, 0.3),
            "text_color": mix_rgb(p.text, p.surface, 0.3),
            "snap_color": with_alpha(p.accent, 140),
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
    p = palette_of(name)
    headers = _header_palette(name, p, neo)
    traces = _trace_palette(name, neo)
    if p.is_light:
        traces = [_on_ground(c, p.base) for c in traces]
    hues: ThemeDict = {
        StyleCategory.NODE: {
            "header_bg": headers[0],
            "header_color_palette": headers,
            **_grip_colours(p, [_outline_of(h) for h in headers]),
        },
        StyleCategory.TRACE: {"trace_color_palette": traces},
    }
    return _merge(_colours(p), hues, _SHARED, geometry)


#: Minimum trace-on-canvas contrast on the light grounds.
_TRACE_CONTRAST = 1.8
#: A colour that stands off the ground by being *lighter* needs less: a
#: bright yellow on a mid-grey canvas reads clearly at this ratio.
_TRACE_CONTRAST_UP = 1.4


def _on_ground(c: Sequence[int], ground: Sequence[int]) -> List[int]:
    """*c* placed so it stands off a light *ground*: the trace palette is
    tuned for dark canvases (white exec lines, bright yellows).

    A colour that can stand off the ground lighter goes to full value; any
    other is darkened. Darkening a yellow on a mid ground (slate) gives
    olive, where full value keeps it yellow."""
    h, s, v = _hsv(c)
    bright = _rgb(h, s, 1.0, _rgba(c)[3])
    if (relative_luminance(bright) > relative_luminance(ground)
            and contrast_ratio(bright, ground) >= _TRACE_CONTRAST_UP):
        return bright
    out = _rgba(c)
    while contrast_ratio(out, ground) < _TRACE_CONTRAST and v > 0.1:
        v -= 0.03
        out = _rgb(h, s, v, out[3])
    return out


def theme_name(name: str, neo: bool) -> str:
    """Weave (and Lace) name of basic palette *name* on a geometry."""
    return f"{name}_neo" if neo else name


#: All sixteen themes: the basics dark → light, then their neo twins.
BASIC_THEMES: Dict[str, ThemeDict] = {
    theme_name(name, neo): build_basic_theme(name, neo)
    for neo in (False, True) for name in BASIC_NAMES
}


def per_basic_theme(
    fn: Callable[[str, Palette, bool], Dict[str, Any]],
) -> Dict[str, Dict[str, Any]]:
    """``{theme name: fn(palette name, palette, neo)}`` for all sixteen
    themes — how a custom style category derives its per-theme overrides
    from the same Lace palettes (see
    ``style_registry.register_style_category``)."""
    return {
        theme_name(name, neo): fn(name, palette_of(name), neo)
        for neo in (False, True) for name in BASIC_NAMES
    }
