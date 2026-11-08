# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

menu_icons — theme-tinted icon provider for Weave menus.

``MenuIconProvider`` returns theme-tinted ``QIcon`` objects sized to the
live OS menu metric (``PM_SmallIconSize``) so SVGs are rasterized at the
exact target resolution — no bitmap resampling.

Lives in the ``themes`` layer (not ``canvas``) because menu icons are a
theming concern shared by *both* the canvas context menus and the
widget-layer menus (``weave.widgetcore.menus``).  Keeping it here means the
widget layer no longer has to import ``weave.canvas`` for icons — the
dependency points one way, down into ``themes``.  (Canvas-specific icon
rendering — the minimap provider — stays in ``weave.canvas.icons``.)
"""

from __future__ import annotations

from pathlib import Path
from typing import Optional, Union

from weave.logger import get_logger
from weave.themes.icon_loader import menu_icon_size
from weave.themes.themed_icons import ThemedIconProvider

log = get_logger("MenuIconProvider")


class MenuIconProvider(ThemedIconProvider):
    """Theme-aware icon provider for Weave menus.

    Identical surface to :class:`ThemedIconProvider`
    (``get`` / ``get_or_none`` / ``has`` / ``available``), with one
    refinement: when no explicit ``size`` is passed, the live
    ``menu_icon_size()`` (``QStyle.PM_SmallIconSize``) is queried per
    call so icons are rasterized at the exact OS menu metric — crisp at
    any DPI, consistent with menu text tinted from the same theme
    colour.
    """

    def _target_size(self, size: Optional[int]) -> int:
        return size if size is not None else menu_icon_size()


# ==============================================================================
# Module-level singleton helper
# ==============================================================================

_menu_provider: Optional[MenuIconProvider] = None


def get_menu_icon_provider(
    directory: Union[str, Path, None] = None,
    size:      int = 16,
) -> Optional[MenuIconProvider]:
    """Return the process-wide ``MenuIconProvider`` singleton.

    First call **must** supply *directory*.  Subsequent calls may omit
    it (the existing instance is returned unchanged).

    Returns ``None`` — rather than raising — if the directory does not
    exist or is not yet configured, so callers can treat icons as
    optional without wrapping every call in try/except.
    """
    global _menu_provider

    if _menu_provider is not None:
        return _menu_provider

    if directory is None:
        return None

    try:
        _menu_provider = MenuIconProvider(directory=directory, size=size)
    except FileNotFoundError as exc:
        log.warning(f"get_menu_icon_provider: {exc} — icons disabled.")
        _menu_provider = None

    return _menu_provider
