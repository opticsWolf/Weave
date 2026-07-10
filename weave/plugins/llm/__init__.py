# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

LLM node suite: GGUF model loader (llama.cpp pool), streaming chat,
and chat display.  Requires the optional ``llama-cpp-python``
dependency for inference; the nodes import without it but are
non-functional (the loader logs an error).

Importing this package registers the nodes with ``NODE_REGISTRY``.
"""

from weave._discovery import import_submodules

IMPORT_FAILURES = import_submodules(__name__)

__all__: list = []
