# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

The group node's body (``docs/NODE_GROUPS_PLAN.md`` §4.3): a splitter
tree of :class:`MemberPane`s, one per member.

A pane holds a caption and the member's own content widgets -- its live
``WidgetCore``, *moved* out of the member's proxy root, not cloned.  So
every binding, interaction policy, popup and plot view keeps working.
:meth:`MemberPane.adopt` takes the widgets in; :meth:`MemberPane.release`
gives them back for the member's own body.
"""

from __future__ import annotations

from typing import Dict, List, Mapping, Optional

from PySide6.QtWidgets import QLabel, QVBoxLayout, QWidget

from weave.group.model import SplitNode
from weave.group.splitter import WeaveGroupSplitter, build_splitters

__all__ = ["MemberPane", "GroupBody"]


class MemberPane(QWidget):
    """One member's pane: a caption above the member's content."""

    def __init__(self, member: str, title: str,
                 parent: Optional[QWidget] = None) -> None:
        super().__init__(parent)
        self.member = member
        self._content: List[QWidget] = []
        layout = QVBoxLayout(self)
        layout.setContentsMargins(0, 0, 0, 0)
        layout.setSpacing(2)
        self.caption = QLabel(title)
        self.caption.setObjectName("groupMemberCaption")
        font = self.caption.font()
        font.setBold(True)
        self.caption.setFont(font)
        layout.addWidget(self.caption)

    def set_title(self, title: str) -> None:
        self.caption.setText(title)

    def set_caption_visible(self, visible: bool) -> None:
        self.caption.setVisible(visible)

    def content(self) -> List[QWidget]:
        """The member widgets the pane holds now."""
        return list(self._content)

    def adopt(self, widgets: List[QWidget]) -> None:
        """Take *widgets* (in order) into the pane, below the caption."""
        layout = self.layout()
        for widget in widgets:
            layout.addWidget(widget)
            widget.show()
            self._content.append(widget)

    def release(self) -> List[QWidget]:
        """Give back the member widgets, out of the pane's layout.

        They stay parented to the pane until the caller re-homes them.
        """
        layout = self.layout()
        widgets, self._content = self._content, []
        for widget in widgets:
            layout.removeWidget(widget)
        return widgets


class GroupBody(QWidget):
    """The splitter tree of member panes."""

    def __init__(self, layout_tree: SplitNode, titles: Mapping[str, str], *,
                 captions: bool = True, parent: Optional[QWidget] = None) -> None:
        super().__init__(parent)
        self.panes: Dict[str, MemberPane] = {
            member: MemberPane(member, titles.get(member, member))
            for member in layout_tree.members()
        }
        self._root = build_splitters(layout_tree, self.panes)
        outer = QVBoxLayout(self)
        outer.setContentsMargins(0, 0, 0, 0)
        outer.addWidget(self._root)
        self.set_captions(captions)

    @property
    def root(self) -> QWidget:
        """The top splitter (or the single pane)."""
        return self._root

    def pane(self, member: str) -> MemberPane:
        return self.panes[member]

    def set_captions(self, visible: bool) -> None:
        for pane in self.panes.values():
            pane.set_caption_visible(visible)

    def to_tree(self) -> SplitNode:
        """The live layout, sizes as the user left them."""
        if isinstance(self._root, WeaveGroupSplitter):
            return self._root.to_tree()
        return SplitNode.leaf(next(iter(self.panes)))
