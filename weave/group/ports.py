# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Group ports (``docs/NODE_GROUPS_PLAN.md`` §4.4).

A group port sits on a group's edge and stands in for one hidden member
port.  It is a plain :class:`~weave.node.port.NodePort` whose
``_stands_for`` is that member port, and it owns no traces: the real
trace stays on the member port, whose ``_alias`` points back here, so
``get_visual_target()`` draws the trace to the group.  Wiring to a group
port wires the member port (``PortUtils.resolve_alias``), so a trace only
ever joins real ports and saving, undo and the engine see nothing new.

Not a subclass: ``NodePort`` is slotted, and shiboken (PySide6 6.11)
corrupts memory when a slotted ``QGraphicsItem`` subclass is subclassed
again.
"""

from __future__ import annotations

from typing import TYPE_CHECKING, Any

from weave.node.port import NodePort

if TYPE_CHECKING:
    from weave.node.core import Node

__all__ = ["make_group_port", "is_group_port"]


def make_group_port(group: "Node", member_port: NodePort, label: str) -> NodePort:
    """A port on *group*, labelled *label*, standing in for *member_port*."""
    return NodePort(group, label, member_port.datatype, member_port.is_output,
                    member_port.port_description, stands_for=member_port)


def is_group_port(port: Any) -> bool:
    return getattr(port, "_stands_for", None) is not None
