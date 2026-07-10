# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

widget_icon_provider — Theme-aware SVG icon provider for custom widgets.
========================================================================

Per-widget icon provider on top of
:class:`weave.themes.themed_icons.ThemedIconProvider`.  The widget
declares *which* StyleManager schema field provides the icon tint
colour; the provider resolves it lazily on every ``get()`` call so
theme switches propagate naturally.

Why "per-widget"
----------------
:class:`PanelIconProvider` and :class:`NodeIconProvider` are
process-wide singletons because they serve a single, well-known visual
context (dock-panel chrome, node header / menu icons). Custom widgets
have widget-specific icon directories and widget-specific tint
semantics — what counts as "the foreground colour" depends on the
widget's own style schema. A per-instance provider keeps that knowledge
local to the widget without coupling every widget to a global registry
of "which icon goes with which schema field".

Usage
-----
::

    from weave.widgetcore.widget_icon_provider import WidgetIconProvider

    class MyWidget(QWidget):
        def __init__(self):
            self._icons = WidgetIconProvider(
                directory=Path(__file__).parent / "icons",
                category=MY_CATEGORY,
                color_field="fg_color",
            )
            self.btn.setIcon(self._icons.get("play"))

            # Or pull a per-icon tint from a different schema field:
            self._accent_icon = self._icons.get_or_none(
                "star", color_field="accent_color",
            )
"""

from __future__ import annotations

from pathlib import Path
from typing import Any, Optional, Union

from PySide6.QtGui import QIcon

from weave.logger import get_logger
from weave.themes.stylemanager import StyleManager
from weave.themes.themed_icons import (
    FALLBACK_ICON_COLOR, ThemedIconProvider, normalize_color,
)

log = get_logger("WidgetIconProvider")


class WidgetIconProvider(ThemedIconProvider):
    """Per-widget theme-aware SVG icon provider.

    Resolves the tint from a :class:`StyleManager` category field on
    every call.  Adds a per-call ``color_field`` override on top of the
    base :class:`ThemedIconProvider` surface, plus runtime
    reconfiguration via :meth:`set_default_size` /
    :meth:`set_color_field`.

    Parameters
    ----------
    directory : str | Path
        Path to the SVG icon directory (shared loader registry).
    category : StyleCategory | CustomStyleCategory
        The StyleManager category whose schema provides the default
        tint colour.
    color_field : str
        Schema field whose value (a ``QColor``) is the default tint.
    default_size : int
        Default logical pixel size for icons (overridable per call).
    fallback_color : str
        Hex colour used when the schema lookup fails.

    Raises
    ------
    FileNotFoundError
        If *directory* does not exist.  Wrap construction in try/except
        if your widget supports running without icons.
    """

    def __init__(
        self,
        directory: Union[str, Path],
        category: object,
        *,
        color_field: str = "fg_color",
        default_size: int = 16,
        fallback_color: Optional[str] = None,
    ) -> None:
        self._category = category
        self._color_field = color_field
        super().__init__(
            directory=directory,
            size=default_size,
            color_resolver=self._schema_color,
            fallback_color=fallback_color or FALLBACK_ICON_COLOR,
        )

    # ── Colour resolution ────────────────────────────────────────────

    def _schema_color(self, field: Optional[str] = None) -> str:
        """Tint from the configured StyleManager category field."""
        field = field or self._color_field
        try:
            value = StyleManager.instance().get(self._category, field)
        except Exception as e:
            log.debug(f"_schema_color: StyleManager.get failed for "
                      f"'{field}': {e}")
            return self._fallback_color
        return normalize_color(value, self._fallback_color)

    # ── Public API (adds per-call color_field) ───────────────────────

    def get(
        self,
        name: str,
        *,
        color:        Any = None,
        color_field:  Optional[str] = None,
        size:         Optional[int] = None,
    ) -> QIcon:
        """Return a tinted ``QIcon`` for *name*.

        ``color`` (explicit hex/QColor) beats ``color_field`` (schema
        field override) beats the provider's default ``color_field``.
        Raises ``KeyError`` if no SVG with *name* was preloaded.
        """
        return self._loader.get(
            name=name,
            color=self._resolve(color, color_field),
            size=size if size is not None else self._size,
        )

    def get_or_none(
        self,
        name: str,
        *,
        color:        Any = None,
        color_field:  Optional[str] = None,
        size:         Optional[int] = None,
    ) -> Optional[QIcon]:
        """Like :meth:`get`, but returns ``None`` instead of raising."""
        return self._loader.get_or_none(
            name=name,
            color=self._resolve(color, color_field),
            size=size if size is not None else self._size,
        )

    def _resolve(self, explicit: Any, field_override: Optional[str]) -> str:
        if explicit is not None:
            hex_color = normalize_color(explicit, "")
            if hex_color:
                return hex_color
        return self._schema_color(field_override)

    # ── Reconfiguration ──────────────────────────────────────────────

    def set_default_size(self, size: int) -> None:
        """Change the default size for subsequent ``get()`` calls."""
        self._size = size

    def set_color_field(self, field: str) -> None:
        """Change the default schema field used for tint resolution."""
        self._color_field = field
