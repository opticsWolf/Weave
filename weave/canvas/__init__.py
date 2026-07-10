# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

Canvas layer: the node-graph scene, view, interaction states,
undo stack, and context menus.

Exports are lazy (see ``weave._lazy``): ``canvas_menu`` imports
``widgetcore.widget_menus`` which imports ``canvas_icon_provider``,
so importing submodules eagerly here would make the package fragile
to import order.
"""

from weave._lazy import lazy_exports

__getattr__, __dir__, __all__ = lazy_exports(__name__, globals(), {
    "Canvas": "weave.canvas.canvas_core:Canvas",
    "CanvasView": "weave.canvas.canvas_view:CanvasView",
    "GraphSerializer": "weave.canvas.serializer:GraphSerializer",
})
