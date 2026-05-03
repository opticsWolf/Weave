# -*- coding: utf-8 -*-
"""
markdown_code_widget.py
-----------------------
A composite widget supporting Markdown editing with inline, theme-aware
syntax highlighting for fenced code blocks, and HTML display mode.
"""
from __future__ import annotations
import re
from typing import Optional, Literal, Dict, Any, List, Tuple

from PySide6.QtCore import Signal, Property, Qt, QEvent
from PySide6.QtGui import (
    QSyntaxHighlighter, QTextCharFormat, QColor, QFont, QTextDocument
)
from PySide6.QtWidgets import QWidget, QVBoxLayout, QTextEdit

from weave.logger import get_logger
from weave.stylemanager import StyleManager
from weave.widgets.code_syntax_highlighter import (
    CODESYNTAX, get_language, _compile_rules, LanguageDefinition,
    _STATE_NONE, _STATE_TRIPLE_DOUBLE, _STATE_TRIPLE_SINGLE,
    _STATE_BLOCK_COMMENT, _STATE_TEMPLATE_LITERAL
)

try:
    from weave.custome_widgets.markdown_converter import MarkDownConverter
except ImportError:
    class MarkDownConverter:
        """Safe fallback converter that escapes HTML and wraps text in a pre-formatted block."""
        def __init__(self, **kwargs) -> None: pass
        def convert(self, text: str) -> str:
            safe = text.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;")
            return f"<pre style='font-family:sans-serif; white-space:pre-wrap;'>{safe}</pre>"

log = get_logger("MarkdownCodeWidget")

# ─────────────────────────────────────────────────────────────────────────────
# Markdown + Code Syntax Highlighter
# ─────────────────────────────────────────────────────────────────────────────
# Bitwise flags for state tracking across document blocks
_FLAG_IN_CODE = 0x10000

def _pack_state(lang_idx: int, inner_state: int) -> int:
    """Pack language index and inner parser state into a single integer.

    Args:
        lang_idx: Integer identifier for the programming language.
        inner_state: Current tokenizer/parser state within the code block.

    Returns:
        Packed state integer compatible with QTextBlockUserData or QSyntaxHighlighter states.
    """
    return _FLAG_IN_CODE | (lang_idx << 8) | inner_state

def _unpack_state(state: int) -> Tuple[bool, int, int]:
    """Unpack a packed state integer back into its components.

    Args:
        state: The packed state integer from previous block evaluation.

    Returns:
        Tuple of (is_in_code_block, lang_idx, inner_state).
    """
    if state == -1 or not (state & _FLAG_IN_CODE):
        return False, 0, 0
    return True, (state >> 8) & 0xFF, state & 0xFF

class MarkdownSyntaxHighlighter(QSyntaxHighlighter):
    """Highlights Markdown and delegates to CodeSyntaxHighlighter for code blocks."""

    def __init__(self, document: QTextDocument) -> None:
        """Initialize the highlighter with default formats and style bindings.

        Args:
            document: The QTextDocument instance to attach highlighting rules to.
        """
        super().__init__(document)
        self._formats: Dict[str, QTextCharFormat] = {}
        self._code_bg: Optional[QColor] = None
        self._current_line_bg: Optional[QColor] = None
        
        # Language registry to map string names (e.g., 'python') to integer IDs
        self._lang_registry: Dict[str, int] = {}
        self._lang_cache: Dict[int, Tuple[Optional[LanguageDefinition], List[Any]]] = {}
        self._next_lang_idx = 1
        
        # Markdown Regexes
        self._re_header = re.compile(r'^(#{1,6})\s+(.*)')
        self._re_bold = re.compile(r'(\*\*|__)(?=\S)(.+?)(?<=\S)\1')
        self._re_italic = re.compile(r'(?<![*\w])\*(?=\S)([^*\n]+?)(?<=\S)\*|(?<![_\w])_(?=\S)([^_\n]+?)(?<=\S)_(?!\w)')
        self._re_inline_code = re.compile(r'(?<!\\)(`+)(.+?)\1(?!`)')
        self._re_quote = re.compile(r'^\s*>\s*(.*)')
        self._re_list = re.compile(r'^\s*([-*+]|\d+\.)\s+')
        
        self._rebuild_formats()
        StyleManager.instance().register(self, CODESYNTAX)

    def on_style_changed(self, category: str, changes: Dict[str, Any]) -> None:
        """React to theme/style updates by rebuilding formats and re-highlighting.

        Args:
            category: The style category that changed (e.g., 'codesyntax').
            changes: Dictionary of updated style properties.
        """
        if category == CODESYNTAX:
            self._rebuild_formats()
            self.rehighlight()

    def _rebuild_formats(self) -> None:
        """Reconstruct all QTextCharFormat instances based on the current theme."""
        sm = StyleManager.instance()
        get = lambda key, default=None: sm.get(CODESYNTAX, key, default)
        
        def _make_fmt(color_key: str, bold: bool = False, italic: bool = False) -> QTextCharFormat:
            fmt = QTextCharFormat()
            c = get(color_key)
            if isinstance(c, QColor):
                fmt.setForeground(c)
            if bold:
                fmt.setFontWeight(QFont.Weight.Bold)
            if italic:
                fmt.setFontItalic(True)
            return fmt

        # Standard code formats (Mapped directly from CODESYNTAX)
        keys = ["keyword", "builtin", "type", "constant", "self", "class", 
                "function", "function_call", "decorator", "string", "docstring", 
                "number", "comment", "operator", "punctuation"]
        
        for k in keys:
            self._formats[k] = _make_fmt(f"{k}_color")
            
        # Apply specific weights/styles
        self._formats["keyword"].setFontWeight(get("keyword_weight", QFont.Weight.Bold))
        self._formats["function"].setFontWeight(get("function_weight", QFont.Weight.Bold))
        self._formats["class"].setFontWeight(get("class_weight", QFont.Weight.Bold))
        self._formats["comment"].setFontItalic(bool(get("comment_italic", True)))
        self._formats["docstring"].setFontItalic(bool(get("docstring_italic", True)))
        
        # Markdown specific formats (reusing code palette for consistency)
        self._formats["md_header"] = _make_fmt("fg_color", bold=True)
        self._formats["md_bold"] = _make_fmt("fg_color", bold=True)
        self._formats["md_italic"] = _make_fmt("fg_color", italic=True)
        self._formats["md_quote"] = _make_fmt("comment_color", italic=True)
        self._formats["md_list"] = _make_fmt("operator_color", bold=True)
        self._formats["md_inline_code"] = _make_fmt("string_color")
        
        # Code block background tint
        self._code_bg = get("gutter_bg_color") # Reusing gutter for subtle block tint
        self._formats["fence"] = _make_fmt("comment_color", bold=True)
        if isinstance(self._code_bg, QColor):
            self._formats["fence"].setBackground(self._code_bg)
            self._formats["md_inline_code"].setBackground(self._code_bg)

    def _get_lang_info(self, lang_name: str) -> Tuple[int, Optional[LanguageDefinition], List[Any]]:
        """Retrieve or compile language rules for a given name.

        Args:
            lang_name: Human-readable programming language identifier.

        Returns:
            Tuple of (index, LanguageDefinition, compiled_rules).
        """
        name = lang_name.lower().strip()
        if name in self._lang_registry:
            idx = self._lang_registry[name]
            return idx, self._lang_cache[idx][0], self._lang_cache[idx][1]
        
        lang = get_language(name)
        idx = self._next_lang_idx
        self._next_lang_idx += 1
        
        if lang:
            rules = _compile_rules(lang)
            self._lang_registry[name] = idx
            self._lang_cache[idx] = (lang, rules)
            return idx, lang, rules
            
        self._lang_registry[name] = idx
        self._lang_cache[idx] = (None, [])
        return idx, None, []

    def highlightBlock(self, text: str) -> None:
        """Apply syntax highlighting to the current block of text.

        Args:
            text: The raw string content of the current QTextBlock.
        """
        if not text:
            self.setCurrentBlockState(_STATE_NONE)
            return
            
        state = self.previousBlockState()
        in_code, lang_idx, inner_state = _unpack_state(state)
        text_stripped = text.strip()
        
        # 1. Entering a code block
        if not in_code:
            m_fence = re.match(r'^(`{3,}|~{3,})\s*([\w+-]+)?', text_stripped)
            if m_fence:
                lang_name = m_fence.group(2) or ""
                new_idx, _, _ = self._get_lang_info(lang_name)
                self.setCurrentBlockState(_pack_state(new_idx, _STATE_NONE))
                self.setFormat(0, len(text), self._formats["fence"])
                return
                
            # Normal Markdown
            self.setCurrentBlockState(_STATE_NONE)
            self._highlight_markdown(text)
            return
            
        # 2. Exiting a code block
        m_fence = re.match(r'^(`{3,}|~{3,})\s*$', text_stripped)
        if m_fence:
            self.setCurrentBlockState(_STATE_NONE)
            self.setFormat(0, len(text), self._formats["fence"])
            return
            
        # 3. Inside a code block
        self.setCurrentBlockState(_pack_state(lang_idx, inner_state))
        self._current_line_bg = self._code_bg
        
        # Paint the whole line background
        if self._code_bg:
            bg_fmt = QTextCharFormat()
            bg_fmt.setBackground(self._code_bg)
            self.setFormat(0, len(text), bg_fmt)
            
        lang, rules = self._lang_cache.get(lang_idx, (None, []))
        if not lang:
            return
            
        # Handle multi-line constructs
        offset = 0
        if inner_state in (_STATE_TRIPLE_DOUBLE, _STATE_TRIPLE_SINGLE, _STATE_BLOCK_COMMENT, _STATE_TEMPLATE_LITERAL):
            offset = self._consume_multiline(text, 0, inner_state, lang_idx, lang)
            if offset >= len(text):
                return
                
        self._scan_single_line(text, offset, lang, rules, lang_idx)

    def _highlight_markdown(self, text: str) -> None:
        """Apply basic Markdown formatting rules to a line.

        Args:
            text: The raw string content of the current QTextBlock.
        """
        self._current_line_bg = None
        
        if m := self._re_header.match(text):
            self.setFormat(0, len(text), self._formats["md_header"])
            return
            
        if m := self._re_quote.match(text):
            self.setFormat(0, len(text), self._formats["md_quote"])
            
        if m := self._re_list.match(text):
            self.setFormat(m.start(1), len(m.group(1)), self._formats["md_list"])
            
        for match in self._re_bold.finditer(text):
            self.setFormat(match.start(), match.end() - match.start(), self._formats["md_bold"])
            
        for match in self._re_italic.finditer(text):
            self.setFormat(match.start(), match.end() - match.start(), self._formats["md_italic"])
            
        for match in self._re_inline_code.finditer(text):
            self.setFormat(match.start(), match.end() - match.start(), self._formats["md_inline_code"])

    def _apply(self, start: int, length: int, fmt_key: str) -> None:
        """Apply a named format to a text span, merging background if needed.

        Args:
            start: Starting character index in the block.
            length: Number of characters to format.
            fmt_key: Key name in self._formats dictionary.
        """
        fmt = self._formats.get(fmt_key)
        if not fmt: return
        
        if self._current_line_bg:
            mixed = QTextCharFormat(fmt)
            mixed.setBackground(self._current_line_bg)
            self.setFormat(start, length, mixed)
        else:
            self.setFormat(start, length, fmt)

    def _consume_multiline(self, text: str, offset: int, state: int, lang_idx: int, lang: LanguageDefinition) -> int:
        """Consume a multi-line string/comment block until its closing delimiter.

        Args:
            text: Current line content.
            offset: Starting index to scan from.
            state: Current parser state indicating the open delimiter type.
            lang_idx: Registered language identifier.
            lang: Language definition object containing delimiters.

        Returns:
            Number of characters consumed in this block.
        """
        if state in (_STATE_TRIPLE_DOUBLE, _STATE_TRIPLE_SINGLE):
            delim = '"""' if state == _STATE_TRIPLE_DOUBLE else "'''"
            fmt_key = "docstring"
            close_state = _STATE_NONE
        elif state == _STATE_BLOCK_COMMENT and lang.block_comment_end:
            delim = lang.block_comment_end
            fmt_key = "comment"
            close_state = _STATE_NONE
        elif state == _STATE_TEMPLATE_LITERAL and lang.template_literal_delim:
            delim = lang.template_literal_delim
            fmt_key = "string"
            close_state = _STATE_NONE
        else:
            return 0
            
        end = text.find(delim, offset)
        if end == -1:
            self._apply(offset, len(text) - offset, fmt_key)
            self.setCurrentBlockState(_pack_state(lang_idx, state))
            return len(text) - offset
            
        consumed = end - offset + len(delim)
        self._apply(offset, consumed, fmt_key)
        self.setCurrentBlockState(_pack_state(lang_idx, close_state))
        return consumed

    def _scan_single_line(self, text: str, start: int, lang: LanguageDefinition, rules: List[Any], lang_idx: int) -> None:
        """Scan a single line for strings/comments and apply language-specific rules.

        Args:
            text: Current line content.
            start: Index to begin scanning from (after multi-line consumption).
            lang: Language definition object.
            rules: Compiled regex rules for the language.
            lang_idx: Registered language identifier.
        """
        string_spans: List[Tuple[int, int]] = []
        comment_start = None
        i = start
        n = len(text)
        
        # Tokenizer pass (Strings & Comments)
        while i < n:
            ch = text[i]
            for td in lang.triple_string_delims:
                if text.startswith(td, i):
                    end = text.find(td, i + len(td))
                    if end == -1:
                        self._apply(i, n - i, "docstring")
                        self.setCurrentBlockState(_pack_state(lang_idx, _STATE_TRIPLE_DOUBLE if td == '"""' else _STATE_TRIPLE_SINGLE))
                        return
                    span_end = end + len(td)
                    self._apply(i, span_end - i, "docstring")
                    string_spans.append((i, span_end))
                    i = span_end
                    break
            else:
                if lang.block_comment_start and text.startswith(lang.block_comment_start, i):
                    end = text.find(lang.block_comment_end, i + len(lang.block_comment_start)) if lang.block_comment_end else -1
                    if end == -1:
                        self._apply(i, n - i, "comment")
                        self.setCurrentBlockState(_pack_state(lang_idx, _STATE_BLOCK_COMMENT))
                        return
                    span_end = end + len(lang.block_comment_end)
                    self._apply(i, span_end - i, "comment")
                    string_spans.append((i, span_end))
                    i = span_end
                    continue
                    
                if lang.line_comment and text.startswith(lang.line_comment, i):
                    comment_start = i
                    self._apply(i, n - i, "comment")
                    break
                    
                if ch in lang.string_delims:
                    # simplified unescaped finder
                    j = i + 1
                    while j < n:
                        if text[j] == '\\': 
                            j += 2
                            continue
                        if text[j] == ch: 
                            break
                        j += 1
                    span_end = (j + 1) if j < n else n
                    self._apply(i, span_end - i, "string")
                    string_spans.append((i, span_end))
                    i = span_end
                    continue
                    
                i += 1
                continue
                
        # Rule pass
        scan_end = comment_start if comment_start is not None else n
        for rule in rules:
            for m in rule.pattern.finditer(text, start, scan_end):
                ms, me = m.span(rule.group)
                if ms == -1 or ms == me: 
                    continue
                if any(s < me and ms < e for s, e in string_spans): 
                    continue
                self._apply(ms, me - ms, rule.fmt_key)

# ─────────────────────────────────────────────────────────────────────────────
# Widget Implementation
# ─────────────────────────────────────────────────────────────────────────────
class MarkdownCodeWidget(QWidget):
    """Dynamically switches between highlighted Markdown editing and HTML preview."""

    html_changed = Signal(str)
    markdown_changed = Signal(str)

    def __init__(
        self, 
        parent: Optional[QWidget] = None, 
        mode: Literal['display', 'editor'] = 'editor',
        safe_mode: bool = True, 
        hard_breaks: bool = False
    ) -> None:
        """Initialize the MarkdownCodeWidget with specified rendering and safety parameters.

        Args:
            parent: Optional parent widget for Qt hierarchy management.
            mode: Initial operational mode ('display' or 'editor').
            safe_mode: Whether to sanitize HTML/Markdown input during conversion.
            hard_breaks: Whether to treat single newlines as <br> tags in rendered output.
        """
        super().__init__(parent)
        
        self._mode = mode
        self._safe_mode = safe_mode
        self._hard_breaks = hard_breaks
        self._converter = MarkDownConverter(safe_mode=safe_mode, hard_breaks=hard_breaks)
        
        self._is_rendered = False
        self._last_markdown: str = ""
        
        layout = QVBoxLayout(self)
        layout.setContentsMargins(0, 0, 0, 0)
        
        self._text_edit = QTextEdit()
        self._text_edit.setMinimumHeight(150)
        
        # Attach our custom MD+Code highlighter
        self._highlighter = MarkdownSyntaxHighlighter(self._text_edit.document())
        
        self.setFocusPolicy(Qt.StrongFocus)
        self.setFocusProxy(self._text_edit)
        self.installEventFilter(self)
        self._text_edit.installEventFilter(self)
        self._text_edit.textChanged.connect(self._on_text_changed)
        
        layout.addWidget(self._text_edit)
        
        if self._mode == 'editor':
            self._switch_to_display_mode()
        else:
            self._is_rendered = True
            self._text_edit.setReadOnly(True)
            self._highlighter.setDocument(None) # Suspend highlighter in display mode

    def _generate_html(self, raw_text: str) -> str:
        """Convert Markdown to HTML with a visual fallback for empty inputs.

        Args:
            raw_text: The plain-text Markdown string to convert.

        Returns:
            Rendered HTML string or an error/placeholder message.
        """
        if not raw_text.strip():
            return "<p style='color:#888; font-style:italic;'>Click to edit Markdown...</p>"
        try:
            return self._converter.convert(raw_text)
        except Exception as e:
            log.error("Markdown conversion failed: %s", e)
            return f"<p style='color:#d32f2f;'>Conversion Error: {e}</p>"

    def eventFilter(self, obj: object, event: QEvent) -> bool:
        """Capture focus events robustly, accounting for QGraphicsScene proxy quirks.

        Args:
            obj: The QObject that received the event.
            event: The QEvent instance containing type and data.

        Returns:
            True if the event was consumed, False otherwise.
        """
        # Include WindowActivate/Deactivate to detect when the user clicks the dock inspector
        if event.type() in (QEvent.Type.FocusIn, QEvent.Type.WindowActivate):
            if self._mode == 'editor' and self._is_rendered:
                self._switch_to_edit_mode()
                
        elif event.type() in (QEvent.Type.FocusOut, QEvent.Type.WindowDeactivate, QEvent.Type.Hide):
            if self._mode == 'editor' and not self._is_rendered:
                # Ensure neither parent nor child holds active focus before forcing an HTML render
                if not self.hasFocus() and not self._text_edit.hasFocus():
                    self._switch_to_display_mode()
                    
        return super().eventFilter(obj, event)

    def _on_text_changed(self) -> None:
        """Track text changes live for mirror synchronization."""
        if self._mode == 'editor' and not self._is_rendered:
            raw_text = self._text_edit.toPlainText()
            if raw_text != self._last_markdown:
                self._last_markdown = raw_text
                self.markdown_changed.emit(raw_text)

    def _switch_to_edit_mode(self) -> None:
        """Clear HTML rendering, restore raw Markdown, and unlock editing."""
        self._text_edit.blockSignals(True)
        try:
            self._text_edit.setPlainText(self._last_markdown)
            self._text_edit.setReadOnly(False)
            self._is_rendered = False
            # Re-attach the syntax highlighter for editing
            self._highlighter.setDocument(self._text_edit.document())
        finally:
            self._text_edit.blockSignals(False)

    def _switch_to_display_mode(self) -> None:
        """Convert current plain text to HTML, render it, and strictly lock editing."""
        raw_text = self._text_edit.toPlainText()
        html_output = self._generate_html(raw_text)

        self._text_edit.blockSignals(True)
        try:
            # Detach the syntax highlighter so it doesn't try to parse raw HTML tags
            self._highlighter.setDocument(None)
            self._text_edit.setHtml(html_output)
            self._text_edit.setReadOnly(True)
            self._is_rendered = True
        finally:
            self._text_edit.blockSignals(False)
            
        if raw_text != self._last_markdown:
            self._last_markdown = raw_text
            self.markdown_changed.emit(raw_text)
            
        self.html_changed.emit(html_output)

    def set_markdown(self, md_text: str) -> None:
        """Programmatically update the widget with Markdown text.

        Args:
            md_text: The plain-text Markdown string to display or edit.
        """
        if not isinstance(md_text, str):
            raise TypeError("Markdown text must be a string.")
            
        # CRITICAL FIX for display mirrors:
        # When WidgetCore syncs a pre-computed HTML string from a Display node, 
        # it routes it through this default setter. We detect HTML and bypass 
        # the converter to prevent the HTML from being double-escaped.
        if self._mode == 'display' and md_text.strip().startswith("<"):
            self.set_html(md_text)
            return
            
        # 1. Update actively edited plain-text without suddenly rendering it
        if self._mode == 'editor' and not self._is_rendered:
            if self._text_edit.toPlainText() != md_text:  # Prevent cursor jumping
                self._text_edit.blockSignals(True)
                try:
                    self._text_edit.setPlainText(md_text)
                finally:
                    self._text_edit.blockSignals(False)
                
            if md_text != self._last_markdown:
                self._last_markdown = md_text
                self.markdown_changed.emit(md_text)
            return
            
        # 2. Skip redundant renders to save CPU
        if md_text == self._last_markdown and self._is_rendered:
            return
            
        # 3. Update rendered HTML
        html_output = self._generate_html(md_text)

        self._text_edit.blockSignals(True)
        try:
            self._highlighter.setDocument(None)
            self._text_edit.setHtml(html_output)
            self._text_edit.setReadOnly(True)
            self._is_rendered = True
        finally:
            self._text_edit.blockSignals(False)
            
        if md_text != self._last_markdown:
            self._last_markdown = md_text
            self.markdown_changed.emit(md_text)
            
        self.html_changed.emit(html_output)

    def set_html(self, html_text: str) -> None:
        """Programmatically update the widget with raw HTML.

        Args:
            html_text: The fully formed HTML string to render directly.
        """
        if not isinstance(html_text, str):
            try:
                html_text = str(html_text)
            except Exception as e:
                raise TypeError("Expected string-like object for HTML content.") from e

        self._text_edit.blockSignals(True)
        try:
            self._highlighter.setDocument(None)
            self._text_edit.setHtml(html_text)
            self._text_edit.setReadOnly(True)
            self._is_rendered = True
        finally:
            self._text_edit.blockSignals(False)

        # ── Mirror-sync contract ────────────────────────────────────────────
        # In display mode, set_html() is the canonical write path. The user
        # property's notify signal (markdown_changed) MUST fire here, otherwise
        # any mirror connected via Qt's metaobject system stays stale.
        if self._mode == 'display' and html_text != self._last_markdown:
            self._last_markdown = html_text
            self.markdown_changed.emit(html_text)

        self.html_changed.emit(html_text)

    def get_markdown(self) -> str:
        """Return the canonical value the widget currently exposes.

        In editor mode, this is the user's plain-text Markdown.
        In display mode, this is the most recent HTML pushed via set_html()
        (cached in _last_markdown for mirror-sync reads).

        Returns:
            The current canonical string representation of the widget state.
        """
        if self._is_rendered:
            return str(self._last_markdown)
        return str(self._text_edit.toPlainText())

    def get_html(self) -> str:
        """Retrieve the full HTML document string currently displayed in the widget.

        Returns:
            The raw HTML source rendered by QTextEdit.
        """
        return self._text_edit.toHtml()

    # Designated properties for node-graph synchronization
    raw_markdown = Property(str, fget=get_markdown, fset=set_markdown, notify=markdown_changed, user=True)
    rendered_html = Property(str, fget=get_html, fset=set_html, notify=html_changed)


# ========================================================================
# Auto-Registration with Weave's Mirror Factory
# ========================================================================
from weave.panel.mirror_factories import register_mirror_contract

def _clone_markdown_code_widget(src: MarkdownCodeWidget, binding) -> MarkdownCodeWidget:
    """Factory function to clone a MarkdownCodeWidget for mirror instances.

    Args:
        src: The source widget instance to replicate state from.
        binding: Unused framework binding context (reserved for future expansion).

    Returns:
        A fully synchronized MarkdownCodeWidget mirror instance.
    """
    mode = getattr(src, '_mode', 'editor') 
    
    w = MarkdownCodeWidget(
        safe_mode=src._safe_mode, 
        hard_breaks=src._hard_breaks,
        mode=mode
    )
    
    # CRITICAL FIX: Ensure pure-HTML display nodes copy their HTML 
    # since their `raw_markdown` is functionally bypassed.
    if mode == 'display':
        current_html = src.get_html()
        if current_html:
            w.set_html(current_html)
    else:
        current_md = src.get_markdown()
        if current_md:
            w.set_markdown(current_md)
        
    return w

register_mirror_contract(
    widget_type=MarkdownCodeWidget,
    factory=_clone_markdown_code_widget,
    signal_name="markdown_changed"
)
