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
from typing import Any, Optional, Dict, Tuple, Union, Iterable

from PySide6.QtCore import Signal, QEvent, QSize, Qt
from PySide6.QtGui import QIcon, QPaintEvent
from PySide6.QtWidgets import (
    QStyle, QStyleOptionToolButton, QStylePainter, QToolButton, QWidget,
)

from weave.themes.styles import StyleManager
from weave.themes.core_theme import StyleCategory
from weave.widgetcore.icons import WidgetIconProvider
from weave.panel.mirror_contracts import MirrorContract
from weave.widgetcore.binding_policy import ACTION
from weave.widgets.label_collapse import LabelCollapse

# Shared icon set under weave/resources — this library package ships no
# icons of its own (parents[3] = the top-level ``weave`` package dir).
_ICON_DIR: Path = Path(__file__).resolve().parents[3] / "resources" / "widget_icons"

#: Semantic tones, shared with :mod:`weave.widgets.sync_button`.  A
#: button that destroys reads red, one that commits reads green, and
#: the rest stay on the theme's own label colour -- naming them keeps
#: ~200 map entries from drifting apart by a digit.
GREEN:  str = "#4CAF50"
RED:    str = "#F44336"
BLUE:   str = "#2196F3"
AMBER:  str = "#FFC107"
PURPLE: str = "#9C27B0"


class SyncToolButton(LabelCollapse, QToolButton):
    """
    A QToolButton that mirrors its label, tooltip, icon, and enabled state.

    Features:
    - Toolbar Optimized: Defaults to Auto-Raise for a flat toolbar appearance.
    - Flexible Geometry: Can be forced to square or rectangular dimensions via the
      'dimensions' parameter (int or Iterable[int, int]).
    - Native Styles: Uses QToolButton's native setToolButtonStyle for toggling text/icons.
    - Semantic Mapping: Automatically assigns icons and specific colors (Green/Red)
      based on the label text.
    - Theme Awareness: Neutral actions follow the StyleManager's label_color.
    - Mirroring: Implements MirrorContract for two-way state synchronization.
    - Collapsing Label: squeezed below its labelled width (a narrow
      pane), a text-beside-icon button shows its icon alone -- see
      :mod:`weave.widgets.label_collapse`.  On unless ``collapsible``
      or :attr:`COLLAPSE_LABEL` says otherwise.
    """

    # Semantic Map: "Label": ("icon_name", "hex_color_override_or_None")
    # None for color means "use theme engine default (label_color)"
    #
    # Categories are the source of truth; SEMANTIC_MAP below is their
    # flattened view, so a label shown in the gallery cannot be missing
    # from the lookup.  Stems are Tabler outline names resolved against
    # ``weave/resources/widget_icons``; ``tests/test_button_semantics.py``
    # fails if any of them stops resolving.
    SEMANTIC_CATEGORIES: Dict[str, Dict[str, Tuple[str, Optional[str]]]] = {
        "File & System Ops": {
            "New":           ("file-plus", GREEN),
            "Open":          ("folder-open", None),
            "Save":          ("device-floppy", GREEN),
            "Save As":       ("device-floppy", None),
            "Close":         ("cancel", None),
            "Print":         ("printer", None),
            "Export":        ("file-export", None),
            "Import":        ("file-import", None),
            "Exit":          ("door-exit", RED),
        },
        "Advanced File Ops": {
            "Markdown":      ("markdown", None),
            "PDF":           ("file-type-pdf", None),
            "Archive":       ("archive", None),
            "Compress":      ("file-type-zip", None),
            "Permissions":   ("lock-access", None),
            "Read Only":     ("lock", None),
        },
        "Edit & Clipboard": {
            "Undo":          ("arrow-back-up", None),
            "Redo":          ("arrow-forward-up", None),
            "Cut":           ("cut", None),
            "Copy":          ("copy", None),
            "Paste":         ("clipboard", None),
            "Edit":          ("pencil", None),
            "Duplicate":     ("copy-plus", None),
            "Find":          ("search", None),
            "Search":        ("search", None),
            "Replace":       ("replace", None),
            "Clear":         ("eraser", None),
            "History":       ("history", None),
        },
        "Text & Formatting": {
            "Bold":          ("bold", None),
            "Italic":        ("italic", None),
            "Underline":     ("underline", None),
            "Strike":        ("strikethrough", None),
            "Align Left":    ("align-left", None),
            "Align Center":  ("align-center", None),
            "Align Right":   ("align-right", None),
            "Justify":       ("align-justified", None),
            "List":          ("list", None),
            "Code":          ("code", None),
            "Link":          ("link", None),
            "Attach":        ("paperclip", None),
        },
        "View & Layout": {
            "Zoom In":       ("zoom-in", None),
            "Zoom Out":      ("zoom-out", None),
            "Fit":           ("arrows-maximize", None),
            "Fullscreen":    ("maximize", None),
            "Refresh":       ("refresh", None),
            "Rescan":        ("refresh", None),
            "Reload":        ("reload", None),
            "Settings":      ("settings", None),
            "Preferences":   ("adjustments", None),
            "Layers":        ("layers-intersect", None),
            "Layout":        ("layout-grid", None),
        },
        "Data & Operations": {
            "Add":           ("plus", GREEN),
            "Remove":        ("minus", RED),
            "Delete":        ("trash", RED),
            "Filter":        ("filter", None),
            "Sort":          ("sort-ascending", None),
            "Sync":          ("refresh-dot", BLUE),
            "Upload":        ("upload", None),
            "Download":      ("download", None),
            "Cloud":         ("cloud", None),
            "Database":      ("database", None),
            "Connect":       ("plug", GREEN),
            "Disconnect":    ("plug-off", RED),
        },
        "Database": {
            "Query":         ("database-search", None),
            "Table":         ("table", None),
            "Schema":        ("hierarchy-2", None),
            "Migration":     ("database-export", None),
            "Backup":        ("database-export", None),
            "Restore":       ("database-import", None),
        },
        "Cloud & DevOps": {
            "Deploy":        ("rocket", PURPLE),
            "Push":          ("arrow-move-up", None),
            "Pull":          ("arrow-move-down", None),
            "Branch":        ("git-branch", None),
            "Commit":        ("git-commit", None),
            "Merge":         ("git-merge", None),
            "Server":        ("server-2", None),
            "API":           ("api", None),
        },
        "Action & Execution": {
            "Start":         ("player-play", GREEN),
            "Stop":          ("player-stop", RED),
            "Force Stop":    ("player-stop", RED),
            "Steer":         ("arrow-forward-up", BLUE),
            "Interrupt":     ("bolt", AMBER),
            "Queue":         ("clock", None),
            "Play":          ("player-play", None),
            "Pause":         ("player-pause", None),
            "Restart":       ("rotate-clockwise", None),
            "Run":           ("terminal", None),
            "Execute":       ("bolt", None),
            "Apply":         ("check", GREEN),
            "Submit":        ("send", GREEN),
            "Send":          ("send", None),
            "Build":         ("hammer", None),
            "Bug":           ("bug", None),
        },
        "Coding & Debug": {
            "Breakpoint":    ("circle-dot", RED),
            "Step Over":     ("arrow-bounce", None),
            "Step Into":     ("arrow-down-right", None),
            "Step Out":      ("arrow-up-left", None),
            "Log":           ("list-details", None),
            "Terminal":      ("terminal-2", None),
            "Variable":      ("variable", None),
            "Function":      ("math-function", None),
        },
        "Media & Playback": {
            "Mute":          ("volume-off", None),
            "Volume":        ("volume", None),
            "Next":          ("player-skip-forward", None),
            "Prev":          ("player-skip-back", None),
            "Repeat":        ("repeat", None),
            "Shuffle":       ("arrows-shuffle", None),
        },
        "Security & User": {
            "Lock":          ("lock", None),
            "Unlock":        ("lock-open", None),
            "Key":           ("key", None),
            "User":          ("user", None),
            "Users":         ("users", None),
            "Login":         ("login", None),
            "Logout":        ("logout", None),
            "Shield":        ("shield", None),
        },
        "Communication": {
            "Mail":          ("mail", None),
            "Message":       ("message", None),
            "Phone":         ("phone", None),
            "Share":         ("share", None),
            "Heart":         ("heart", RED),
            "Star":          ("star", AMBER),
        },
        "Navigation & Flow": {
            "Up":            ("arrow-up", None),
            "Down":          ("arrow-down", None),
            "Left":          ("arrow-left", None),
            "Right":         ("arrow-right", None),
            "Home":          ("home", None),
            "Menu":          ("menu-2", None),
            "Done":          ("check", GREEN),
            "View":          ("eye", None),
            "Help":          ("help", None),
            "Details":       ("info-circle", None),
            "Warning":       ("alert-triangle", AMBER),
        },
        "Graph & Canvas": {
            "Node":          ("binary-tree-2", None),
            "Topology":      ("topology-star-3", None),
            "Trace":         ("vector-triangle", None),
            "Frame":         ("frame", None),
            "Align":         ("layout-align-left", None),
            "Distribute":    ("layout-distribute-vertical", None),
            "Snap To Grid":  ("magnet", None),
            "Fit View":      ("arrows-maximize", None),
            "Minimap":       ("map-2", None),
            "Focus":         ("focus-2", None),
        },
        "Charts & Analysis": {
            "Bar Chart":     ("chart-bar", None),
            "Line Chart":    ("chart-line", None),
            "Pie Chart":     ("chart-pie", None),
            "Histogram":     ("chart-histogram", None),
            "Scatter":       ("chart-dots", None),
            "Area Chart":    ("chart-area", None),
            "Report":        ("report-analytics", None),
            "Timeline":      ("timeline", None),
        },
        "Math & Logic": {
            "Sum":           ("sum", None),
            "Equals":        ("equal", None),
            "Percentage":    ("percentage", None),
            "Binary":        ("binary", None),
            "Symbols":       ("math-symbols", None),
            "And":           ("logic-and", None),
            "Or":            ("logic-or", None),
            "Not":           ("logic-not", None),
            "Switch":        ("circuit-switch-open", None),
        },
        "Shapes & Drawing": {
            "Shape":         ("shape", None),
            "Line":          ("line", None),
            "Circle":        ("circle", None),
            "Rectangle":     ("square-rounded", None),
            "Polygon":       ("polygon", None),
            "Pen":           ("ballpen", None),
            "Brush":         ("brush", None),
            "Colour Picker": ("color-picker", None),
            "Palette":       ("palette", None),
            "Crop":          ("crop", None),
        },
        "Time & Scheduling": {
            "Clock":         ("clock", None),
            "Timer":         ("clock-play", None),
            "Calendar":      ("calendar", None),
            "Event":         ("calendar-event", None),
            "Alarm":         ("alarm", None),
            "Waiting":       ("hourglass", AMBER),
        },
        "Status & Notification": {
            "Success":       ("circle-check", GREEN),
            "Error":         ("circle-x", RED),
            "Info":          ("alert-circle", BLUE),
            "Alert":         ("alert-triangle", AMBER),
            "Pending":       ("loader", None),
            "Progress":      ("progress", None),
            "Notify":        ("bell", None),
            "Silence":       ("bell-off", None),
        },
        "AI & Automation": {
            "AI":            ("ai", None),
            "Robot":         ("robot", None),
            "Wand":          ("wand", PURPLE),
            "Sparkle":       ("sparkles", PURPLE),
            "Prompt":        ("prompt", None),
            "Brain":         ("brain", None),
            "Chatbot":       ("message-chatbot", None),
            "CPU":           ("cpu", None),
        },
        "Measurement & Units": {
            "Ruler":         ("ruler", None),
            "Measure":       ("ruler-measure", None),
            "Temperature":   ("temperature", None),
            "Scale":         ("scale", None),
            "Contrast":      ("contrast", None),
            "Droplet":       ("droplet", None),
        },
        "Media & Capture": {
            "Image":         ("photo", None),
            "Video":         ("video", None),
            "Audio":         ("music", None),
            "Camera":        ("camera", None),
            "Sound File":    ("file-music", None),
            "Adjust":        ("adjustments-alt", None),
        },
    }

    #: Flat label -> (icon, colour) lookup.  A comprehension in a class
    #: body sees SEMANTIC_CATEGORIES because the outermost iterable is
    #: evaluated in class scope.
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
                 show_icon: bool = True,
                 dimensions: Optional[Union[int, Iterable[int]]] = None,
                 collapsible: Optional[bool] = None) -> None:
        super().__init__(parent)

        self._show_label = show_label
        self._show_icon = show_icon
        self._label_text = initial_text
        self._dimensions = dimensions

        # QToolButton specific defaults
        self.setAutoRaise(True)
        self.setText(initial_text)
        self._update_tool_style()

        # Handle Dimension Logic
        self._apply_dimensions(dimensions)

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
        self._init_label_collapse(collapsible)

    def _apply_dimensions(self, dims: Optional[Union[int, Iterable[int]]]) -> None:
        """Parses and applies fixed dimensions if provided."""
        if dims is None:
            return

        if isinstance(dims, int):
            # Single int = Square
            self.setFixedSize(dims, dims)
        elif isinstance(dims, Iterable):
            # List/Tuple/Set = Rectangular (Order: W, H)
            d_list = list(dims)
            if len(d_list) == 1:
                self.setFixedSize(d_list[0], d_list[0])
            elif len(d_list) >= 2:
                self.setFixedSize(d_list[0], d_list[1])

    def changeEvent(self, event: QEvent) -> None:
        super().changeEvent(event)
        if event.type() == QEvent.Type.EnabledChange:
            self.enabled_changed.emit(self.isEnabled())

    def _update_tool_style(self) -> None:
        """Uses native QToolButton styles instead of clearing text manually."""
        if self._show_label and self._show_icon:
            self.setToolButtonStyle(Qt.ToolButtonStyle.ToolButtonTextBesideIcon)
        elif self._show_label:
            self.setToolButtonStyle(Qt.ToolButtonStyle.ToolButtonTextOnly)
        else:
            self.setToolButtonStyle(Qt.ToolButtonStyle.ToolButtonIconOnly)

    # ── Collapsing label (LabelCollapse hooks) ──

    def _label_collapses(self) -> bool:
        return (self.toolButtonStyle()
                == Qt.ToolButtonStyle.ToolButtonTextBesideIcon
                and bool(self._label_text) and not self.icon().isNull())

    def _icon_only_size(self) -> QSize:
        # QToolButton::sizeHint's own sum for the icon-only style.
        opt = QStyleOptionToolButton()
        self.initStyleOption(opt)
        opt.text = ""
        opt.toolButtonStyle = Qt.ToolButtonStyle.ToolButtonIconOnly
        return self.style().sizeFromContents(
            QStyle.ContentsType.CT_ToolButton, opt, opt.iconSize, self)

    def paintEvent(self, event: QPaintEvent) -> None:  # noqa: N802
        if not self.is_collapsed():
            super().paintEvent(event)
            return
        # QToolButton::paintEvent in the icon-only style.
        painter = QStylePainter(self)
        opt = QStyleOptionToolButton()
        self.initStyleOption(opt)
        opt.text = ""
        opt.toolButtonStyle = Qt.ToolButtonStyle.ToolButtonIconOnly
        painter.drawComplexControl(QStyle.ComplexControl.CC_ToolButton, opt)

    def set_show_label(self, show: bool) -> None:
        """Dynamically toggle the text label visibility."""
        if self._show_label != show:
            self._show_label = show
            self._update_tool_style()

    def set_show_icon(self, show: bool) -> None:
        """Dynamically toggle the icon visibility."""
        if self._show_icon != show:
            self._show_icon = show
            self._update_tool_style()
            self._apply_icon()

    def set_label(self, text: Any) -> None:
        new = "" if text is None else str(text)
        if self._label_text != new:
            self._label_text = new
            self.setText(new)

            # Auto-update icon and color if label is in semantic map
            if new in self.SEMANTIC_MAP:
                icon_name, _ = self.SEMANTIC_MAP[new]
                self.set_icon_name(icon_name)
            else:
                self._apply_icon()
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
            # Base size from theme
            base_size = int(s.get("icon_size", 16))

            # If we have fixed dimensions, scale icon to roughly 60% of the smallest side
            if self._dimensions is not None:
                if isinstance(self._dimensions, int):
                    base_size = int(self._dimensions * 0.8)
                else:
                    d_list = list(self._dimensions)
                    if d_list:
                        base_size = int(min(d_list) * 0.8)

            self._icons.set_default_size(base_size)

        self._apply_icon()

    def _apply_icon(self) -> None:
        if self._icons is None or not self._icon_name or not self._show_icon:
            self.setIcon(QIcon())
            self.icon_changed.emit()
            return

        explicit_color = None
        current_text = self._label_text

        if current_text in self.SEMANTIC_MAP:
            mapped_icon, mapped_color = self.SEMANTIC_MAP[current_text]
            if mapped_icon == self._icon_name:
                explicit_color = mapped_color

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
            dimensions=src._dimensions,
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
