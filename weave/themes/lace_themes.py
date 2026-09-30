# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

Lace theme bridge — Weave's four themes as native lace-dock themes
==================================================================

`lace-dock` styles its dock chrome (title bars, tabs, splitters,
floating containers, sidebars) through its own theme registry —
``lace.dock_custom_theme.THEME_SPECS`` / ``DOCK_THEMES`` — which is
independent of Weave's ``StyleManager``.  Left alone, a dock panel under
``weave.themes`` stays in Lace's stock look while the canvas and nodes
re-theme, which reads as broken chrome.

This module closes that gap in three parts:

1. **Derived specs** — for each of Weave's four themes (``dark``,
   ``light``, ``midnight``, ``warm``) a Lace ``ThemeSpec`` is built from
   the same palette values the canvas and nodes use: canvas background →
   dock base, node body → dock surface, node body text → dock text,
   node header colour → dock accent, node outline → dock border, node
   selection colour → dock focus border.  The geometry tokens mirror
   Lace's ``Basics`` family (the house defaults), so the Weave themes
   sit next to ``dark``/``light``/``neutral``/``midnight``/``warm``
   without looking like a different design system.

2. **Registry injection** — :func:`register_weave_lace_themes` adds the
   specs to Lace's public registries under ``weave_*`` names and groups
   them as a ``Weave`` group (``theme_groups()``/``theme_choices()`` pick
   them up for menus automatically).  Idempotent: keys that already
   exist are refreshed in place.

3. **The apply bridge** — :class:`LaceThemeBridge` subscribes to the
   same ``StyleManager`` categories as :class:`AppThemeBridge` and, on
   every theme change, applies the matching ``weave_*`` lace theme, so
   the docks are always *set together* with the Weave theme.  Reads
   ``StyleManager.current_theme`` for the name; a weave theme with no
   registered counterpart (e.g. a plugin theme) is skipped with a debug
   note rather than forcing a mismatch.

Usage
-----
::

    from weave.themes.theme_bridge import AppThemeBridge
    from weave.themes.lace_themes import LaceThemeBridge, register_weave_lace_themes

    register_weave_lace_themes()     # inject the four weave_* themes into Lace
    theme_bridges = (AppThemeBridge(), LaceThemeBridge())   # anchors both

    apply_theme("midnight")          # canvas, nodes, AND dock chrome update

Note the anchor: both bridges are PySide6 ``QObject`` s and
``StyleManager`` holds subscribers weakly, so a bridge without a Python
reference (or a QObject parent) is collected immediately — applying its
construction-time theme and then silently stopping.  Hold the tuple (or
parent the bridge to a long-lived QObject).
"""

from __future__ import annotations

from typing import Any, Dict, List, Optional

from PySide6.QtCore import QObject

from lace.dock_custom_theme import DOCK_THEMES, THEME_GROUPS, THEME_SPECS
from lace.dock_style_manager import apply_dock_theme
from lace.dock_theme import ThemeSpec, build_theme

from weave.logger import get_logger
from weave.themes.core_theme import BASE_DEFAULTS, StyleCategory
from weave.themes.basic_themes import PREVIEW_THEMES
from weave.themes.custom_theme import THEMES
from weave.themes.styles import StyleManager

log = get_logger("LaceThemeBridge")

# ══════════════════════════════════════════════════════════════════════════════
# Naming
# ══════════════════════════════════════════════════════════════════════════════

WEAVE_LACE_GROUP: str = "Weave"
"""Theme-group label under which the derived themes appear in Lace menus."""

_PREFIX: str = "weave_"
"""Prefix distinguishing derived themes from Lace's own catalogue."""


def lace_theme_name(weave_theme_name: str) -> str:
    """Lace registry name for *weave_theme_name* (e.g. ``dark`` →
    ``weave_dark``)."""
    return f"{_PREFIX}{weave_theme_name}"


# ══════════════════════════════════════════════════════════════════════════════
# Colour derivation
# ══════════════════════════════════════════════════════════════════════════════

def _resolved(theme_name: str, category: StyleCategory) -> Dict[str, Any]:
    """Weave's resolved palette for *theme_name*/*category*.

    The same merge :class:`StyleManager` performs when applying a theme:
    ``BASE_DEFAULTS`` first, then the theme's own overrides.
    """
    return {
        **BASE_DEFAULTS.get(category, {}),
        **THEMES.get(theme_name, {}).get(category, {}),
    }


def _rgba(values: Any, fallback: List[int]) -> List[int]:
    """Normalise a Weave colour value to a 4-channel RGBA list for Lace."""
    if not isinstance(values, (list, tuple)) or len(values) < 3:
        return list(fallback)
    rgba = [int(values[0]), int(values[1]), int(values[2]), 255]
    if len(values) > 3:
        rgba[3] = int(values[3])
    return rgba


def _is_light(bg: List[int]) -> bool:
    """Relative-luminance heuristic on a canvas background colour."""
    r, g, b = bg[0], bg[1], bg[2]
    return (0.2126 * r + 0.7152 * g + 0.0722 * b) > 128.0


def derive_lace_spec(weave_theme_name: str) -> Optional[ThemeSpec]:
    """Build a Lace ``ThemeSpec`` from one of Weave's themes.

    Returns ``None`` when *weave_theme_name* is not registered in
    Weave's ``THEMES``.
    """
    if weave_theme_name not in THEMES:
        return None

    canvas = _resolved(weave_theme_name, StyleCategory.CANVAS)
    node = _resolved(weave_theme_name, StyleCategory.NODE)

    base = _rgba(canvas.get("bg_color"), [30, 33, 40])
    surface = _rgba(node.get("body_bg"), [38, 41, 46])
    text = _rgba(node.get("body_text_color"), [200, 205, 215])
    accent = _rgba(node.get("header_bg"), [32, 64, 128])
    border = _rgba(node.get("outline_color"), [20, 20, 20])
    # The dock's focus border plays the role of Weave's node selection
    # ring; fall back to the accent when the theme does not define one.
    focus = _rgba(node.get("sel_border_color"), accent)

    return ThemeSpec(
        base=base,
        accent=accent,
        text=text,
        surface=surface,
        border=border,
        focus_border_color=focus,
        is_light=_is_light(base),
        title_mode="darker",
        hover_mode="darker",
        corner_radius=4,
        tab_radius=4,
        border_width=1.5,
        title_margin=0.5,
        content_margin=0.5,
        tab_dimming=True,
    )


# ══════════════════════════════════════════════════════════════════════════════
# Registry injection
# ══════════════════════════════════════════════════════════════════════════════

def registered_weave_lace_themes() -> List[str]:
    """The ``weave_*`` theme keys currently present in Lace's registry."""
    return sorted(name for name in DOCK_THEMES if name.startswith(_PREFIX))


def register_weave_lace_themes() -> List[str]:
    """Inject Weave's themes into Lace's theme registry (idempotent).

    Every theme in Weave's ``THEMES`` gets a derived ``weave_*`` entry in
    Lace's ``THEME_SPECS`` / ``DOCK_THEMES``, grouped under
    :data:`WEAVE_LACE_GROUP`.  Because Lace's ``theme_choices()`` and
    ``theme_groups()`` read the registry at call time, the derived themes
    appear in Lace's theme menus without any further wiring.

    Returns the list of registered Lace theme names.
    """
    names: List[str] = []
    for weave_name in THEMES:
        if weave_name in PREVIEW_THEMES:
            continue    # Lace's own preset of the same name is the counterpart
        spec = derive_lace_spec(weave_name)
        if spec is None:
            continue
        lace_name = lace_theme_name(weave_name)
        THEME_SPECS[lace_name] = spec
        DOCK_THEMES[lace_name] = build_theme(spec)
        names.append(lace_name)

    if names:
        THEME_GROUPS[WEAVE_LACE_GROUP] = tuple(names)
    elif WEAVE_LACE_GROUP in THEME_GROUPS:
        del THEME_GROUPS[WEAVE_LACE_GROUP]
    log.debug(f"Registered lace themes: {names}")
    return names


# ══════════════════════════════════════════════════════════════════════════════
# The apply bridge
# ══════════════════════════════════════════════════════════════════════════════

class LaceThemeBridge(QObject):
    """Keeps Lace's dock chrome in step with Weave's active theme.

    Connects to ``StyleManager.theme_changed`` — the theme-level event
    that fires on every :meth:`StyleManager.apply_theme`, including for
    themes with no per-category overrides (``dark``) — and applies the
    matching ``weave_*`` Lace theme, so the dock chrome is *set together*
    with the canvas and node palette.

    .. note:: Lifetime — the host must keep a reference to the bridge.
       ``StyleManager`` stores subscribers in WeakSets, and a PySide6
       ``QObject`` without a Python reference (or a QObject parent) is
       collected immediately; an unanchored bridge applies its
       construction-time theme and then silently stops syncing.  Anchor
       it::

           theme_bridges = (AppThemeBridge(), LaceThemeBridge())

    Parameters
    ----------
    sync_on_start : bool
        Apply the current Weave theme's lace counterpart immediately on
        construction (default True — mirrors ``AppThemeBridge``).
    parent : QObject | None
        Optional QObject parent to tie the bridge's lifetime to a host.
    """

    def __init__(self, sync_on_start: bool = True, parent: Optional[QObject] = None):
        super().__init__(parent)

        # The theme-level signal carries the theme name directly and is
        # emitted on every apply_theme — including ones that change no
        # per-category values — so it is the one reliable sync source.
        StyleManager.instance().theme_changed.connect(self._on_theme_changed)

        if sync_on_start:
            self.apply_current()

    # ── StyleManager callback ─────────────────────────────────────────────

    def _on_theme_changed(self, weave_theme_name: str) -> None:
        self.apply_for_weave_theme(weave_theme_name)

    # ── Sync ──────────────────────────────────────────────────────────────

    def apply_current(self) -> bool:
        """Apply the lace theme matching Weave's current theme.

        Returns True when a counterpart theme was applied.
        """
        weave_name = StyleManager.instance().current_theme
        return self.apply_for_weave_theme(weave_name)

    def apply_for_weave_theme(self, weave_name: str) -> bool:
        """Apply the ``weave_*`` lace theme derived from *weave_name*.

        Unknown weave themes (no registered counterpart) are skipped
        with a debug note — never a forced mismatch.
        """
        # Themes built from a Lace palette use that Lace preset directly.
        if weave_name in PREVIEW_THEMES:
            lace_name = weave_name
        else:
            lace_name = lace_theme_name(weave_name)
        if lace_name not in DOCK_THEMES:
            log.debug(
                f"No lace counterpart registered for weave theme "
                f"'{weave_name}' — dock chrome left unchanged."
            )
            return False
        ok = apply_dock_theme(lace_name)
        if ok:
            log.debug(f"Dock chrome synced to weave theme '{weave_name}'.")
        return ok
