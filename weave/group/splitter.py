# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

The group body's splitters (``docs/NODE_GROUPS_PLAN.md`` §4.3).

``WeaveGroupSplitter`` is a ``WeaveSplitter`` that restacks and never
collapses a pane.  It knows its panes by member: :meth:`to_tree` reads
the live splitters back into a :class:`~weave.group.model.SplitNode`,
and :func:`build_splitters` builds them from one.  The look and the
restacking stay ``WeaveSplitter``'s.
"""

from __future__ import annotations

from typing import Mapping

from PySide6.QtCore import Qt
from PySide6.QtWidgets import QWidget

from weave.group.model import SplitNode
from weave.widgets.weave_splitter import WeaveSplitter

__all__ = ["WeaveGroupSplitter", "build_splitters", "MEMBER_PROPERTY"]

#: The Qt property naming the member a leaf pane shows.
MEMBER_PROPERTY = "weave_group_member"

_ORIENTATION = {"h": Qt.Orientation.Horizontal, "v": Qt.Orientation.Vertical}


class WeaveGroupSplitter(WeaveSplitter):
    """A restacking, non-collapsing splitter whose panes are members."""

    def __init__(self, orientation: Qt.Orientation = Qt.Orientation.Horizontal,
                 parent: QWidget | None = None, *,
                 bounded_only: bool = False) -> None:
        super().__init__(orientation, parent, restack=True,
                         bounded_only=bounded_only)
        self.setChildrenCollapsible(False)

    def preferred_sizes(self) -> list[int]:
        """Pane sizes along the preferred orientation, restacked or not."""
        if self.is_restacked():
            saved = self._saved_sizes.get(self.preferred_orientation())
            if saved and len(saved) == self.count():
                return list(saved)
        return self.sizes()

    def to_tree(self) -> SplitNode:
        """The splitter and its panes as a layout tree."""
        children = []
        for i in range(self.count()):
            pane = self.widget(i)
            if isinstance(pane, WeaveGroupSplitter):
                children.append(pane.to_tree())
            else:
                children.append(SplitNode.leaf(str(pane.property(MEMBER_PROPERTY))))
        sizes = [max(1, s) for s in self.preferred_sizes()]
        orientation = ("h" if self.preferred_orientation() == Qt.Orientation.Horizontal
                       else "v")
        return SplitNode.split(orientation, children, sizes)


def build_splitters(tree: SplitNode, panes: Mapping[str, QWidget], *,
                    bounded_only: bool = False) -> QWidget:
    """The widget for *tree*: a leaf's pane, or a splitter of them.

    *panes* maps each member UUID to its pane, which is tagged with
    :data:`MEMBER_PROPERTY` so :meth:`WeaveGroupSplitter.to_tree` can
    read it back.
    """
    if tree.is_leaf:
        pane = panes[str(tree.member)]
        pane.setProperty(MEMBER_PROPERTY, tree.member)
        return pane
    splitter = WeaveGroupSplitter(_ORIENTATION[str(tree.orientation)],
                                  bounded_only=bounded_only)
    for child in tree.children:
        splitter.addWidget(build_splitters(child, panes, bounded_only=bounded_only))
    # Sizes are weights; setSizes spreads the splitter's space by them.
    splitter.setSizes(list(tree.sizes))
    return splitter
