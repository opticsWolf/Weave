# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

code_widget — Combined code viewer & composite widget.
=======================================================

Contains:

* :class:`CodeViewer`  — ``QPlainTextEdit`` subclass with syntax
  highlighting, line-number gutter (single or dual-column for diffs),
  current-line highlighting, and live theme re-skinning.
* :func:`make_unified_diff` — helper that wraps ``difflib.unified_diff``.
* :class:`CodeWidget` — :class:`CompositeValueWidget` wrapper around
  :class:`CodeViewer` exposing ``editor``, ``display``, and ``diff``
  modes for the panel mirror engine.

``code_nodes`` imports :class:`CodeWidget` and
:func:`make_unified_diff` from this module.
"""

from __future__ import annotations

import difflib
import re
from typing import Any, Dict, List, Literal, Optional, Tuple, Union

from PySide6.QtCore import QRect, QSize, Qt, Signal, QObject, Slot, QTimer, QEvent
from PySide6.QtGui import (
    QColor, QFont, QPainter, QPalette, QResizeEvent, QTextCharFormat,
    QTextCursor, QTextFormat, QTextOption,
)
from PySide6.QtWidgets import (
    QPlainTextEdit, QTextEdit, QWidget, QVBoxLayout, QFormLayout,
)

from weave.stylemanager import StyleManager
from weave.themes.palette_bridge import (
    resolve_theme_colors, build_theme_palette,
)
from weave.default_widgets.code_syntax.code_syntax_styles import (
    CODESYNTAX, CodeSyntaxStyleSchema,
)
from weave.default_widgets.code_syntax.code_syntax_languages import (
    LanguageDefinition, detect_language_from_filename,
)
from weave.default_widgets.code_syntax.code_syntax_highlighter import (
    CodeSyntaxHighlighter,
)
from weave.default_widgets.composite_value_widget import CompositeValueWidget
from weave.logger import get_logger
from weave.panel.mirror_contracts import MirrorContract

log = get_logger("CodeWidget")

__all__ = [
    "CodeWidget",
    "CodeViewer",
    "LineNumberArea",
    "make_unified_diff",
]


# ══════════════════════════════════════════════════════════════════════
# Free function: make_unified_diff
# ══════════════════════════════════════════════════════════════════════

def make_unified_diff(
    old: str,
    new: str,
    *,
    fromfile: str = "a",
    tofile:   str = "b",
    n:        int = 3,
    fromfiledate: str = "",
    tofiledate:   str = "",
) -> str:
    """Return a unified-diff string suitable for :meth:`CodeViewer.set_diff_text`.

    Wraps :func:`difflib.unified_diff`. Newlines are normalised so each
    diff line is a single block in the viewer (i.e. the source ``\\n``
    terminators are stripped before joining).
    """
    old_lines = old.splitlines()
    new_lines = new.splitlines()
    diff_iter = difflib.unified_diff(
        old_lines, new_lines,
        fromfile=fromfile, tofile=tofile,
        fromfiledate=fromfiledate, tofiledate=tofiledate,
        n=n, lineterm="",
    )
    return "\n".join(diff_iter)


# ══════════════════════════════════════════════════════════════════════
# Diff hunk parsing for the gutter
# ══════════════════════════════════════════════════════════════════════

_HUNK_RE = re.compile(r'^@@\s+-(\d+)(?:,\d+)?\s+\+(\d+)(?:,\d+)?\s+@@')

# Type alias for the gutter map: list aligned with QTextBlock.blockNumber().
# Each entry is (old_lineno, new_lineno); either may be None to mean "blank".
_GutterMap = List[Tuple[Optional[int], Optional[int]]]


def _parse_diff_gutter(diff_text: str) -> _GutterMap:
    """Walk a unified diff string and produce per-line gutter info."""
    out: _GutterMap = []
    old_no: Optional[int] = None
    new_no: Optional[int] = None
    in_hunk = False

    for line in diff_text.split("\n"):
        if line.startswith("@@"):
            m = _HUNK_RE.match(line)
            if m:
                old_no = int(m.group(1))
                new_no = int(m.group(2))
                in_hunk = True
            out.append((None, None))
            continue

        if line.startswith("+++") or line.startswith("---") or line.startswith("diff "):
            out.append((None, None))
            continue

        if not in_hunk or old_no is None or new_no is None:
            out.append((None, None))
            continue

        if line.startswith("+"):
            out.append((None, new_no))
            new_no += 1
        elif line.startswith("-"):
            out.append((old_no, None))
            old_no += 1
        elif line.startswith(" ") or line == "":
            # Context (or empty) — advance both
            out.append((old_no, new_no))
            old_no += 1
            new_no += 1
        elif line.startswith("\\"):
            # "\ No newline at end of file" — gutter blank, no advance
            out.append((None, None))
        else:
            out.append((None, None))

    return out


# ══════════════════════════════════════════════════════════════════════
# LineNumberArea — gutter widget
# ══════════════════════════════════════════════════════════════════════

class LineNumberArea(QWidget):
    """A side-panel widget that paints line numbers for a :class:`CodeViewer`.

    Geometry, scroll synchronisation and repaint triggers are all driven
    by the parent ``CodeViewer``; this widget only knows how to *paint*.
    """

    def __init__(self, viewer: "CodeViewer") -> None:
        super().__init__(viewer)
        self._viewer = viewer
        self.setAttribute(Qt.WidgetAttribute.WA_OpaquePaintEvent, True)

    # Qt size hint — the viewer asks the gutter how wide it wants to be
    def sizeHint(self) -> QSize:    # noqa: N802
        return QSize(self._viewer._gutter_width(), 0)

    def paintEvent(self, event) -> None:    # noqa: N802
        self._viewer._paint_line_numbers(event)


# ══════════════════════════════════════════════════════════════════════
# CodeViewer
# ══════════════════════════════════════════════════════════════════════

class CodeViewer(QPlainTextEdit):
    """Themed code & diff viewer.

    Subscribes to ``StyleManager`` for the ``CODESYNTAX`` category and
    re-applies its palette / font / gutter colours whenever the theme
    changes. The internal :class:`CodeSyntaxHighlighter` handles its
    own subscription, so this class only deals with surface and gutter.

    Signals
    -------
    language_changed(str)
        Emitted with the language name (or ``""``) when
        :meth:`set_language` is called.
    diff_mode_changed(bool)
        Emitted when the viewer enters or leaves diff display mode.

    Notes
    -----
    The viewer is read-only by default. Use :meth:`set_editable` to flip
    it. Word-wrapping is off; horizontal scrollbars appear naturally for
    long lines.
    """

    # Signals
    language_changed  = Signal(str)
    diff_mode_changed = Signal(bool)

    # ─────────────────────────────────────────────────────────────────
    # Construction
    # ─────────────────────────────────────────────────────────────────

    def __init__(
        self,
        parent: Optional[QWidget] = None,
        *,
        language: Optional[Union[LanguageDefinition, str]] = None,
        text: str = "",
    ) -> None:
        super().__init__(parent)

        # Read-only by default — most consumers want a viewer, not an editor
        self.setReadOnly(True)
        self.setLineWrapMode(QPlainTextEdit.LineWrapMode.NoWrap)
        self.setWordWrapMode(QTextOption.WrapMode.NoWrap)
        self.setFrameShape(QPlainTextEdit.Shape.NoFrame)

        # Gutter widget
        self._line_number_area = LineNumberArea(self)
        self._gutter_map: Optional[_GutterMap] = None    # populated in diff mode

        # Cached theme values used by the gutter painter and current-line
        # highlighter. Refreshed in _refresh_theme().
        self._gutter_bg:        QColor = QColor(40, 40, 40)
        self._gutter_fg:        QColor = QColor(120, 120, 120)
        self._gutter_active_fg: QColor = QColor(220, 220, 220)
        self._gutter_separator: QColor = QColor(60, 60, 60)
        self._current_line_bg:  QColor = QColor(255, 255, 255, 14)
        self._show_line_numbers: bool  = True
        self._show_current_line: bool  = True

        # Highlighter (operates on this widget's document)
        self._highlighter = CodeSyntaxHighlighter(
            self.document(),
            language=language if language is not None else "python",
            diff_mode=False,
        )

        # Theme & gutter wiring
        self._refresh_theme()
        StyleManager.instance().register(self, CODESYNTAX)

        self.blockCountChanged.connect(self._update_gutter_width)
        self.updateRequest.connect(self._update_gutter_area)
        self.cursorPositionChanged.connect(self._update_current_line_highlight)

        self._update_gutter_width()
        self._update_current_line_highlight()

        if text:
            self.setPlainText(text)

    # ─────────────────────────────────────────────────────────────────
    # Public API — content
    # ─────────────────────────────────────────────────────────────────

    def set_code(
        self,
        text: str,
        language: Optional[Union[LanguageDefinition, str]] = None,
    ) -> None:
        """Display *text* with syntax highlighting for *language*.

        Leaves diff mode if it was active. ``language=None`` keeps the
        current language; pass ``""`` to disable syntax highlighting
        entirely.
        """
        if language is not None:
            self.set_language(language)

        was_diff = self._highlighter.diff_mode()
        if was_diff:
            self._highlighter.set_diff_mode(False)
            self._gutter_map = None
            self.diff_mode_changed.emit(False)

        self.setPlainText(text)
        self._update_gutter_width()

    def set_diff_text(self, diff_text: str) -> None:
        """Display a pre-built unified diff (e.g. from ``git diff``).

        The viewer enters diff mode: lines starting with ``+``, ``-``
        or ``@@`` get tinted backgrounds, and the gutter switches to
        the dual ``old | new`` line-number layout.
        """
        self._gutter_map = _parse_diff_gutter(diff_text)

        if not self._highlighter.diff_mode():
            self._highlighter.set_diff_mode(True)
            self.diff_mode_changed.emit(True)

        self.setPlainText(diff_text)
        self._update_gutter_width()

    def compare(
        self,
        old: str,
        new: str,
        *,
        language: Optional[Union[LanguageDefinition, str]] = None,
        fromfile: str = "before",
        tofile:   str = "after",
        n:        int = 3,
    ) -> None:
        """Compute a unified diff of *old* vs *new* and display it.

        If *language* is given, syntax highlighting still runs on the
        body of each diff line (the leading ``+``/``-``/space prefix is
        skipped). ``fromfile`` and ``tofile`` are the labels written
        into the diff header lines.
        """
        if language is not None:
            self.set_language(language)

        diff = make_unified_diff(old, new, fromfile=fromfile, tofile=tofile, n=n)
        self.set_diff_text(diff)

    def clear_content(self) -> None:
        """Empty the viewer and leave diff mode if it was active."""
        if self._highlighter.diff_mode():
            self._highlighter.set_diff_mode(False)
            self._gutter_map = None
            self.diff_mode_changed.emit(False)
        self.clear()
        self._update_gutter_width()

    # ─────────────────────────────────────────────────────────────────
    # Public API — language, mode, editability
    # ─────────────────────────────────────────────────────────────────

    def language(self) -> Optional[LanguageDefinition]:
        return self._highlighter.language()

    def set_language(self, language: Union[LanguageDefinition, str, None]) -> None:
        """Change the syntax language. Pass ``""`` to disable highlighting."""
        if language == "" or language is None:
            self._highlighter.set_language(None)
            self.language_changed.emit("")
            return
        self._highlighter.set_language(language)
        lang_obj = self._highlighter.language()
        self.language_changed.emit(lang_obj.name if lang_obj else "")

    def set_language_from_filename(self, filename: str) -> bool:
        """Convenience: detect and apply a language from a file extension.

        Returns ``True`` if a language was found and applied.
        """
        lang = detect_language_from_filename(filename)
        if lang is None:
            return False
        self.set_language(lang)
        return True

    def is_diff_mode(self) -> bool:
        return self._highlighter.diff_mode()

    def set_editable(self, editable: bool) -> None:
        """Convenience inverse of ``setReadOnly``."""
        self.setReadOnly(not editable)

    # ─────────────────────────────────────────────────────────────────
    # StyleManager callback
    # ─────────────────────────────────────────────────────────────────

    def on_style_changed(
        self, category, changes: Dict[str, Any]
    ) -> None:
        """Re-skin on theme change."""
        if category != CODESYNTAX:
            return
        self._refresh_theme()
        # The highlighter handles its own re-highlight — no action needed here.

    # ─────────────────────────────────────────────────────────────────
    # Theme application
    # ─────────────────────────────────────────────────────────────────

    def _refresh_theme(self) -> None:
        """Pull surface colours and font from the StyleManager and apply.

        Two deliberate choices here, both fix the "scrollbars lag one theme
        behind the body" bug:

        1. The palette is built via :func:`build_theme_palette` from
           NODE-category colours — the same source ``ThemeMixin`` and
           ``AppThemeBridge`` use.  This populates every role Fusion's
           ``QScrollBar`` consults (``Window``, ``Button``, ``ButtonText``,
           ``Mid``, ``Light``, ``Dark``, ``Shadow``) plus the Disabled
           variants of the text roles.  Editor-surface roles (``Base``,
           ``Text``, ``Highlight``, ``HighlightedText``, ``PlaceholderText``)
           are then overridden with ``CODESYNTAX`` values so the body keeps
           its syntax-theme appearance while the scrollbar inherits a fully
           populated, theme-consistent palette.

           Reading from ``StyleManager`` is order- and timing-independent.
           ``apply_theme`` writes every schema under signal suppression
           *before* broadcasting, so every subscriber callback sees current
           values regardless of subscription order or
           ``AppThemeBridge``'s ``QTimer.singleShot(0)`` deferral.

        2. No ``setStyleSheet`` call.  The previous implementation set a
           stylesheet that mirrored the editor-surface palette roles, but
           ``setStyleSheet`` installs ``QStyleSheetStyle`` as the effective
           style for this widget *and propagates it to every child* — the
           scrollbars included.  ``QStyleSheetStyle`` routes palette
           lookups through a cache populated at polish time, and that
           cache is **not** invalidated by a subsequent ``setPalette`` on
           the parent.  Combined with ``AppThemeBridge``'s deferred global
           palette update, this baked the previous theme's scrollbar
           colours into the cache on every refresh.

           Every property the old stylesheet set is already covered:

           * ``background-color`` ← ``QPalette.Base``
           * ``color``            ← ``QPalette.Text``
           * ``selection-…``      ← ``QPalette.Highlight`` /
             ``HighlightedText``
           * ``border: none``     ← ``setFrameShape(NoFrame)`` in
             ``__init__``

           So we can omit the stylesheet entirely.  Fusion then paints the
           editor *and* its scrollbars directly from the widget palette,
           with no ``QStyleSheetStyle`` cache in between.  An explicit
           ``setStyleSheet("")`` clears any stylesheet a previous build
           may have left on a long-lived widget.
        """
        sm = StyleManager.instance()

        def _qc(key: str, default: QColor) -> QColor:
            v = sm.get(CODESYNTAX, key)
            return v if isinstance(v, QColor) else default

        bg          = _qc("bg_color",                QColor(22, 25, 30))
        fg          = _qc("fg_color",                QColor(220, 222, 230))
        sel_bg      = _qc("selection_bg_color",      QColor(60, 90, 140, 140))
        sel_fg      = _qc("selection_fg_color",      QColor(240, 244, 252))
        caret       = _qc("caret_color",             fg)
        cur_line    = _qc("current_line_color",      QColor(255, 255, 255, 14))
        gutter_bg   = _qc("gutter_bg_color",         QColor(18, 21, 26))
        gutter_fg   = _qc("gutter_fg_color",         QColor(90, 96, 110))
        gutter_act  = _qc("gutter_active_fg_color",  QColor(200, 210, 230))
        gutter_sep  = _qc("gutter_separator_color",  QColor(40, 44, 52))

        self._gutter_bg        = gutter_bg
        self._gutter_fg        = gutter_fg
        self._gutter_active_fg = gutter_act
        self._gutter_separator = gutter_sep
        self._current_line_bg  = cur_line

        # Full Fusion palette from NODE colours.  Covers every role
        # Fusion's QScrollBar painter consults.
        node_colors = resolve_theme_colors()
        pal = build_theme_palette(
            window_color=node_colors.body_bg,
            colors=node_colors,
        )

        # Editor-surface overrides.  Scrollbar roles (Button, Mid, …)
        # retain the NODE-derived values from build_theme_palette.
        pal.setColor(QPalette.ColorRole.Base,            bg)
        pal.setColor(QPalette.ColorRole.AlternateBase,   bg)
        pal.setColor(QPalette.ColorRole.Text,            fg)
        pal.setColor(QPalette.ColorRole.Highlight,       sel_bg)
        pal.setColor(QPalette.ColorRole.HighlightedText, sel_fg)
        pal.setColor(QPalette.ColorRole.PlaceholderText, gutter_fg)
        self.setPalette(pal)

        # Uninstall any QStyleSheetStyle that a previous build / refresh
        # may have left on this widget.  With no stylesheet, Fusion is
        # restored as the effective style for the editor AND its scrollbar
        # children, and they paint directly from the palette set above.
        # An empty-string setStyleSheet is a no-op when nothing is set.
        if self.styleSheet():
            self.setStyleSheet("")

        # Font + tab width
        family = sm.get(CODESYNTAX, "font_family",
                        "Consolas, Menlo, Monaco, monospace")
        size   = int(sm.get(CODESYNTAX, "font_size", 10))
        font = QFont()
        font.setFamilies([f.strip() for f in str(family).split(",") if f.strip()])
        font.setPointSize(max(1, size))
        font.setStyleHint(QFont.StyleHint.Monospace)
        font.setFixedPitch(True)
        self.setFont(font)

        tab_width_chars = max(1, int(sm.get(CODESYNTAX, "tab_width", 4)))
        # Tab stop is measured in pixels — width of N space characters
        space_width = self.fontMetrics().horizontalAdvance(" ")
        self.setTabStopDistance(space_width * tab_width_chars)

        # Gutter / current-line flags
        self._show_line_numbers = bool(
            sm.get(CODESYNTAX, "show_line_numbers", True)
        )
        self._show_current_line = bool(
            sm.get(CODESYNTAX, "show_current_line", True)
        )

        self._update_gutter_width()
        self._update_current_line_highlight()
        self._line_number_area.update()
        self.viewport().update()

    # ─────────────────────────────────────────────────────────────────
    # Gutter geometry & painting
    # ─────────────────────────────────────────────────────────────────

    def _gutter_width(self) -> int:
        """Pixel width of the line-number gutter."""
        if not self._show_line_numbers:
            return 0

        # In diff mode we need room for two columns
        digits_old = digits_new = 1
        if self._gutter_map is not None and self._gutter_map:
            max_old = max((p[0] for p in self._gutter_map if p[0] is not None),
                          default=1)
            max_new = max((p[1] for p in self._gutter_map if p[1] is not None),
                          default=1)
            digits_old = max(1, len(str(max_old)))
            digits_new = max(1, len(str(max_new)))
            digit_w = self.fontMetrics().horizontalAdvance("9")
            # padding: 6 px each outside, 8 px gap between columns
            return 6 + digits_old * digit_w + 8 + digits_new * digit_w + 6

        digits = max(1, len(str(max(1, self.blockCount()))))
        digit_w = self.fontMetrics().horizontalAdvance("9")
        return 8 + digits * digit_w + 8

    def _update_gutter_width(self) -> None:
        width = self._gutter_width()
        self.setViewportMargins(width, 0, 0, 0)

    def _update_gutter_area(self, rect: QRect, dy: int) -> None:
        """Slot for ``QPlainTextEdit.updateRequest``."""
        if dy:
            self._line_number_area.scroll(0, dy)
        else:
            self._line_number_area.update(
                0, rect.y(),
                self._line_number_area.width(), rect.height(),
            )
        if rect.contains(self.viewport().rect()):
            self._update_gutter_width()

    def resizeEvent(self, event: QResizeEvent) -> None:    # noqa: N802
        super().resizeEvent(event)
        cr = self.contentsRect()
        self._line_number_area.setGeometry(
            QRect(cr.left(), cr.top(), self._gutter_width(), cr.height())
        )

    def _paint_line_numbers(self, event) -> None:
        """Draw the gutter — invoked by :class:`LineNumberArea`."""
        painter = QPainter(self._line_number_area)
        painter.fillRect(event.rect(), self._gutter_bg)

        if not self._show_line_numbers:
            return

        # Vertical separator line
        sep_x = self._line_number_area.width() - 1
        painter.setPen(self._gutter_separator)
        painter.drawLine(sep_x, event.rect().top(), sep_x, event.rect().bottom())

        block = self.firstVisibleBlock()
        block_no = block.blockNumber()
        offset = self.contentOffset()
        top = self.blockBoundingGeometry(block).translated(offset).top()
        bottom = top + self.blockBoundingRect(block).height()

        cur_block_no = self.textCursor().blockNumber()
        font = self.font()
        font_inactive = QFont(font)
        font_active = QFont(font)
        font_active.setBold(True)
        fm = self.fontMetrics()
        line_h = fm.height()

        # Diff mode — dual-column rendering
        if self._gutter_map is not None:
            digit_w = fm.horizontalAdvance("9")
            max_old = max((p[0] for p in self._gutter_map if p[0] is not None),
                          default=1)
            max_new = max((p[1] for p in self._gutter_map if p[1] is not None),
                          default=1)
            digits_old = max(1, len(str(max_old)))
            digits_new = max(1, len(str(max_new)))

            old_x_right = 6 + digits_old * digit_w
            new_x_right = old_x_right + 8 + digits_new * digit_w

            while block.isValid() and top <= event.rect().bottom():
                if block.isVisible() and bottom >= event.rect().top():
                    pair = (self._gutter_map[block_no]
                            if 0 <= block_no < len(self._gutter_map)
                            else (None, None))
                    old_no, new_no = pair
                    is_active = (block_no == cur_block_no)
                    pen_colour = self._gutter_active_fg if is_active else self._gutter_fg
                    painter.setPen(pen_colour)
                    painter.setFont(font_active if is_active else font_inactive)

                    rect_y = int(top)
                    if old_no is not None:
                        painter.drawText(
                            0, rect_y, old_x_right, line_h,
                            int(Qt.AlignmentFlag.AlignRight | Qt.AlignmentFlag.AlignVCenter),
                            str(old_no),
                        )
                    if new_no is not None:
                        painter.drawText(
                            0, rect_y, new_x_right, line_h,
                            int(Qt.AlignmentFlag.AlignRight | Qt.AlignmentFlag.AlignVCenter),
                            str(new_no),
                        )

                block = block.next()
                if not block.isValid():
                    break
                top = bottom
                bottom = top + self.blockBoundingRect(block).height()
                block_no += 1
            return

        # Code mode — single column
        right = self._line_number_area.width() - 6
        while block.isValid() and top <= event.rect().bottom():
            if block.isVisible() and bottom >= event.rect().top():
                is_active = (block_no == cur_block_no)
                painter.setPen(self._gutter_active_fg if is_active else self._gutter_fg)
                painter.setFont(font_active if is_active else font_inactive)
                painter.drawText(
                    0, int(top), right, line_h,
                    int(Qt.AlignmentFlag.AlignRight | Qt.AlignmentFlag.AlignVCenter),
                    str(block_no + 1),
                )

            block = block.next()
            if not block.isValid():
                break
            top = bottom
            bottom = top + self.blockBoundingRect(block).height()
            block_no += 1

    # ─────────────────────────────────────────────────────────────────
    # Current-line highlight
    # ─────────────────────────────────────────────────────────────────

    def _update_current_line_highlight(self) -> None:
        """Paint a translucent band behind the line containing the caret."""
        selections: List[QTextEdit.ExtraSelection] = []

        if self._show_current_line and not self.isReadOnly() or self._show_current_line:
            sel = QTextEdit.ExtraSelection()
            sel.format.setBackground(self._current_line_bg)
            sel.format.setProperty(QTextFormat.Property.FullWidthSelection, True)
            sel.cursor = self.textCursor()
            sel.cursor.clearSelection()
            selections.append(sel)

        self.setExtraSelections(selections)
        # Also redraw the gutter so the active-line number gets bolded
        self._line_number_area.update()

    # ─────────────────────────────────────────────────────────────────
    # Lifecycle
    # ─────────────────────────────────────────────────────────────────

    def cleanup(self) -> None:
        """Disconnect from the StyleManager. Optional — WeakSet handles GC."""
        try:
            StyleManager.instance().unregister(self)
        except Exception as e:
            log.debug(f"cleanup: unregister failed (already gone): {e}")

    def closeEvent(self, event) -> None:    # noqa: N802
        self.cleanup()
        super().closeEvent(event)


# ══════════════════════════════════════════════════════════════════════
# CodeWidget — composite wrapper
# ══════════════════════════════════════════════════════════════════════

class CodeWidget(CompositeValueWidget):
    """Composite wrapper around :class:`CodeViewer` for editing, viewing, and diffing code.

    Routes through :class:`CompositeValueWidget` so the panel mirror
    engine syncs the canonical text via the inherited USER ``value``
    property.  The :class:`MirrorContract` below preserves constructor
    state (``mode`` and ``language``) when the panel system clones
    the widget into a docked panel.
    """

    # Higher-level semantic signals for callers that need the
    # distinction.  ``value_changed`` (inherited) fires alongside.
    code_changed = Signal(str)
    diff_changed = Signal(str)
    language_changed = Signal(str)

    def __init__(
        self,
        parent: Optional[QWidget] = None,
        mode: Literal['display', 'editor', 'diff'] = 'editor',
        language: str = "python",
    ) -> None:
        super().__init__(parent)

        self._mode = mode
        self._language = language
        self._last_text: str = ""

        layout = QVBoxLayout(self)
        layout.setContentsMargins(0, 0, 0, 0)
        layout.setSpacing(0)

        # Inner viewer/editor — CodeViewer is always available now.
        self._viewer = CodeViewer(language=language)
        try:
            # Re-emit underlying language change for our public signal.
            self._viewer.language_changed.connect(self.language_changed.emit)
        except Exception as e:
            log.debug("Could not connect language_changed: %s", e)

        self._viewer.setMinimumHeight(150)

        # Apply read-only state by mode.
        # NOTE: Qt's setReadOnly(True) keeps
        #   Qt.TextSelectableByMouse | Qt.TextSelectableByKeyboard
        # so the caret stays visible and arrow keys remain usable in
        # display / diff modes — matching the user expectation that
        # "read-only" means "you can read and navigate, you just can't
        # type".
        self._set_editable_internal(mode == 'editor')

        # Keyboard focus + arrow-key navigation in every mode.
        self._viewer.setFocusPolicy(Qt.FocusPolicy.StrongFocus)
        self.setFocusPolicy(Qt.FocusPolicy.StrongFocus)
        self.setFocusProxy(self._viewer)

        self._viewer.textChanged.connect(self._on_text_changed)

        layout.addWidget(self._viewer)

    # ── CompositeValueWidget hooks ─────────────────────────────────

    def _read(self) -> str:
        """Return the canonical text value.

        Editor mode: live plain text from the inner viewer.
        Display / diff mode: the cached text last pushed via :meth:`_write`.
        """
        if self._mode == 'editor':
            return str(self._viewer.toPlainText())
        return str(self._last_text)

    def _write(self, value: Any) -> None:
        """Programmatic write — route by mode."""
        text = "" if value is None else str(value)

        if self._mode == 'diff':
            self._render_diff(text)
        else:
            # editor or display: render as code (preserves language,
            # leaves any prior diff mode on the underlying CodeViewer).
            self._render_code(text)

        self._set_last_text(text)

    def _internal_signal_sources(self) -> List[QObject]:
        """Block textChanged on the inner viewer during programmatic writes."""
        return [self._viewer]

    # ── Rendering helpers ──────────────────────────────────────────

    def _render_code(self, text: str) -> None:
        """Push *text* into the viewer as code with syntax highlighting."""
        self._viewer.set_code(text)

    def _render_diff(self, diff_text: str) -> None:
        """Push *diff_text* into the viewer as a unified diff."""
        self._viewer.set_diff_text(diff_text)
        self.diff_changed.emit(diff_text)

    def _set_editable_internal(self, editable: bool) -> None:
        self._viewer.set_editable(editable)

    def _on_text_changed(self) -> None:
        """Forward live edits in editor mode."""
        if self._mode == 'editor':
            raw = self._viewer.toPlainText()
            self._set_last_text(raw)

    def _set_last_text(self, value: str) -> None:
        if value == self._last_text:
            return
        self._last_text = value
        self.code_changed.emit(value)
        # CompositeValueWidget canonical signal — drives mirror sync.
        self._notify_value_changed()

    # ── Public API ─────────────────────────────────────────────────

    def set_code(self, text: str) -> None:
        """Programmatic code write.  Alias of :meth:`set_value`."""
        if not isinstance(text, str):
            raise TypeError("Code must be a string.")
        self.set_value(text)

    def set_diff_text(self, diff_text: str) -> None:
        """Programmatic diff write — bypasses code rendering.

        Diff-mode widgets use this as their canonical write path for
        upstream diff text; calling it on a non-diff widget will
        temporarily flip the underlying CodeViewer into diff mode and
        is rare.
        """
        if not isinstance(diff_text, str):
            try:
                diff_text = str(diff_text)
            except Exception as e:
                raise TypeError("Expected string-like object for diff content.") from e
        self._render_diff(diff_text)
        self._set_last_text(diff_text)

    def set_language(self, language: str) -> None:
        """Change the syntax language used by the inner highlighter."""
        self._language = language
        self._viewer.set_language(language)

    def language(self) -> str:
        return self._language

    def get_code(self) -> str:
        """Return current text (editor: live; display / diff: cached)."""
        return self._read()

    def get_diff_text(self) -> str:
        """Alias of :meth:`get_code` for diff-mode callers."""
        return self._read()

    def set_editable(self, editable: bool) -> None:
        self._set_editable_internal(editable)

    def mode(self) -> str:
        return self._mode

    # ── Mirror contract: preserve constructor args on clone ────────

    __mirror__ = MirrorContract(
        clone=lambda src, _b: CodeWidget(
            mode=src._mode,
            language=src._language,
        ),
        default_datatype="string",
        suppress_on_write=True,
    )