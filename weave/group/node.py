# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

The group node (``docs/NODE_GROUPS_PLAN.md`` §4.1).

A ``GroupNode`` is a visual shell over live members: a ``Node``, not a
``BaseControlNode``, so it has no ``compute()`` and the engine never
sees it.  Its body is a :class:`~weave.group.body.GroupBody` holding the
members' own widget cores.  It is built from a
:class:`~weave.group.model.GroupSpec` and reads its live state back into
one (:meth:`GroupNode.current_spec`).

Grouping and ungrouping -- hiding the members, moving their widgets --
is :mod:`weave.group.ops`'s job; the node only holds the result.

While grouped, the hidden members follow the group: moving the group
moves each member to the group's position plus its offset.  So a
member's position is always where ungrouping puts it back, and anything
that reads it (saving, the minimap) sees the right place.
"""

from __future__ import annotations

import copy
from typing import Any, Dict, Mapping, Optional, Tuple

from PySide6.QtCore import QPointF
from PySide6.QtWidgets import QGraphicsItem, QGraphicsProxyWidget, QWidget

from weave.group.body import GroupBody
from weave.group.model import GroupSpec
from weave.node.core import Node
from weave.widgetcore.proxy_mixin import ProxyMixin

__all__ = ["GroupNode", "GroupCores", "is_group_node"]


def is_group_node(item: Any) -> bool:
    return isinstance(item, GroupNode)


class GroupCores(ProxyMixin):
    """The group's stand-in for a ``WidgetCore``.

    The canvas asks ``node._widget_core`` what lies under the mouse
    (interactive? a popup? a binding's menu?).  For a group the answer
    is in the group's proxy, which holds every member's core; this
    resolves it there, and a binding through the member core that owns
    the widget hit.  It carries no bindings of its own -- the members'
    cores keep theirs, and undo, saving and evaluation still reach them
    through the members.
    """

    def __init__(self, group: "GroupNode") -> None:
        self._group = group

    def _find_proxy(self) -> Optional[QGraphicsProxyWidget]:  # type: ignore[override]
        return self._group.widget_host._proxy

    def bindings(self) -> Dict[str, Any]:
        return {}

    def member_core_of(self, widget: QWidget):
        """The member ``WidgetCore`` that *widget* sits in, or ``None``."""
        cores = {id(core): core for core in self._group.member_cores()}
        cursor: Optional[QWidget] = widget
        while cursor is not None:
            core = cores.get(id(cursor))
            if core is not None:
                return core
            cursor = cursor.parentWidget()
        return None

    def get_binding_at(self, scene_pos: QPointF):
        hit = self.widget_at(scene_pos)
        if hit is None:
            return None
        leaf, _local = hit
        core = self.member_core_of(leaf)
        return core.binding_for_widget(leaf) if core is not None else None


class GroupNode(Node):
    """A node whose body shows its members' widgets."""

    node_name = "Group"

    def __init__(self, spec: GroupSpec, titles: Mapping[str, str]) -> None:
        super().__init__(title=spec.title)
        self.unique_id = spec.uuid
        self._spec = copy.deepcopy(spec)
        #: member UUID → live member node; filled by ``ops.group_nodes``.
        self.members: Dict[str, Node] = {}
        self.group_body = GroupBody(spec.layout, titles, captions=spec.captions)
        self.set_content_widget(self.group_body)
        self._widget_core = GroupCores(self)
        if spec.header_color_index is not None:
            self.set_header_color_by_index(spec.header_color_index)

    # ── Members ──────────────────────────────────────────────────────

    @property
    def spec(self) -> GroupSpec:
        """The spec the group was built from (do not edit in place)."""
        return self._spec

    def member_cores(self):
        cores = []
        for member in self.members.values():
            core = getattr(member, "_widget_core", None)
            if core is not None:
                cores.append(core)
        return cores

    def member_pos(self, member: str) -> Tuple[float, float]:
        """Where *member* belongs: the group's position plus its offset."""
        dx, dy = self._spec.offsets[member]
        return self.pos().x() + dx, self.pos().y() + dy

    def _follow(self) -> None:
        for uid, member in self.members.items():
            x, y = self.member_pos(uid)
            if member.pos() != QPointF(x, y):
                member.setPos(x, y)

    def current_spec(self) -> GroupSpec:
        """The spec as the group stands now: position, size, title, layout."""
        spec = copy.deepcopy(self._spec)
        spec.pos = (self.pos().x(), self.pos().y())
        spec.size = (float(self._width), float(self._total_height))
        spec.title = self.header.full_title() or spec.title
        spec.layout = self.group_body.to_tree()
        spec.minimized = bool(self.is_minimized)
        return spec

    # ── Qt ───────────────────────────────────────────────────────────

    def itemChange(self, change: QGraphicsItem.GraphicsItemChange, value):
        if (change == QGraphicsItem.GraphicsItemChange.ItemPositionHasChanged
                and getattr(self, "members", None)):
            self._follow()
        return super().itemChange(change, value)
