# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

Weave - Public enumerations and leaf-level utilities for the node subsystem.

This module is intentionally dependency-light so it can be imported
from any layer without circular-import risk.  The structural enums
live in the Qt-free ``weave.engine.enums`` and are re-exported here
for the Qt layer; only ``highlight_colors`` is Qt-specific.
"""

from PySide6.QtGui import QColor

# ── Enums (re-exported from the headless engine) ────────────────────

from weave.engine.enums import (  # noqa: F401
    NodeState,
    VerticalSizePolicy,
    DisabledBehavior,
)


# ── Utilities ────────────────────────────────────────────────────────

def highlight_colors(color: QColor, b_offset: int, s_offset: int = 0) -> QColor:
    """Adjusts brightness and saturation of a QColor.

    All values cast to int for PySide6 C++ signature safety.

    Args:
        color:    Base colour.
        b_offset: Lightness delta (positive = brighter).
        s_offset: Saturation delta (positive = more saturated).
    """

    h, s, l, a = color.getHsl()

    # Handle achromatic colors (where Hue is -1)
    if h < 0:
        h = 0

    l = int(max(0, min(255, l + b_offset)))
    s = int(max(0, min(255, s + s_offset)))
    return QColor.fromHsl(int(h), s, l, int(a))


#: HSL lightness (0-255) above which a selected body is lightened less,
#: and the offset used there.
BODY_HL_EASE_ABOVE = 240
BODY_HL_EASE = 3
#: Above this a lift reads as white (light: L 251, cream: L 248): darken
#: the body instead.
BODY_HL_INVERT_ABOVE = 244
BODY_HL_INVERT = -3


def body_highlight_offset(color: QColor, b_offset: int) -> int:
    """The lightness offset for a selected node body of *color*.

    A theme's ``hl_body_bg`` lightens the body.  On a near-white body
    (the light themes) that clips to white and the node goes flat, so
    the lift is eased above :data:`BODY_HL_EASE_ABOVE` and turned into a
    slight darkening above :data:`BODY_HL_INVERT_ABOVE`.  An offset that
    already darkens (zero or negative) is left as the theme set it.
    """
    if b_offset <= 0:
        return b_offset
    lightness = color.getHsl()[2]
    if lightness > BODY_HL_INVERT_ABOVE:
        return BODY_HL_INVERT
    if lightness > BODY_HL_EASE_ABOVE:
        return min(b_offset, BODY_HL_EASE)
    return b_offset
