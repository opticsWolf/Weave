# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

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

from weave.themes.basic_themes import (
    Palette, mix_rgb, per_basic_theme, with_alpha,
)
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

# Token colours for light grounds; dark grounds use the defaults above.
_LIGHT_TOKENS: Dict[str, Any] = {
    "keyword_color":       [120, 30, 180, 255],
    "builtin_color":       [0, 110, 130, 255],
    "type_color":          [0, 110, 130, 255],
    "constant_color":      [170, 90, 0, 255],
    "self_color":          [180, 40, 60, 255],
    "class_color":         [150, 90, 0, 255],
    "function_color":      [40, 80, 180, 255],
    "function_call_color": [40, 80, 180, 255],
    "decorator_color":     [150, 90, 0, 255],
    "string_color":        [10, 130, 30, 255],
    "docstring_color":     [60, 120, 60, 255],
    "number_color":        [170, 90, 0, 255],
    "comment_color":       [120, 125, 135, 255],
    "operator_color":      [70, 75, 90, 255],
    "punctuation_color":   [90, 95, 105, 255],
    "diff_added_bg":      [200, 240, 205, 160],
    "diff_added_fg":      [20, 100, 40, 255],
    "diff_removed_bg":    [250, 210, 210, 160],
    "diff_removed_fg":    [150, 30, 30, 255],
    "diff_header_bg":     [210, 225, 245, 160],
    "diff_header_fg":     [30, 70, 140, 255],
    "diff_meta_color":    [100, 105, 120, 255],
    "diff_context_color": [110, 115, 125, 255],
}

# Mocha (the former warm theme) keeps warm's own token colours.
_WARM_TOKENS: Dict[str, Any] = {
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


def _syntax_colours(name: str, p: Palette, neo: bool) -> Dict[str, Any]:
    """Surface colours from a Lace basic palette, plus a token set."""
    bg = p.surface if p.is_light else p.base
    shade = [0, 0, 0] if p.is_light else [255, 255, 255]
    out: Dict[str, Any] = {
        "bg_color":               list(bg),
        "fg_color":               list(p.text),
        "selection_bg_color":     with_alpha(p.accent, 90 if p.is_light else 140),
        "selection_fg_color":     list(p.text),
        "current_line_color":     shade + [14],
        "gutter_bg_color":        mix_rgb(bg, p.border, 0.25),
        "gutter_fg_color":        mix_rgb(p.text, bg, 0.55),
        "gutter_active_fg_color": list(p.text),
        "gutter_separator_color": list(p.border),
        "caret_color":            list(p.text),
        "match_bracket_bg_color": with_alpha(p.accent, 90),
    }
    if p.is_light:
        out.update(_LIGHT_TOKENS)
    elif name == "mocha":
        out.update(_WARM_TOKENS)
    return out


_CODESYNTAX_THEME_OVERRIDES: Dict[str, Dict[str, Any]] = per_basic_theme(_syntax_colours)

# Register at module-import time
CODESYNTAX = register_style_category(
    name="CODESYNTAX",
    schema_cls=CodeSyntaxStyleSchema,
    defaults=_CODESYNTAX_DARK_DEFAULTS,
    theme_overrides=_CODESYNTAX_THEME_OVERRIDES,
)
