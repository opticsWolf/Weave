# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

Top-level package.  Exposes the most commonly used classes lazily
(PEP 562) so that ``import weave`` stays cheap — Qt, numpy and the
node libraries are only imported when actually touched.
"""

from typing import Any, Dict, List

from weave.__about__ import __version__  # noqa: F401

# Public name → "module:attribute" it lives in.  Resolved on first
# access via __getattr__ below; nothing here is imported eagerly.
_LAZY_EXPORTS: Dict[str, str] = {
    # Node base classes
    "BaseControlNode": "weave.basenode:BaseControlNode",
    "ActiveNode": "weave.basenode:ActiveNode",
    "ManualNode": "weave.basenode:ManualNode",
    "ThreadedNode": "weave.threadednodes:ThreadedNode",
    "ThreadedManualNode": "weave.threadednodes:ThreadedManualNode",
    "MultiprocessingNode": "weave.multiprocessingnodes:MultiprocessingNode",
    "MultiprocessingManualNode": "weave.multiprocessingnodes:MultiprocessingManualNode",
    # Structural enums
    "NodeState": "weave.node.node_enums:NodeState",
    "VerticalSizePolicy": "weave.node.node_enums:VerticalSizePolicy",
    "DisabledBehavior": "weave.node.node_enums:DisabledBehavior",
    # Registry
    "NodeRegistry": "weave.noderegistry:NodeRegistry",
    "NODE_REGISTRY": "weave.noderegistry:NODE_REGISTRY",
    "register_node": "weave.noderegistry:register_node",
    "PortRegistry": "weave.portregistry:PortRegistry",
    # Canvas / view
    "Canvas": "weave.canvas.canvas_core:Canvas",
    "CanvasView": "weave.canvas.canvas_view:CanvasView",
    # Persistence
    "GraphSerializer": "weave.serializer:GraphSerializer",
    # Theming
    "StyleManager": "weave.stylemanager:StyleManager",
    "StyleCategory": "weave.stylemanager:StyleCategory",
}

__all__ = sorted(_LAZY_EXPORTS) + ["__version__"]


def __getattr__(name: str) -> Any:
    target = _LAZY_EXPORTS.get(name)
    if target is None:
        raise AttributeError(f"module {__name__!r} has no attribute {name!r}")
    module_name, _, attr = target.partition(":")
    import importlib

    module = importlib.import_module(module_name)
    value = getattr(module, attr)
    globals()[name] = value  # cache so __getattr__ runs once per name
    return value


def __dir__() -> List[str]:
    return sorted(set(globals()) | set(_LAZY_EXPORTS))
