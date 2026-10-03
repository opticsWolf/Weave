# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

Alias ports (``docs/NODE_GROUPS_PLAN.md`` §4.4).

A :class:`GroupPort` sits on a group's edge and stands in for one hidden
member port.  It owns no traces: the real trace stays on the member
port, whose ``_alias`` points here, so ``get_visual_target()`` draws the
trace to the group.  Wiring to an alias port wires the member port
(``PortUtils.resolve_alias``), so a trace only ever joins real ports and
saving, undo and the engine see nothing new.
"""

from __future__ import annotations

from typing import TYPE_CHECKING

from PySide6.QtGui import QColor, QFont

from weave.group.model import GroupPortEntry
from weave.node.port import NodePort, PortLabel

if TYPE_CHECKING:
    from weave.node.core import Node

__all__ = ["GroupPort"]


class GroupPort(NodePort):
    """A group's port, standing in for *member_port*."""

    def __init__(self, group: "Node", entry: GroupPortEntry,
                 member_port: NodePort, label: str) -> None:
        super().__init__(group, label, member_port.datatype, member_port.is_output,
                         member_port.port_description)
        self.member_port = member_port
        self.entry = entry
        self.setToolTip(member_port.toolTip())

    def _create_label(self) -> None:
        """The label is the group label alone (``Member · port``)."""
        cfg = self.cfg
        self._label = PortLabel(self, self.name)
        self._label.set_config(
            font_family=cfg.get('label_font_family', 'Segoe UI'),
            font_size=cfg.get('label_font_size', 9),
            font_weight=cfg.get('label_font_weight', QFont.Weight.Normal),
            font_italic=cfg.get('label_font_italic', False),
            color=cfg.get('label_color', QColor(200, 200, 200)),
            max_width=cfg.get('label_max_width', 120),
        )
        self._position_label()

    def _stands_for_connections(self) -> bool:
        return bool(self.member_port.connected_traces)
