# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

Optional node suites.  Nothing here is imported automatically —
an application opts in per suite:

    import weave.plugins.numpy_nodes   # numpy analysis nodes
    import weave.plugins.llm           # GGUF loader/chat (needs llama_cpp)

Importing a suite registers its nodes with the global ``NODE_REGISTRY``
via ``@register_node`` side effects; per-module failures are reported
loudly and collected in the suite's ``IMPORT_FAILURES`` dict.
"""

__all__: list = []
