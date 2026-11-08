# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Canvas layer: the node-graph scene, view, interaction states,
undo stack, and context menus.

Exports are lazy (see ``weave._lazy``): ``canvas_menu`` imports
``widgetcore.menus`` which imports ``canvas.icons``,
so importing submodules eagerly here would make the package fragile
to import order.
"""

from weave._lazy import lazy_exports

__getattr__, __dir__, __all__ = lazy_exports(__name__, globals(), {
    "Canvas": "weave.canvas.core:Canvas",
    "CanvasView": "weave.canvas.view:CanvasView",
    "GraphSerializer": "weave.canvas.serializer:GraphSerializer",
})
