# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

Where a widget sits: the one ancestry question layout-adaptive widgets
ask.  A widget inside a ``QScrollArea`` has its space set from outside
(a dock pane, a mirror panel) -- the viewport is the size it gets.  One
outside, in a node's body, has its host grow to fit it instead.
"""

from __future__ import annotations

from PySide6.QtWidgets import QScrollArea, QWidget

__all__ = ["enclosing_scroll_area", "inside_scroll_area"]


def enclosing_scroll_area(widget: QWidget) -> QScrollArea | None:
    """The nearest ``QScrollArea`` ancestor of *widget*, if any."""
    parent = widget.parentWidget()
    while parent is not None:
        if isinstance(parent, QScrollArea):
            return parent
        parent = parent.parentWidget()
    return None


def inside_scroll_area(widget: QWidget) -> bool:
    """Whether any ancestor of *widget* is a ``QScrollArea``."""
    return enclosing_scroll_area(widget) is not None
