# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

------------------------------------------------------------------------------
EXAMPLE: registering a custom widget with the StyleManager
------------------------------------------------------------------------------

Two patterns are shown:

(1) :class:`StatusBadgeWidget` defines its own bespoke schema with a small
    set of widget-specific fields (text color, dot color, idle/active flags).
    Recommended when the widget's styling needs are distinctive.

(2) :class:`SimplePanel` reuses the pre-built
    :class:`GenericWidgetStyleSchema`. Recommended for ad-hoc widgets that
    just need standard surface / accent / border colors.

Both flavours subscribe to the StyleManager and react to live theme switches
through the standard ``on_style_changed`` callback used by built-in Weave widgets.
"""

from __future__ import annotations

from dataclasses import dataclass, field
from typing import List, Optional, Union

from PySide6.QtCore import Qt
from PySide6.QtGui import QFont, QPainter, QPen, QBrush
from PySide6.QtWidgets import QWidget, QLabel, QVBoxLayout, QFrame

from weave.themes.basic_themes import Palette, mix_rgb, per_basic_theme
from weave.themes.styles import StyleManager
from weave.themes.style_registry import (
    CustomStyleCategory,
    GenericWidgetStyleSchema,
    register_style_category,
    get_fallback_schema,
)


# ============================================================================
# PATTERN 1: BESPOKE SCHEMA
# ============================================================================


@dataclass
class StatusBadgeStyleSchema:
    """Style schema for a small status badge: a coloured dot + label."""

    bg_color: List[int] = field(default_factory=lambda: [40, 42, 54, 255])
    text_color: List[int] = field(default_factory=lambda: [248, 248, 242, 255])
    border_color: List[int] = field(default_factory=lambda: [68, 71, 90, 255])
    border_width: int = 1
    border_radius: int = 8
    padding: int = 6
    dot_size: int = 8
    dot_idle_color: List[int] = field(default_factory=lambda: [98, 114, 164, 255])
    dot_active_color: List[int] = field(default_factory=lambda: [152, 195, 121, 255])
    dot_error_color: List[int] = field(default_factory=lambda: [224, 108, 117, 255])
    font_family: str = "Segoe UI, Helvetica, Arial, sans-serif"
    font_size: int = 9
    font_weight: Union[str, int, QFont.Weight] = "DemiBold"


def _badge_colours(name: str, p: Palette, neo: bool) -> dict:
    """The badge on a basic palette: its surface, text and border; the
    idle dot halfway to the text, the state dots darker on light grounds."""
    return {
        "bg_color": list(p.surface),
        "text_color": list(p.text),
        "border_color": list(p.border),
        "dot_idle_color": mix_rgb(p.text, p.surface, 0.5),
        "dot_active_color": [86, 156, 64, 255] if p.is_light else [152, 195, 121, 255],
        "dot_error_color": [200, 80, 80, 255] if p.is_light else [224, 108, 117, 255],
    }


# Register at module-import time so the schema is available before any
# StatusBadgeWidget gets constructed. The returned token is what we'll pass
# to ``StyleManager.get(...)``, ``StyleManager.register(...)``, etc.
STATUS_BADGE_CATEGORY: CustomStyleCategory = register_style_category(
    name="STATUS_BADGE",
    schema_cls=StatusBadgeStyleSchema,
    # ``defaults`` is the *universal fallback* — used when a theme doesn't
    # override this category. The widget always has working colours.
    defaults={
        # Empty: dataclass field defaults are already correct for dark mode.
    },
    # Per-theme overrides, one per built-in theme, derived from its Lace
    # palette.  A theme that omits this category falls back to
    # ``defaults`` automatically.
    theme_overrides=per_basic_theme(_badge_colours),
)


class StatusBadgeWidget(QWidget):
    """
    Small status badge: a coloured dot + a label, with theme-aware colors.

    States: ``"idle"``, ``"active"``, ``"error"``. The dot color is sourced
    from the corresponding ``dot_<state>_color`` field of the schema.
    """

    def __init__(
        self,
        text: str = "",
        state: str = "idle",
        parent: Optional[QWidget] = None,
    ):
        super().__init__(parent)
        self._text = text
        self._state = state
        self._sm = StyleManager.instance()

        # Subscribe — ``on_style_changed`` will be called on theme switches
        # and on individual ``StyleManager.update(STATUS_BADGE_CATEGORY, ...)``
        # calls.
        self._sm.register(self, STATUS_BADGE_CATEGORY)

        self._refresh_style()

    # ------------------------------------------------------------------------
    # Public state mutators
    # ------------------------------------------------------------------------

    def set_text(self, text: str) -> None:
        if text != self._text:
            self._text = text
            self.update()

    def set_state(self, state: str) -> None:
        if state not in ("idle", "active", "error"):
            raise ValueError(f"unknown state: {state!r}")
        if state != self._state:
            self._state = state
            self.update()

    # ------------------------------------------------------------------------
    # StyleManager subscription callback
    # ------------------------------------------------------------------------

    def on_style_changed(self, category, changes) -> None:
        if category == STATUS_BADGE_CATEGORY:
            self._refresh_style()
            self.update()

    # ------------------------------------------------------------------------
    # Internal: pull current values from StyleManager (Qt-converted)
    # ------------------------------------------------------------------------

    def _refresh_style(self) -> None:
        all_styles = self._sm.get_all(STATUS_BADGE_CATEGORY)
        if not all_styles:
            # Last-resort: the registry's pre-baked fallback. This path is
            # only hit if the category was unregistered (e.g. during teardown).
            fallback = get_fallback_schema(STATUS_BADGE_CATEGORY)
            if fallback is not None:
                # Re-coerce raw lists → QColor for paint code.
                from PySide6.QtGui import QColor as _QC
                self._bg = _QC(*fallback.bg_color)
                self._text_color = _QC(*fallback.text_color)
                self._border_color = _QC(*fallback.border_color)
                self._border_width = fallback.border_width
                self._border_radius = fallback.border_radius
                self._padding = fallback.padding
                self._dot_size = fallback.dot_size
                self._dot_colors = {
                    "idle":   _QC(*fallback.dot_idle_color),
                    "active": _QC(*fallback.dot_active_color),
                    "error":  _QC(*fallback.dot_error_color),
                }
                self._font_family = fallback.font_family
                self._font_size = fallback.font_size
            return

        self._bg = all_styles["bg_color"]
        self._text_color = all_styles["text_color"]
        self._border_color = all_styles["border_color"]
        self._border_width = all_styles["border_width"]
        self._border_radius = all_styles["border_radius"]
        self._padding = all_styles["padding"]
        self._dot_size = all_styles["dot_size"]
        self._dot_colors = {
            "idle":   all_styles["dot_idle_color"],
            "active": all_styles["dot_active_color"],
            "error":  all_styles["dot_error_color"],
        }
        self._font_family = all_styles["font_family"]
        self._font_size = all_styles["font_size"]

    # ------------------------------------------------------------------------
    # Painting
    # ------------------------------------------------------------------------

    def paintEvent(self, event) -> None:
        p = QPainter(self)
        p.setRenderHint(QPainter.Antialiasing, True)
        try:
            r = self.rect().adjusted(0, 0, -1, -1)

            # Pill background
            p.setBrush(QBrush(self._bg))
            p.setPen(QPen(self._border_color, self._border_width))
            p.drawRoundedRect(r, self._border_radius, self._border_radius)

            # Status dot (left-padded)
            cy = r.center().y()
            dot_x = r.x() + self._padding
            dot_color = self._dot_colors.get(self._state, self._dot_colors["idle"])
            p.setBrush(QBrush(dot_color))
            p.setPen(Qt.NoPen)
            p.drawEllipse(
                dot_x,
                cy - self._dot_size // 2,
                self._dot_size,
                self._dot_size,
            )

            # Text (offset past the dot + small gap)
            font = QFont()
            for fam in [s.strip() for s in self._font_family.split(",")]:
                font.setFamily(fam)
                if font.exactMatch():
                    break
            font.setPointSize(self._font_size)
            p.setFont(font)
            p.setPen(QPen(self._text_color))
            text_rect = r.adjusted(
                self._padding + self._dot_size + 6,
                0,
                -self._padding,
                0,
            )
            p.drawText(text_rect, Qt.AlignVCenter | Qt.AlignLeft, self._text)
        finally:
            p.end()

    def sizeHint(self):
        from PySide6.QtCore import QSize
        return QSize(120, 24)

    # ------------------------------------------------------------------------
    # Cleanup
    # ------------------------------------------------------------------------

    def cleanup(self) -> None:
        try:
            self._sm.unregister(self)
        except Exception:
            pass

    def closeEvent(self, event) -> None:
        self.cleanup()
        super().closeEvent(event)


# ============================================================================
# PATTERN 2: REUSING THE GENERIC SCHEMA
# ============================================================================


# Register a category that uses the pre-built generic schema. Useful for
# widgets that don't justify a bespoke dataclass — just want surface, accent,
# state colors with sane defaults.
SIMPLE_PANEL_CATEGORY: CustomStyleCategory = register_style_category(
    name="SIMPLE_PANEL",
    schema_cls=GenericWidgetStyleSchema,
    theme_overrides=per_basic_theme(lambda _name, p, _neo: {
        "bg_color": list(p.surface),
        "fg_color": list(p.text),
        "border_color": list(p.border),
        "panel_color": mix_rgb(p.surface, p.base, 0.5),
        "accent_color": list(p.accent),
    }),
)


class SimplePanel(QFrame):
    """A minimal themed panel using the generic widget schema."""

    def __init__(self, title: str = "", parent: Optional[QWidget] = None):
        super().__init__(parent)
        self._sm = StyleManager.instance()
        self._sm.register(self, SIMPLE_PANEL_CATEGORY)

        self.setFrameShape(QFrame.StyledPanel)
        # Opt out of WidgetCore's ContainerTransparencyFilter: without this,
        # palette_bridge forces "border: none" on QFrames in the node body and
        # the panel's themed border disappears.
        self.setProperty("opaque_bg", True)

        layout = QVBoxLayout(self)
        layout.setContentsMargins(8, 8, 8, 8)
        self._title = QLabel(title)
        layout.addWidget(self._title)

        self._refresh_style()

    def on_style_changed(self, category, changes) -> None:
        if category == SIMPLE_PANEL_CATEGORY:
            self._refresh_style()

    def _refresh_style(self) -> None:
        s = self._sm.get_all(SIMPLE_PANEL_CATEGORY)
        if not s:
            return
        bg = s["bg_color"]
        fg = s["fg_color"]
        border = s["border_color"]
        radius = s["border_radius"]
        self.setStyleSheet(
            f"""
            QFrame {{
                background-color: rgba({bg.red()},{bg.green()},{bg.blue()},{bg.alpha()});
                color: rgba({fg.red()},{fg.green()},{fg.blue()},{fg.alpha()});
                border: {s["border_width"]}px solid rgba({border.red()},{border.green()},{border.blue()},{border.alpha()});
                border-radius: {radius}px;
            }}
            """
        )

    def cleanup(self) -> None:
        try:
            self._sm.unregister(self)
        except Exception:
            pass

    def closeEvent(self, event) -> None:
        self.cleanup()
        super().closeEvent(event)
