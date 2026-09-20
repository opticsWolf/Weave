# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

Polars node suite (opt-in).  Importing this package registers every
polars node with the global ``NODE_REGISTRY``; the recursive scan picks
up the ``nodes/`` modules and leaves the private ``widgets/`` (the table
view) to load transitively via the node that uses it.  Requires
``polars``.

The ``DataFrame`` port type itself is *not* here -- it lives in
``weave.node.port_registry`` beside every other type, registered behind
the same optional-import guard numpy's ``NdArray`` uses, together with
the nine casts into and out of it.  Those casts are what let this
suite's one node accept a ``Dict``, ``List``, ``JSON`` or ``NdArray``
upstream without knowing about any of them; see
``docs/PORT_CASTING_AUDIT.md``.

Until this suite exists in a graph, nothing declares a ``DataFrame``
port and all nine rules are unreachable.
"""

from weave._discovery import import_node_tree

IMPORT_FAILURES = import_node_tree(__name__)

__all__: list = []
