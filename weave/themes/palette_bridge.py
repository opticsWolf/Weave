# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

palette_bridge — Single source of truth for Weave widget palette construction
=============================================================================

Resolves theme colours from ``StyleManager`` and builds a ``QPalette``
that both ``WidgetCore`` (inside node proxies) and ``AppThemeBridge``
(application-level docks / toolbars) share.

The **only** intended difference between the two consumers is the
``Window`` role:

- **WidgetCore** passes ``body_bg`` so the node body background
  matches the QPainter-drawn node fill.
- **AppThemeBridge** passes ``canvas_bg`` so dock panels, sidebars,
  and toolbars match the canvas background.

Every other role — ``Base``, ``Button``, ``Text``, ``Highlight``,
structural colours, disabled state — is identical.  Changing the
derivation here changes it everywhere.

Surface roles come from Lace
----------------------------
The widgets inside nodes are drawn by Lace's ``LaceStyle``, and Weave's
built-in themes *are* Lace themes of the same name.  So the surface
roles — field (``Base``), zebra rows, buttons, the bevel tones and the
shadow — are Lace's, read from that theme's ``PANEL`` tokens, and a node
field looks like a field in a Lace panel.  A body that is not Lace's
panel colour (a selected node, a custom body) keeps each role's OKLCH
lightness offset from it.  Only a theme Lace has no counterpart for (a
plugin or file theme) falls back to Weave's own derivation.

Usage
-----
::

    from weave.themes.palette_bridge import resolve_theme_colors, build_theme_palette
    from weave.themes.palette_bridge import secure_node_transparency

    # Inside WidgetCore (node body) — call once during init, stays permanent:
    secure_node_transparency(self)

    # Inside AppThemeBridge (application level):
    colors = resolve_theme_colors()
    pal = build_theme_palette(window_color=colors.canvas_bg)
    app.setPalette(pal)

Container transparency
----------------------
``WidgetCore`` itself is transparent (``autoFillBackground=False``), and
so are all layout containers beneath it (``QFrame``, ``QGroupBox``, etc.).
This means the widget area is simply composited over whatever the scene
has already painted — specifically, the QPainter-drawn node body fill
**plus** the state overlay for DISABLED / PASSTHROUGH / COMPUTING.  No
palette blending or overlay simulation is needed; the correct colours are
already on the canvas.

``secure_node_transparency(root)`` installs a persistent
``ContainerTransparencyFilter`` on the root and all container children.
The filter self-propagates via ``ChildAdded`` and counters Qt's palette
propagation (which resets ``autoFillBackground``) via ``PaletteChange``.

Opt-out
~~~~~~~
Set ``widget.setProperty("opaque_bg", True)`` on any container that must
keep its own solid background.  The filter skips such widgets.  It also
skips separator lines (``QFrame`` shaped ``HLine``/``VLine``): they are
not containers, and Lace's style draws them.
"""

from __future__ import annotations

import itertools

from dataclasses import dataclass
from typing import Optional

from PySide6.QtCore import Qt, QObject, QEvent
from PySide6.QtGui import QPalette, QColor
from PySide6.QtWidgets import (
    QWidget,
    QFrame,
    QGroupBox,
    QLabel,
    QScrollArea,
    QSplitter,
    QTabWidget,
    QStackedWidget,
    QAbstractItemView,
    QTextEdit,
    QPlainTextEdit,
)

from lace.color_science import step, to_oklch
from lace.dock_custom_theme import DOCK_THEMES
from lace.dock_theme import DockStyleCategory

from weave.themes.styles import StyleManager, StyleCategory


# ══════════════════════════════════════════════════════════════════════════════
# Container-type registry
# ══════════════════════════════════════════════════════════════════════════════

# Widget types that are purely structural / layout containers.
# These have no meaningful visual content of their own and should let the
# QPainter-drawn node body (including state overlays) show through.
#
# ``QAbstractScrollArea`` is intentionally NOT listed here — it is too broad.
# ``QTextEdit``, ``QPlainTextEdit``, ``QListView``, ``QTreeView``,
# ``QTableView`` all inherit from it and would lose their backgrounds.
# ``QScrollArea`` (the specific non-interactive viewport wrapper) is listed
# explicitly instead.
_TRANSPARENT_CONTAINER_TYPES: tuple[type, ...] = (
    QFrame,              # generic divider / panel
    QGroupBox,           # labelled container
    QScrollArea,         # scroll-viewport wrapper
    QSplitter,           # resizable splitter handle container
    QTabWidget,          # tab bar + stacked pages
    QStackedWidget,      # page-switcher (no chrome of its own)
)

# Interactive widget types that happen to inherit from a container base class
# (typically QFrame) but must NEVER be made transparent because they paint
# their own meaningful background.  Also covers QComboBox popup internals:
# the dropdown list is a QListView → QAbstractItemView → QFrame.
_OPAQUE_INTERACTIVE_TYPES: tuple[type, ...] = (
    QTextEdit,           # QAbstractScrollArea → QFrame
    QPlainTextEdit,      # QAbstractScrollArea → QFrame
    QAbstractItemView,   # QListView, QTreeView, QTableView, QHeaderView, …
)

# Declarations applied to every matched container.
#
# These are never set as a bare stylesheet.  A bare ``background:
# transparent`` does not stay on the widget it is set on: Qt applies a
# style sheet to the whole subtree beneath it, and the alpha-0 palette
# the sheet synthesises is then inherited by every descendant that has
# no palette of its own.  A QLineEdit inside a sheeted QSplitter stops
# painting its own field and shows the node body through instead.
#
# The rule is therefore scoped to exactly one widget — by container type
# *and* by a unique per-instance marker.  See ``_force_transparent``.
_CONTAINER_DECLARATIONS: str = "background: transparent; border: none;"

# Dynamic property carrying the per-instance marker used in the selector.
# Scoping by type alone is not enough: QSplitter, QScrollArea and
# QStackedWidget are all QFrame subclasses, so a ``QFrame { … }`` rule on
# an outer container would still reach an inner one — including a
# decorative QFrame that opted out via ``opaque_bg``.
_SCOPE_PROP: str = "_tw_tp_scope"

# Monotonic source of per-instance markers.  Never reused within a
# process, so two live widgets can never share a selector.
_scope_ids = itertools.count()

# Container types that get the two attributes but NOT the stylesheet.
#
# Setting any sheet on a widget makes QStyleSheetStyle hand it a
# style-derived palette, which drops the themed roles it had inherited.
# For these two that costs more than the sheet buys:
#
# ``QLabel``   inherits QFrame, so it matches the container list, but a
#              sheet overrides its QPalette and the label loses its
#              themed text colour.
# ``QSplitter`` propagates its palette to its QSplitterHandle children.
#              A handle that paints itself from palette roles — the
#              themed grip in ``weave.widgets.weave_splitter`` does —
#              would freeze at the style default and stop following
#              theme switches. Nothing is given up by skipping it: a
#              QSplitter defaults to NoFrame with frameWidth 0, so the
#              ``border: none`` half is a no-op there, and the two
#              attributes alone already make the gutter transparent.
_NO_STYLESHEET_TYPES: tuple[type, ...] = (QLabel, QSplitter)

# Frame shapes that make a QFrame a separator line rather than a container.
_LINE_SHAPES = (QFrame.Shape.HLine, QFrame.Shape.VLine)

# Property key used to flag widgets already managed by the filter.
_MANAGED_PROP: str = "_tw_transparency_managed"


def _should_make_transparent(widget: QWidget) -> bool:
    """Decide whether *widget* should be forced transparent.

    Returns True only when the widget:
    - matches a known container type,
    - is NOT an interactive widget that inherits from a container base
      (e.g. QTextEdit → QFrame, QListView → QFrame),
    - is NOT a top-level / popup window (e.g. QComboBox dropdown),
    - is NOT a separator line (a ``QFrame`` shaped ``HLine``/``VLine``),
      which is all border -- the style (Lace) draws it, and the sheet's
      ``border: none`` would erase it, and
    - has not opted out via the ``opaque_bg`` dynamic property.
    """
    if widget.property("opaque_bg"):
        return False
    if not isinstance(widget, _TRANSPARENT_CONTAINER_TYPES):
        return False
    if isinstance(widget, QFrame) and widget.frameShape() in _LINE_SHAPES:
        return False
    if isinstance(widget, _OPAQUE_INTERACTIVE_TYPES):
        return False
    # Top-level windows (popups, tooltips, dialogs) must keep their
    # background — they are not part of the node body compositing.
    if widget.isWindow():
        return False
    return True


# ══════════════════════════════════════════════════════════════════════════════
# _force_transparent — shared primitive
# ══════════════════════════════════════════════════════════════════════════════

def _scope_selector(widget: QWidget) -> str:
    """Return the most-derived container type name for *widget*.

    The MRO is walked rather than ``_TRANSPARENT_CONTAINER_TYPES``
    iterated, because the tuple's order is not a specificity order:
    QSplitter, QScrollArea and QStackedWidget all inherit QFrame, which
    is listed first.  Matching on the tuple would label a splitter
    ``QFrame`` and widen the rule for no reason.

    A Qt type selector matches subclasses, so returning the framework
    base (``QSplitter``) still covers a user's ``MySplitter(QSplitter)``
    without depending on how PySide names Python subclasses.
    """
    for klass in type(widget).__mro__:
        if klass in _TRANSPARENT_CONTAINER_TYPES:
            return klass.__name__
    return "QWidget"  # unreachable: guarded by _should_make_transparent


def _force_transparent(widget: QWidget) -> None:
    """Apply the three attributes that make a container truly transparent.

    Called only from ``_install_and_apply`` (the initial walk), never from
    inside the event filter — calling ``setStyleSheet`` inside a
    ``PaletteChange`` handler triggers another ``PaletteChange``,
    causing infinite recursion.

    The stylesheet is scoped to this one widget.  Unscoped, it would
    reach every descendant and hand each an alpha-0 palette, so controls
    that paint from palette roles — line edits, item view viewports —
    would render the node body instead of their own background.  The two
    attributes alone would avoid that, but they do not carry the
    ``border: none`` half of the contract that WVW502 and §14 depend on,
    so the rule is kept and narrowed instead of dropped.

    The marker property is set *before* the sheet so the selector already
    matches when Qt polishes the widget.

    ``_NO_STYLESHEET_TYPES`` get the two attributes only; see that
    constant for why each is on the list.  The attribute calls alone are
    sufficient for transparency.
    """
    widget.setAttribute(Qt.WidgetAttribute.WA_TranslucentBackground, True)
    widget.setAutoFillBackground(False)
    if not isinstance(widget, _NO_STYLESHEET_TYPES):
        marker = str(next(_scope_ids))
        widget.setProperty(_SCOPE_PROP, marker)
        widget.setStyleSheet(
            f'{_scope_selector(widget)}[{_SCOPE_PROP}="{marker}"] '
            f'{{ {_CONTAINER_DECLARATIONS} }}'
        )


# ══════════════════════════════════════════════════════════════════════════════
# ContainerTransparencyFilter — reactive event filter
# ══════════════════════════════════════════════════════════════════════════════

class ContainerTransparencyFilter(QObject):
    """
    A singleton event filter installed on all container widgets inside a
    node's ``WidgetCore``.

    Handles two event types:

    ``QEvent.Type.ChildAdded``
        Fired on a watched widget when a new ``QWidget`` child is added
        to it at runtime.  The filter immediately installs itself on the
        new child and applies transparency if it is a container type.

    ``QEvent.Type.PaletteChange``
        Fired after Qt propagates a palette down the tree.  Qt's
        propagation resets ``autoFillBackground`` on children to ``True``,
        making containers opaque again.  The filter re-asserts
        ``autoFillBackground=False`` immediately.

        **Important:** only ``autoFillBackground`` is touched here.
        Calling ``setStyleSheet`` inside a ``PaletteChange`` handler
        fires ``StyleChange`` → ``PaletteChange`` on the same widget,
        causing infinite recursion.  The stylesheet set during the
        initial ``_install_and_apply`` walk persists across palette
        changes and does not need to be reapplied.

    Do not instantiate directly; use ``secure_node_transparency()``.
    """

    def eventFilter(self, obj: QObject, event: QEvent) -> bool:  # noqa: N802
        if not isinstance(obj, QWidget):
            return False

        etype = event.type()

        if etype == QEvent.Type.ChildAdded:
            child = event.child()  # type: ignore[attr-defined]
            if isinstance(child, QWidget):
                self._install_and_apply(child)

        elif etype == QEvent.Type.PaletteChange:
            # Re-assert autoFillBackground ONLY — no setStyleSheet here.
            if _should_make_transparent(obj):
                obj.setAutoFillBackground(False)

        return False  # never consume events

    def _install_and_apply(self, widget: QWidget) -> None:
        """Install the filter on *widget* and apply transparency if applicable.

        Skips already-managed widgets.  Recurses into existing children.
        """
        if widget.property(_MANAGED_PROP):
            return

        widget.setProperty(_MANAGED_PROP, True)
        widget.installEventFilter(self)

        if _should_make_transparent(widget):
            _force_transparent(widget)

        for child in widget.children():
            if isinstance(child, QWidget):
                self._install_and_apply(child)


# ══════════════════════════════════════════════════════════════════════════════
# Module-level singleton
# ══════════════════════════════════════════════════════════════════════════════

_TRANSPARENCY_FILTER = ContainerTransparencyFilter()


# ══════════════════════════════════════════════════════════════════════════════
# Public API
# ══════════════════════════════════════════════════════════════════════════════

def secure_node_transparency(root: QWidget) -> None:
    """
    Make all current and future container children of *root* permanently
    transparent so the QPainter-drawn node body (including state overlays)
    always shows through.

    Safe to call multiple times — already-managed widgets are skipped.

    Parameters
    ----------
    root : QWidget
        The top-level container to protect.  Typically ``WidgetCore``
        (``self``) inside a node body.
    """
    _TRANSPARENCY_FILTER._install_and_apply(root)


def make_containers_transparent(root: QWidget) -> None:
    """
    One-shot recursive walk: make every container in *root*'s subtree
    transparent right now.

    .. deprecated::
        Prefer ``secure_node_transparency()`` which installs a reactive
        event filter and is therefore permanent.
    """
    _walk_and_make_transparent(root, is_root=True)


def _walk_and_make_transparent(widget: QWidget, is_root: bool = False) -> None:
    """Recursive implementation for ``make_containers_transparent``."""
    if not is_root and _should_make_transparent(widget):
        _force_transparent(widget)
    for child in widget.children():
        if isinstance(child, QWidget):
            _walk_and_make_transparent(child, is_root=False)


# ══════════════════════════════════════════════════════════════════════════════
# Overlay blending
# ══════════════════════════════════════════════════════════════════════════════

def is_light(color: QColor) -> bool:
    """True when *color* reads as a light background.

    Rec. 709 relative luminance against a mid threshold.  Deliberately
    the same maths as ``weave.themes.lace_themes._is_light``, which
    answers the same question about raw ``[r, g, b]`` theme data before
    any ``QColor`` exists; keep the two in step if either changes.

    Widgets that paint their own chrome use this to pick a *contrasting*
    structural role rather than a fixed one.  The structural roles are
    derived from ``body_bg`` with a fixed direction — ``Mid`` is always
    ``lighter(130)`` — so a widget that hardcodes ``Mid`` is legible on
    a dark body and nearly invisible on a light one, where ``Mid``
    resolves to white on near-white.
    """
    return (0.2126 * color.red()
            + 0.7152 * color.green()
            + 0.0722 * color.blue()) > 128.0


#: ``QPalette.Accent`` (Qt >= 6.6), or None on older Qt.
_ACCENT_ROLE = getattr(QPalette.ColorRole, "Accent", None)


def _mix(a: QColor, b: QColor, t: float) -> QColor:
    """*a* moved fraction *t* toward *b* (opaque)."""
    return QColor(round(a.red() + (b.red() - a.red()) * t),
                  round(a.green() + (b.green() - a.green()) * t),
                  round(a.blue() + (b.blue() - a.blue()) * t))


def _luma(c: QColor) -> float:
    return 0.2126 * c.red() + 0.7152 * c.green() + 0.0722 * c.blue()


#: Least luminance the ``Light`` role sits above the body by.
_LIGHT_MIN_LIFT = 14.0


def _light_role(body: QColor) -> QColor:
    """``body.lighter(150)``, but lifted toward white when that buys too
    little: on a near-black body (Lace midnight) the multiplier barely
    moves, and ``Light`` paints structure such as splitter grooves."""
    light = QColor(body).lighter(150)
    if _luma(light) - _luma(body) >= _LIGHT_MIN_LIFT:
        return light
    return _mix(body, QColor(255, 255, 255), _LIGHT_MIN_LIFT / max(1.0, 255.0 - _luma(body)))


def alpha_blend(base: QColor, overlay: QColor) -> QColor:
    """Alpha-composite *overlay* over *base*, returning an opaque QColor.

    Standard Porter-Duff "source over".  The result always has alpha 255
    so it can be used directly as a ``QPalette`` role colour.
    """
    oa = overlay.alphaF()
    if oa < 0.001:
        return QColor(base)
    if oa > 0.999:
        return QColor(overlay)

    ba = base.alphaF()
    inv_oa = 1.0 - oa

    r = overlay.redF()   * oa + base.redF()   * ba * inv_oa
    g = overlay.greenF() * oa + base.greenF() * ba * inv_oa
    b = overlay.blueF()  * oa + base.blueF()  * ba * inv_oa
    a = oa + ba * inv_oa

    if a < 0.001:
        return QColor(0, 0, 0, 255)

    return QColor.fromRgbF(
        min(1.0, r / a),
        min(1.0, g / a),
        min(1.0, b / a),
        1.0,
    )


# ══════════════════════════════════════════════════════════════════════════════
# Surface roles
# ══════════════════════════════════════════════════════════════════════════════

#: ThemeColors field -> Lace PANEL token, for the surfaces derived off the body.
_LACE_SURFACES = (
    ("input_bg", "input_bg"),
    ("alternate_base", "alternate_base"),
    ("button_bg", "button_bg"),
    ("color_light", "color_light"),
    ("color_mid", "color_mid"),
    ("color_dark", "color_dark"),
)


def _rgba(color: QColor) -> list:
    return [color.red(), color.green(), color.blue(), color.alpha()]


def _lace_panel(theme_name: str) -> Optional[dict]:
    """The PANEL tokens of Lace's theme named *theme_name*, if Lace has it.

    Read from Lace's theme table, not its active theme: Weave rebuilds
    palettes while it broadcasts a theme switch, which is *before* the
    Lace bridge moves Lace's own theme (on ``theme_changed``).
    """
    theme = DOCK_THEMES.get(theme_name)
    if not theme:
        return None
    panel = theme.get(DockStyleCategory.PANEL) or {}
    if "bg_normal" not in panel or not all(t in panel for _, t in _LACE_SURFACES):
        return None
    return panel


def surface_roles(body_bg: QColor) -> dict:
    """Field, zebra, button, bevel and shadow colours for a *body_bg*.

    Lace's own, from the Lace theme matching Weave's active one: exactly
    its tokens when *body_bg* is Lace's panel colour, otherwise each token's
    OKLCH lightness offset from that panel applied to *body_bg* (a selected
    or custom-coloured node keeps the same field depth).
    """
    panel = _lace_panel(StyleManager.instance().current_theme)
    if panel is None:
        return _weave_surface_roles(body_bg)
    panel_bg = list(panel["bg_normal"])
    body = _rgba(body_bg)
    same = body[:3] == panel_bg[:3]
    panel_l = to_oklch(panel_bg)[0]
    roles = {}
    for field, token in _LACE_SURFACES:
        lace = list(panel[token])
        if same:
            roles[field] = QColor(*lace)
        else:
            shifted = step(body, to_oklch(lace)[0] - panel_l)
            roles[field] = QColor(*shifted[:3], lace[3] if len(lace) > 3 else 255)
    roles["color_shadow"] = QColor(*panel.get("color_shadow", [0, 0, 0, 80]))
    return roles


def _weave_surface_roles(body_bg: QColor) -> dict:
    """Weave's own derivation, for a theme Lace has no counterpart for."""
    input_bg = QColor(body_bg).darker(120)
    return {
        "input_bg": input_bg,
        "alternate_base": QColor(input_bg).darker(110),
        "button_bg": QColor(input_bg),
        "color_light": _light_role(body_bg),
        "color_mid": QColor(body_bg).lighter(130),
        "color_dark": QColor(body_bg).darker(130),
        "color_shadow": QColor(0, 0, 0, 80),
    }


# ══════════════════════════════════════════════════════════════════════════════
# Resolved theme colours
# ══════════════════════════════════════════════════════════════════════════════

@dataclass(frozen=True, slots=True)
class ThemeColors:
    """
    All resolved colours needed to build a widget palette.

    Consumers should treat this as read-only.  Call
    ``resolve_theme_colors()`` to get a fresh instance whenever the
    active theme may have changed.
    """
    canvas_bg:        QColor
    body_bg:          QColor
    body_text:        QColor
    header_bg:        QColor
    input_bg:         QColor
    disabled_text:    QColor
    placeholder_text: QColor
    alternate_base:   QColor
    button_bg:        QColor
    color_light:      QColor
    color_mid:        QColor
    color_dark:       QColor
    color_shadow:     QColor


def resolve_theme_colors() -> ThemeColors:
    """
    Fetch and resolve the colours required for palette construction
    from the current ``StyleManager`` state.
    """
    sm = StyleManager.instance()

    canvas_bg = sm.get(StyleCategory.CANVAS, "bg_color")
    body_bg   = sm.get(StyleCategory.NODE,   "body_bg")
    header_bg = sm.get(StyleCategory.NODE,   "header_bg")

    body_text = sm.get(StyleCategory.NODE, "body_text_color")
    if body_text is None or not isinstance(body_text, QColor):
        body_text = sm.get(StyleCategory.NODE, "title_text_color")

    if not isinstance(canvas_bg, QColor):
        canvas_bg = QColor(30, 33, 40)
    if not isinstance(body_bg, QColor):
        body_bg = QColor(38, 41, 46)
    if not isinstance(body_text, QColor):
        body_text = QColor(200, 205, 215)
    if not isinstance(header_bg, QColor):
        header_bg = QColor(32, 64, 128)

    disabled_text = QColor(body_text)
    disabled_text.setAlpha(max(0, body_text.alpha() // 3))

    placeholder_text = QColor(body_text)
    placeholder_text.setAlpha(max(0, body_text.alpha() // 2))

    return ThemeColors(
        canvas_bg=canvas_bg,
        body_bg=body_bg,
        body_text=body_text,
        header_bg=header_bg,
        disabled_text=disabled_text,
        placeholder_text=placeholder_text,
        **surface_roles(body_bg),
    )


def resolve_node_colors(
    header_bg: QColor,
    body_bg: Optional[QColor] = None,
) -> ThemeColors:
    """
    Build a ``ThemeColors`` with per-node overrides for header and body.
    """
    base = resolve_theme_colors()
    effective_body = body_bg if body_bg is not None else base.body_bg
    return ThemeColors(
        canvas_bg=base.canvas_bg,
        body_bg=effective_body,
        body_text=base.body_text,
        header_bg=header_bg,
        disabled_text=base.disabled_text,
        placeholder_text=base.placeholder_text,
        **surface_roles(effective_body),
    )


# ══════════════════════════════════════════════════════════════════════════════
# Palette construction
# ══════════════════════════════════════════════════════════════════════════════

def build_theme_palette(
    window_color: QColor,
    base_palette: Optional[QPalette] = None,
    colors: Optional[ThemeColors] = None,
    overlay: Optional[QColor] = None,
) -> QPalette:
    """
    Construct a ``QPalette`` for Fusion-styled Weave widgets.

    Parameters
    ----------
    window_color : QColor
        ``QPalette.Window`` colour.  Pass ``colors.body_bg`` for node
        proxies; ``colors.canvas_bg`` for dock panels / toolbars.
    base_palette : QPalette, optional
        Starting palette.  ``None`` creates a fresh default ``QPalette``.
    colors : ThemeColors, optional
        Pre-resolved colours.  ``None`` calls ``resolve_theme_colors()``.
    overlay : QColor, optional
        State overlay colour (from ``_apply_state_visuals``).  When its
        alpha is > 0, the interactive-widget palette roles (``Base``,
        ``AlternateBase``, ``Button``) are alpha-blended so leaf widgets
        (spinboxes, combos, line-edits) visually reflect the node state.

        The ``Window`` role is intentionally **not** blended: WidgetCore
        and its containers are transparent (``autoFillBackground=False``)
        so the QPainter-drawn node body — including the state overlay —
        shows through directly.  Blending ``Window`` would cause the
        proxy root widget to paint a second, redundant tinted fill.
    """
    if colors is None:
        colors = resolve_theme_colors()

    c = colors

    def _blend(color: QColor) -> QColor:
        """Blend *overlay* into an interactive-widget background colour."""
        if overlay is not None and overlay.alpha() > 0:
            return alpha_blend(color, overlay)
        return QColor(color)

    pal = QPalette(base_palette) if base_palette else QPalette()

    # Window role — NOT blended; containers are transparent.
    pal.setColor(QPalette.ColorRole.Window,     window_color)
    pal.setColor(QPalette.ColorRole.WindowText, c.body_text)

    # Interactive leaf-widget roles — blended with state overlay.
    pal.setColor(QPalette.ColorRole.Base,          _blend(c.input_bg))
    pal.setColor(QPalette.ColorRole.AlternateBase, _blend(c.alternate_base))
    pal.setColor(QPalette.ColorRole.Text,          c.body_text)

    pal.setColor(QPalette.ColorRole.Button,     _blend(c.button_bg))
    pal.setColor(QPalette.ColorRole.ButtonText, c.body_text)

    pal.setColor(QPalette.ColorRole.Highlight,       c.header_bg)
    pal.setColor(QPalette.ColorRole.HighlightedText, QColor(255, 255, 255))
    # LaceStyle takes its accent (checked, focus ring, progress, slider
    # fill) from the Accent role on Qt >= 6.6, not from Highlight.
    if _ACCENT_ROLE is not None:
        pal.setColor(_ACCENT_ROLE, c.header_bg)
        pal.setColor(QPalette.ColorGroup.Disabled, _ACCENT_ROLE,
                     _mix(c.header_bg, window_color, 0.6))

    pal.setColor(QPalette.ColorRole.ToolTipBase, c.body_bg)
    pal.setColor(QPalette.ColorRole.ToolTipText, c.body_text)

    pal.setColor(QPalette.ColorRole.PlaceholderText, c.placeholder_text)

    # Structural roles — NOT blended; these are for frame edges and
    # sunken/raised borders that should stay consistent.
    pal.setColor(QPalette.ColorRole.Mid,    c.color_mid)
    pal.setColor(QPalette.ColorRole.Light,  c.color_light)
    pal.setColor(QPalette.ColorRole.Dark,   c.color_dark)
    pal.setColor(QPalette.ColorRole.Shadow, c.color_shadow)

    for role in (QPalette.ColorRole.Text,
                 QPalette.ColorRole.WindowText,
                 QPalette.ColorRole.ButtonText):
        pal.setColor(QPalette.ColorGroup.Disabled, role, c.disabled_text)

    return pal
