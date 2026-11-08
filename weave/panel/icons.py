# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

panel_icon_provider — Theme-aware SVG icon provider for dock panel widgets
===========================================================================

Loads pre-authored SVG files from ``../resources/dock_icons/``, tints
them to the active theme's ``body_text_color``, and caches the
resulting ``QIcon`` objects — all inherited from
:class:`weave.themes.themed_icons.ThemedIconProvider`.

Expected icons
--------------
    lock.svg       — pin-button "pinned / locked" state
    lock-open.svg  — pin-button "unpinned / unlocked" state

Any additional SVG file dropped into the dock_icons directory is
automatically available via ``get()`` / ``get_or_none()`` — no code
changes required.
"""

from __future__ import annotations

from pathlib import Path
from typing import Optional, Union

from PySide6.QtGui import QIcon

from weave.logger import get_logger
from weave.themes.themed_icons import ThemedIconProvider

log = get_logger("PanelIconProvider")


class PanelIconProvider(ThemedIconProvider):
    """Theme-aware SVG icon provider for dock panel chrome.

    Everything (tint resolution from ``body_text_color``, cache flush
    on theme change, get/get_or_none/has/available) comes from
    :class:`ThemedIconProvider`; this class only supplies the default
    directory and size.
    """

    #: Default directory — resolved relative to the weave package.
    _DEFAULT_DIR: Path = Path(__file__).parent.parent / "resources" / "dock_icons"

    def __init__(
        self,
        directory: Optional[Union[str, Path]] = None,
        size: int = 24,
    ) -> None:
        super().__init__(
            directory=Path(directory) if directory is not None else self._DEFAULT_DIR,
            size=size,
        )


# ============================================================================
# Module-level singleton
# ============================================================================

_provider: Optional[PanelIconProvider] = None


def get_panel_icon_provider(
    directory: Optional[Union[str, Path]] = None,
    size: int = 24,
) -> PanelIconProvider:
    """Return the process-wide ``PanelIconProvider`` singleton.

    Parameters are only applied on the **first** call; subsequent calls
    return the existing instance unchanged.  If the icon directory is
    missing, a no-op stub is returned so callers never need to guard
    against ``None``.
    """
    global _provider

    if _provider is None:
        try:
            _provider = PanelIconProvider(directory=directory, size=size)
        except FileNotFoundError as exc:
            log.warning(f"get_panel_icon_provider: {exc} — panel icons disabled.")

            class _NoopProvider:
                def get(self, *a, **kw) -> QIcon:          return QIcon()
                def get_or_none(self, *a, **kw):           return None
                def has(self, *a) -> bool:                 return False
                available: list = []
                def _on_theme_changed(self, *a) -> None:   pass
            _provider = _NoopProvider()  # type: ignore[assignment]

    return _provider
