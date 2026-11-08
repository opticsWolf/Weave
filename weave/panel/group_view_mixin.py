# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

group_view_mixin.py
A group bound to a ``NodePanel`` (``docs/NODE_GROUPS_PLAN.md`` §2.8, §4.7).

The panel's body then holds a :class:`weave.group.panel.GroupPanel` --
the group's splitter tree of member panels -- in place of mirrors.  The
header, pinning, static mode and dock title stay the panel's own.

Editing a group, hot reload and rehydration rebuild it: the group node
leaves the canvas and a new one with the same UUID takes its place, in
the same call.  So when a watched group leaves, the panel waits one
event-loop turn and follows the new group; with none, the group is gone
(ungrouped or deleted) and the panel lets go as it does for a deleted
node -- a mirror's dock closes.
"""

from __future__ import annotations

from typing import Any, Optional, cast

from PySide6.QtCore import QObject, QTimer
from PySide6.QtWidgets import QVBoxLayout, QWidget

try:
    from shiboken6 import isValid as _cpp_is_valid
except ImportError:
    def _cpp_is_valid(obj) -> bool:
        return True


class GroupViewMixin:
    """Show a bound group as its members' panels.

    Expects the host (``NodePanel``) to provide ``_body``,
    ``_group_view``, ``_lifetime_scene``, ``_node``, ``_static``,
    ``_pinned``, ``_header`` and the binding mixin's methods.
    """

    _group_view: Optional[Any]
    _static: bool
    _pinned: bool

    @property
    def group_view(self):
        """The ``GroupPanel`` shown for a bound group, or ``None``."""
        return self._group_view

    # ── The panel's own pane layout ────────────────────────────────────
    #
    # Pane sizes dragged in the dock belong to the dock, not the group
    # (NODE_GROUPS_PLAN §9): they are kept per group UUID across rebuilds
    # (any edit of the group) and saved with the panel state, and neither
    # side writes to the other.

    def group_layout(self) -> Optional[Any]:
        """The shown group's pane layout (a ``SplitNode``), or ``None``."""
        view = self._group_view
        if view is not None and _cpp_is_valid(view):
            return view.to_tree()
        return None

    def set_group_layout(self, layout: Any) -> None:
        """Use *layout*'s pane sizes for the shown group, where its shape
        fits the group's; rebuilds the view."""
        group = self._node
        view = self._group_view
        if group is None or view is None:
            return
        self._drop_group_view()
        self._group_layouts[view.group_uid] = layout
        self._build_group_view(group)

    def _build_group_view(self, group: Any) -> None:
        from weave.group.panel import GroupPanel

        if hasattr(self, "_park_placeholder"):
            self._park_placeholder()
        old = self._body.layout()
        if old is not None:
            dummy = QWidget()
            dummy.setLayout(old)
            dummy.deleteLater()
        layout = QVBoxLayout(self._body)
        layout.setContentsMargins(0, 0, 0, 0)
        view = GroupPanel(group, self._body,
                          sizes_from=self._group_layouts.get(group.unique_id))
        layout.addWidget(view)
        self._group_view = view

    def _drop_group_view(self) -> None:
        view, self._group_view = self._group_view, None
        if view is None or not _cpp_is_valid(view):
            return
        tree = view.to_tree()
        if tree is not None:
            self._group_layouts[view.group_uid] = tree
        view.release()
        view.hide()
        view.deleteLater()

    def _on_group_left_scene(self, group: Any) -> None:
        """The bound group left the canvas: follow its successor, if one
        comes, one event-loop turn later."""
        canvas = self._lifetime_scene
        uid = group.unique_id
        self._unwatch_node_lifetime(group)
        context = cast(QObject, self)      # a NodePanel: the timer dies with it
        QTimer.singleShot(0, context, lambda: self._follow_group(canvas, uid, group))

    def _follow_group(self, canvas: Any, uid: str, old: Any) -> None:
        if self._node is not old:          # rebound meanwhile
            return
        successor = None
        if canvas is not None and _cpp_is_valid(canvas):
            from weave.group.ops import find_group
            successor = find_group(canvas, uid)
        if successor is old:               # back on the canvas: keep watching
            self._watch_node_lifetime(old)
            return
        if successor is None:
            self._on_linked_node_destroyed()
            return
        static, pinned = self._static, self._pinned
        self._static = self._pinned = False
        self._unbind_internal()
        self.bind_node(successor, static=static)
        if pinned:
            self._header.set_pin_checked(True)
            self._on_pin_toggled(True)
