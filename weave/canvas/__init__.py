# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

Canvas layer: the node-graph scene, view, interaction states,
undo stack, and context menus.
"""

from weave.canvas.canvas_core import Canvas
from weave.canvas.canvas_view import CanvasView

__all__ = ["Canvas", "CanvasView"]
