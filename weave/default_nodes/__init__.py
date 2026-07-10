# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

Built-in node library.  Importing this package imports every node
module so their ``@register_node`` decorators populate the global
``NODE_REGISTRY``.  Import failures are logged and warned about, but
do not abort loading of the remaining nodes.

The ``numpy`` subpackage is *not* loaded automatically — import
``weave.plugins.numpy_nodes`` explicitly to register those nodes.
"""

from weave._discovery import import_submodules

IMPORT_FAILURES = import_submodules(__name__)

# Registration happens via import side effects; nothing to star-export.
__all__: list = []
