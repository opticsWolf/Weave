# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Numpy node suite (opt-in).  Importing this package registers every numpy
node with the global ``NODE_REGISTRY``; the recursive scan picks up the
``nodes/`` modules and leaves the private ``widgets/`` (the table view) to
load transitively via the node that uses it.  Requires ``numpy``; the
table view additionally uses ``pyqtgraph``.
"""

from weave._discovery import import_node_tree

IMPORT_FAILURES = import_node_tree(__name__)

__all__: list = []
