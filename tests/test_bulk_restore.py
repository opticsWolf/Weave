# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Regression test: bulk node deletion must restore cleanly on undo.

Builds a chain of nodes with connections, deletes them all through the
same path the app uses (CanvasCommandsMixin._remove_nodes), undoes,
and verifies every node and every connection is back and the dataflow
still evaluates end to end.
"""

from __future__ import annotations

import os
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

N_NODES = 12


def _process_events(ms: int = 80) -> None:
    from PySide6.QtCore import QEventLoop, QTimer

    loop = QEventLoop()
    QTimer.singleShot(ms, loop.quit)
    loop.exec()


def test_bulk_delete_restore():
    from PySide6.QtWidgets import QApplication

    app = QApplication.instance() or QApplication([])

    from weave.node.base import BaseControlNode
    from weave.canvas.core import Canvas
    from weave.evalcontext import get_eval_context
    from weave.registry import register_node
    from weave.node.port_utils import ConnectionFactory

    @register_node
    class BulkAddOne(BaseControlNode):
        node_class = "Test"
        node_subclass = "Bulk"

        def __init__(self, title: str = "BulkAddOne", **kw):
            super().__init__(title, **kw)
            self.add_input("in", datatype="any")
            self.add_output("out", datatype="any")

        def compute(self, inputs):
            return {"out": (inputs.get("in") or 0) + 1}

    canvas = Canvas()
    ctx = get_eval_context(canvas)
    provider = canvas._context_menu_provider
    um = canvas.undo_manager

    # ── Build chain: n0 → n1 → … → n11 ──────────────────────────────
    nodes = []
    for i in range(N_NODES):
        n = BulkAddOne(f"n{i}")
        canvas.add_node(n, (i * 120, 0))
        nodes.append(n)
    for a, b in zip(nodes, nodes[1:], strict=False):  # pairwise: unequal by design
        assert ConnectionFactory.create(canvas, a.outputs[0], b.inputs[0])
    _process_events(150)

    tail = nodes[-1]
    assert tail.request_data("out") == N_NODES, "chain must evaluate before delete"
    uids = [n.get_uuid_string() for n in nodes]

    # ── Delete everything through the app path ──────────────────────
    deleted = provider._remove_nodes(list(nodes))
    assert deleted == N_NODES, f"expected {N_NODES} deletions, got {deleted}"
    _process_events(150)
    assert len(canvas._node_manager.nodes) == 0, "all nodes must be gone"

    # Wait until the undo manager has finished its macro bookkeeping.
    for _ in range(20):
        if um.can_undo and not um._in_macro:
            break
        _process_events(60)
    assert um.can_undo, "deletion must be undoable"

    # ── Undo and verify complete restoration ────────────────────────
    assert um.undo(), "undo must succeed"
    for _ in range(30):
        _process_events(80)
        if not um._restoring and ctx.is_idle:
            break

    from weave.canvas.undo_commands import resolve_node_by_uuid
    restored = [resolve_node_by_uuid(canvas, uid) for uid in uids]
    missing = [uid[:8] for uid, node in zip(uids, restored, strict=True) if node is None]
    assert not missing, f"nodes missing after undo: {missing}"
    assert len(canvas._node_manager.nodes) == N_NODES, (
        f"expected {N_NODES} nodes, got {len(canvas._node_manager.nodes)}")

    # Every chain connection must be back.
    for i, node in enumerate(restored[:-1]):
        traces = node.outputs[0].connected_traces
        assert traces, f"n{i} lost its outgoing connection after undo"

    # And the dataflow must still work end to end.
    new_tail = restored[-1]
    for _ in range(20):
        _process_events(80)
        if new_tail.request_data("out") == N_NODES and ctx.is_idle:
            break
    assert new_tail.request_data("out") == N_NODES, (
        f"chain must re-evaluate after restore, got {new_tail.request_data('out')}")

    print("OK: bulk delete/restore test passed")


def test_bulk_delete_restore_widget_nodes():
    """Same flow with real widget-bearing threaded nodes, one of them
    deleted mid-compute (countdown timer running)."""
    from PySide6.QtWidgets import QApplication

    app = QApplication.instance() or QApplication([])

    from weave.canvas.core import Canvas
    from weave.canvas.undo_commands import resolve_node_by_uuid
    from weave.library.basic import FloatInputNode
    from weave.spec.registration import canvas_class
    from weave.library.countdown_timer import CountdownTimerNode
    from weave.spec.registration import canvas_class
    from weave.evalcontext import get_eval_context

    canvas = Canvas()
    ctx = get_eval_context(canvas)
    provider = canvas._context_menu_provider
    um = canvas.undo_manager

    nodes = []
    for i in range(6):
        n = canvas_class(FloatInputNode)()
        canvas.add_node(n, (i * 140, 0))
        nodes.append(n)

    timer = canvas_class(CountdownTimerNode)()
    canvas.add_node(timer, (0, 200))
    nodes.append(timer)
    _process_events(200)

    # Start the countdown so the timer node is COMPUTING at delete time.
    try:
        timer.execute()
        _process_events(120)
    except Exception as e:
        raise AssertionError(f"countdown execute failed: {e}") from e

    uids = [n.get_uuid_string() for n in nodes]

    deleted = provider._remove_nodes(list(nodes))
    assert deleted == len(nodes)
    _process_events(200)

    for _ in range(30):
        if um.can_undo and not um._in_macro:
            break
        _process_events(80)
    assert um.can_undo, "widget-node deletion must be undoable"

    assert um.undo(), "undo must succeed (exception during restore?)"
    for _ in range(40):
        _process_events(80)
        if not um._restoring and ctx.is_idle:
            break

    restored = [resolve_node_by_uuid(canvas, uid) for uid in uids]
    missing = [uid[:8] for uid, node in zip(uids, restored, strict=True) if node is None]
    assert not missing, f"widget nodes missing after undo: {missing}"

    # The restored timer must not claim to be computing (bug 1) and
    # must not run a pulse animation.
    new_timer = restored[-1]
    from weave.node.enums import NodeState
    assert new_timer._state != NodeState.COMPUTING, (
        "restored node must not be in COMPUTING state")
    anim = getattr(new_timer, '_pulse_anim', None) or getattr(
        new_timer, '_computing_anim', None)
    if anim is not None and hasattr(anim, 'state'):
        from PySide6.QtCore import QAbstractAnimation
        assert anim.state() != QAbstractAnimation.State.Running, (
            "restored node must not run the computing pulse animation")

    print("OK: widget-node bulk delete/restore test passed")


if __name__ == "__main__":
    failures = 0
    for fn in (test_bulk_delete_restore, test_bulk_delete_restore_widget_nodes):
        try:
            fn()
        except AssertionError as e:
            failures += 1
            print(f"FAIL {fn.__name__}: {e}", file=sys.stderr)
    sys.exit(1 if failures else 0)
