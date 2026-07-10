# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

themed_icons — shared core for all theme-aware icon providers.
===============================================================

Before this module, five providers (menu, minimap, node, panel,
widget) each carried private copies of colour normalization, theme
text-colour resolution, ``theme_changed`` cache-flush wiring,
stroke-width injection, and the fallback tint constant.  They now all
build on the helpers here; :class:`ThemedIconProvider` is the common
base for the directory-scoped providers (menu, panel, widget).

Layering: this module sits between the pure ``icon_loader`` (no theme
knowledge) and the per-context providers (menu sizing, node header
contrast, minimap button semantics).
"""

from __future__ import annotations

import re
from pathlib import Path
from typing import Any, Callable, List, Optional, Union

from PySide6.QtGui import QColor, QIcon, QPixmap

from weave.logger import get_logger
from weave.themes.stylemanager import StyleManager, StyleCategory
from weave.themes.icon_loader import SvgIconLoader, get_or_create_loader

log = get_logger("ThemedIcons")

__all__ = [
    "FALLBACK_ICON_COLOR",
    "normalize_color",
    "resolve_theme_text_color",
    "inject_stroke_width",
    "icon_from_pixmap",
    "ThemedIconProvider",
]

#: Neutral light grey used when the theme cannot provide a tint
#: (e.g. during early init before any theme has been applied).
FALLBACK_ICON_COLOR = "#C8CDD7"


def normalize_color(color: Any, fallback: str) -> str:
    """Safely convert a colour value to a hex string.

    Handles the three forms StyleManager values arrive in depending on
    whether coercion has run yet:

    - ``QColor`` — the normal case after theme application.
    - ``str`` starting with ``"#"`` — raw hex from unprocessed config.
    - ``list | tuple`` of 3+ numeric RGB components.

    Returns *fallback* when *color* cannot be interpreted.
    """
    if isinstance(color, QColor) and color.isValid():
        return color.name()          # "#rrggbb"
    if isinstance(color, str) and color.startswith("#"):
        return color
    if isinstance(color, (list, tuple)) and len(color) >= 3:
        return QColor(int(color[0]), int(color[1]), int(color[2])).name()
    return fallback


def resolve_theme_text_color(fallback: str = FALLBACK_ICON_COLOR) -> str:
    """Resolve the active theme's text colour for icon tinting.

    Uses ``StyleCategory.NODE / body_text_color`` (the same field
    ``build_theme_palette`` maps to ``QPalette.WindowText`` /
    ``QPalette.Text``), falling back to ``title_text_color`` then
    *fallback* — so icons always match the surrounding text colour.
    """
    sm = StyleManager.instance()
    for key in ("body_text_color", "title_text_color"):
        hex_color = normalize_color(sm.get(StyleCategory.NODE, key), "")
        if hex_color:
            return hex_color
    return fallback


# Stroke-width injection patterns.
# Attribute form:  stroke-width="1.5"
_SW_ATTR = re.compile(r'stroke-width\s*=\s*"[^"]*"')
# CSS property form inside style="…" or <style> blocks:
# stroke-width: 1.5  /  stroke-width:1.5;  /  stroke-width: 2px
_SW_STYLE = re.compile(r'(stroke-width\s*:\s*)[0-9]*\.?[0-9]+(?:px)?')


def inject_stroke_width(svg: str, width: float) -> str:
    """Replace every ``stroke-width`` declaration in *svg* with *width*.

    Handles both the XML-attribute form (``stroke-width="…"``) and the
    CSS-property form (``stroke-width: …`` inside ``style`` attributes
    or ``<style>`` blocks).  Lets a config value drive the visual
    stroke weight the way it previously drove ``QPen.setWidthF()`` in
    hand-drawn icon painters.
    """
    w = f"{width:.4g}"
    svg = _SW_ATTR.sub(f'stroke-width="{w}"', svg)
    svg = _SW_STYLE.sub(lambda m: f"{m.group(1)}{w}", svg)
    return svg


def icon_from_pixmap(pixmap: QPixmap) -> QIcon:
    """Wrap *pixmap* in a ``QIcon`` via ``addPixmap``.

    ``addPixmap()`` lets Qt inspect ``devicePixelRatio`` directly; the
    ``QIcon(pixmap)`` constructor bypasses that bookkeeping on some
    platform styles and can cause double-scaling.
    """
    icon = QIcon()
    icon.addPixmap(pixmap)
    return icon


class ThemedIconProvider:
    """Theme-tinted icon provider over a directory of SVG files.

    Combines the shared :class:`SvgIconLoader` registry with a tint
    resolver and automatic cache flushing on
    ``StyleManager.theme_changed``.  Subclasses customize by passing a
    *color_resolver* and/or overriding :meth:`_target_size`.

    Parameters
    ----------
    directory : str | Path
        Path to the SVG icon directory (shared loader registry — one
        scan per directory per process).
    size : int
        Default logical icon size in pixels (overridable per call).
    color_resolver : Callable[[], str] | None
        Zero-arg callable returning the current default tint hex.
        ``None`` uses :func:`resolve_theme_text_color`.
    fallback_color : str
        Hex colour used when explicit colour values cannot be
        interpreted.

    Raises
    ------
    FileNotFoundError
        Propagated from ``SvgIconLoader`` if *directory* is missing.
    """

    def __init__(
        self,
        directory: Union[str, Path],
        size: int = 16,
        color_resolver: Optional[Callable[[], str]] = None,
        fallback_color: str = FALLBACK_ICON_COLOR,
    ) -> None:
        self._size = size
        self._fallback_color = fallback_color
        self._color_resolver = color_resolver or resolve_theme_text_color
        self._loader: SvgIconLoader = get_or_create_loader(directory)

        StyleManager.instance().theme_changed.connect(self._on_theme_changed)

        log.debug(
            f"{type(self).__name__}: ready, default size={size}px, "
            f"directory='{self._loader._path}'"
        )

    # ── Theme integration ────────────────────────────────────────────

    def _on_theme_changed(self, _theme_name: str) -> None:
        """Flush tinted-icon cache so the next get() re-tints.

        The SVG source cache is unaffected — files are not re-read.
        """
        self._loader.clear_icon_cache()
        log.debug(f"{type(self).__name__}: cache flushed for theme "
                  f"'{_theme_name}'.")

    # ── Per-call resolution hooks ────────────────────────────────────

    def _resolve_color(self, explicit: Any = None) -> str:
        """Tint for the next render: explicit override or resolver."""
        if explicit is not None:
            hex_color = normalize_color(explicit, "")
            if hex_color:
                return hex_color
        return self._color_resolver()

    def _target_size(self, size: Optional[int]) -> int:
        """Pixel size for the next render.  Subclasses may override
        (e.g. MenuIconProvider queries the live OS menu metric)."""
        return size if size is not None else self._size

    # ── Public API ───────────────────────────────────────────────────

    def get(self, name: str, color: Any = None,
            size: Optional[int] = None) -> QIcon:
        """Return a tinted ``QIcon`` for *name*.

        Raises ``KeyError`` if no SVG with that stem was preloaded.
        """
        return self._loader.get(
            name=name,
            color=self._resolve_color(color),
            size=self._target_size(size),
        )

    def get_or_none(self, name: str, color: Any = None,
                    size: Optional[int] = None) -> Optional[QIcon]:
        """Like :meth:`get`, but returns ``None`` on a missing icon."""
        return self._loader.get_or_none(
            name=name,
            color=self._resolve_color(color),
            size=self._target_size(size),
        )

    def has(self, name: str) -> bool:
        """Return True if *name* was found in the icon directory."""
        return self._loader.has(name)

    @property
    def available(self) -> List[str]:
        """Sorted list of available icon stems."""
        return self._loader.available
