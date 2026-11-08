# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Optional node suites.  Nothing here is imported automatically —
an application opts in per suite:

    import weave.plugins.numpy   # numpy analysis nodes
    import weave.plugins.polars  # polars table view (needs polars)
    import weave.plugins.silk    # Silk agent suite: GGUF loader, toolbox,
                                 # roles, autonomous agents (needs llama_cpp)

Importing a suite registers its nodes with the global ``NODE_REGISTRY``
via ``@register_node`` side effects; per-module failures are reported
loudly and collected in the suite's ``IMPORT_FAILURES`` dict.
"""

__all__: list = []
