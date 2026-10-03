# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

Node groups: selected nodes "melted" into one group node.

A group is a view over live member nodes (``docs/NODE_GROUPS_PLAN.md``).
This package holds its pure model -- the :class:`GroupSpec` that is the
whole truth about a group, and the layout inferred from the members'
places on the canvas -- with no Qt dependency.

Exports are lazy (see ``weave._lazy``).
"""

from weave._lazy import lazy_exports

__getattr__, __dir__, __all__ = lazy_exports(__name__, globals(), {
    "GroupSpec": "weave.group.model:GroupSpec",
    "GroupPortEntry": "weave.group.model:GroupPortEntry",
    "SplitNode": "weave.group.model:SplitNode",
    "GroupSpecError": "weave.group.model:GroupSpecError",
    "PortRef": "weave.group.model:PortRef",
    "Wire": "weave.group.model:Wire",
    "build_spec": "weave.group.model:build_spec",
    "group_title": "weave.group.model:group_title",
    "infer_ports": "weave.group.model:infer_ports",
    "Rect": "weave.group.layout:Rect",
    "infer_layout": "weave.group.layout:infer_layout",
})
