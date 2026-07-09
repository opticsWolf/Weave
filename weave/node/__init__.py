# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

Visual node layer: the QGraphics ``Node`` item, its ports, traces,
and the structural enums shared across the framework.

Exports are lazy (see ``weave._lazy``) to stay robust against
module-level import cycles between the node, canvas, panel, and
widgetcore layers.
"""

from weave._lazy import lazy_exports

__getattr__, __dir__, __all__ = lazy_exports(__name__, globals(), {
    "Node": "weave.node.node_core:Node",
    "NodePort": "weave.node.node_port:NodePort",
    "NodeTrace": "weave.node.node_trace:NodeTrace",
    "DragTrace": "weave.node.node_trace:DragTrace",
    "NodeState": "weave.node.node_enums:NodeState",
    "VerticalSizePolicy": "weave.node.node_enums:VerticalSizePolicy",
    "DisabledBehavior": "weave.node.node_enums:DisabledBehavior",
})
