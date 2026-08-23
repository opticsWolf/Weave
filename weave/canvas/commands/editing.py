# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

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
            cloned = self._canvas.clone_nodes(selected_nodes)
        else:
            cloned = self._canvas.clone_nodes([root_node])

        self._push_duplicate_commands(cloned)

    def cmd_duplicate_selected(self) -> None:
        """Duplicate all currently selected movable nodes."""
        nodes = self._get_movable_selected()
        if not nodes:
            return
        cloned = self._canvas.clone_nodes(nodes)
        self._push_duplicate_commands(cloned)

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

    def cmd_delete_selected(self) -> int:
        """Delete all currently selected movable nodes. Returns deletion count."""
        nodes = self._get_movable_selected()
        if not nodes:
            return 0
        return self._remove_nodes(nodes)

    def cmd_disconnect_selected(self) -> int:
        """Disconnect all traces from selected nodes without deleting them.

        Returns the number of traces removed.
        """
        from weave.node.port_utils import ConnectionFactory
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
                    for trace in list(getattr(port, 'connected_traces', [])):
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
        """Remove nodes via Canvas.remove_node (emits ``node_removed``). Returns count."""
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
