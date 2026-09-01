# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

Node registry package.

* :mod:`weave.registry.core`     — registration, lookup, category queries
* :mod:`weave.registry.search`   — relevance scoring (pure functions)
* :mod:`weave.registry.metadata` — display-name/description/tag/icon resolution

The public API is re-exported here; ``from weave.registry import
NODE_REGISTRY, register_node`` is the canonical form.
"""

from weave.registry.core import (
    NODE_REGISTRY,
    NodeCls,
    NodeRegistry,
    active_registry,
    register_node,
    using_registry,
)
from weave.registry.search import FIELD_WEIGHTS, SearchResult  # noqa: F401 — public API

__all__ = [
    "NODE_REGISTRY",
    "NodeCls",
    "NodeRegistry",
    "register_node",
    "active_registry",
    "using_registry",
    "SearchResult",
    "FIELD_WEIGHTS",
]
