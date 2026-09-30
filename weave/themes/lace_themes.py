# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

Lace theme bridge — the dock chrome follows Weave's theme
=========================================================

`lace-dock` styles its dock chrome (title bars, tabs, splitters,
floating containers, sidebars) through its own theme registry,
independent of Weave's ``StyleManager``.  Weave's built-in themes *are*
Lace's *Basics* and *Basics Neo* themes (``basic_themes``), under the
same names, so the bridge only has to apply Lace's theme of the name
Weave just applied.

:class:`LaceThemeBridge` listens to ``StyleManager.theme_changed`` and
applies the Lace theme of the same name; a Weave theme Lace doesn't know
(a plugin or file theme) leaves the chrome as it is, with a debug note.

Usage
-----
::

    from weave.themes.theme_bridge import AppThemeBridge
    from weave.themes.lace_themes import LaceThemeBridge

    theme_bridges = (AppThemeBridge(), LaceThemeBridge())   # anchors both

    apply_theme("mocha_neo")         # canvas, nodes, AND dock chrome update

Note the anchor: both bridges are PySide6 ``QObject`` s and
``StyleManager`` holds subscribers weakly, so a bridge without a Python
reference (or a QObject parent) is collected immediately — applying its
construction-time theme and then silently stopping.  Hold the tuple (or
parent the bridge to a long-lived QObject).
"""

from __future__ import annotations

from typing import Optional

from PySide6.QtCore import QObject

from lace.dock_custom_theme import DOCK_THEMES
from lace.dock_style_manager import apply_dock_theme

from weave.logger import get_logger
from weave.themes.styles import StyleManager

log = get_logger("LaceThemeBridge")


class LaceThemeBridge(QObject):
    """Keeps Lace's dock chrome in step with Weave's active theme.

    Connects to ``StyleManager.theme_changed`` — the theme-level event
    that fires on every :meth:`StyleManager.apply_theme` — and applies
    the Lace theme of the same name, so the dock chrome is *set together*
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
        StyleManager.instance().theme_changed.connect(self._on_theme_changed)
        if sync_on_start:
            self.apply_current()

    def _on_theme_changed(self, weave_theme_name: str) -> None:
        self.apply_for_weave_theme(weave_theme_name)

    def apply_current(self) -> bool:
        """Apply the Lace theme matching Weave's current theme.

        Returns True when a counterpart theme was applied.
        """
        return self.apply_for_weave_theme(StyleManager.instance().current_theme)

    def apply_for_weave_theme(self, weave_name: str) -> bool:
        """Apply Lace's theme named *weave_name*; a name Lace doesn't
        know is skipped with a debug note — never a forced mismatch."""
        if weave_name not in DOCK_THEMES:
            log.debug(
                f"No lace theme named '{weave_name}' — dock chrome left unchanged."
            )
            return False
        ok = apply_dock_theme(weave_name)
        if ok:
            log.debug(f"Dock chrome synced to weave theme '{weave_name}'.")
        return ok
