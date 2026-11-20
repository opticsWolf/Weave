# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

MarkdownWidget — composite Markdown editor / HTML viewer.
=========================================================

Two modes:

* ``editor`` — focus-driven hybrid: raw Markdown while focused, rendered
  HTML while unfocused.  User edits route through Markdown, never HTML.
* ``display`` — read-only HTML viewer.  ``set_html`` is the canonical
  write path; upstream nodes pushing HTML via ``apply_port_value`` or
  the streaming side-channel land here.

Inherits from :class:`CompositeValueWidget` for USER-property,
signal-blocking, and dedup boilerplate.  The widget's canonical value
(:attr:`value`) is the **Markdown text** in editor mode and the
**HTML string** in display mode.
"""

from __future__ import annotations

from typing import Any, List, Literal, Optional

from PySide6.QtCore import Signal, QEvent, Qt, QObject
from PySide6.QtWidgets import QWidget, QVBoxLayout, QTextEdit

from weave.widgets.composite_value import CompositeValueWidget
from weave.logger import get_logger
from weave.panel.mirror_contracts import MirrorContract

log = get_logger("MarkdownWidget")

from weave.widgets.markdown_converter import MarkDownConverter


class MarkdownWidget(CompositeValueWidget):
    """Single-textbox widget that switches between Markdown editing and rendered preview."""

    # Higher-level semantic signals for callers that need the distinction.
    # ``value_changed`` (inherited) fires alongside whichever of these is
    # appropriate for the current mode.
    markdown_changed = Signal(str)
    html_changed = Signal(str)

    def __init__(
        self,
        parent: Optional[QWidget] = None,
        mode: Literal['display', 'editor'] = 'editor',
        safe_mode: bool = True,
        hard_breaks: bool = False,
    ) -> None:
        super().__init__(parent)

        self._mode = mode
        self._safe_mode = safe_mode
        self._hard_breaks = hard_breaks
        self._converter = MarkDownConverter(safe_mode=safe_mode, hard_breaks=hard_breaks)

        self._is_rendered: bool = False
        self._last_markdown: str = ""
        # Display mode: the text last written, before it became HTML.
        self._source: str = ""

        layout = QVBoxLayout(self)
        layout.setContentsMargins(0, 0, 0, 0)
        layout.setSpacing(0)

        self._text_edit = QTextEdit()
        self._text_edit.setMinimumHeight(150)

        self.setFocusPolicy(Qt.StrongFocus)
        self.setFocusProxy(self._text_edit)

        self.installEventFilter(self)
        self._text_edit.installEventFilter(self)

        self._text_edit.textChanged.connect(self._on_text_changed)
        layout.addWidget(self._text_edit)

        # Initial state.
        if self._mode == 'editor':
            self._switch_to_display_mode()
        else:
            self._is_rendered = True
            self._text_edit.setReadOnly(True)

    # ── CompositeValueWidget hooks ─────────────────────────────────

    def _read(self) -> str:
        """Return the canonical value.

        In editor mode while focused: live plain-text Markdown.
        In editor mode while unfocused: cached Markdown (rendered HTML
        is on screen but the Markdown is the truth).
        In display mode: cached HTML pushed via :meth:`set_html`.
        """
        if self._is_rendered:
            return str(self._last_markdown)
        return str(self._text_edit.toPlainText())

    def _write(self, value: Any) -> None:
        """Programmatic write — route by mode and content shape."""
        text = "" if value is None else str(value)

        # Display mode: HTML strings bypass the converter; Markdown
        # strings are converted then displayed.
        if self._mode == 'display':
            self._source = text
            if text.strip().startswith("<"):
                self._render_html(text)
            else:
                self._render_html(self._convert(text))
            return

        # Editor mode: while focused (not rendered) keep the user's
        # buffer in sync without forcing a render.
        if not self._is_rendered:
            if self._text_edit.toPlainText() != text:
                self._text_edit.setPlainText(text)
            self._set_last_markdown(text, emit_markdown=True)
            return

        # Editor mode, rendered (unfocused): re-render with the new text.
        self._render_html(self._convert(text))
        self._set_last_markdown(text, emit_markdown=True)

    def _internal_signal_sources(self) -> List[QObject]:
        return [self._text_edit]

    # ── Conversion + rendering ─────────────────────────────────────

    def _convert(self, raw_text: str) -> str:
        """Convert Markdown text to HTML, handling empty input gracefully."""
        if not raw_text.strip():
            if self._mode == 'editor':
                return "<p style='color:#888; font-style:italic;'>Click to edit Markdown...</p>"
            # Display mode gets neutral empty space for blank input
            return ""

        try:
            return self._converter.convert(raw_text)
        except Exception as e:
            log.error("Markdown conversion failed: %s", e)
            return f"<p style='color:#d32f2f;'>Conversion Error: {e}</p>"

    def _render_html(self, html: str) -> None:
        self._text_edit.blockSignals(True)
        try:
            self._text_edit.setHtml(html)
            self._text_edit.setReadOnly(True)
            self._is_rendered = True
        finally:
            self._text_edit.blockSignals(False)
        self.html_changed.emit(html)
        if self._mode == 'display':
            # In display mode the canonical value IS the HTML.
            self._set_last_markdown(html, emit_markdown=False)

    def _set_last_markdown(self, value: str, *, emit_markdown: bool) -> None:
        if value == self._last_markdown:
            return
        self._last_markdown = value
        if emit_markdown:
            self.markdown_changed.emit(value)
        # CompositeValueWidget canonical signal — drives mirror sync.
        self._notify_value_changed()

    # ── Focus-driven mode switching ────────────────────────────────

    def eventFilter(self, obj: object, event: QEvent) -> bool:
        et = event.type()
        if et in (QEvent.Type.FocusIn, QEvent.Type.WindowActivate):
            if self._mode == 'editor' and self._is_rendered:
                self._switch_to_edit_mode()
        elif et in (QEvent.Type.FocusOut, QEvent.Type.WindowDeactivate, QEvent.Type.Hide):
            if self._mode == 'editor' and not self._is_rendered:
                if not self.hasFocus() and not self._text_edit.hasFocus():
                    self._switch_to_display_mode()
        return super().eventFilter(obj, event)

    def _on_text_changed(self) -> None:
        if self._mode == 'editor' and not self._is_rendered:
            raw = self._text_edit.toPlainText()
            self._set_last_markdown(raw, emit_markdown=True)

    def _switch_to_edit_mode(self) -> None:
        self._text_edit.blockSignals(True)
        try:
            self._text_edit.setPlainText(self._last_markdown)
            self._text_edit.setReadOnly(False)
            self._is_rendered = False
        finally:
            self._text_edit.blockSignals(False)

    def _switch_to_display_mode(self) -> None:
        raw = self._text_edit.toPlainText()
        html = self._convert(raw)
        self._render_html(html)
        # In editor mode we still keep the Markdown as canonical.
        if self._mode == 'editor':
            self._set_last_markdown(raw, emit_markdown=True)

    # ── Public API ────────────────────────────────────────────────

    def set_markdown(self, md_text: str) -> None:
        """Programmatic Markdown write.  Alias of :meth:`set_value`."""
        if not isinstance(md_text, str):
            raise TypeError("Markdown text must be a string.")
        self.set_value(md_text)

    def set_html(self, html_text: str) -> None:
        """Programmatic HTML write — bypasses the converter.

        Display mode uses this as the canonical write path for upstream
        HTML.  Editor mode also accepts HTML pushes (rare) but will
        re-enter Markdown mode on focus.
        """
        if not isinstance(html_text, str):
            try:
                html_text = str(html_text)
            except Exception as e:
                raise TypeError("Expected string-like object for HTML content.") from e
        self._render_html(html_text)

    def get_markdown(self) -> str:
        """Return Markdown text (editor) or cached HTML (display)."""
        return self._read()

    def get_html(self) -> str:
        """Return the full HTML document string currently on screen."""
        return self._text_edit.toHtml()

    def get_source(self) -> str:
        """The text as written: Markdown (editor), or what a display was
        last given (Markdown or HTML) before it was rendered."""
        return self._source if self._mode == 'display' else self._read()

    # ── Mirror contract: preserve constructor args on clone ────────

    __mirror__ = MirrorContract(
        clone=lambda src, _b: MarkdownWidget(
            mode=src._mode,
            safe_mode=src._safe_mode,
            hard_breaks=src._hard_breaks,
        ),
        default_datatype="string",
        suppress_on_write=True,
    )


# ── Canvas Context Menu Registration ──
#
# The canvas resolves the *registered* widget at the click position —
# this composite, not its inner QTextEdit — so without an explicit
# builder the standard text menu never appears (build_for finds no
# match and returns None, which also suppresses the node menu). Delegate
# to the stock textedit builder against the inner editor.

from weave.widgetcore import menus as _widget_menus  # noqa: E402


def _build_markdown_menu(widget: "MarkdownWidget", binding, canvas):
    return _widget_menus._build_textedit_menu(widget._text_edit, binding, canvas)


_widget_menus.register(MarkdownWidget, _build_markdown_menu)
