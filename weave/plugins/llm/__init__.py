# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

LLM node suite (opt-in): GGUF model loader (llama.cpp pool), streaming
chat, and chat display, under ``nodes/``.  Requires the optional
``llama-cpp-python`` dependency for inference; the nodes import without
it but are non-functional (the loader logs an error).  All UI comes from
the shared ``weave.widgets`` toolkit, so the suite has no private
``widgets/`` of its own yet.

Importing this package registers the nodes with ``NODE_REGISTRY``.
"""

from weave._discovery import import_node_tree

IMPORT_FAILURES = import_node_tree(__name__)

__all__: list = []
