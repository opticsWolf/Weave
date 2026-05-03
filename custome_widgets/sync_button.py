# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
"""
from __future__ import annotations

from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, List, Optional

from PySide6.QtCore import Signal
from PySide6.QtGui import QIcon
from PySide6.QtWidgets import QPushButton, QWidget

from weave.stylemanager import StyleManager
from weave.themes.style_registry import register_style_category, CustomStyleCategory
from weave.widgetcore.widget_icon_provider import WidgetIconProvider
from weave.panel.mirror_contracts import MirrorContract

@dataclass
class SyncButtonStyleSchema:
    label_color: List[int] = field(default_factory=lambda: [200, 205, 215, 255])
    icon_name: str = ""
    icon_size: int = 16

SYNC_BUTTON_CATEGORY: CustomStyleCategory = register_style_category(
    name="SYNC_BUTTON",
    schema_cls=SyncButtonStyleSchema,
    theme_overrides={"light": {"label_color": [40, 40, 40, 255]}},
)

_ICON_DIR: Path = Path(__file__).parent.parent / "resources" / "sync_button_icons"

class SyncButton(QPushButton):
    """A QPushButton that mirrors its label, tooltip, and icon, and forwards clicks."""

    label_changed   = Signal(str)
    tooltip_changed = Signal(str)
    icon_changed    = Signal()

    def __init__(self, parent: Optional[QWidget] = None, initial_text: str = "Button", initial_icon: Optional[str] = None) -> None:
        super().__init__(initial_text, parent)
        self._sm = StyleManager.instance()
        self._sm.register(self, SYNC_BUTTON_CATEGORY)

        self._icons = None
        try:
            self._icons = WidgetIconProvider(directory=_ICON_DIR, category=SYNC_BUTTON_CATEGORY, color_field="label_color", default_size=16)
        except FileNotFoundError: pass

        self._icon_name: Optional[str] = initial_icon
        self._refresh_style()

    def set_label(self, text: Any) -> None:
        new = "" if text is None else str(text)
        if self.text() != new:
            self.setText(new)
            self.label_changed.emit(new)

    def label(self) -> str: return self.text()

    def set_tooltip(self, text: Any) -> None:
        new = "" if text is None else str(text)
        if self.toolTip() != new:
            self.setToolTip(new)
            self.tooltip_changed.emit(new)

    def set_icon_name(self, name: Optional[str]) -> None:
        normalised = name or None
        if normalised == self._icon_name: return
        self._icon_name = normalised
        self._apply_icon()

    def icon_name(self) -> Optional[str]: return self._icon_name

    def on_style_changed(self, category, _changes) -> None:
        if category == SYNC_BUTTON_CATEGORY: self._refresh_style()

    def _refresh_style(self) -> None:
        s = self._sm.get_all(SYNC_BUTTON_CATEGORY)
        if not s: return
        if self._icon_name is None:
            schema_default = s.get("icon_name") or None
            if schema_default: self._icon_name = schema_default
        if self._icons is not None:
            self._icons.set_default_size(int(s.get("icon_size", 16)))
        self._apply_icon()

    def _apply_icon(self) -> None:
        if self._icons is None or not self._icon_name: self.setIcon(QIcon())
        else:
            icon = self._icons.get_or_none(self._icon_name)
            self.setIcon(icon if icon is not None else QIcon())
        self.icon_changed.emit()

    def cleanup(self) -> None:
        try: self._sm.unregister(self)
        except Exception: pass

    # ── Single Source of Truth Contract ──
    __mirror__ = MirrorContract(
        clone              = lambda src, _b: type(src)(initial_text=src.text(), initial_icon=src.icon_name()),
        read_value         = lambda w: w.text(),
        write_value        = lambda w, v: w.set_label(v),
        value_signal       = "label_changed",
        action_signal      = "clicked",
        display_properties = (("toolTip", "tooltip_changed"), ("icon", "icon_changed")),
        
        # New defaults eliminate node-level boilerplate:
        default_role       = "internal",
        default_datatype   = "str",
        suppress_on_write  = True
    )