# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

EditCommandsMixin
-----------------
Graph editing: select / duplicate / delete / disconnect nodes,
z-order, header colour, and the undo/redo entry points.
"""

from typing import List

from PySide6.QtWidgets import QGraphicsItem

from weave.canvas.commands.base import (
    CommandsBase, HAS_NODE_COMPONENTS, NodeTrace, DragTrace, log,
)
from weave.canvas.undo_commands import get_node_uid


class EditCommandsMixin(CommandsBase):
    """Node editing commands and undo/redo dispatch."""

    # =========================================================================
    # PUBLIC COMMAND API
    # =========================================================================

    def cmd_clear_canvas(self) -> None:
        """Remove all managed nodes and close all panels (undoable)."""
        from weave.canvas.undo_commands import (
            RemoveNodesCommand, capture_node_snapshot, capture_node_connections,
        )
        self.cmd_close_all_panels()

        # Groups first: their bodies hold the members' widgets.
        from weave.group.ops import groups_on
        groups = groups_on(self._canvas)
        if groups:
            self._undo_manager.begin_macro("Clear canvas")
            try:
                for group in groups:
                    self.cmd_ungroup(group)
                self.cmd_clear_canvas()
            finally:
                self._undo_manager.end_macro()
            return

        # Collect all movable, non-trace nodes currently on the canvas.
        all_nodes = [
            item for item in self._canvas.items()
            if (item.flags() & QGraphicsItem.GraphicsItemFlag.ItemIsMovable)
            and not (HAS_NODE_COMPONENTS and isinstance(item, (NodeTrace, DragTrace)))
        ]

        if not all_nodes:
            self._canvas.clearSelection()
            return

        # Snapshot state BEFORE removal so the command can restore it on undo.
        snapshots = []
        all_conns = []
        seen_conns: set = set()
        for node in all_nodes:
            if node.scene() != self._canvas:
                continue
            snapshots.append(capture_node_snapshot(node))
            for conn in capture_node_connections(self._canvas, node):
                if conn not in seen_conns:
                    all_conns.append(conn)
                    seen_conns.add(conn)

        # Perform the actual removal via NodeManager.
        if hasattr(self._canvas, '_node_manager'):
            self._canvas._node_manager.clear_all()
        self._canvas.clearSelection()

        # Push a single undoable command covering all removed nodes.
        if snapshots:
            self._undo_manager.push(
                RemoveNodesCommand(snapshots, all_conns, self._get_registry_map())
            )

    def cmd_select_all(self) -> None:
        """Select all movable nodes in the scene."""
        for item in self._canvas.items():
            is_movable = item.flags() & QGraphicsItem.GraphicsItemFlag.ItemIsMovable
            is_trace = HAS_NODE_COMPONENTS and isinstance(item, (NodeTrace, DragTrace))
            if is_movable and not is_trace:
                item.setSelected(True)

    def cmd_duplicate(self, target_item: QGraphicsItem) -> None:
        """
        Duplicate the target node (or all selected nodes if target is part
        of a multi-selection).
        """
        root_node = self._resolve_root(target_item)
        if root_node is None:
            return
        if not (root_node.flags() & QGraphicsItem.GraphicsItemFlag.ItemIsMovable):
            return
        if HAS_NODE_COMPONENTS and isinstance(root_node, (NodeTrace, DragTrace)):
            return

        selected_nodes = self._get_movable_selected()
        if root_node in selected_nodes and len(selected_nodes) > 1:
            nodes = selected_nodes
        else:
            nodes = [root_node]
        self._duplicate(nodes)

    def cmd_duplicate_selected(self) -> None:
        """Duplicate all currently selected movable nodes."""
        self._duplicate(self._get_movable_selected())

    def _duplicate(self, nodes) -> None:
        """Clone *nodes* as one undo step.  A group is duplicated as
        clones of its members grouped the same way."""
        from weave.group.node import is_group_node

        groups = [n for n in nodes if is_group_node(n)]
        plain = [n for n in nodes if not is_group_node(n)]
        for group in groups:
            plain.extend(group.members.values())
        if not plain:
            return
        if not groups:
            self._push_duplicate_commands(self._canvas.clone_nodes(plain))
            return

        from weave.group.commands import GroupNodesCommand
        from weave.group.persist import duplicate_groups

        self._undo_manager.begin_macro("Duplicate")
        try:
            clone_map: dict = {}
            cloned = self._canvas.clone_nodes(plain, clone_map)
            self._push_duplicate_commands(cloned)
            copies = duplicate_groups(self._canvas, groups, clone_map)
            for dup in copies:
                self._undo_manager.push(GroupNodesCommand(dup.current_spec()))
        finally:
            self._undo_manager.end_macro()

        self._canvas.clearSelection()
        for node in cloned:
            if getattr(node, "_group", None) is None:
                node.setSelected(True)
        for dup in copies:
            dup.setSelected(True)

    def _push_duplicate_commands(self, cloned) -> None:
        """Push AddNodeCommands (one compound if several) for cloned nodes."""
        from weave.canvas.undo_commands import (
            AddNodeCommand, CompoundCommand, capture_node_snapshot,
        )
        if not cloned:
            return
        reg = self._get_registry_map()
        cmds = []
        for node in cloned:
            uid, cls_name, state, pos = capture_node_snapshot(node)
            cmds.append(AddNodeCommand(cls_name, state, uid, pos, reg))
        if len(cmds) == 1:
            self._undo_manager.push(cmds[0])
        else:
            self._undo_manager.push(CompoundCommand(cmds, "Duplicate nodes"))

    def cmd_delete(self, target_item: QGraphicsItem) -> None:
        """
        Delete the target node (or all selected nodes if target is part
        of a multi-selection).
        """
        root_node = self._resolve_root(target_item)
        if root_node is None or root_node.scene() != self._canvas:
            return

        selected_nodes = self._get_movable_selected()
        if root_node in selected_nodes and len(selected_nodes) > 1:
            nodes_to_delete = selected_nodes
        else:
            nodes_to_delete = [root_node]

        self._remove_nodes(nodes_to_delete)

    # ── Groups (docs/NODE_GROUPS_PLAN.md) ────────────────────────────

    def can_group_selected(self) -> bool:
        from weave.group.ops import can_group
        return can_group(self._get_movable_selected())

    def cmd_group_selected(self):
        """Group the selected nodes into one group node (undoable).

        Grouping enables every bypassed or disabled member; undo gives
        each its state back.  The group takes the header colour of its
        top-left member, and so do the other members (undo gives each
        its colour back).  Returns the group node, or ``None`` if the
        selection can't be grouped.
        """
        from weave.canvas.undo_commands import NodePropertyCommand
        from weave.engine.enums import NodeState
        from weave.group.commands import GroupNodesCommand
        from weave.group.ops import group_nodes
        nodes = self._get_movable_selected()
        if not self.can_group_selected():
            return None
        off = (NodeState.PASSTHROUGH, NodeState.DISABLED)
        enabled = [(get_node_uid(n), n.state, NodeState.NORMAL)
                   for n in nodes if n.state in off]
        self._undo_manager.begin_macro(f"Group {len(nodes)} nodes")
        try:
            for node in nodes:
                if node.state in off:
                    node.set_state(NodeState.NORMAL)
            if enabled:
                self._undo_manager.push(NodePropertyCommand(enabled, "set_state", "Enable members"))
            recoloured = self._match_group_color(nodes)
            if recoloured:
                self._undo_manager.push(NodePropertyCommand(
                    recoloured, "set_header_color_by_index", "Colour members"))
            group = group_nodes(self._canvas, nodes)
            self._undo_manager.push(GroupNodesCommand(group.current_spec()))
        finally:
            self._undo_manager.end_macro()
        return group

    @staticmethod
    def _match_group_color(nodes) -> list:
        """Give *nodes* the header colour the group will have (that of
        the top-left node, ``group.ops.color_source``).

        Returns ``(uid, old, new)`` palette-index changes for the nodes
        that changed.
        """
        from weave.group.ops import color_source
        index = getattr(color_source(nodes), "_header_color_index", None)
        changes = []
        for node in nodes:
            old = getattr(node, "_header_color_index", None)
            if old != index and hasattr(node, "set_header_color_by_index"):
                node.set_header_color_by_index(index)
                changes.append((get_node_uid(node), old, index))
        return changes

    def cmd_ungroup(self, group) -> None:
        """Dissolve *group* back into its members (undoable)."""
        from weave.group.commands import UngroupCommand
        from weave.group.ops import ungroup
        spec = ungroup(self._canvas, group)
        self._undo_manager.push(UngroupCommand(spec))

    def cmd_configure_group(self, group) -> None:
        """Open *group*'s configuration dialog; OK applies it as one undo step."""
        from weave.group.dialog import GroupConfigDialog
        views = self._canvas.views()
        parent = views[0].window() if views else None
        dialog = GroupConfigDialog(group, parent)
        if dialog.exec():
            self.cmd_edit_group(group, dialog.edit())

    def cmd_edit_group(self, group, edit):
        """Apply a :class:`~weave.group.edit.GroupEdit` (undoable).

        Returns the rebuilt group, or ``None`` if it was dissolved.
        """
        from weave.group.edit import apply_edit
        return apply_edit(self._canvas, group, edit, self._undo_manager)

    def cmd_ungroup_selected(self) -> int:
        """Dissolve every selected group. Returns how many."""
        from weave.group.node import is_group_node
        groups = [n for n in self._get_movable_selected() if is_group_node(n)]
        if len(groups) > 1:
            self._undo_manager.begin_macro(f"Ungroup {len(groups)} groups")
        try:
            for group in groups:
                self.cmd_ungroup(group)
        finally:
            if len(groups) > 1:
                self._undo_manager.end_macro()
        return len(groups)

    def cmd_delete_selected(self) -> int:
        """Delete all currently selected movable nodes. Returns deletion count."""
        nodes = self._get_movable_selected()
        if not nodes:
            return 0
        return self._remove_nodes(nodes)

    def cmd_disconnect_selected(self) -> int:
        """Disconnect all traces from selected nodes without deleting them.

        Returns the number of traces removed.  A group's are the traces on
        its alias ports' members, i.e. its wires to the outside.
        """
        from weave.node.port_utils import ConnectionFactory, PortUtils
        from weave.canvas.undo_commands import RemoveConnectionsCommand

        selected = self._canvas.selectedItems()
        if not selected:
            return 0

        nodes = [
            item for item in selected
            if (item.flags() & QGraphicsItem.GraphicsItemFlag.ItemIsMovable)
            and not (HAS_NODE_COMPONENTS and isinstance(item, (NodeTrace, DragTrace)))
        ]
        if not nodes:
            return 0

        # Capture connection tuples BEFORE removing
        seen: set = set()
        conn_tuples = []
        traces_to_remove: set = set()
        for node in nodes:
            for port_attr in ('inputs', 'outputs'):
                for port in getattr(node, port_attr, []):
                    for trace in list(getattr(PortUtils.resolve_alias(port), 'connected_traces', [])):
                        if id(trace) in seen:
                            continue
                        seen.add(id(trace))
                        traces_to_remove.add(trace)

                        src = getattr(trace, 'source', None)
                        dst = getattr(trace, 'target', None)
                        if src and dst:
                            src_node = getattr(src, 'node', None)
                            dst_node = getattr(dst, 'node', None)
                            if src_node and dst_node:
                                conn_tuples.append((
                                    get_node_uid(src_node),
                                    getattr(src, 'name', ''),
                                    get_node_uid(dst_node),
                                    getattr(dst, 'name', '')
                                ))

        removed = 0
        for trace in traces_to_remove:
            try:
                ConnectionFactory.remove(trace, trigger_compute=True)
                removed += 1
            except RuntimeError:
                pass

        if removed and conn_tuples:
            self._undo_manager.push(RemoveConnectionsCommand(conn_tuples))
        return removed

    # ── Undo / Redo ─────────────────────────────────────────────────────

    def cmd_undo(self) -> bool:
        """Undo the last graph-state change."""
        return self._undo_manager.undo()

    def cmd_redo(self) -> bool:
        """Redo the previously undone change."""
        return self._undo_manager.redo()

    def cmd_push(self, cmd) -> None:
        """Push a command onto the undo stack.

        Called by ``DefaultInteractionState`` and ``Canvas`` when they
        construct granular undo commands (e.g. ``MoveNodesCommand``).
        """
        self._undo_manager.push(cmd)

    @property
    def can_undo(self) -> bool:
        """True when there is at least one command to undo."""
        return self._undo_manager.can_undo

    @property
    def can_redo(self) -> bool:
        """True when there is at least one command to redo."""
        return self._undo_manager.can_redo

    def cmd_bring_to_front(self, target_item: QGraphicsItem) -> None:
        """Bring the target item to the front of the z-order."""
        root_node = self._resolve_root(target_item)
        if root_node and hasattr(self._canvas, '_orchestrator'):
            self._canvas._orchestrator.bring_to_front(root_node)

    def cmd_change_header_color(self, nodes: List[QGraphicsItem], color) -> None:
        """Apply ``color`` to the header of all ``nodes``."""
        from weave.canvas.undo_commands import NodePropertyCommand
        changes = []
        for node in nodes:
            uid = get_node_uid(node)
            old_color = getattr(node, '_header_bg', None)
            changes.append((uid, old_color, color))
            if hasattr(node, 'set_config'):
                node.set_config(header_bg=color)
            else:
                node.update()
        if changes:
            self._undo_manager.push(NodePropertyCommand(
                changes, 'set_config', 'Change header color',
            ))

    # =========================================================================
    # BACKWARD-COMPATIBLE ALIASES (used by existing action connections)
    # =========================================================================

    def _on_clear_canvas_triggered(self) -> None:
        self.cmd_clear_canvas()

    def _on_select_all(self) -> None:
        self.cmd_select_all()

    def _on_duplicate_triggered(self, target_item: QGraphicsItem) -> None:
        self.cmd_duplicate(target_item)

    def _on_delete_triggered(self, target_item: QGraphicsItem) -> None:
        self.cmd_delete(target_item)

    def _on_bring_to_front(self, target_item: QGraphicsItem) -> None:
        self.cmd_bring_to_front(target_item)

    def _on_change_header_color(self, nodes, color) -> None:
        self.cmd_change_header_color(nodes, color)

    # =========================================================================
    # PRIVATE HELPERS
    # =========================================================================

    def _remove_nodes(self, nodes: List[QGraphicsItem]) -> int:
        """Remove nodes via Canvas.remove_node (emits ``node_removed``). Returns count.

        A group is dissolved first and its members deleted with the rest,
        all as one undo step: the group's body holds the members' widgets,
        which must go back to them before anything is removed.
        """
        from weave.group.node import is_group_node
        groups = [n for n in nodes if is_group_node(n) and n.scene() == self._canvas]
        if groups:
            self._undo_manager.begin_macro(f"Delete {len(nodes)} nodes")
            try:
                rest = [n for n in nodes if not is_group_node(n)]
                for group in groups:
                    rest.extend(group.members.values())
                    self.cmd_ungroup(group)
                return self._remove_nodes(rest) + len(groups)
            finally:
                self._undo_manager.end_macro()

        from weave.canvas.undo_commands import (
            RemoveNodesCommand, capture_node_snapshot, capture_node_connections,
        )
        # Capture state BEFORE removal for undo
        snapshots = []
        all_conns = []
        seen_conns: set = set()
        for node in nodes:
            if node.scene() != self._canvas:
                continue
            snapshots.append(capture_node_snapshot(node))
            for conn in capture_node_connections(self._canvas, node):
                if conn not in seen_conns:
                    all_conns.append(conn)
                    seen_conns.add(conn)

        # Perform deletion
        count = 0
        for node in nodes:
            if node.scene() != self._canvas:
                continue
            if hasattr(node, 'remove_all_connections'):
                node.remove_all_connections()
            try:
                self._canvas.remove_node(node)
                count += 1
            except RuntimeError as e:
                log.debug(f"Node already removed: {e}")

        if count and snapshots:
            self._undo_manager.push(
                RemoveNodesCommand(snapshots, all_conns, self._get_registry_map())
            )
        return count
