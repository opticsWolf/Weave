# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Built-in node library.  Importing this package registers every built-in
node so its ``@register_node`` decorator populates the global
``NODE_REGISTRY``.  Import failures are logged and warned about, but do
not abort loading of the remaining nodes.

Discovery is recursive: flat modules here (small features, e.g.
``paths.py``) *and* modules under any ``<feature>/nodes/`` subpackage
(structured features, e.g. ``code/nodes/code.py``) are picked up. A
feature's ``widgets/`` and ``functions/`` folders are not scanned — they
load transitively via the nodes that import them.
"""

from weave._discovery import import_node_tree

IMPORT_FAILURES = import_node_tree(__name__)

# Registration happens via import side effects; nothing to star-export.
__all__: list = []
