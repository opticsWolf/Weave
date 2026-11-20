# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf
SPDX-License-Identifier: AGPL-3.0-only

Port types of the file nodes, registered on import: ``file_permissions``
(the Checkable Folder Tree's output) and ``dirpath_list`` (an ordered
list of folders), plus the ``dirpath`` -> ``dirpath_list`` cast.  No Qt,
so a declarative node can import it headless.
"""

from weave.node.port_registry import PortRegistry

# Guarded: the silk plugin registers identical types; whichever loads
# first wins and both remain compatible.
if "file_permissions" not in PortRegistry._by_name:
    PortRegistry.register(
        name="file_permissions",
        python_type=dict,
        color_index=214,
        type_id=None,
        default=lambda: None,
        validator=lambda v: v is None or (
            isinstance(v, dict) and "root" in v and "entries" in v
        ),
        formatter=lambda v: (
            f"<Permissions: {len(v.get('entries') or ())} paths>"
            if isinstance(v, dict) else "<no permissions>"
        ),
        casts_to={},
    )

if "dirpath_list" not in PortRegistry._by_name:
    PortRegistry.register(
        name="dirpath_list",
        python_type=list,
        color_index=150,
        type_id=None,
        default=lambda: [],
        validator=lambda v: v is None or (
            isinstance(v, (list, tuple)) and all(isinstance(p, str) for p in v)
        ),
        formatter=lambda v: (
            f"<{len(v)} folder(s)>" if isinstance(v, (list, tuple)) else "<no folders>"
        ),
        casts_to={},
    )

# A single dirpath connects to any dirpath_list input (wrapped in a
# one-element list) — one input port serves both shapes.
_dirpath = PortRegistry._by_name.get("dirpath")
_dirpath_list = PortRegistry._by_name.get("dirpath_list")
if _dirpath is not None and _dirpath_list is not None:
    _cast_key = (_dirpath.type_id, _dirpath_list.type_id)
    if _cast_key not in PortRegistry._cast_registry:
        PortRegistry._cast_registry[_cast_key] = (
            lambda p: [str(p)] if p else []
        )
