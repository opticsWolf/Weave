# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
"""
from __future__ import annotations

from pathlib import Path
from typing import Any, List, Optional, Dict, Tuple

from PySide6.QtCore import Signal, QEvent
from PySide6.QtGui import QIcon
from PySide6.QtWidgets import QPushButton, QWidget

from weave.stylemanager import StyleManager
from weave.themes.core_theme import StyleCategory
from weave.widgetcore.widget_icon_provider import WidgetIconProvider
from weave.panel.mirror_contracts import MirrorContract

_ICON_DIR: Path = Path(__file__).parent.parent / "resources" / "widget_icons"


class SyncButton(QPushButton):
    """
    A QPushButton that mirrors its label, tooltip, icon, and enabled state.
    
    Features:
    - Semantic Mapping: Automatically assigns icons and specific colors (Green/Red) 
      based on the label text.
    - Theme Awareness: Neutral actions follow the StyleManager's label_color.
    - Mirroring: Implements MirrorContract for two-way state synchronization.
    - Display Toggles: Allows selectively disabling the text label or the icon visually
      while maintaining underlying semantic functionality.
    """

    # Semantic Map: "Label": ("icon_name", "hex_color_override_or_None")
    # None for color means "use theme engine default (label_color)"
    SEMANTIC_MAP: Dict[str, Tuple[str, Optional[str]]] = {
        # --- Action & Execution ---
        "Start":    ("player-play", None),
        "Stop":     ("player-stop", "#F44336"),       # Red
        "Play":     ("player-play", None),
        "Pause":    ("player-pause", None),
        "Run":      ("terminal", None),
        "Execute":  ("bolt", None),
        "Apply":    ("check_circle", "#4CAF50"), # Green
        "Commit":   ("git_commit", None),
        "Submit":   ("send", "#4CAF50"),       # Green
        "Send":     ("send", None),

        # --- Decisions & Dialogs ---
        "OK":       ("check", "#4CAF50"),      # Green
        "Cancel":   ("cancel", "#F44336"),      # Red
        "Yes":      ("check", "#4CAF50"),   # Green
        "No":       ("cancel", "#F44336"), # Red
        "Confirm":  ("check", "#4CAF50"),   # Green
        "Deny":     ("cancel", "#F44336"),      # Red
        "Agree":    ("check", "#4CAF50"),  # Green
        "Decline":  ("cancel", "#F44336"),  # Red
        "Ignore":   ("check", None),
        "Dismiss":  ("cancel", None),

        # --- Navigation & Flow ---
        "Next":     ("player-skip-forward", None),
        "Back":     ("player-skip-back", None),
        "Continue": ("player-play", None),
        "Skip":     ("player-skip-forward", None),
        "Home":     ("home", None),
        "Menu":     ("menu-2", None),
        "Finish":   ("list-check", "#4CAF50"),   # Green
        "Done":     ("check", "#4CAF50"),      # Green
        "View":     ("eye", None),
        "Details":  ("info-triangle", None),

        # --- File & System Ops ---
        "Save":     ("device-floppy", "#4CAF50"),       # Green
        "Discard":  ("trash", "#F44336"),# Red
        "Open":     ("folder-open", None),
        "Close":    ("cancel", None),
        "Load":     ("download", None),
        "Eject":    ("player-eject", None),
        "Import":   ("file-import", None),
        "Export":   ("file-export", None),
        "Delete":   ("trash", "#F44336"),     # Red
        "Restore":  ("restore", None),

        # --- Account & Access ---
        "Login":    ("login", None),
        "Logout":   ("logout", None),
        "Sign Up":  ("person_add", None),
        "Register": ("app_registration", None),
        "Join":     ("group_add", None),
        "Leave":    ("group_remove", None),
        "Reset":    ("restart_alt", "#F44336"), # Red
        "Recover":  ("settings_backup_restore", None)
    }

    label_changed   = Signal(str)
    tooltip_changed = Signal(str)
    icon_changed    = Signal()
    enabled_changed = Signal(bool)

    def __init__(self, parent: Optional[QWidget] = None, initial_text: str = "Button", 
                 initial_icon: Optional[str] = None, show_label: bool = True, 
                 show_icon: bool = True) -> None:
        super().__init__(parent)
        
        self._show_label = show_label
        self._show_icon = show_icon
        self._label_text = initial_text
        
        if self._show_label:
            self.setText(initial_text)

        self._sm = StyleManager.instance()
        self._sm.register(self, StyleCategory.NODE)

        self._icons = None
        try:
            self._icons = WidgetIconProvider(
                directory=_ICON_DIR, 
                category=StyleCategory.NODE,
                color_field="body_text_color", 
                default_size=16
            )
        except FileNotFoundError: 
            pass

        # If an icon isn't explicitly provided, check if the text matches a semantic action
        self._icon_name: Optional[str] = initial_icon
        if not self._icon_name and initial_text in self.SEMANTIC_MAP:
            self._icon_name = self.SEMANTIC_MAP[initial_text][0]

        self._refresh_style()

    def changeEvent(self, event: QEvent) -> None:
        super().changeEvent(event)
        if event.type() == QEvent.Type.EnabledChange:
            self.enabled_changed.emit(self.isEnabled())

    def set_show_label(self, show: bool) -> None:
        """Dynamically toggle the text label visibility."""
        if self._show_label != show:
            self._show_label = show
            self.setText(self._label_text if show else "")

    def set_show_icon(self, show: bool) -> None:
        """Dynamically toggle the icon visibility."""
        if self._show_icon != show:
            self._show_icon = show
            self._apply_icon()

    def set_label(self, text: Any) -> None:
        new = "" if text is None else str(text)
        if self._label_text != new:
            self._label_text = new
            self.setText(new if self._show_label else "")
            
            # Auto-update icon and color if label is in semantic map
            if new in self.SEMANTIC_MAP:
                icon_name, _ = self.SEMANTIC_MAP[new]
                self.set_icon_name(icon_name)
            else:
                self._apply_icon() # Refresh current icon tinting logic based on new text
            self.label_changed.emit(new)

    def label(self) -> str: 
        return self._label_text

    def set_tooltip(self, text: Any) -> None:
        new = "" if text is None else str(text)
        if self.toolTip() != new:
            self.setToolTip(new)
            self.tooltip_changed.emit(new)

    def set_icon_name(self, name: Optional[str]) -> None:
        normalised = name or None
        if normalised == self._icon_name: 
            return
        self._icon_name = normalised
        self._apply_icon()

    def icon_name(self) -> Optional[str]: 
        return self._icon_name

    def on_style_changed(self, category, _changes) -> None:
        if category == StyleCategory.NODE: 
            self._refresh_style()

    def _refresh_style(self) -> None:
        s = self._sm.get_all(StyleCategory.NODE)
        if not s: 
            return
        
        # Pull default icon name from schema if none currently set
        if self._icon_name is None:
            schema_default = s.get("icon_name") or None
            if schema_default: 
                self._icon_name = schema_default

        if self._icons is not None:
            self._icons.set_default_size(int(s.get("icon_size", 16)))
        
        self._apply_icon()

    def _apply_icon(self) -> None:
        if self._icons is None or not self._icon_name or not self._show_icon: 
            self.setIcon(QIcon())
            self.icon_changed.emit()
            return

        # Determine if we should use an explicit semantic color or theme color
        explicit_color = None
        current_text = self._label_text
        
        if current_text in self.SEMANTIC_MAP:
            mapped_icon, mapped_color = self.SEMANTIC_MAP[current_text]
            # Only apply the semantic color (Red/Green) if the icon name matches the text's intent
            if mapped_icon == self._icon_name:
                explicit_color = mapped_color

        # If explicit_color is None, WidgetIconProvider falls back to the schema's "label_color"
        icon = self._icons.get_or_none(self._icon_name, color=explicit_color)
        self.setIcon(icon if icon is not None else QIcon())
        self.icon_changed.emit()

    def cleanup(self) -> None:
        try: 
            self._sm.unregister(self)
        except Exception: 
            pass

    # ── Single Source of Truth Contract ──
    __mirror__ = MirrorContract(
        clone              = lambda src, _b: type(src)(
            initial_text=src.label(), 
            initial_icon=src.icon_name(),
            show_label=src._show_label,
            show_icon=src._show_icon
        ),
        read_value         = lambda w: w.label(),
        write_value        = lambda w, v: w.set_label(v),
        value_signal       = "label_changed",
        action_signal      = "clicked",
        display_properties = (
            ("toolTip", "tooltip_changed"), 
            ("icon", "icon_changed"),
            ("enabled", "enabled_changed")
        ),
        default_role       = "internal",
        default_datatype   = "str",
        suppress_on_write  = True
    )