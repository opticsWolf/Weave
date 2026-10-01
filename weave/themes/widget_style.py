# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

The Qt widget style Weave paints with: Lace's ``LaceStyle``.

``LaceStyle`` is a flat, vector-drawn Fusion (a ``QProxyStyle`` over
Fusion).  It reads its colours from the palette, like Fusion, and draws
with paths rather than pixmaps, so widgets embedded in the canvas through
``QGraphicsProxyWidget`` stay sharp at any zoom.

Its shape knobs (control radius, scroll-bar mode, contrast floor, focus
ring, outline strength and contrast, field outlines, splitter grip) are the active Lace
dock theme's CORE tokens.  Lace's ``DockThemeBridge`` pushes them into the
style *it* paints its target with; the styles Weave creates here (the app
style from ``AppThemeBridge`` and the shared node-widget style) are kept
in step by one subscriber on Lace's style manager instead, so they follow
a theme switch whether or not a ``DockManager`` exists.
"""

from __future__ import annotations

from typing import Any, Dict, List, Optional

import shiboken6
from PySide6.QtCore import QObject

from lace.dock_style_manager import get_dock_style_manager
from lace.dock_theme import DockStyleCategory
from lace.lace_style import LaceStyle

#: Style name that selects LaceStyle wherever Weave takes a style name.
LACE_STYLE_NAME = "lace"

# CORE token -> LaceStyle default, the same pairs Lace's DockThemeBridge reads.
_TOKEN_DEFAULTS = (
    ("control_radius", 4),
    ("scrollbar", "expanding"),
    ("contrast", "normal"),
    ("focus_width", 2.0),
    ("outline_strength", 0.22),
    ("field_outline", True),
    ("outline_contrast", "auto"),
    ("splitter_length", 50),
)

_styles: List[LaceStyle] = []


def theme_style_tokens() -> Dict[str, Any]:
    """The active dock theme's LaceStyle knobs."""
    sm = get_dock_style_manager()
    return {key: sm.get(DockStyleCategory.CORE, key, default)
            for key, default in _TOKEN_DEFAULTS}


def _live_styles() -> List[LaceStyle]:
    _styles[:] = [s for s in _styles if shiboken6.isValid(s)]
    return _styles


class _TokenSync:
    """Lace style-manager subscriber: re-tokens every tracked style."""

    def on_style_changed(self, category: DockStyleCategory,
                         changes: Dict[str, Any]) -> None:
        tokens = theme_style_tokens()
        for style in _live_styles():
            style.set_tokens(**tokens)


# Lace holds subscribers weakly; the module keeps this one alive.
_token_sync: Optional[_TokenSync] = None


def create_widget_style(parent: Optional[QObject] = None) -> LaceStyle:
    """A LaceStyle carrying the current theme's knobs, kept in step with
    later theme switches.

    *parent* should be the widget or application that paints with it:
    ``setStyle`` does not take ownership, so the parent is what keeps the
    C++ style alive exactly as long as its user.
    """
    global _token_sync
    if _token_sync is None:
        _token_sync = _TokenSync()
        get_dock_style_manager().register(_token_sync, DockStyleCategory.CORE)
    style = LaceStyle(**theme_style_tokens())
    if parent is not None:
        style.setParent(parent)
    _live_styles().append(style)
    return style
