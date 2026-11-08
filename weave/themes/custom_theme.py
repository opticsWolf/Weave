# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Weave's built-in themes: Lace's eight *Basics* palettes on the Basic and
Neo node geometries, sixteen themes named as in Lace (``dark``,
``dark_neo``, …).  Built in ``basic_themes``; see
``docs/LACE_BASIC_THEMES_PLAN.md``.
"""

from typing import Any, Dict

from weave.themes.basic_themes import BASIC_THEMES
from weave.themes.core_theme import StyleCategory

THEMES: Dict[str, Dict[StyleCategory, Dict[str, Any]]] = dict(BASIC_THEMES)
