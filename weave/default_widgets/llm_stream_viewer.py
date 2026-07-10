# -*- coding: utf-8 -*-
"""
Weave: LLM Output Viewer with Markdown + Syntax Highlighting
Composite widget that renders streaming LLM output as Markdown,
with fenced code blocks highlighted using the active CODESYNTAX theme.

Optimized with a Block-Level Diff & Append architecture to support
massive token streams (50k+ tokens) without O(N^2) layout recalculations.
"""
from __future__ import annotations
import re
import html
from typing import Optional, List, Tuple
from PySide6.QtWidgets import QTextEdit, QWidget
from PySide6.QtCore import QTimer
from PySide6.QtGui import QColor, QPalette, QTextCursor, QTextOption

from weave.themes.stylemanager import StyleManager
from weave.default_widgets.code_syntax.code_syntax_highlighter import (
    CODESYNTAX, CodeSyntaxHighlighter, LanguageDefinition,
    get_language, _compile_rules
)
from weave.default_widgets.markdown_converter import MarkDownConverter
from weave.logger import get_logger

log = get_logger("LLMCodeMarkdownViewer")


class CodeHtmlHighlighter:
    """Converts plain code strings to theme-aware HTML with inline <span> styles.
    Reuses the regex rules and CODESYNTAX theme from CodeSyntaxHighlighter."""
    
    @staticmethod
    def highlight(code: str, lang: Optional[LanguageDefinition]) -> str:
        if not lang or not code.strip():
            return html.escape(code).replace('\n', '<br/>')

        sm = StyleManager.instance()
        def get_color(key: str) -> Optional[str]:
            c = sm.get(CODESYNTAX, key)
            return c.name(QColor.NameFormat.HexRgb) if isinstance(c, QColor) else None

        css_map: dict[str, str] = {}
        for fmt_key, schema_key in CodeSyntaxHighlighter._FORMAT_KEYS_TO_SCHEMA.items():
            col = get_color(schema_key)
            if col:
                css = f"color:{col};"
                if fmt_key in ("keyword", "function", "class"):
                    css += "font-weight:bold;"
                elif fmt_key in ("comment", "docstring"):
                    css += "font-style:italic;"
                css_map[fmt_key] = css

        rules = _compile_rules(lang)
        html_lines: List[str] = []

        for line in code.split('\n'):
            spans: List[Tuple[int, int, str]] = []
            occupied: List[Tuple[int, int]] = []
            
            for rule in rules:
                for m in rule.pattern.finditer(line):
                    ms, me = m.span(rule.group)
                    if ms == me:
                        continue
                    if not any(s < me and e > ms for s, e in occupied):
                        spans.append((ms, me, rule.fmt_key))
                        occupied.append((ms, me))
            
            spans.sort(key=lambda x: x[0])
            
            parts: List[str] = []
            idx = 0
            for s, e, fmt_key in spans:
                if s > idx:
                    parts.append(html.escape(line[idx:s]))
                css = css_map.get(fmt_key, "")
                token = html.escape(line[s:e])
                parts.append(f'<span style="{css}">{token}</span>' if css else token)
                idx = e
            if idx < len(line):
                parts.append(html.escape(line[idx:]))
                
            html_lines.append("".join(parts))
            
        return "<br/>".join(html_lines)


class LLMCodeMarkdownViewer(QTextEdit):
    """Read-only QTextEdit that renders streaming Markdown with highlighted code blocks.
    Optimized for LLM output streams: preserves scroll position, auto-scrolls on new chunks,
    and uses an append-only architecture via QTextCursor for O(1) chunk rendering."""
    
    def __init__(self, parent: Optional[QWidget] = None, debounce_ms: int = 50) -> None:
        super().__init__(parent)
        self.setReadOnly(True)
        self.setLineWrapMode(QTextEdit.LineWrapMode.WidgetWidth)
        self.setWordWrapMode(QTextOption.WrapMode.WordWrap)
        
        self._raw_md: str = ""
        self._converter = MarkDownConverter(safe_mode=True, hard_breaks=False)
        self._code_hl = CodeHtmlHighlighter()
        
        # Virtualization state for append-only diffing
        self._rendered_blocks: List[str] = []
        self._block_positions: List[int] = []
        
        self._render_timer = QTimer(self)
        self._render_timer.setSingleShot(True)
        self._render_timer.timeout.connect(self._render)
        self._debounce_ms = debounce_ms
        
        self._apply_theme()
        StyleManager.instance().register(self, CODESYNTAX)

    # ── Public API ──────────────────────────────────────────────────────
    def append_chunk(self, chunk: str) -> None:
        """Append a streaming token/chunk and schedule a re-render."""
        if not chunk:
            return
        self._raw_md += chunk
        self._render_timer.start(self._debounce_ms)

    def set_content(self, md: str) -> None:
        """Replace entire content and render immediately."""
        self._raw_md = md
        self._render_timer.stop()
        self._render()

    def clear_content(self) -> None:
        self._raw_md = ""
        self._render_timer.stop()
        self._rendered_blocks.clear()
        self._block_positions.clear()
        self.clear()

    def get_markdown(self) -> str:
        return self._raw_md

    def finalize_stream(self) -> None:
        """Call once when the LLM stream finishes.
        Resolves trailing reference links and ensures the final block is committed."""
        self._render_timer.stop()
        self._render()

    # ── Rendering Pipeline ──────────────────────────────────────────────
    def _get_html_blocks(self, raw_md: str) -> List[str]:
        """Parse raw markdown and return distinct, top-level highlighted HTML blocks.
        Note: Accesses converter internals for block-level granularity. This is
        intentional for streaming performance; _process_blocks is stable API."""
        text = self._converter._normalize(raw_md)
        self._converter._references = {}
        lines = self._converter._extract_references(text.splitlines())
        html_blocks = self._converter._process_blocks(lines)
        
        return [self._inject_code_highlighting(b) for b in html_blocks]

    def _render(self) -> None:
        new_blocks = self._get_html_blocks(self._raw_md)
        
        diff_idx = 0
        min_len = min(len(self._rendered_blocks), len(new_blocks))
        while diff_idx < min_len:
            if self._rendered_blocks[diff_idx] != new_blocks[diff_idx]:
                break
            diff_idx += 1
            
        if diff_idx == len(new_blocks) and len(new_blocks) == len(self._rendered_blocks):
            return
            
        scrollbar = self.verticalScrollBar()
        max_val = scrollbar.maximum()
        at_bottom = max_val <= 0 or scrollbar.value() >= max_val - 15

        cursor = QTextCursor(self.document())

        if diff_idx == 0:
            self.clear()
            self._rendered_blocks.clear()
            self._block_positions.clear()
        else:
            pos = self._block_positions[diff_idx - 1]
            cursor.setPosition(pos)
            cursor.movePosition(QTextCursor.MoveOperation.End, QTextCursor.MoveMode.KeepAnchor)
            cursor.removeSelectedText()
            
            self._rendered_blocks = self._rendered_blocks[:diff_idx]
            self._block_positions = self._block_positions[:diff_idx]

        for block in new_blocks[diff_idx:]:
            cursor.movePosition(QTextCursor.MoveOperation.End)
            block_html = block.rstrip('\n')
            if block_html:
                cursor.insertHtml(block_html)
            self._block_positions.append(cursor.position())
            self._rendered_blocks.append(block)

        if at_bottom:
            scrollbar.setValue(scrollbar.maximum())

    def _inject_code_highlighting(self, html_str: str) -> str:
        pattern = re.compile(
            r'<pre>\s*<code(?: class="language-([^"]+)")?>(.*?)</code>\s*</pre>',
            re.DOTALL
        )
        def replacer(m: re.Match) -> str:
            lang_name = (m.group(1) or "").strip().lower()
            code_escaped = m.group(2)
            code_raw = html.unescape(code_escaped)
            lang_def = get_language(lang_name)
            highlighted = self._code_hl.highlight(code_raw, lang_def)
            return f'<pre class="code-block"><code>{highlighted}</code></pre>'
        return pattern.sub(replacer, html_str)

    # ── Theme Integration ───────────────────────────────────────────────
    def _apply_theme(self) -> None:
        sm = StyleManager.instance()
        def to_hex(c: object, fallback: str) -> str:
            return c.name(QColor.NameFormat.HexRgb) if isinstance(c, QColor) else fallback

        bg = sm.get(CODESYNTAX, "bg_color")
        fg = sm.get(CODESYNTAX, "fg_color")
        code_bg = sm.get(CODESYNTAX, "gutter_bg_color")
        link_hex = to_hex(sm.get(CODESYNTAX, "function_call_color"), "#61afef")
        quote_hex = to_hex(sm.get(CODESYNTAX, "comment_color"), "#abb2bf")
        font_family = sm.get(CODESYNTAX, "font_family", "Consolas, monospace")
        font_size = sm.get(CODESYNTAX, "font_size", 10)

        if isinstance(bg, QColor) and isinstance(fg, QColor):
            pal = self.palette()
            pal.setColor(QPalette.ColorRole.Base, bg)
            pal.setColor(QPalette.ColorRole.Text, fg)
            self.setPalette(pal)

        bg_hex = to_hex(bg, "#1e1e1e")
        fg_hex = to_hex(fg, "#d4d4d4")
        code_bg_hex = to_hex(code_bg, "#252526")

        css = f"""
        body {{ background-color: {bg_hex}; color: {fg_hex}; font-family: {font_family}; font-size: {font_size}pt; margin: 10px; line-height: 1.6; }}
        p, h1, h2, h3, h4, h5, h6, ul, ol {{ margin-top: 6px; margin-bottom: 10px; }}
        pre.code-block {{ background-color: {code_bg_hex}; border: 1px solid {code_bg_hex}; border-radius: 4px; padding: 10px; margin: 10px 0; white-space: pre; }}
        code {{ font-family: {font_family}; background-color: {code_bg_hex}; padding: 2px 5px; border-radius: 3px; }}
        pre code {{ background-color: transparent; padding: 0; }}
        a {{ color: {link_hex}; text-decoration: none; }}
        a:hover {{ text-decoration: underline; }}
        blockquote {{ border-left: 3px solid {quote_hex}; margin: 10px 0; padding-left: 10px; color: {quote_hex}; }}
        """
        self.document().setDefaultStyleSheet(css)

    def on_style_changed(self, category, changes) -> None:
        if category == CODESYNTAX:
            self._apply_theme()
            self._rendered_blocks.clear()
            self._block_positions.clear()
            self._render()

    def cleanup(self) -> None:
        try:
            StyleManager.instance().unregister(self)
        except Exception:
            pass