# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

Node layer: the QGraphics ``Node`` item, its ports, traces, the
structural enums shared across the framework, and the control-layer
base classes (``basenode`` / ``threadednodes`` / ``multiprocessingnodes``)
plus the port model (``portregistry`` / ``portutils``).

Exports are lazy (see ``weave._lazy``) to stay robust against
module-level import cycles between the node, canvas, panel, and
widgetcore layers.
"""

from weave._lazy import lazy_exports

__getattr__, __dir__, __all__ = lazy_exports(__name__, globals(), {
    "Node": "weave.node.core:Node",
    "NodePort": "weave.node.port:NodePort",
    "NodeTrace": "weave.node.trace:NodeTrace",
    "DragTrace": "weave.node.trace:DragTrace",
    "NodeState": "weave.node.enums:NodeState",
    "VerticalSizePolicy": "weave.node.enums:VerticalSizePolicy",
    "DisabledBehavior": "weave.node.enums:DisabledBehavior",
    # Control-layer node base classes (moved here from the flat root)
    "BaseControlNode": "weave.node.base:BaseControlNode",
    "ActiveNode": "weave.node.base:ActiveNode",
    "ManualNode": "weave.node.base:ManualNode",
    "ThreadedNode": "weave.node.threaded:ThreadedNode",
    "ThreadedManualNode": "weave.node.threaded:ThreadedManualNode",
    "MultiprocessingNode": "weave.node.multiprocess:MultiprocessingNode",
    "MultiprocessingManualNode": "weave.node.multiprocess:MultiprocessingManualNode",
    # Port model
    "PortRegistry": "weave.node.port_registry:PortRegistry",
})
