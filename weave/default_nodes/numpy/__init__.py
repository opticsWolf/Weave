# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

Backward-compatibility shim.  The numpy node suite moved to
``weave.plugins.numpy_nodes`` — import that package instead.
Importing this module still registers all numpy nodes.
"""

from weave.logger import get_logger

get_logger("Discovery").info(
    "weave.default_nodes.numpy is deprecated; "
    "import weave.plugins.numpy_nodes instead."
)

from weave.plugins.numpy_nodes import IMPORT_FAILURES  # noqa: F401,E402

__all__: list = []
