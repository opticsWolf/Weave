# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
"""
from __future__ import annotations

from pathlib import Path
from typing import Any, Optional, Dict, Tuple

from PySide6.QtCore import Signal, QEvent, QSize
from PySide6.QtGui import QIcon, QPaintEvent
from PySide6.QtWidgets import (
    QPushButton, QStyle, QStyleOptionButton, QStylePainter, QWidget,
)

from weave.themes.styles import StyleManager
from weave.themes.core_theme import StyleCategory
from weave.widgetcore.icons import WidgetIconProvider
from weave.panel.mirror_contracts import MirrorContract
from weave.widgetcore.binding_policy import ACTION
from weave.widgets.label_collapse import LabelCollapse

_ICON_DIR: Path = Path(__file__).parent.parent / "resources" / "widget_icons"

#: Semantic tones.  A button that destroys reads red, one that commits
#: reads green, and the rest stay on the theme's own label colour --
#: naming them keeps ~140 map entries from drifting apart by a digit.
GREEN: str = "#4CAF50"
RED:   str = "#F44336"
BLUE:  str = "#2196F3"
AMBER: str = "#FFC107"


class SyncButton(LabelCollapse, QPushButton):
    """
    A QPushButton that mirrors its label, tooltip, icon, and enabled state.

    Features:
    - Semantic Mapping: Automatically assigns icons and specific colors (Green/Red)
      based on the label text.
    - Theme Awareness: Neutral actions follow the StyleManager's label_color.
    - Mirroring: Implements MirrorContract for two-way state synchronization.
    - Display Toggles: Allows selectively disabling the text label or the icon visually
      while maintaining underlying semantic functionality.
    - Collapsing Label: squeezed below its labelled width (a narrow
      pane), the button shows its icon alone -- see
      :mod:`weave.widgets.label_collapse`.  On unless ``collapsible``
      or :attr:`COLLAPSE_LABEL` says otherwise.
    """

    # Semantic Map: "Label": ("icon_name", "hex_color_override_or_None")
    # None for color means "use theme engine default (label_color)"
    #
    # The categories are the source of truth and SEMANTIC_MAP is the
    # flattened view of them, so a label cannot exist in a gallery and
    # be missing from the lookup -- they are the same dict.  Icon stems
    # are Tabler outline names resolved against
    # ``weave/resources/widget_icons``; ``tests/test_button_semantics.py``
    # fails if any of them stops resolving.
    SEMANTIC_CATEGORIES: Dict[str, Dict[str, Tuple[str, Optional[str]]]] = {
        "Action & Execution": {
            "Start":     ("player-play", None),
            "Stop":      ("player-stop", RED),
            "Play":      ("player-play", None),
            "Pause":     ("player-pause", None),
            "Resume":    ("player-play", GREEN),
            "Run":       ("terminal", None),
            "Execute":   ("bolt", None),
            "Apply":     ("circle-check", GREEN),
            "Commit":    ("git-commit", None),
            "Submit":    ("send", GREEN),
            "Send":      ("send", None),
            "Retry":     ("refresh-alert", AMBER),
            "Abort":     ("ban", RED),
        },
        "Decisions & Dialogs": {
            "OK":        ("check", GREEN),
            "Cancel":    ("cancel", RED),
            "Yes":       ("check", GREEN),
            "No":        ("cancel", RED),
            "Confirm":   ("check", GREEN),
            "Deny":      ("cancel", RED),
            "Agree":     ("check", GREEN),
            "Decline":   ("cancel", RED),
            "Approve":   ("circle-check", GREEN),
            "Reject":    ("circle-x", RED),
            "Ignore":    ("check", None),
            "Dismiss":   ("cancel", None),
        },
        "Navigation & Flow": {
            "Next":      ("player-skip-forward", None),
            "Back":      ("player-skip-back", None),
            "Previous":  ("player-skip-back", None),
            "Continue":  ("player-play", None),
            "Skip":      ("player-skip-forward", None),
            "Home":      ("home", None),
            "Menu":      ("menu-2", None),
            "Finish":    ("list-check", GREEN),
            "Done":      ("check", GREEN),
            "View":      ("eye", None),
            "Details":   ("info-circle", None),
        },
        "File & System Ops": {
            "New":       ("file-plus", GREEN),
            "Save":      ("device-floppy", GREEN),
            "Save As":   ("device-floppy", None),
            "Discard":   ("trash", RED),
            "Open":      ("folder-open", None),
            "Close":     ("cancel", None),
            "Load":      ("download", None),
            "Eject":     ("player-eject", None),
            "Reload":    ("reload", None),
            "Import":    ("file-import", None),
            "Export":    ("file-export", None),
            "Print":     ("printer", None),
            "Delete":    ("trash", RED),
            "Restore":   ("restore", None),
        },
        "Account & Access": {
            "Login":     ("login", None),
            "Logout":    ("logout", None),
            "Sign Up":   ("user-plus", None),
            "Register":  ("forms", None),
            "Join":      ("users-plus", None),
            "Leave":     ("users-minus", None),
            "Reset":     ("rotate", RED),
            "Recover":   ("history", None),
        },

        # ── Added below: the categories the gallery grew into ─────────
        "Editing": {
            "Undo":      ("arrow-back-up", None),
            "Redo":      ("arrow-forward-up", None),
            "Cut":       ("cut", None),
            "Copy":      ("copy", None),
            "Paste":     ("clipboard", None),
            "Edit":      ("pencil", None),
            "Rename":    ("cursor-text", None),
            "Duplicate": ("copy-plus", None),
            "Add":       ("plus", GREEN),
            "Insert":    ("square-plus", GREEN),
            "Remove":    ("square-minus", RED),
            "Clear":     ("eraser", None),
        },
        "Selection & Search": {
            "Select All": ("select-all", None),
            "Deselect":   ("deselect", None),
            "Invert":     ("flip-horizontal", None),
            "Filter":     ("filter", None),
            "Sort":       ("arrows-sort", None),
            "Search":     ("search", None),
            "Find":       ("search", None),
            "Replace":    ("replace", None),
        },
        "Graph & Canvas": {
            "Connect":    ("plug", GREEN),
            "Disconnect": ("plug-off", RED),
            "Evaluate":   ("bolt", None),
            "Refresh":    ("refresh", None),
            "Rescan":     ("refresh", None),
            "Fit":        ("arrows-maximize", None),
            "Snap":       ("magnet", None),
            "Group":      ("folder-plus", None),
            "Ungroup":    ("folders", None),
        },
        "Data & Transfer": {
            "Upload":     ("cloud-upload", None),
            "Download":   ("cloud-download", None),
            "Sync":       ("refresh-dot", BLUE),
            "Fetch":      ("transfer-in", None),
            "Push":       ("transfer-out", None),
            "Pull":       ("git-pull-request", None),
            "Merge":      ("git-merge", None),
            "Compare":    ("git-compare", None),
            "Validate":   ("checklist", GREEN),
            "Preview":    ("zoom-scan", None),
        },
        "Status & Diagnostics": {
            "Report":     ("report-analytics", None),
            "Diagnose":   ("stethoscope", None),
            "Inspect":    ("microscope", None),
            "Debug":      ("bug", AMBER),
            "Log":        ("list-details", None),
            "Monitor":    ("activity", None),
        },
        "Sharing & Publishing": {
            "Share":      ("share-2", None),
            "Publish":    ("world-upload", GREEN),
            "Unpublish":  ("world-off", RED),
            "Copy Link":  ("link", None),
            "Invite":     ("user-share", None),
            "Email":      ("mail-forward", None),
        },
        "Organisation": {
            "Tag":        ("tag", None),
            "Bookmark":   ("bookmark", None),
            "Pin":        ("pin", None),
            "Flag":       ("flag", AMBER),
            "Archive":    ("archive", None),
            "Unarchive":  ("archive-off", None),
        },
        "Settings & Help": {
            "Settings":    ("settings", None),
            "Preferences": ("adjustments-horizontal", None),
            "Theme":       ("palette", None),
            "Shortcuts":   ("keyboard", None),
            "About":       ("info-circle", None),
            "Help":        ("help-circle", None),
            "Docs":        ("book", None),
            "Tutorial":    ("school", None),
            "Feedback":    ("message-report", None),
            "Report Bug":  ("bug", None),
        },
    }

    #: Flat label -> (icon, colour) lookup.  The class body evaluates the
    #: outermost iterable in class scope, which is why this comprehension
    #: can see SEMANTIC_CATEGORIES at all.
    SEMANTIC_MAP: Dict[str, Tuple[str, Optional[str]]] = {
        label: spec
        for _group in SEMANTIC_CATEGORIES.values()
        for label, spec in _group.items()
    }

    label_changed   = Signal(str)
    tooltip_changed = Signal(str)
    icon_changed    = Signal()
    enabled_changed = Signal(bool)

    def __init__(self, parent: Optional[QWidget] = None, initial_text: str = "Button",
                 initial_icon: Optional[str] = None, show_label: bool = True,
                 show_icon: bool = True, icon_size: int = 16,
                 collapsible: Optional[bool] = None) -> None:
        super().__init__(parent)

        self._show_label = show_label
        self._show_icon = show_icon
        self._label_text = initial_text
        self._icon_size =  icon_size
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
                default_size=self._icon_size
            )
        except FileNotFoundError:
            pass

        # If an icon isn't explicitly provided, check if the text matches a semantic action
        self._icon_name: Optional[str] = initial_icon
        if not self._icon_name and initial_text in self.SEMANTIC_MAP:
            self._icon_name = self.SEMANTIC_MAP[initial_text][0]

        self._refresh_style()
        self._init_label_collapse(collapsible)

    def changeEvent(self, event: QEvent) -> None:
        super().changeEvent(event)
        if event.type() == QEvent.Type.EnabledChange:
            self.enabled_changed.emit(self.isEnabled())

    # ── Collapsing label (LabelCollapse hooks) ──

    def _label_collapses(self) -> bool:
        return (self._show_label and bool(self._label_text)
                and not self.icon().isNull())

    def _icon_only_size(self) -> QSize:
        # QPushButton::sizeHint's own sum for an icon and no text.
        opt = QStyleOptionButton()
        self.initStyleOption(opt)
        opt.text = ""
        contents = QSize(opt.iconSize.width() + 4, opt.iconSize.height())
        return self.style().sizeFromContents(
            QStyle.ContentsType.CT_PushButton, opt, contents, self)

    def paintEvent(self, event: QPaintEvent) -> None:  # noqa: N802
        if not self.is_collapsed():
            super().paintEvent(event)
            return
        # QPushButton::paintEvent, minus the text; text() keeps the label.
        painter = QStylePainter(self)
        opt = QStyleOptionButton()
        self.initStyleOption(opt)
        opt.text = ""
        painter.drawControl(QStyle.ControlElement.CE_PushButton, opt)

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
            self._icons.set_default_size(int(s.get("icon_size", self._icon_size)))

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
            show_icon=src._show_icon,
            collapsible=src.is_collapsible(),
        ),
        read_value         = lambda w: w.label(),
        write_value        = lambda w, v: w.set_label(v),
        value_signal       = "label_changed",
        action_signal      = "clicked",
        display_properties = (
            ("toolTip", "tooltip_changed"),
            ("icon", "icon_changed"),
            ("enabled", "enabled_changed"),
            ("collapsible", "collapsible_changed"),
        ),
        default_role       = "internal",
        default_datatype   = "str",
        default_policy     = ACTION,
        suppress_on_write  = True
    )
