# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only
"""

from weave.node.port_utils import ConnectionFactory, PortUtils
from weave.canvas.states.utils import ItemResolver, get_movable_nodes
from weave.logger import get_logger

log = get_logger("ShakeGestureRouter")

class ShakeGestureRouter:
    """
    Decoupled utility to process intensive gesture validation & disconnect operations.
    Solves CC=23 Anti-Pattern from original framework default state.
    """
    @staticmethod
    def trigger_shake_disconnect(canvas, drag_started_pos, build_safe_tuples_fn, push_cmd_fn):
        from weave.canvas.undo_commands import RemoveConnectionsCommand
        from weave.canvas.undo_manager import UndoManager

        nodes = []
        if drag_started_pos is not None:
            under = ItemResolver.resolve_node_at(canvas, drag_started_pos)
            if under is not None and under in get_movable_nodes([under]):
                nodes = [under]

        if not nodes:
            nodes = get_movable_nodes(canvas.selectedItems())

        if not nodes:
            return

        traces = set()
        affected_input_ports = []
        for node in nodes:
            for attr in ("inputs", "outputs"):
                for port in getattr(node, attr, []):
                    for trace in list(getattr(PortUtils.resolve_alias(port), "connected_traces", [])):
                        if trace not in traces:
                            traces.add(trace)
                            target = getattr(trace, "target", None)
                            if target is not None:
                                affected_input_ports.append(target)

        if not traces:
            return

        tuples = build_safe_tuples_fn(traces)
        mgr = UndoManager.of(canvas)

        if mgr:
            mgr.begin_macro(f"Shake disconnect {len(traces)} traces")

        removed = 0
        for trace in traces:
            ConnectionFactory.remove(trace, trigger_compute=False)
            removed += 1

        seen = set()
        for port in affected_input_ports:
            node = getattr(port, "node", None)
            if node is not None and id(node) not in seen:
                seen.add(id(node))
                if hasattr(node, "set_dirty"):
                    node.set_dirty("disconnect")
                elif hasattr(node, "evaluate"):
                    node.evaluate()

        if removed:
            log.info(f"Shake disconnected {removed} traces")
            if tuples:
                push_cmd_fn(RemoveConnectionsCommand(tuples))

        if mgr:
            mgr.end_macro()
