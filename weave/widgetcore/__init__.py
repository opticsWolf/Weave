# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

WidgetCore layer: contract-first binding of Qt widgets to node ports.

Exports are lazy (see ``weave._lazy``) to stay robust against
module-level import cycles between the node, canvas, panel, and
widgetcore layers.
"""

from weave._lazy import lazy_exports

__getattr__, __dir__, __all__ = lazy_exports(__name__, globals(), {
    "WidgetCore": "weave.widgetcore.widgetcore:WidgetCore",
    "PortRole": "weave.widgetcore.widgetcore_port_models:PortRole",
})
