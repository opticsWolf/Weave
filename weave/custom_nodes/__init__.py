# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

User/application node library — drop node modules in this package
and importing it registers them with the global ``NODE_REGISTRY``.
Broken modules fail loudly via log + warning but do not abort the
rest.

The GGUF/LLM nodes that used to live here moved to the optional
``weave.plugins.llm`` suite — import that package to register them.
"""

from weave._discovery import import_submodules

IMPORT_FAILURES = import_submodules(__name__)

__all__: list = []
