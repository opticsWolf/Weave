# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

code_syntax_highlighter — Theme-aware QSyntaxHighlighter for code views
=======================================================================

Provides a regex-driven ``QSyntaxHighlighter`` that

* pulls every colour and font flag from
  :class:`weave.stylemanager.StyleManager` under the runtime-registered
  ``CODESYNTAX`` namespace (see :data:`CODESYNTAX` below),
* resolves multi-line constructs (Python triple-quoted strings,
  C-style ``/* … */`` comments) via ``previousBlockState`` /
  ``setCurrentBlockState``,
* understands a *diff mode* in which line backgrounds are tinted by the
  unified-diff prefix character (``+``, ``-``, ``@``, ``+++``, ``---``)
  *while still applying syntax highlighting on the line content*, and
* re-builds its formats and re-highlights the document automatically
  whenever the active Weave theme changes.

The display widget (``CodeViewer``) lives in ``code_viewer.py`` and uses
this class internally; you can also attach a ``CodeSyntaxHighlighter``
to any ``QTextDocument`` (e.g. inside a ``QTextEdit``).

Quick start
-----------
::

    from weave.widgets.code_syntax_highlighter import (
        CodeSyntaxHighlighter, PYTHON_LANGUAGE,
    )

    editor = QPlainTextEdit()
    hl = CodeSyntaxHighlighter(editor.document(), language=PYTHON_LANGUAGE)
    # … later, switch language or toggle diff:
    hl.set_language("javascript")
    hl.set_diff_mode(True)

Adding a language
-----------------
Build a :class:`LanguageDefinition` and call :func:`register_language`::

    register_language(LanguageDefinition(
        name="rust",
        keywords=frozenset({"fn", "let", "mut", "match", "impl", "trait", ...}),
        line_comment="//",
        block_comment_start="/*", block_comment_end="*/",
        string_delims=('"',),
        ...
    ))
"""

from __future__ import annotations

import re
from dataclasses import dataclass, field
from typing import Any, Dict, FrozenSet, List, Optional, Pattern, Tuple, Union

from PySide6.QtCore import Qt
from PySide6.QtGui import (
    QColor, QFont, QSyntaxHighlighter, QTextCharFormat, QTextDocument,
)

# StyleManager comes from the existing weave shim; the runtime category
# token (a CustomStyleCategory) is created below via register_style_category().
from weave.stylemanager import StyleManager
from weave.themes.style_registry import register_style_category

from weave.logger import get_logger
log = get_logger("CodeSyntaxHighlighter")


# ─────────────────────────────────────────────────────────────────────────────
# CODESYNTAX style schema, defaults, and per-theme overrides
# ─────────────────────────────────────────────────────────────────────────────
# Owned by this module rather than bolted onto StyleCategory in core_theme.
# Registering at module-import time means: by the time anyone instantiates a
# CodeSyntaxHighlighter or CodeViewer, the StyleManager already knows about
# the CODESYNTAX namespace.

@dataclass
class CodeSyntaxStyleSchema:
    """Code-viewer surface, syntax-token and diff colours.

    All colour fields are list-based ([r, g, b, a]); the StyleManager
    converts them to QColor on read. Booleans and integers are stored
    raw. Font weight uses the Union[str, int, QFont.Weight] pattern so
    theme files can write 'bold' or 700 indistinguishably.
    """
    # ── Surface ───────────────────────────────────────────────────────────
    bg_color:                Optional[List[int]] = None
    fg_color:                Optional[List[int]] = None
    selection_bg_color:      Optional[List[int]] = None
    selection_fg_color:      Optional[List[int]] = None
    current_line_color:      Optional[List[int]] = None
    gutter_bg_color:         Optional[List[int]] = None
    gutter_fg_color:         Optional[List[int]] = None
    gutter_active_fg_color:  Optional[List[int]] = None
    gutter_separator_color:  Optional[List[int]] = None
    caret_color:             Optional[List[int]] = None
    match_bracket_bg_color:  Optional[List[int]] = None

    # ── Font / layout ────────────────────────────────────────────────────
    font_family: str = "Consolas, JetBrains Mono, Cascadia Code, Menlo, Monaco, Courier New, monospace"
    font_size:   int = 10
    tab_width:   int = 4
    show_line_numbers: bool = True
    show_current_line: bool = True

    # ── Token colours ────────────────────────────────────────────────────
    keyword_color:        Optional[List[int]] = None
    builtin_color:        Optional[List[int]] = None
    type_color:           Optional[List[int]] = None
    constant_color:       Optional[List[int]] = None   # True / False / None / null
    self_color:           Optional[List[int]] = None   # self / cls / this
    class_color:          Optional[List[int]] = None
    function_color:       Optional[List[int]] = None   # function / method definition
    function_call_color:  Optional[List[int]] = None   # call sites
    decorator_color:      Optional[List[int]] = None
    string_color:         Optional[List[int]] = None
    docstring_color:      Optional[List[int]] = None
    number_color:         Optional[List[int]] = None
    comment_color:        Optional[List[int]] = None
    operator_color:       Optional[List[int]] = None
    punctuation_color:    Optional[List[int]] = None

    # ── Token styling flags ──────────────────────────────────────────────
    keyword_weight:    Union[str, int, QFont.Weight] = "bold"
    function_weight:   Union[str, int, QFont.Weight] = "bold"
    class_weight:      Union[str, int, QFont.Weight] = "bold"
    comment_italic:    bool = True
    docstring_italic:  bool = True

    # ── Diff colours ─────────────────────────────────────────────────────
    diff_added_bg:      Optional[List[int]] = None
    diff_added_fg:      Optional[List[int]] = None
    diff_removed_bg:    Optional[List[int]] = None
    diff_removed_fg:    Optional[List[int]] = None
    diff_header_bg:     Optional[List[int]] = None    # @@ -1,3 +1,3 @@
    diff_header_fg:     Optional[List[int]] = None
    diff_meta_color:    Optional[List[int]] = None    # +++ / ---
    diff_context_color: Optional[List[int]] = None    # unchanged lines


# Universal defaults — used whenever a theme doesn't override CODESYNTAX.
# Modelled after One-Dark / Monokai. Themes that omit this category fall
# back to these values automatically.
_CODESYNTAX_DARK_DEFAULTS: Dict[str, Any] = {
    # Surface
    "bg_color":                [22, 25, 30,  255],
    "fg_color":                [220, 222, 230, 255],
    "selection_bg_color":      [60, 90, 140, 140],
    "selection_fg_color":      [240, 244, 252, 255],
    "current_line_color":      [255, 255, 255, 14],
    "gutter_bg_color":         [18, 21, 26, 255],
    "gutter_fg_color":         [90, 96, 110, 255],
    "gutter_active_fg_color":  [200, 210, 230, 255],
    "gutter_separator_color":  [40, 44, 52, 255],
    "caret_color":             [220, 222, 230, 255],
    "match_bracket_bg_color":  [80, 110, 160, 90],

    # Tokens
    "keyword_color":       [197, 134, 192, 255],
    "builtin_color":       [86, 182, 194,  255],
    "type_color":          [86, 182, 194,  255],
    "constant_color":      [209, 154, 102, 255],
    "self_color":          [224, 108, 117, 255],
    "class_color":         [229, 192, 123, 255],
    "function_color":      [97, 175, 239,  255],
    "function_call_color": [97, 175, 239,  255],
    "decorator_color":     [229, 192, 123, 255],
    "string_color":        [152, 195, 121, 255],
    "docstring_color":     [126, 170, 100, 255],
    "number_color":        [209, 154, 102, 255],
    "comment_color":       [110, 119, 134, 255],
    "operator_color":      [171, 178, 191, 255],
    "punctuation_color":   [171, 178, 191, 255],

    # Diff
    "diff_added_bg":      [40, 80, 50, 110],
    "diff_added_fg":      [180, 230, 180, 255],
    "diff_removed_bg":    [120, 50, 50, 110],
    "diff_removed_fg":    [240, 180, 180, 255],
    "diff_header_bg":     [50, 70, 100, 130],
    "diff_header_fg":     [160, 200, 240, 255],
    "diff_meta_color":    [150, 160, 180, 255],
    "diff_context_color": [150, 155, 165, 255],
}

# Per-theme overrides. Themes that aren't listed here use the universal
# defaults above. The "midnight" entry is a saturated dark variant.
_CODESYNTAX_THEME_OVERRIDES: Dict[str, Dict[str, Any]] = {
    "light": {
        "bg_color":                [253, 253, 253, 255],
        "fg_color":                [40, 42, 54, 255],
        "selection_bg_color":      [180, 215, 250, 200],
        "selection_fg_color":      [20, 22, 30, 255],
        "current_line_color":      [0, 0, 0, 14],
        "gutter_bg_color":         [244, 246, 248, 255],
        "keyword_color":       [120, 30, 180, 255],
        "builtin_color":       [0, 110, 130, 255],
        "function_color":      [40, 80, 180, 255],
        "string_color":        [10, 130, 30, 255],
        "comment_color":       [130, 135, 145, 255],
    },
    "midnight": {
        "bg_color":           [12, 14, 22,  255],
        "gutter_bg_color":    [10, 12, 18,  255],
        "keyword_color":      [200, 130, 220, 255],
        "function_color":     [110, 190, 255, 255],
        "string_color":       [160, 220, 130, 255],
    },
    "warm": {
        # ── Surface ──────────────────────────────────────────────────────
        "bg_color":                [38, 34, 30, 255],    # Deep Espresso
        "fg_color":                [230, 220, 200, 255],   # Soft Parchment
        "selection_bg_color":      [95, 65, 50, 160],    # Dusty Clay
        "selection_fg_color":      [255, 245, 230, 255],
        "current_line_color":      [255, 255, 255, 12],
        "gutter_bg_color":         [32, 28, 25, 255],
        "gutter_fg_color":         [115, 105, 95, 255],
        "gutter_active_fg_color":  [240, 180, 100, 255],
        "gutter_separator_color":  [55, 50, 45, 255],
        "caret_color":             [255, 210, 100, 255],
        "match_bracket_bg_color":  [180, 120, 80, 90],

        # ── Tokens ───────────────────────────────────────────────────────
        "keyword_color":       [240, 140, 70, 255],    # Burnt Orange
        "builtin_color":       [210, 170, 100, 255],   # Muted Gold
        "type_color":          [180, 160, 120, 255],
        "constant_color":      [215, 130, 100, 255],   # Terracotta
        "self_color":          [220, 110, 90, 255],    # Rust
        "class_color":         [235, 190, 100, 255],   # Honey
        "function_color":      [230, 180, 90, 255],    # Amber
        "function_call_color": [245, 200, 120, 255],
        "decorator_color":     [200, 160, 100, 255],
        "string_color":        [160, 175, 100, 255],   # Sage/Moss
        "docstring_color":     [135, 150, 90, 255],
        "number_color":        [210, 130, 150, 255],   # Dusty Rose
        "comment_color":       [125, 115, 105, 255],   # Smoke
        "operator_color":      [185, 175, 160, 255],
        "punctuation_color":   [165, 155, 140, 255],
    }
}


# Register the category at module-import time. The returned token behaves
# like a StyleCategory enum member in every StyleManager API; subscribers
# use it for register/get/update calls.
CODESYNTAX = register_style_category(
    name="CODESYNTAX",
    schema_cls=CodeSyntaxStyleSchema,
    defaults=_CODESYNTAX_DARK_DEFAULTS,
    theme_overrides=_CODESYNTAX_THEME_OVERRIDES,
)


# ─────────────────────────────────────────────────────────────────────────────
# Block-state encoding for multi-line constructs
# ─────────────────────────────────────────────────────────────────────────────
# QSyntaxHighlighter exposes a single int per block. We pack the active
# multi-line construct id into it. 0 (or -1, the Qt default) means "no
# multi-line state carrying over from this block to the next".

_STATE_NONE              = 0
_STATE_TRIPLE_DOUBLE     = 1   # inside """ … """  (Python)
_STATE_TRIPLE_SINGLE     = 2   # inside ''' … '''  (Python)
_STATE_BLOCK_COMMENT     = 3   # inside /* … */    (C-like, JS, etc.)
_STATE_TEMPLATE_LITERAL  = 4   # inside ` … `      (JavaScript backtick string)


# ─────────────────────────────────────────────────────────────────────────────
# LanguageDefinition
# ─────────────────────────────────────────────────────────────────────────────

@dataclass(frozen=True)
class LanguageDefinition:
    """Declarative description of a language for the highlighter.

    Patterns are *strings*, not compiled regexes. The highlighter compiles
    them once when the language is first applied. Use ``frozenset`` for
    keyword tables so the dataclass stays hashable and shareable.

    Attributes
    ----------
    name
        Lowercase identifier used by :func:`register_language` and
        :meth:`CodeSyntaxHighlighter.set_language`.
    keywords, builtins, types, constants, self_keywords
        Whole-word token tables. The highlighter generates
        ``\\b(word1|word2|…)\\b`` patterns from these on demand.
    line_comment
        Single-line comment lead-in (``"#"``, ``"//"``, ``"--"``); the
        whole tail of the line is coloured as a comment. ``None`` to
        disable single-line comments.
    block_comment_start, block_comment_end
        Optional multi-line comment delimiters (``"/*" / "*/"``). When
        set, multi-line spans are tracked via block state.
    string_delims
        Tuple of single-character string delimiters (``'"'`` and ``"'"``
        for most languages). Strings handle ``\\`` escapes and never
        cross line boundaries.
    triple_string_delims
        Tuple of triple-character delimiters that *do* span lines
        (``('\"\"\"', \"'''\")`` for Python). Tracked via block state.
    template_literal_delim
        Optional single-character delimiter for backtick-style strings
        that span lines (``"`"`` for JavaScript). Tracked via block
        state.
    number_pattern, decorator_pattern, function_call_pattern,
    function_def_pattern, class_def_pattern, operator_pattern
        Regex strings used directly. ``None`` skips that token class.
    case_sensitive
        ``True`` for almost everything; set ``False`` for SQL, Fortran, …
    """
    name: str
    keywords:       FrozenSet[str] = field(default_factory=frozenset)
    builtins:       FrozenSet[str] = field(default_factory=frozenset)
    types:          FrozenSet[str] = field(default_factory=frozenset)
    constants:      FrozenSet[str] = field(default_factory=frozenset)
    self_keywords:  FrozenSet[str] = field(default_factory=frozenset)

    line_comment:        Optional[str] = None
    block_comment_start: Optional[str] = None
    block_comment_end:   Optional[str] = None

    string_delims:          Tuple[str, ...] = ('"', "'")
    triple_string_delims:   Tuple[str, ...] = ()
    template_literal_delim: Optional[str]   = None

    number_pattern:        Optional[str] = r'\b(?:0[xX][0-9a-fA-F_]+|0[oO][0-7_]+|0[bB][01_]+|\d[\d_]*\.?\d*(?:[eE][+-]?\d+)?)\b'
    decorator_pattern:     Optional[str] = None
    function_call_pattern: Optional[str] = r'\b([A-Za-z_]\w*)\s*(?=\()'
    function_def_pattern:  Optional[str] = None
    class_def_pattern:     Optional[str] = None
    operator_pattern:      Optional[str] = r'[+\-*/%=<>!&|^~?:]+'
    punctuation_pattern:   Optional[str] = r'[\{\}\(\)\[\];,\.]'

    case_sensitive: bool = True


# ─────────────────────────────────────────────────────────────────────────────
# Built-in language definitions
# ─────────────────────────────────────────────────────────────────────────────

PYTHON_LANGUAGE = LanguageDefinition(
    name="python",
    keywords=frozenset({
        "and", "as", "assert", "async", "await", "break", "case", "class",
        "continue", "def", "del", "elif", "else", "except", "finally", "for",
        "from", "global", "if", "import", "in", "is", "lambda", "match",
        "nonlocal", "not", "or", "pass", "raise", "return", "try", "while",
        "with", "yield",
    }),
    builtins=frozenset({
        "abs", "all", "any", "ascii", "bin", "breakpoint", "callable", "chr",
        "classmethod", "compile", "delattr", "dir", "divmod", "enumerate",
        "eval", "exec", "filter", "format", "getattr", "globals", "hasattr",
        "hash", "help", "hex", "id", "input", "isinstance", "issubclass",
        "iter", "len", "locals", "map", "max", "memoryview", "min", "next",
        "oct", "open", "ord", "pow", "print", "property", "range", "repr",
        "reversed", "round", "setattr", "slice", "sorted", "staticmethod",
        "sum", "super", "vars", "zip", "__import__",
    }),
    types=frozenset({
        "bool", "bytearray", "bytes", "complex", "dict", "float",
        "frozenset", "int", "list", "object", "set", "str", "tuple", "type",
    }),
    constants=frozenset({"True", "False", "None", "Ellipsis", "NotImplemented"}),
    self_keywords=frozenset({"self", "cls"}),
    line_comment="#",
    string_delims=('"', "'"),
    triple_string_delims=('"""', "'''"),
    decorator_pattern=r'@\s*[A-Za-z_][A-Za-z0-9_.]*',
    function_def_pattern=r'\b(?:def|async\s+def)\s+([A-Za-z_]\w*)',
    class_def_pattern=r'\bclass\s+([A-Za-z_]\w*)',
)


JAVASCRIPT_LANGUAGE = LanguageDefinition(
    name="javascript",
    keywords=frozenset({
        "async", "await", "break", "case", "catch", "class", "const",
        "continue", "debugger", "default", "delete", "do", "else", "export",
        "extends", "finally", "for", "from", "function", "get", "if",
        "import", "in", "instanceof", "let", "new", "of", "return", "set",
        "static", "super", "switch", "throw", "try", "typeof", "var", "void",
        "while", "with", "yield",
    }),
    builtins=frozenset({
        "console", "document", "window", "global", "process", "require",
        "module", "exports", "Promise", "Array", "Object", "String", "Number",
        "Boolean", "JSON", "Math", "Date", "RegExp", "Error", "Map", "Set",
        "Symbol", "Proxy", "Reflect", "parseInt", "parseFloat", "isNaN",
        "isFinite",
    }),
    constants=frozenset({"true", "false", "null", "undefined", "NaN", "Infinity"}),
    self_keywords=frozenset({"this"}),
    line_comment="//",
    block_comment_start="/*", block_comment_end="*/",
    string_delims=('"', "'"),
    template_literal_delim="`",
    function_def_pattern=r'\bfunction\s+([A-Za-z_$][\w$]*)',
    class_def_pattern=r'\bclass\s+([A-Za-z_$][\w$]*)',
)


JSON_LANGUAGE = LanguageDefinition(
    name="json",
    keywords=frozenset(),
    constants=frozenset({"true", "false", "null"}),
    line_comment=None,
    string_delims=('"',),
    function_call_pattern=None,   # JSON has none
    operator_pattern=None,
)


BASH_LANGUAGE = LanguageDefinition(
    name="bash",
    keywords=frozenset({
        "if", "then", "else", "elif", "fi", "case", "esac", "for", "select",
        "while", "until", "do", "done", "in", "function", "time", "coproc",
        "return", "exit", "break", "continue", "local", "export", "readonly",
        "declare", "typeset", "unset", "set", "shift", "trap",
    }),
    builtins=frozenset({
        "echo", "printf", "read", "cd", "pwd", "test", "true", "false",
        "source", "alias", "command", "type", "which", "eval", "exec",
        "kill", "wait", "jobs", "bg", "fg",
    }),
    line_comment="#",
    string_delims=('"', "'"),
    decorator_pattern=None,
    function_def_pattern=r'\b(?:function\s+)?([A-Za-z_][\w]*)\s*\(\s*\)',
    class_def_pattern=None,
    operator_pattern=r'[+\-*/%=<>!&|]+|\$\{?[A-Za-z_]\w*\}?',
)


C_LIKE_LANGUAGE = LanguageDefinition(
    name="c",
    keywords=frozenset({
        "auto", "break", "case", "const", "continue", "default", "do", "else",
        "enum", "extern", "for", "goto", "if", "inline", "register", "restrict",
        "return", "sizeof", "static", "struct", "switch", "typedef", "union",
        "volatile", "while", "_Alignas", "_Alignof", "_Atomic", "_Bool",
        "_Complex", "_Generic", "_Imaginary", "_Noreturn", "_Static_assert",
        "_Thread_local",
        # C++ extras (kept here for the generic "c-like" definition)
        "class", "namespace", "template", "typename", "public", "private",
        "protected", "virtual", "override", "final", "new", "delete", "this",
        "try", "catch", "throw", "nullptr", "constexpr", "consteval",
        "noexcept", "using", "friend", "operator", "explicit",
    }),
    types=frozenset({
        "char", "double", "float", "int", "long", "short", "signed",
        "unsigned", "void", "size_t", "ptrdiff_t", "int8_t", "int16_t",
        "int32_t", "int64_t", "uint8_t", "uint16_t", "uint32_t", "uint64_t",
        "bool", "wchar_t",
    }),
    constants=frozenset({"true", "false", "NULL"}),
    self_keywords=frozenset({"this"}),
    line_comment="//",
    block_comment_start="/*", block_comment_end="*/",
    string_delims=('"', "'"),
    decorator_pattern=None,
    function_def_pattern=None,   # C function defs need a real parser; skip
    class_def_pattern=r'\b(?:class|struct)\s+([A-Za-z_]\w*)',
)


# ─────────────────────────────────────────────────────────────────────────────
# Language registry
# ─────────────────────────────────────────────────────────────────────────────

_LANGUAGES: Dict[str, LanguageDefinition] = {
    "python":     PYTHON_LANGUAGE,
    "py":         PYTHON_LANGUAGE,
    "javascript": JAVASCRIPT_LANGUAGE,
    "js":         JAVASCRIPT_LANGUAGE,
    "ts":         JAVASCRIPT_LANGUAGE,    # TS is highlighted as JS for now
    "typescript": JAVASCRIPT_LANGUAGE,
    "json":       JSON_LANGUAGE,
    "bash":       BASH_LANGUAGE,
    "sh":         BASH_LANGUAGE,
    "shell":      BASH_LANGUAGE,
    "c":          C_LIKE_LANGUAGE,
    "cpp":        C_LIKE_LANGUAGE,
    "c++":        C_LIKE_LANGUAGE,
    "java":       C_LIKE_LANGUAGE,
}


def register_language(lang: LanguageDefinition, *aliases: str) -> None:
    """Register *lang* under its primary name and any optional *aliases*."""
    _LANGUAGES[lang.name.lower()] = lang
    for alias in aliases:
        _LANGUAGES[alias.lower()] = lang


def get_language(name: str) -> Optional[LanguageDefinition]:
    """Look up a registered language by name (case-insensitive)."""
    return _LANGUAGES.get(name.lower()) if name else None


def detect_language_from_filename(filename: str) -> Optional[LanguageDefinition]:
    """Guess a language from a file extension. Returns ``None`` on miss."""
    if not filename:
        return None
    lower = filename.lower()
    _EXT_MAP = {
        ".py":   "python",   ".pyw": "python",  ".pyi": "python",
        ".js":   "javascript", ".jsx": "javascript", ".mjs": "javascript",
        ".ts":   "typescript", ".tsx": "typescript",
        ".json": "json",
        ".sh":   "bash",     ".bash": "bash",
        ".c":    "c",        ".h":   "c",
        ".cpp":  "cpp",      ".hpp": "cpp",     ".cc": "cpp",  ".hh": "cpp",
        ".java": "java",
    }
    for ext, key in _EXT_MAP.items():
        if lower.endswith(ext):
            return _LANGUAGES.get(key)
    return None


# ─────────────────────────────────────────────────────────────────────────────
# Internal: compiled rule list
# ─────────────────────────────────────────────────────────────────────────────

@dataclass
class _Rule:
    """A compiled regex paired with the format key it should colour."""
    pattern:    Pattern[str]
    fmt_key:    str
    group:      int = 0           # which capture group to colour (0 = whole match)


def _compile_rules(lang: LanguageDefinition) -> List[_Rule]:
    """Build the ordered rule list applied within a single line.

    Rule order matters: comments win over everything to their right;
    decorators precede general identifiers; keywords precede builtins;
    operators come last so they don't gobble characters belonging to
    other tokens.
    """
    flags = 0 if lang.case_sensitive else re.IGNORECASE
    rules: List[_Rule] = []

    # Decorators (e.g. Python @staticmethod)
    if lang.decorator_pattern:
        rules.append(_Rule(re.compile(lang.decorator_pattern, flags), "decorator"))

    # `def name` and `class name` highlight the *name* (group 1)
    if lang.function_def_pattern:
        rules.append(_Rule(re.compile(lang.function_def_pattern, flags),
                           "function", group=1))
    if lang.class_def_pattern:
        rules.append(_Rule(re.compile(lang.class_def_pattern, flags),
                           "class", group=1))

    # Whole-word keyword tables
    def _wordset_pattern(words: FrozenSet[str]) -> Optional[str]:
        if not words:
            return None
        # Sort by length desc so longer matches win (important when one
        # keyword is a prefix of another).
        joined = "|".join(re.escape(w) for w in sorted(words, key=len, reverse=True))
        return r'\b(?:' + joined + r')\b'

    for fmt_key, table in (
        ("keyword",    lang.keywords),
        ("builtin",    lang.builtins),
        ("type",       lang.types),
        ("constant",   lang.constants),
        ("self",       lang.self_keywords),
    ):
        pat = _wordset_pattern(table)
        if pat:
            rules.append(_Rule(re.compile(pat, flags), fmt_key))

    # Function call sites — `name(` → highlight `name`
    if lang.function_call_pattern:
        rules.append(_Rule(re.compile(lang.function_call_pattern, flags),
                           "function_call", group=1))

    # Numbers
    if lang.number_pattern:
        rules.append(_Rule(re.compile(lang.number_pattern, flags), "number"))

    # Operators / punctuation last
    if lang.operator_pattern:
        rules.append(_Rule(re.compile(lang.operator_pattern, flags), "operator"))
    if lang.punctuation_pattern:
        rules.append(_Rule(re.compile(lang.punctuation_pattern, flags), "punctuation"))

    return rules


# ─────────────────────────────────────────────────────────────────────────────
# CodeSyntaxHighlighter
# ─────────────────────────────────────────────────────────────────────────────

class CodeSyntaxHighlighter(QSyntaxHighlighter):
    """Theme-aware ``QSyntaxHighlighter``.

    Subscribes to ``StyleManager`` for the ``CODESYNTAX`` category and
    rebuilds its formats in-place when colours change. The ``CodeViewer``
    widget owns one of these via composition; a bare ``QPlainTextEdit``
    or ``QTextEdit`` document also works.

    Parameters
    ----------
    document
        The ``QTextDocument`` to highlight (typically
        ``editor.document()``). Required.
    language
        A :class:`LanguageDefinition` instance, a registered language
        name, or ``None`` to start with no syntax highlighting (still
        useful for diff mode).
    diff_mode
        When ``True``, treat each line as part of a unified diff and
        tint its background according to the prefix character.
    """

    # Mapping from (language) format key → schema field name in CODESYNTAX.
    # Extending the highlighter with a new token class is a matter of
    # adding an entry here and a matching schema field.
    _FORMAT_KEYS_TO_SCHEMA: Dict[str, str] = {
        "keyword":        "keyword_color",
        "builtin":        "builtin_color",
        "type":           "type_color",
        "constant":       "constant_color",
        "self":           "self_color",
        "class":          "class_color",
        "function":       "function_color",
        "function_call":  "function_call_color",
        "decorator":      "decorator_color",
        "string":         "string_color",
        "docstring":      "docstring_color",
        "number":         "number_color",
        "comment":        "comment_color",
        "operator":       "operator_color",
        "punctuation":    "punctuation_color",
    }

    def __init__(
        self,
        document: QTextDocument,
        language: Optional[Union[LanguageDefinition, str]] = PYTHON_LANGUAGE,
        diff_mode: bool = False,
    ) -> None:
        super().__init__(document)

        # Resolve the language argument
        self._language: Optional[LanguageDefinition] = self._resolve_language(language)
        self._rules: List[_Rule] = _compile_rules(self._language) if self._language else []

        self._diff_mode: bool = bool(diff_mode)

        # Per-block runtime state (set in highlightBlock, used by helpers)
        self._current_line_bg: Optional[QColor] = None

        # Format cache: rebuilt from StyleManager whenever theme changes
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

        # Subscribe to theme changes; the StyleManager holds a weakref so
        # we don't have to manage a hard reference here.
        StyleManager.instance().register(self, CODESYNTAX)

    # ─────────────────────────────────────────────────────────────────
    # Public API
    # ─────────────────────────────────────────────────────────────────

    def language(self) -> Optional[LanguageDefinition]:
        """Return the active :class:`LanguageDefinition` (or ``None``)."""
        return self._language

    def set_language(self, language: Optional[Union[LanguageDefinition, str]]) -> None:
        """Switch to *language* and re-highlight the whole document."""
        self._language = self._resolve_language(language)
        self._rules = _compile_rules(self._language) if self._language else []
        self.rehighlight()

    def diff_mode(self) -> bool:
        return self._diff_mode

    def set_diff_mode(self, enabled: bool) -> None:
        """Toggle diff-mode background tinting and re-highlight."""
        if bool(enabled) == self._diff_mode:
            return
        self._diff_mode = bool(enabled)
        self.rehighlight()

    # ─────────────────────────────────────────────────────────────────
    # StyleManager callback
    # ─────────────────────────────────────────────────────────────────

    def on_style_changed(
        self, category, changes: Dict[str, Any]
    ) -> None:
        """``StyleManager`` notification — rebuild formats and re-highlight."""
        if category != CODESYNTAX:
            return
        self._rebuild_formats()
        self.rehighlight()

    # ─────────────────────────────────────────────────────────────────
    # Format construction
    # ─────────────────────────────────────────────────────────────────

    def _rebuild_formats(self) -> None:
        """Recompute every ``QTextCharFormat`` from current theme values."""
        sm = StyleManager.instance()
        get = lambda key, default=None: sm.get(CODESYNTAX, key, default)

        # Token foregrounds + style flags
        keyword_weight   = get("keyword_weight",  QFont.Weight.Bold)
        function_weight  = get("function_weight", QFont.Weight.Bold)
        class_weight     = get("class_weight",    QFont.Weight.Bold)
        comment_italic   = bool(get("comment_italic", True))
        docstring_italic = bool(get("docstring_italic", True))

        formats: Dict[str, QTextCharFormat] = {}

        for fmt_key, schema_key in self._FORMAT_KEYS_TO_SCHEMA.items():
            colour = get(schema_key)
            fmt = QTextCharFormat()
            if isinstance(colour, QColor):
                fmt.setForeground(colour)
            formats[fmt_key] = fmt

        # Style flags
        if isinstance(keyword_weight, QFont.Weight):
            formats["keyword"].setFontWeight(keyword_weight)
        if isinstance(function_weight, QFont.Weight):
            formats["function"].setFontWeight(function_weight)
            formats["function_call"].setFontWeight(QFont.Weight.Normal)  # calls stay regular
        if isinstance(class_weight, QFont.Weight):
            formats["class"].setFontWeight(class_weight)

        formats["comment"].setFontItalic(comment_italic)
        formats["docstring"].setFontItalic(docstring_italic)

        self._formats = formats

        # Diff palette (cached separately because it's used by highlightBlock
        # for line backgrounds, not via _apply)
        def _qc(key: str) -> Optional[QColor]:
            v = get(key)
            return v if isinstance(v, QColor) else None

        self._diff_added_bg   = _qc("diff_added_bg")
        self._diff_removed_bg = _qc("diff_removed_bg")
        self._diff_header_bg  = _qc("diff_header_bg")
        self._diff_added_fg   = _qc("diff_added_fg")
        self._diff_removed_fg = _qc("diff_removed_fg")
        self._diff_header_fg  = _qc("diff_header_fg")

        meta_color = _qc("diff_meta_color")
        ctx_color  = _qc("diff_context_color")

        self._diff_meta_fmt = QTextCharFormat()
        if meta_color is not None:
            self._diff_meta_fmt.setForeground(meta_color)
            self._diff_meta_fmt.setFontWeight(QFont.Weight.Bold)

        self._diff_context_fmt = QTextCharFormat()
        if ctx_color is not None:
            self._diff_context_fmt.setForeground(ctx_color)

    # ─────────────────────────────────────────────────────────────────
    # highlightBlock — the Qt entry point
    # ─────────────────────────────────────────────────────────────────

    def highlightBlock(self, text: str) -> None:    # noqa: N802 (Qt naming)
        # Clear carry-over state — we'll opt back in below if needed.
        self.setCurrentBlockState(_STATE_NONE)
        self._current_line_bg = None

        if not text:
            return

        # ── Diff-mode line classification ────────────────────────────
        # We strip "diff prefixes" off the language pass so that the
        # body of a +/- line is still syntax-highlighted normally. The
        # background tint is baked into every format applied below via
        # _apply().
        content_offset = 0
        diff_handled = False

        if self._diff_mode:
            diff_handled = self._apply_diff_line_format(text)
            if diff_handled is True:
                # Whole line was painted by the diff handler (header /
                # meta / hunk-marker). No language pass on top.
                return
            # diff_handled is False but we may still have shifted
            # content_offset by 1 for context / +/- lines.
            content_offset = self._diff_content_offset(text)

        # ── Multi-line carry-over (triple strings, block comments) ───
        prev_state = self.previousBlockState()
        if prev_state in (_STATE_TRIPLE_DOUBLE,
                          _STATE_TRIPLE_SINGLE,
                          _STATE_BLOCK_COMMENT,
                          _STATE_TEMPLATE_LITERAL):
            consumed = self._consume_multiline(text, content_offset, prev_state)
            content_offset += consumed
            if content_offset >= len(text):
                return

        # ── Single-line scan ─────────────────────────────────────────
        self._scan_single_line(text, content_offset)

    # ─────────────────────────────────────────────────────────────────
    # Diff-mode helpers
    # ─────────────────────────────────────────────────────────────────

    def _apply_diff_line_format(self, text: str) -> bool:
        """Paint diff-meta / hunk-header lines and set the line bg.

        Returns ``True`` if the line was *fully* handled (no further
        syntax highlighting should run), ``False`` if only the bg tint
        was set and the language pass should still run on the content.
        """
        # File header lines: '+++ b/file.py' or '--- a/file.py'
        if text.startswith("+++") or text.startswith("---"):
            self.setFormat(0, len(text), self._diff_meta_fmt)
            return True

        # Hunk header: '@@ -12,3 +12,4 @@ optional context'
        if text.startswith("@@"):
            fmt = QTextCharFormat(self._diff_meta_fmt)
            if self._diff_header_fg is not None:
                fmt.setForeground(self._diff_header_fg)
            if self._diff_header_bg is not None:
                fmt.setBackground(self._diff_header_bg)
            self.setFormat(0, len(text), fmt)
            return True

        # Added / removed content lines — bg tint, language pass continues
        first = text[0]
        if first == "+":
            self._current_line_bg = self._diff_added_bg
            if self._current_line_bg is not None:
                bg_fmt = QTextCharFormat()
                bg_fmt.setBackground(self._current_line_bg)
                self.setFormat(0, len(text), bg_fmt)
            # Colour the leading '+' in the added-fg colour
            if self._diff_added_fg is not None:
                fmt = QTextCharFormat()
                fmt.setForeground(self._diff_added_fg)
                if self._current_line_bg is not None:
                    fmt.setBackground(self._current_line_bg)
                fmt.setFontWeight(QFont.Weight.Bold)
                self.setFormat(0, 1, fmt)
            return False

        if first == "-":
            self._current_line_bg = self._diff_removed_bg
            if self._current_line_bg is not None:
                bg_fmt = QTextCharFormat()
                bg_fmt.setBackground(self._current_line_bg)
                self.setFormat(0, len(text), bg_fmt)
            if self._diff_removed_fg is not None:
                fmt = QTextCharFormat()
                fmt.setForeground(self._diff_removed_fg)
                if self._current_line_bg is not None:
                    fmt.setBackground(self._current_line_bg)
                fmt.setFontWeight(QFont.Weight.Bold)
                self.setFormat(0, 1, fmt)
            return False

        # Context line ' foo' — apply the context fg colour as a baseline,
        # let language pass override token-by-token.
        if first == " ":
            self.setFormat(0, len(text), self._diff_context_fmt)
            return False

        # Unknown prefix — treat as context, no special bg.
        return False

    @staticmethod
    def _diff_content_offset(text: str) -> int:
        """Skip the leading +/-/space prefix so language scan sees content only."""
        if not text:
            return 0
        first = text[0]
        if first in (" ", "+", "-"):
            return 1
        return 0

    # ─────────────────────────────────────────────────────────────────
    # Multi-line carry-over
    # ─────────────────────────────────────────────────────────────────

    def _consume_multiline(self, text: str, offset: int, state: int) -> int:
        """Consume a multi-line construct that began on a previous block.

        Applies the appropriate format from ``offset`` to the closing
        delimiter (or the end of the line, in which case the state
        carries over to the next block). Returns the number of
        characters consumed *after* ``offset``.
        """
        lang = self._language

        if state in (_STATE_TRIPLE_DOUBLE, _STATE_TRIPLE_SINGLE):
            delim = '"""' if state == _STATE_TRIPLE_DOUBLE else "'''"
            fmt_key = "docstring"
            close_state = _STATE_NONE
        elif state == _STATE_BLOCK_COMMENT:
            if not (lang and lang.block_comment_end):
                return 0
            delim = lang.block_comment_end
            fmt_key = "comment"
            close_state = _STATE_NONE
        elif state == _STATE_TEMPLATE_LITERAL:
            if not (lang and lang.template_literal_delim):
                return 0
            delim = lang.template_literal_delim
            fmt_key = "string"
            close_state = _STATE_NONE
        else:
            return 0

        end = text.find(delim, offset)
        if end == -1:
            self._apply(offset, len(text) - offset, fmt_key)
            self.setCurrentBlockState(state)   # carry over to next block
            return len(text) - offset

        consumed = end - offset + len(delim)
        self._apply(offset, consumed, fmt_key)
        self.setCurrentBlockState(close_state)
        return consumed

    # ─────────────────────────────────────────────────────────────────
    # Single-line scan
    # ─────────────────────────────────────────────────────────────────

    def _scan_single_line(self, text: str, start: int) -> None:
        """Scan a single line left-to-right, applying token formats.

        Strings and comments are recognised inline so they can take
        precedence over keyword/identifier matches that would otherwise
        light up identifiers *inside* strings. Multi-line openings
        (triple-quoted strings, C-style block comments, JS template
        literals) set ``currentBlockState`` so the next block knows to
        keep going.
        """
        lang = self._language
        if lang is None:
            return

        # Pre-extract things we'll consult often
        line_comment_marker = lang.line_comment
        block_open = lang.block_comment_start
        block_close = lang.block_comment_end
        triple_delims = lang.triple_string_delims
        single_delims = lang.string_delims
        template_delim = lang.template_literal_delim

        # 1. Compute span exclusions: regions inside strings or comments
        #    that we must skip when applying regex rules.
        string_spans: List[Tuple[int, int]] = []
        comment_start: Optional[int] = None  # index where a line-comment begins

        i = start
        n = len(text)
        while i < n:
            ch = text[i]

            # Triple-quoted string opening (Python)?
            for td in triple_delims:
                if text.startswith(td, i):
                    end = text.find(td, i + len(td))
                    if end == -1:
                        # unterminated triple string — carry to next block
                        self._apply(i, n - i, "docstring")
                        self.setCurrentBlockState(
                            _STATE_TRIPLE_DOUBLE if td == '"""'
                            else _STATE_TRIPLE_SINGLE
                        )
                        return
                    span_end = end + len(td)
                    self._apply(i, span_end - i, "docstring")
                    string_spans.append((i, span_end))
                    i = span_end
                    break
            else:
                # Block comment opening (C-like)?
                if block_open and text.startswith(block_open, i):
                    end = text.find(block_close, i + len(block_open)) if block_close else -1
                    if end == -1:
                        self._apply(i, n - i, "comment")
                        self.setCurrentBlockState(_STATE_BLOCK_COMMENT)
                        return
                    span_end = end + len(block_close)
                    self._apply(i, span_end - i, "comment")
                    string_spans.append((i, span_end))
                    i = span_end
                    continue

                # Template literal (JS backtick)?
                if template_delim and ch == template_delim:
                    end = self._find_unescaped(text, template_delim, i + 1)
                    if end == -1:
                        self._apply(i, n - i, "string")
                        self.setCurrentBlockState(_STATE_TEMPLATE_LITERAL)
                        return
                    span_end = end + 1
                    self._apply(i, span_end - i, "string")
                    string_spans.append((i, span_end))
                    i = span_end
                    continue

                # Single-line comment?
                if line_comment_marker and text.startswith(line_comment_marker, i):
                    comment_start = i
                    self._apply(i, n - i, "comment")
                    break

                # Single-line string?
                if ch in single_delims:
                    end = self._find_unescaped(text, ch, i + 1)
                    if end == -1:
                        # unterminated single-line string — colour the rest
                        self._apply(i, n - i, "string")
                        i = n
                        break
                    span_end = end + 1
                    self._apply(i, span_end - i, "string")
                    string_spans.append((i, span_end))
                    i = span_end
                    continue

                i += 1
                continue
            # (the for/else above used `break` to rerun the outer loop)

        # 2. Apply regex rules, skipping over string/comment spans.
        scan_end = comment_start if comment_start is not None else n
        for rule in self._rules:
            for m in rule.pattern.finditer(text, start, scan_end):
                ms, me = m.span(rule.group)
                if ms == -1 or ms == me:
                    continue
                if self._intersects_any(ms, me, string_spans):
                    continue
                self._apply(ms, me - ms, rule.fmt_key)

    # ─────────────────────────────────────────────────────────────────
    # Low-level helpers
    # ─────────────────────────────────────────────────────────────────

    def _apply(self, start: int, length: int, fmt_key: str) -> None:
        """Apply a named format, baking in the current diff-line bg.

        Calling ``QSyntaxHighlighter.setFormat`` *replaces* (not merges)
        the format for the affected range, so we have to mix the diff
        background into every per-token format in diff mode.
        """
        if length <= 0:
            return
        fmt = self._formats.get(fmt_key)
        if fmt is None:
            return
        if self._current_line_bg is not None:
            mixed = QTextCharFormat(fmt)
            mixed.setBackground(self._current_line_bg)
            self.setFormat(start, length, mixed)
        else:
            self.setFormat(start, length, fmt)

    @staticmethod
    def _find_unescaped(text: str, ch: str, start: int) -> int:
        """Find the first unescaped occurrence of ``ch`` at or after ``start``.

        Backslash counts: an even number means *not* escaped.
        """
        i = start
        n = len(text)
        while i < n:
            c = text[i]
            if c == "\\" and i + 1 < n:
                i += 2
                continue
            if c == ch:
                return i
            i += 1
        return -1

    @staticmethod
    def _intersects_any(start: int, end: int,
                        spans: List[Tuple[int, int]]) -> bool:
        for s, e in spans:
            if start < e and end > s:
                return True
        return False

    # ─────────────────────────────────────────────────────────────────
    # Misc
    # ─────────────────────────────────────────────────────────────────

    @staticmethod
    def _resolve_language(
        language: Optional[Union[LanguageDefinition, str]]
    ) -> Optional[LanguageDefinition]:
        if language is None:
            return None
        if isinstance(language, LanguageDefinition):
            return language
        if isinstance(language, str):
            return get_language(language)
        log.warning(f"Unknown language argument: {language!r}")
        return None
