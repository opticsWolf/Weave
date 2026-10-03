# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

A group mirrored into a dock (``docs/NODE_GROUPS_PLAN.md`` §2.8, §4.7).

:class:`GroupPanel` is the group's splitter tree with a ``NodePanel``
bound to each member at each leaf, so every member keeps all of
NodePanel's sync behaviour.  Captions are the group's: the member's icon
and title, tinted by its state.  The splitters restack to fit the dock
(``bounded_only``).

A ``NodePanel`` bound to a group shows one of these in its body
(``weave.panel.group_view_mixin``); that is how mirrors, inspectors,
pinning and dock titles work for a group without a second dock type.
"""

from __future__ import annotations

from typing import Any, Dict, List, Optional, Tuple

from PySide6.QtWidgets import QVBoxLayout, QWidget

from weave.group.body import MemberCaption
from weave.group.model import SplitNode, adopt_sizes, prune_layout
from weave.group.splitter import WeaveGroupSplitter, build_splitters
from weave.logger import get_logger
from weave.panel.core import NodePanel

log = get_logger("GroupPanel")

__all__ = ["GroupPanel"]


class GroupPanel(QWidget):
    """The group's layout, one member ``NodePanel`` per pane."""

    def __init__(self, group: Any, parent: Optional[QWidget] = None, *,
                 sizes_from: Optional[SplitNode] = None) -> None:
        """*sizes_from* is the dock's own layout from an earlier build:
        its pane sizes are kept where its shape still fits the group's
        (:func:`~weave.group.model.adopt_sizes`).  The group's layout
        decides the shape, and the two never write to each other."""
        super().__init__(parent)
        spec = group.current_spec()
        self.group_uid: str = group.unique_id
        self._tint_of = group.state_tint
        self.panes: Dict[str, QWidget] = {}
        self.captions: Dict[str, MemberCaption] = {}
        self.panels: Dict[str, NodePanel] = {}
        self._connections: List[Tuple[Any, Any]] = []
        self._uid_of: Dict[int, str] = {}

        font = group.caption_font()
        base = group.caption_icon_stroke()
        for uid in spec.layout.members():
            member = group.members.get(uid)
            if member is None:
                continue
            # Every widget has its parent from the start: a parentless
            # widget that is shown is a top-level window for a moment,
            # and Lace's native-frame theme gives it a native handle that
            # makes the whole dock native, which stops the dock's title
            # bar taking clicks (NODE_GROUPS_PLAN §7, the frozen dock).
            pane = QWidget(self)
            column = QVBoxLayout(pane)
            column.setContentsMargins(0, 0, 0, 0)
            column.setSpacing(2)
            caption = MemberCaption(_title(member), pane)
            caption.set_title_font(font)
            caption.show_icon_of(type(member), base)
            caption.set_tint(self._tint_of(member.state))
            panel = NodePanel(pane)
            panel.set_header_visible(False)
            panel.bind_node(member, static=False)
            column.addWidget(caption)
            column.addWidget(panel, 1)
            caption.setVisible(spec.captions)
            self.panes[uid] = pane
            self.captions[uid] = caption
            self.panels[uid] = panel
            self._uid_of[id(member)] = uid
            # Bound methods of QObjects: PySide cuts them when these die.
            self._connect(member.state_changed, self._on_member_state)
            self._connect(member.title_changed, caption.title.setText)

        layout = prune_layout(spec.layout, self.panes) or SplitNode.leaf("")
        layout = adopt_sizes(layout, sizes_from)
        outer = QVBoxLayout(self)
        outer.setContentsMargins(0, 0, 0, 0)
        if self.panes:
            self._root: Optional[QWidget] = build_splitters(
                layout, self.panes, bounded_only=True)
            outer.addWidget(self._root)
        else:
            self._root = None

    @property
    def root(self) -> Optional[QWidget]:
        """The top splitter (or the single pane)."""
        return self._root

    def panel(self, member: str) -> NodePanel:
        return self.panels[member]

    def to_tree(self) -> Optional[SplitNode]:
        """The panel's layout, sizes as they stand."""
        if isinstance(self._root, WeaveGroupSplitter):
            return self._root.to_tree()
        return SplitNode.leaf(next(iter(self.panes))) if self.panes else None

    def release(self) -> None:
        """Unbind every member panel and stop listening to the members."""
        for signal, slot in self._connections:
            try:
                signal.disconnect(slot)
            except (RuntimeError, TypeError):
                pass
        self._connections = []
        for panel in self.panels.values():
            try:
                panel.unbind()
            except RuntimeError as e:   # the panel went first
                log.debug(f"group panel release skipped: {e}")

    def _connect(self, signal: Any, slot: Any) -> None:
        signal.connect(slot)
        self._connections.append((signal, slot))

    def _on_member_state(self, _old: Any = None, new: Any = None) -> None:
        caption = self.captions.get(self._uid_of.get(id(self.sender()), ""))
        if caption is not None and new is not None:
            caption.set_tint(self._tint_of(new))


def _title(member: Any) -> str:
    try:
        return member.header.full_title()
    except (AttributeError, RuntimeError):
        return type(member).__name__
