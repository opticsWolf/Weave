# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

User/application node library.  Importing this package registers
every node module with the global ``NODE_REGISTRY``.  Modules with
missing optional dependencies (e.g. ``llama_cpp``) fail loudly via
log + warning but do not abort the rest.
"""

from weave._discovery import import_submodules

IMPORT_FAILURES = import_submodules(__name__)

__all__: list = []
