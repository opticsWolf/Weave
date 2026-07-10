# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

Numpy node suite.  Importing this package registers every numpy
node with the global ``NODE_REGISTRY`` (see ``weave._discovery``).
Requires ``numpy``; the table view additionally uses ``pyqtgraph``.
"""

from weave._discovery import import_submodules

IMPORT_FAILURES = import_submodules(__name__)

__all__: list = []
