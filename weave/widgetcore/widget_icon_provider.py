# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

widget_icon_provider — Theme-aware SVG icon provider for custom widgets.
========================================================================

Per-widget icon provider that pairs the shared :class:`SvgIconLoader`
cache with a :class:`StyleManager` custom category. The widget declares
*which* schema field provides the icon tint colour; the provider
resolves it lazily on every ``get()`` call so theme switches propagate
naturally without any explicit cache flushing.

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

Cost is negligible: each provider is a thin wrapper around the shared
``SvgIconLoader`` (obtained via :func:`get_or_create_loader`), so 100
widgets pointing at the same directory still share one SVG source cache
and one tinted-icon cache.

No subscription, no flush
-------------------------
The provider does **not** subscribe to ``StyleManager.theme_changed``.
It doesn't need to: ``SvgIconLoader``'s cache key is
``(name, color, size)``, so a theme change just produces a cache miss
on the next call (with the new colour) and a fresh tinted icon. Old
entries become orphaned in the shared cache; this is the same trade-off
:class:`PanelIconProvider` and :class:`NodeIconProvider` have today and
is fine for any reasonable theme-switch frequency.

The widget's own ``StyleManager`` subscription (via
``StyleManager.instance().register(self, MY_CATEGORY)``) drives
``on_style_changed`` → ``_refresh_style()``, which calls
``provider.get(...)`` again and pulls the new colour through. One
subscription per widget; the provider piggybacks.

Usage
-----
::

    from dataclasses import dataclass, field
    from typing import List
    from pathlib import Path

    from weave.stylemanager import StyleManager
    from weave.themes.style_registry import register_style_category
    from weave.themes.widget_icon_provider import WidgetIconProvider


    # 1. Declare the schema (same pattern as example_custom_widget.py).
    @dataclass
    class MyWidgetStyleSchema:
        fg_color:    List[int] = field(default_factory=lambda: [200, 205, 215, 255])
        accent_color: List[int] = field(default_factory=lambda: [97, 175, 239, 255])
        icon_name:   str = "play"   # which icon to show — schema-controlled

    MY_WIDGET_CATEGORY = register_style_category(
        name="MY_WIDGET",
        schema_cls=MyWidgetStyleSchema,
        theme_overrides={"light": {"fg_color": [40, 40, 40, 255]}},
    )

    # 2. Inside the widget:
    class MyWidget(QWidget):
        def __init__(self, parent=None):
            super().__init__(parent)
            self._sm = StyleManager.instance()
            self._sm.register(self, MY_WIDGET_CATEGORY)

            self._icons = WidgetIconProvider(
                directory   = Path(__file__).parent / "icons",
                category    = MY_WIDGET_CATEGORY,
                color_field = "fg_color",       # default tint source
                default_size= 16,
            )

            self._refresh_style()

        def on_style_changed(self, category, changes):
            if category == MY_WIDGET_CATEGORY:
                self._refresh_style()
                self.update()

        def _refresh_style(self):
            s = self._sm.get_all(MY_WIDGET_CATEGORY)
            self._icon = self._icons.get_or_none(s["icon_name"])
            # Or pull a per-icon tint from a different schema field:
            self._accent_icon = self._icons.get_or_none(
                "star", color_field="accent_color",
            )
"""

from __future__ import annotations

from pathlib import Path
from typing import List, Optional, Union, Any

from PySide6.QtGui import QColor, QIcon

from weave.logger import get_logger
from weave.themes.icon_loader import SvgIconLoader, get_or_create_loader
from weave.stylemanager import StyleManager

# Import only for type hints; avoids hard coupling to style_registry's
# concrete CustomStyleCategory type and lets callers pass either a
# StyleCategory enum value or a CustomStyleCategory token.
try:
    from weave.themes.style_registry import CustomStyleCategory  # noqa: F401
except ImportError:
    CustomStyleCategory = object  # type: ignore[assignment, misc]

log = get_logger("WidgetIconProvider")


# ============================================================================
# WidgetIconProvider
# ============================================================================

class WidgetIconProvider:
    """Per-widget theme-aware SVG icon provider.

    Wraps the shared :class:`SvgIconLoader` registry and resolves the
    icon tint colour from a :class:`StyleManager` category field on
    every ``get()`` call. The widget owns the directory and the
    colour-resolution policy; theme changes propagate through the
    widget's own ``on_style_changed`` callback (which calls
    ``provider.get(...)`` again with the new colour).

    Parameters
    ----------
    directory : str | Path
        Path to the SVG icon directory. Loaded once via
        :func:`get_or_create_loader`; multiple providers pointing at the
        same directory share one source cache.
    category : StyleCategory | CustomStyleCategory
        The :class:`StyleManager` category whose schema provides the
        default tint colour for icons returned by ``get()``.
    color_field : str
        Name of the schema field whose value (a ``QColor``) is used as
        the default tint. Per-call ``color`` or ``color_field`` arguments
        on ``get()`` override this.
    default_size : int
        Default logical pixel size for icons (overridable per-call).
    fallback_color : str
        Hex colour used when the schema lookup fails (e.g. because the
        category was unregistered). Defaults to a neutral light grey
        that's visible on most dark themes.

    Raises
    ------
    FileNotFoundError
        If *directory* does not exist (propagated from
        :class:`SvgIconLoader`). Wrap construction in try/except if your
        widget supports running without icons.
    """

    _DEFAULT_FALLBACK = "#C8CDD7"

    def __init__(
        self,
        directory: Union[str, Path],
        category: object,
        *,
        color_field: str = "fg_color",
        default_size: int = 16,
        fallback_color: Optional[str] = None,
    ) -> None:
        self._loader: SvgIconLoader = get_or_create_loader(directory)
        self._category               = category
        self._color_field            = color_field
        self._default_size           = default_size
        self._fallback_color         = fallback_color or self._DEFAULT_FALLBACK

        log.debug(
            f"WidgetIconProvider: ready (directory='{self._loader._path}', "
            f"category={category!r}, color_field='{color_field}', "
            f"default_size={default_size}px)"
        )

    # ------------------------------------------------------------------
    # Colour resolution
    # ------------------------------------------------------------------

    @staticmethod
    def _normalize_color(color: Any, fallback: str) -> str:
        """Safely convert a QColor (or raw hex string/list) to a hex string."""
        if isinstance(color, QColor) and color.isValid():
            return color.name()
        if isinstance(color, str) and color.startswith("#"):
            return color
        if isinstance(color, (list, tuple)) and len(color) >= 3:
            return QColor(int(color[0]), int(color[1]), int(color[2])).name()
        return fallback

    def _resolve_color(
        self,
        explicit: Any,
        field_override: Optional[str],
    ) -> str:
        """Resolve the tint hex string to use for the next icon render.

        Priority:
            1. *explicit* hex string (full caller override).
            2. Schema field named *field_override*, then the provider's
               configured ``color_field``.
            3. Provider's ``fallback_color``.
        """
        if explicit is not None:
            hex_color = self._normalize_color(explicit, fallback="")
            if hex_color:
                return hex_color

        field = field_override or self._color_field
        try:
            value = StyleManager.instance().get(self._category, field)
        except Exception as e:
            log.debug(f"_resolve_color: StyleManager.get failed for '{field}': {e}")
            return self._fallback_color

        return self._normalize_color(value, self._fallback_color)

    # ------------------------------------------------------------------
    # Public API
    # ------------------------------------------------------------------

    def get(
        self,
        name: str,
        *,
        color:        Any = None,
        color_field:  Optional[str] = None,
        size:         Optional[int] = None,
    ) -> QIcon:
        """Return a tinted ``QIcon`` for *name*.

        Parameters
        ----------
        name : str
            Icon stem (case-insensitive).
        color : str | None
            Explicit hex override (e.g. ``"#3498db"``). Highest priority.
        color_field : str | None
            Schema field name to source the tint from instead of the
            provider's default ``color_field``. Useful when one widget
            uses several different theme colours for different icons
            (e.g. an accent-tinted "star" alongside an fg-tinted "play").
        size : int | None
            Logical pixel size. Defaults to the provider's
            ``default_size``.

        Raises
        ------
        KeyError
            If no SVG with *name* was preloaded.
        """
        return self._loader.get(
            name  = name,
            color = self._resolve_color(color, color_field),
            size  = size if size is not None else self._default_size,
        )

    def get_or_none(
        self,
        name: str,
        *,
        color:        Any = None,
        color_field:  Optional[str] = None,
        size:         Optional[int] = None,
    ) -> Optional[QIcon]:
        """Like :meth:`get`, but returns ``None`` instead of raising.

        Use whenever icons are optional::

            if ic := self._icons.get_or_none(s["icon_name"]):
                self.btn.setIcon(ic)
        """
        return self._loader.get_or_none(
            name  = name,
            color = self._resolve_color(color, color_field),
            size  = size if size is not None else self._default_size,
        )

    def has(self, name: str) -> bool:
        """Return ``True`` if an SVG with *name* was preloaded."""
        return self._loader.has(name)

    @property
    def available(self) -> List[str]:
        """Sorted list of preloaded icon stems."""
        return self._loader.available

    # ------------------------------------------------------------------
    # Reconfiguration
    # ------------------------------------------------------------------

    def set_default_size(self, size: int) -> None:
        """Change the default size for subsequent ``get()`` calls."""
        self._default_size = size

    def set_color_field(self, field: str) -> None:
        """Change the default schema field used for tint resolution."""
        self._color_field = field
