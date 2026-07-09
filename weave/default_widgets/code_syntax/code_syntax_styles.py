# -*- coding: utf-8 -*-
"""
code_syntax_styles — Theme schema, defaults, and registration for CODESYNTAX.
===========================================================================
Contains only the data model, defaults, and style registry registration.
No Qt GUI dependencies beyond type hints. Safe for theme managers, config 
loaders, and non-GUI subsystems.
"""
from __future__ import annotations
from dataclasses import dataclass
from typing import Any, Dict, List, Optional, Union

from typing import TYPE_CHECKING
if TYPE_CHECKING:
   from PySide6.QtGui import QFont

from weave.themes.style_registry import register_style_category

__all__ = ["CodeSyntaxStyleSchema", "CODESYNTAX"]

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
    constant_color:       Optional[List[int]] = None
    self_color:           Optional[List[int]] = None
    class_color:          Optional[List[int]] = None
    function_color:       Optional[List[int]] = None
    function_call_color:  Optional[List[int]] = None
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
    diff_header_bg:     Optional[List[int]] = None
    diff_header_fg:     Optional[List[int]] = None
    diff_meta_color:    Optional[List[int]] = None
    diff_context_color: Optional[List[int]] = None

# Universal defaults
_CODESYNTAX_DARK_DEFAULTS: Dict[str, Any] = {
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
    "diff_added_bg":      [40, 80, 50, 110],
    "diff_added_fg":      [180, 230, 180, 255],
    "diff_removed_bg":    [120, 50, 50, 110],
    "diff_removed_fg":    [240, 180, 180, 255],
    "diff_header_bg":     [50, 70, 100, 130],
    "diff_header_fg":     [160, 200, 240, 255],
    "diff_meta_color":    [150, 160, 180, 255],
    "diff_context_color": [150, 155, 165, 255],
}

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
        "bg_color":                [38, 34, 30, 255],
        "fg_color":                [230, 220, 200, 255],
        "selection_bg_color":      [95, 65, 50, 160],
        "selection_fg_color":      [255, 245, 230, 255],
        "current_line_color":      [255, 255, 255, 12],
        "gutter_bg_color":         [32, 28, 25, 255],
        "gutter_fg_color":         [115, 105, 95, 255],
        "gutter_active_fg_color":  [240, 180, 100, 255],
        "gutter_separator_color":  [55, 50, 45, 255],
        "caret_color":             [255, 210, 100, 255],
        "match_bracket_bg_color":  [180, 120, 80, 90],
        "keyword_color":       [240, 140, 70, 255],
        "builtin_color":       [210, 170, 100, 255],
        "type_color":          [180, 160, 120, 255],
        "constant_color":      [215, 130, 100, 255],
        "self_color":          [220, 110, 90, 255],
        "class_color":         [235, 190, 100, 255],
        "function_color":      [230, 180, 90, 255],
        "function_call_color": [245, 200, 120, 255],
        "decorator_color":     [200, 160, 100, 255],
        "string_color":        [160, 175, 100, 255],
        "docstring_color":     [135, 150, 90, 255],
        "number_color":        [210, 130, 150, 255],
        "comment_color":       [125, 115, 105, 255],
        "operator_color":      [185, 175, 160, 255],
        "punctuation_color":   [165, 155, 140, 255],
    }
}

# Register at module-import time
CODESYNTAX = register_style_category(
    name="CODESYNTAX",
    schema_cls=CodeSyntaxStyleSchema,
    defaults=_CODESYNTAX_DARK_DEFAULTS,
    theme_overrides=_CODESYNTAX_THEME_OVERRIDES,
)
