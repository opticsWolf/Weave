# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

code_syntax_highlighter — Theme-aware QSyntaxHighlighter for code views.
=======================================================================
Provides a regex-driven ``QSyntaxHighlighter`` that pulls colours from
:mod:`weave.library.code.widgets.code_syntax.styles`, resolves
multi-line constructs, supports diff mode, and auto-rebuilds on theme
changes.
"""
from __future__ import annotations
import re
from dataclasses import dataclass
from typing import Any, Dict, List, Optional, Pattern, Tuple, Union
from PySide6.QtGui import (
    QColor, QFont, QSyntaxHighlighter, QTextCharFormat, QTextDocument,
)

from weave.logger import get_logger
from weave.themes.styles import StyleManager
from weave.library.code.widgets.code_syntax.styles import CODESYNTAX
from weave.library.code.widgets.code_syntax.languages import (
    LanguageDefinition, get_language, PYTHON_LANGUAGE,
)

__all__ = ["CODESYNTAX", "CodeSyntaxHighlighter", "LanguageDefinition", "get_language", "_compile_rules"]

log = get_logger("CodeSyntaxHighlighter")

# ── Block-state encoding ────────────────────────────────────────────────────
_STATE_NONE              = 0
_STATE_TRIPLE_DOUBLE     = 1
_STATE_TRIPLE_SINGLE     = 2
_STATE_BLOCK_COMMENT     = 3
_STATE_TEMPLATE_LITERAL  = 4

# Index-based mapping for triple-string delimiters: triple_string_delims[0]
# maps to _STATE_TRIPLE_DOUBLE, triple_string_delims[1] to _STATE_TRIPLE_SINGLE.
# This decouples the state from the literal delimiter string ('"""', '\'\'\'',
# or anything else a future language might define).
_TRIPLE_STATES: Tuple[int, ...] = (_STATE_TRIPLE_DOUBLE, _STATE_TRIPLE_SINGLE)

@dataclass
class _Rule:
    pattern:    Pattern[str]
    fmt_key:    str
    group:      int = 0

def _compile_rules(lang: LanguageDefinition) -> List[_Rule]:
    flags = 0 if lang.case_sensitive else re.IGNORECASE
    rules: List[_Rule] = []
    if lang.decorator_pattern:
        rules.append(_Rule(re.compile(lang.decorator_pattern, flags), "decorator"))
    if lang.function_def_pattern:
        rules.append(_Rule(re.compile(lang.function_def_pattern, flags), "function", group=1))
    if lang.class_def_pattern:
        rules.append(_Rule(re.compile(lang.class_def_pattern, flags), "class", group=1))
    def _wordset_pattern(words):
        if not words: return None
        joined = "|".join(re.escape(w) for w in sorted(words, key=len, reverse=True))
        return r'\b(?:' + joined + r')\b'
    for fmt_key, table in (("keyword", lang.keywords), ("builtin", lang.builtins), ("type", lang.types), ("constant", lang.constants), ("self", lang.self_keywords)):
        pat = _wordset_pattern(table)
        if pat: rules.append(_Rule(re.compile(pat, flags), fmt_key))
    if lang.function_call_pattern:
        rules.append(_Rule(re.compile(lang.function_call_pattern, flags), "function_call", group=1))
    if lang.number_pattern:
        rules.append(_Rule(re.compile(lang.number_pattern, flags), "number"))
    if lang.operator_pattern:
        rules.append(_Rule(re.compile(lang.operator_pattern, flags), "operator"))
    if lang.punctuation_pattern:
        rules.append(_Rule(re.compile(lang.punctuation_pattern, flags), "punctuation"))
    return rules

class CodeSyntaxHighlighter(QSyntaxHighlighter):
    _FORMAT_KEYS_TO_SCHEMA: Dict[str, str] = {
        "keyword": "keyword_color", "builtin": "builtin_color", "type": "type_color",
        "constant": "constant_color", "self": "self_color", "class": "class_color",
        "function": "function_color", "function_call": "function_call_color",
        "decorator": "decorator_color", "string": "string_color", "docstring": "docstring_color",
        "number": "number_color", "comment": "comment_color", "operator": "operator_color",
        "punctuation": "punctuation_color",
    }

    def __init__(self, document: QTextDocument, language: Optional[Union[LanguageDefinition, str]] = PYTHON_LANGUAGE, diff_mode: bool = False) -> None:
        super().__init__(document)
        self._language: Optional[LanguageDefinition] = self._resolve_language(language)
        self._rules: List[_Rule] = _compile_rules(self._language) if self._language else []
        self._diff_mode: bool = bool(diff_mode)
        self._current_line_bg: Optional[QColor] = None
        self._formats: Dict[str, QTextCharFormat] = {}
        self._diff_added_bg:    Optional[QColor] = None
        self._diff_removed_bg:  Optional[QColor] = None
        self._diff_header_bg:   Optional[QColor] = None
        self._diff_added_fg:    Optional[QColor] = None
        self._diff_removed_fg:  Optional[QColor] = None
        self._diff_header_fg:   Optional[QColor] = None
        self._diff_meta_fmt:    QTextCharFormat = QTextCharFormat()
        self._diff_context_fmt: QTextCharFormat = QTextCharFormat()
        self._rebuild_formats()
        StyleManager.instance().register(self, CODESYNTAX)

    def language(self) -> Optional[LanguageDefinition]: return self._language
    def set_language(self, language: Optional[Union[LanguageDefinition, str]]) -> None:
        self._language = self._resolve_language(language)
        self._rules = _compile_rules(self._language) if self._language else []
        self.rehighlight()
    def diff_mode(self) -> bool: return self._diff_mode
    def set_diff_mode(self, enabled: bool) -> None:
        if bool(enabled) == self._diff_mode: return
        self._diff_mode = bool(enabled)
        self.rehighlight()

    def on_style_changed(self, category, changes: Dict[str, Any]) -> None:
        if category != CODESYNTAX: return
        self._rebuild_formats()
        self.rehighlight()

    def _rebuild_formats(self) -> None:
        sm = StyleManager.instance()
        get = lambda key, default=None: sm.get(CODESYNTAX, key, default)
        keyword_weight   = get("keyword_weight",  QFont.Weight.Bold)
        function_weight  = get("function_weight", QFont.Weight.Bold)
        class_weight     = get("class_weight",    QFont.Weight.Bold)
        comment_italic   = bool(get("comment_italic", True))
        docstring_italic = bool(get("docstring_italic", True))
        formats: Dict[str, QTextCharFormat] = {}
        for fmt_key, schema_key in self._FORMAT_KEYS_TO_SCHEMA.items():
            colour = get(schema_key)
            fmt = QTextCharFormat()
            if isinstance(colour, QColor): fmt.setForeground(colour)
            formats[fmt_key] = fmt
        if isinstance(keyword_weight, QFont.Weight): formats["keyword"].setFontWeight(keyword_weight)
        if isinstance(function_weight, QFont.Weight):
            formats["function"].setFontWeight(function_weight)
            formats["function_call"].setFontWeight(QFont.Weight.Normal)
        if isinstance(class_weight, QFont.Weight): formats["class"].setFontWeight(class_weight)
        formats["comment"].setFontItalic(comment_italic)
        formats["docstring"].setFontItalic(docstring_italic)
        self._formats = formats
        def _qc(key: str) -> Optional[QColor]:
            v = get(key); return v if isinstance(v, QColor) else None
        self._diff_added_bg   = _qc("diff_added_bg")
        self._diff_removed_bg = _qc("diff_removed_bg")
        self._diff_header_bg  = _qc("diff_header_bg")
        self._diff_added_fg   = _qc("diff_added_fg")
        self._diff_removed_fg = _qc("diff_removed_fg")
        self._diff_header_fg  = _qc("diff_header_fg")
        meta_color = _qc("diff_meta_color"); ctx_color  = _qc("diff_context_color")
        self._diff_meta_fmt = QTextCharFormat()
        if meta_color is not None: self._diff_meta_fmt.setForeground(meta_color); self._diff_meta_fmt.setFontWeight(QFont.Weight.Bold)
        self._diff_context_fmt = QTextCharFormat()
        if ctx_color is not None: self._diff_context_fmt.setForeground(ctx_color)

    def highlightBlock(self, text: str) -> None:
        self.setCurrentBlockState(_STATE_NONE)
        self._current_line_bg = None
        if not text: return
        content_offset = 0; diff_handled = False
        if self._diff_mode:
            diff_handled = self._apply_diff_line_format(text)
            if diff_handled is True: return
            content_offset = self._diff_content_offset(text)
        prev_state = self.previousBlockState()
        if prev_state in (_STATE_TRIPLE_DOUBLE, _STATE_TRIPLE_SINGLE, _STATE_BLOCK_COMMENT, _STATE_TEMPLATE_LITERAL):
            consumed = self._consume_multiline(text, content_offset, prev_state)
            content_offset += consumed
            if content_offset >= len(text): return
        self._scan_single_line(text, content_offset)

    def _apply_diff_line_format(self, text: str) -> bool:
        if text.startswith("+++") or text.startswith("---"):
            self.setFormat(0, len(text), self._diff_meta_fmt); return True
        if text.startswith("@@"):
            fmt = QTextCharFormat(self._diff_meta_fmt)
            if self._diff_header_fg is not None: fmt.setForeground(self._diff_header_fg)
            if self._diff_header_bg is not None: fmt.setBackground(self._diff_header_bg)
            self.setFormat(0, len(text), fmt); return True
        first = text[0]
        if first == "+":
            self._current_line_bg = self._diff_added_bg
            if self._current_line_bg is not None:
                bg_fmt = QTextCharFormat(); bg_fmt.setBackground(self._current_line_bg); self.setFormat(0, len(text), bg_fmt)
            if self._diff_added_fg is not None:
                fmt = QTextCharFormat(); fmt.setForeground(self._diff_added_fg)
                if self._current_line_bg is not None: fmt.setBackground(self._current_line_bg)
                fmt.setFontWeight(QFont.Weight.Bold); self.setFormat(0, 1, fmt)
            return False
        if first == "-":
            self._current_line_bg = self._diff_removed_bg
            if self._current_line_bg is not None:
                bg_fmt = QTextCharFormat(); bg_fmt.setBackground(self._current_line_bg); self.setFormat(0, len(text), bg_fmt)
            if self._diff_removed_fg is not None:
                fmt = QTextCharFormat(); fmt.setForeground(self._diff_removed_fg)
                if self._current_line_bg is not None: fmt.setBackground(self._current_line_bg)
                fmt.setFontWeight(QFont.Weight.Bold); self.setFormat(0, 1, fmt)
            return False
        if first == " ":
            self.setFormat(0, len(text), self._diff_context_fmt); return False
        return False

    @staticmethod
    def _diff_content_offset(text: str) -> int:
        if not text: return 0
        first = text[0]
        if first in (" ", "+", "-"): return 1
        return 0

    def _consume_multiline(self, text: str, offset: int, state: int) -> int:
        lang = self._language
        if state in _TRIPLE_STATES:
            # Resume the same triple-string we entered, by index
            if not (lang and lang.triple_string_delims): return 0
            idx = _TRIPLE_STATES.index(state)
            if idx >= len(lang.triple_string_delims): return 0
            delim = lang.triple_string_delims[idx]
            fmt_key = "docstring"; close_state = _STATE_NONE
        elif state == _STATE_BLOCK_COMMENT:
            if not (lang and lang.block_comment_end): return 0
            delim = lang.block_comment_end; fmt_key = "comment"; close_state = _STATE_NONE
        elif state == _STATE_TEMPLATE_LITERAL:
            if not (lang and lang.template_literal_delim): return 0
            delim = lang.template_literal_delim; fmt_key = "string"; close_state = _STATE_NONE
        else: return 0
        end = text.find(delim, offset)
        if end == -1:
            self._apply(offset, len(text) - offset, fmt_key)
            self.setCurrentBlockState(state); return len(text) - offset
        consumed = end - offset + len(delim)
        self._apply(offset, consumed, fmt_key)
        self.setCurrentBlockState(close_state); return consumed

    def _scan_single_line(self, text: str, start: int) -> None:
        lang = self._language
        if lang is None: return
        line_comment_marker = lang.line_comment; block_open = lang.block_comment_start; block_close = lang.block_comment_end
        triple_delims = lang.triple_string_delims; single_delims = lang.string_delims; template_delim = lang.template_literal_delim
        string_spans: List[Tuple[int, int]] = []; comment_start: Optional[int] = None; i = start; n = len(text)
        while i < n:
            ch = text[i]
            triple_matched = False
            for idx, td in enumerate(triple_delims):
                if text.startswith(td, i):
                    end = text.find(td, i + len(td))
                    if end == -1:
                        self._apply(i, n - i, "docstring")
                        # State is selected by index, not by delimiter contents
                        if idx < len(_TRIPLE_STATES):
                            self.setCurrentBlockState(_TRIPLE_STATES[idx])
                        return
                    span_end = end + len(td)
                    self._apply(i, span_end - i, "docstring")
                    string_spans.append((i, span_end))
                    i = span_end
                    triple_matched = True
                    break
            if triple_matched:
                continue
            if block_open and text.startswith(block_open, i):
                end = text.find(block_close, i + len(block_open)) if block_close else -1
                if end == -1: self._apply(i, n - i, "comment"); self.setCurrentBlockState(_STATE_BLOCK_COMMENT); return
                span_end = end + len(block_close); self._apply(i, span_end - i, "comment"); string_spans.append((i, span_end)); i = span_end; continue
            if template_delim and ch == template_delim:
                end = self._find_unescaped(text, template_delim, i + 1)
                if end == -1: self._apply(i, n - i, "string"); self.setCurrentBlockState(_STATE_TEMPLATE_LITERAL); return
                span_end = end + 1; self._apply(i, span_end - i, "string"); string_spans.append((i, span_end)); i = span_end; continue
            if line_comment_marker and text.startswith(line_comment_marker, i):
                comment_start = i; self._apply(i, n - i, "comment"); break
            if ch in single_delims:
                end = self._find_unescaped(text, ch, i + 1)
                if end == -1: self._apply(i, n - i, "string"); i = n; break
                span_end = end + 1; self._apply(i, span_end - i, "string"); string_spans.append((i, span_end)); i = span_end; continue
            i += 1
        scan_end = comment_start if comment_start is not None else n
        for rule in self._rules:
            for m in rule.pattern.finditer(text, start, scan_end):
                ms, me = m.span(rule.group)
                if ms == -1 or ms == me: continue
                if self._intersects_any(ms, me, string_spans): continue
                self._apply(ms, me - ms, rule.fmt_key)

    def _apply(self, start: int, length: int, fmt_key: str) -> None:
        if length <= 0: return
        fmt = self._formats.get(fmt_key)
        if fmt is None: return
        if self._current_line_bg is not None:
            mixed = QTextCharFormat(fmt); mixed.setBackground(self._current_line_bg); self.setFormat(start, length, mixed)
        else: self.setFormat(start, length, fmt)

    @staticmethod
    def _find_unescaped(text: str, ch: str, start: int) -> int:
        i = start; n = len(text)
        while i < n:
            c = text[i]
            if c == "\\" and i + 1 < n: i += 2; continue
            if c == ch: return i
            i += 1
        return -1

    @staticmethod
    def _intersects_any(start: int, end: int, spans: List[Tuple[int, int]]) -> bool:
        for s, e in spans:
            if start < e and end > s: return True
        return False

    @staticmethod
    def _resolve_language(language: Optional[Union[LanguageDefinition, str]]) -> Optional[LanguageDefinition]:
        if language is None: return None
        if isinstance(language, LanguageDefinition): return language
        if isinstance(language, str): return get_language(language)
        log.warning(f"Unknown language argument: {language!r}")
        return None
