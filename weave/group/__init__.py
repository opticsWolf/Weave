# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Node groups: selected nodes "melted" into one group node.

A group is a view over live member nodes (``docs/NODE_GROUPS_PLAN.md``).
``model`` and ``layout`` hold its pure model -- the :class:`GroupSpec`
that is the whole truth about a group, and the layout inferred from the
members' places on the canvas -- with no Qt dependency.  The rest is
the live group: ``node`` (:class:`GroupNode`), ``body``, ``splitter``,
``ops`` (:func:`group_nodes`, :func:`ungroup`) and ``commands`` (undo).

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
    "GroupNode": "weave.group.node:GroupNode",
    "is_group_node": "weave.group.node:is_group_node",
    "make_group_port": "weave.group.ports:make_group_port",
    "is_group_port": "weave.group.ports:is_group_port",
    "GroupBody": "weave.group.body:GroupBody",
    "MemberPane": "weave.group.body:MemberPane",
    "WeaveGroupSplitter": "weave.group.splitter:WeaveGroupSplitter",
    "group_nodes": "weave.group.ops:group_nodes",
    "ungroup": "weave.group.ops:ungroup",
    "GroupNodesCommand": "weave.group.commands:GroupNodesCommand",
    "UngroupCommand": "weave.group.commands:UngroupCommand",
    "GroupEdit": "weave.group.edit:GroupEdit",
    "apply_edit": "weave.group.edit:apply_edit",
    "GroupConfigDialog": "weave.group.dialog:GroupConfigDialog",
    "restore_groups": "weave.group.persist:restore_groups",
    "duplicate_groups": "weave.group.persist:duplicate_groups",
})
