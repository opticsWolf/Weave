# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

canvas_icon_provider — Menu and minimap icon providers
======================================================

``MenuIconProvider`` returns theme-tinted ``QIcon`` objects for canvas
menus, sized to the live OS menu metric (``PM_SmallIconSize``) so SVGs
are rasterized at the exact target resolution — no bitmap resampling.

``MinimapIconProvider`` renders the minimap's button and minimized
icons as ``QPixmap``s with config-driven tint and stroke weight.

Both build on :mod:`weave.themes.themed_icons` (shared colour
normalization, theme tint resolution, stroke-width injection, and
theme-change cache flushing) and the shared ``SvgIconLoader`` registry
(one directory scan per process).
"""

from __future__ import annotations

from enum import Enum
from pathlib import Path
from typing import Any, Dict, Optional, Tuple, Union

from PySide6.QtCore import QPointF, QRectF
from PySide6.QtGui import QPainter, QPixmap

from weave.logger import get_logger
from weave.themes.stylemanager import StyleManager
from weave.themes.icon_loader import (
    SvgIconLoader, get_or_create_loader, menu_icon_size,
)
from weave.themes.themed_icons import (
    FALLBACK_ICON_COLOR,
    ThemedIconProvider,
    inject_stroke_width,
    normalize_color,
)

log = get_logger("MenuIconProvider")


# ==============================================================================
# Button enum (for minimap icons)
# ==============================================================================

class MinimapButton(Enum):
    NONE  = -1
    RESET =  0
    FIT   =  1
    PIN   =  2
    SNAP  =  3


# ==============================================================================
# MenuIconProvider
# ==============================================================================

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
# MinimapIconProvider
# ==============================================================================

class MinimapIconProvider:
    """Theme-aware SVG icon provider for CanvasMinimap buttons.

    Pixmap-based (the minimap paints directly), with tint and stroke
    weight driven by the live MINIMAP config dict rather than a global
    theme field — which is why this provider does not subclass
    :class:`ThemedIconProvider` but shares its helpers.

    Parameters
    ----------
    directory : str | Path | None
        Path to the SVG icon directory.  ``None`` uses the default
        ``../resources/minimap_icons`` relative to this module.

    Raises
    ------
    FileNotFoundError
        Propagated from ``SvgIconLoader`` if *directory* does not exist.
    """

    # Default icon directory, resolved relative to this source file.
    _DEFAULT_DIR: Path = Path(__file__).parent.parent / "resources" / "minimap_icons"

    # (button, state) → SVG file stem
    _ICON_STEMS: Dict[Tuple[MinimapButton, bool], str] = {
        (MinimapButton.RESET, False): "reset-zoom",
        (MinimapButton.RESET, True):  "reset-zoom",
        (MinimapButton.FIT,   False): "fit-to-content",
        (MinimapButton.FIT,   True):  "fit-to-content",
        (MinimapButton.PIN,   True):  "pin",      # pinned   = active
        (MinimapButton.PIN,   False): "unpin",    # unpinned = inactive
        (MinimapButton.SNAP,  True):  "snapping",
        (MinimapButton.SNAP,  False): "snapping",
    }

    #: SVG stem used when the minimap is in its minimized / icon-only state.
    _MINIMAP_STEM = "minimap"

    def __init__(self, directory: Union[str, Path, None] = None) -> None:
        path = Path(directory) if directory is not None else self._DEFAULT_DIR
        self._loader: SvgIconLoader = get_or_create_loader(path)

        # QPixmap cache: (stem, color_hex, size_px, stroke_width_key) → QPixmap
        # stroke_width_key is a rounded string so floating-point noise doesn't
        # proliferate cache entries (e.g. "1.5" covers 1.4999… and 1.5001…).
        self._pixmap_cache: Dict[Tuple[str, str, int, str], QPixmap] = {}

        # Stems that failed to load — sentinel avoids retrying.
        self._miss_stems: Dict[str, object] = {}
        self._MISS = object()

        StyleManager.instance().theme_changed.connect(self._on_theme_changed)

        log.debug(
            f"MinimapIconProvider: ready, "
            f"directory='{self._loader._path}', "
            f"available={self._loader.available}"
        )

    # ------------------------------------------------------------------
    # Theme integration
    # ------------------------------------------------------------------

    def _on_theme_changed(self, _theme_name: str) -> None:
        """Flush pixmap cache on theme switch."""
        self._pixmap_cache.clear()
        log.debug(f"MinimapIconProvider: pixmap cache flushed for theme "
                  f"'{_theme_name}'.")

    # ------------------------------------------------------------------
    # Colour resolution
    # ------------------------------------------------------------------

    def _resolve_color(
        self,
        btn_type: MinimapButton,
        state: bool,
        config: Dict[str, Any],
    ) -> str:
        """Return the hex tint colour for *btn_type* at *state*.

        Active toggle buttons (PIN pinned, SNAP enabled) use
        ``active_icon_color``; inactive toggles use ``border_color``
        (a faint tint, matching the original painter behaviour).
        Stateless buttons (RESET, FIT) use ``text_color``.
        """
        if btn_type in (MinimapButton.PIN, MinimapButton.SNAP):
            raw = (
                config.get("active_icon_color")
                if state
                else config.get("border_color")
            )
        else:
            raw = config.get("text_color") or config.get("icon_color")

        return normalize_color(raw, FALLBACK_ICON_COLOR)

    # ------------------------------------------------------------------
    # Core rendering
    # ------------------------------------------------------------------

    def _render_cached(
        self,
        stem: str,
        color: str,
        size: int,
        stroke_width: float,
    ) -> Optional[QPixmap]:
        """Tint + stroke-inject + render *stem*, with pixmap caching.

        Returns ``None`` (and remembers the miss) if the SVG is absent.
        """
        if stem in self._miss_stems:
            return None

        sw_key = f"{stroke_width:.3g}"   # "1.5", "2", etc.
        cache_key = (stem, color, size, sw_key)
        pixmap = self._pixmap_cache.get(cache_key)
        if pixmap is not None:
            return pixmap

        raw_svg = self._loader._svg_cache.get(stem.lower())
        if raw_svg is None:
            log.debug(
                f"MinimapIconProvider: stem '{stem}' not found in "
                f"'{self._loader._path}'."
            )
            self._miss_stems[stem] = self._MISS
            return None

        svg = SvgIconLoader._tint_svg(raw_svg, color)
        svg = inject_stroke_width(svg, stroke_width)
        pixmap = SvgIconLoader._render_svg(svg.encode("utf-8"), size)

        self._pixmap_cache[cache_key] = pixmap
        return pixmap

    def for_button(
        self,
        btn_type: MinimapButton,
        config: Dict[str, Any],
        state: bool = False,
    ) -> Optional[QPixmap]:
        """Return a tinted, stroke-weighted ``QPixmap`` for *btn_type*.

        The pixmap is square with side length ``config['icon_size']``
        (logical pixels, DPR = 1).  Results are cached so repeated
        calls are O(1).

        Parameters
        ----------
        btn_type : MinimapButton
            Which button to render.
        config : dict
            The live MINIMAP config dict from ``CanvasMinimap._config``.
            Must contain ``icon_size`` and ``icon_symbol_width``.
        state : bool
            Active / toggled state of the button (used for colour and
            stem selection for PIN / SNAP).

        Returns
        -------
        QPixmap | None
            Rendered pixmap, or ``None`` if the SVG file is missing.
        """
        stem = self._ICON_STEMS.get((btn_type, state))
        if stem is None:
            return None

        return self._render_cached(
            stem,
            color=self._resolve_color(btn_type, state, config),
            size=int(config.get("icon_size", 16)),
            stroke_width=float(config.get("icon_symbol_width", 1.5)),
        )

    # ------------------------------------------------------------------
    # Convenience paint methods (drop-in replacements for old painters)
    # ------------------------------------------------------------------

    def draw_button(
        self,
        painter:  QPainter,
        rect:     QRectF,
        config:   Dict[str, Any],
        btn_type: MinimapButton,
        state:    bool = False,
    ) -> None:
        """Draw the icon for *btn_type* centred inside *rect*.

        Drop-in replacement for the old
        ``IconPainter.paint(painter, rect, config, state)`` call.
        The painter's current transform and clipping are unaffected.
        """
        pixmap = self.for_button(btn_type, config, state)
        if pixmap is None:
            return

        # Centre the pixmap inside the button rect
        x = rect.x() + (rect.width()  - pixmap.width())  / 2.0
        y = rect.y() + (rect.height() - pixmap.height()) / 2.0
        painter.drawPixmap(QPointF(x, y), pixmap)

    def draw_minimized(
        self,
        painter: QPainter,
        vp_rect,            # QRect or QRectF — viewport rect of the minimap widget
        config: Dict[str, Any],
    ) -> None:
        """Draw the ``minimap.svg`` icon centred in *vp_rect*.

        Replaces the hand-drawn map-symbol previously in
        ``CanvasMinimap._draw_minimized_icon()``.  The icon is sized to
        65 % of the smaller viewport dimension so it fills the minimized
        widget comfortably at any ``minimized_size`` config value.

        Tint colour is ``text_color`` (same as the zoom label);
        ``icon_symbol_width`` drives the SVG stroke weight, following
        the same config knob as the button icons.  Missing
        ``minimap.svg`` is a silent no-op.
        """
        color = normalize_color(
            config.get("text_color") or config.get("icon_color"),
            FALLBACK_ICON_COLOR,
        )
        # Size — 65 % of the smaller viewport dimension, minimum 8 px
        size = max(8, int(min(vp_rect.width(), vp_rect.height()) * 0.65))

        pixmap = self._render_cached(
            self._MINIMAP_STEM,
            color=color,
            size=size,
            stroke_width=float(config.get("icon_symbol_width", 1.5)),
        )
        if pixmap is None:
            return

        # Centre the pixmap inside the viewport rect
        cx = vp_rect.x() + (vp_rect.width()  - pixmap.width())  / 2.0
        cy = vp_rect.y() + (vp_rect.height() - pixmap.height()) / 2.0
        painter.drawPixmap(QPointF(cx, cy), pixmap)

    # ------------------------------------------------------------------
    # Diagnostics
    # ------------------------------------------------------------------

    @property
    def available(self) -> list[str]:
        """Sorted list of preloaded icon stems."""
        return self._loader.available

    def missing_stems(self) -> list[str]:
        """Expected icon stems not found on disk (startup diagnostics)."""
        expected = set(self._ICON_STEMS.values()) | {self._MINIMAP_STEM}
        return sorted(s for s in expected if not self._loader.has(s))


# ==============================================================================
# Module-level singleton helpers
# ==============================================================================

_menu_provider: Optional[MenuIconProvider] = None
_minimap_provider: Optional[MinimapIconProvider] = None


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


def get_minimap_icon_provider(
    directory: Union[str, Path, None] = None,
) -> MinimapIconProvider:
    """Return the process-wide ``MinimapIconProvider`` singleton.

    Parameters are only applied on the first call; subsequent calls
    return the existing instance unchanged.
    """
    global _minimap_provider

    if _minimap_provider is None:
        _minimap_provider = MinimapIconProvider(directory=directory)

    return _minimap_provider
