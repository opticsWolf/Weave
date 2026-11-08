# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Regression test: undo must not stall behind an unrelated long compute.

Reproduces the field failure where undoing ToggleMinimize sat behind a
worker's fence token for ~58s, dropping user input via 'push BLOCKED'.
UI-only commands (affects_dataflow=False) must finalize immediately
even while the fence is held; dataflow commands still wait for the
fence and resume promptly when it clears.
"""

from __future__ import annotations

import os
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))


def _process_events(ms: int = 60) -> None:
    from PySide6.QtCore import QEventLoop, QTimer

    loop = QEventLoop()
    QTimer.singleShot(ms, loop.quit)
    loop.exec()


def test_undo_fence_decoupling():
    from PySide6.QtCore import QPointF
    from PySide6.QtWidgets import QApplication

    app = QApplication.instance() or QApplication([])

    from weave.node.base import ActiveNode
    from weave.canvas.core import Canvas
    from weave.canvas.undo_commands import (
        MoveNodesCommand, ToggleMinimizeCommand, UndoCommand,
    )
    from weave.evalcontext import get_eval_context

    canvas = Canvas()
    ctx = get_eval_context(canvas)
    um = canvas.undo_manager  # owned by the Canvas since Phase 3.2
    assert um is not None

    node = ActiveNode("N")
    canvas.add_node(node, (0, 0))
    _process_events()
    uid = node.get_uuid_string()

    # Simulate an unrelated long-running compute holding the fence.
    ctx.acquire()
    assert ctx.count == 1

    # ── UI-only undo must finish while the fence is held ────────────
    um._undo_stack.append(
        MoveNodesCommand({uid: (QPointF(0, 0), QPointF(50, 50))}))
    assert um.undo()
    _process_events(120)
    assert not um._restoring, (
        "UI-only undo must not wait on an unrelated fence")

    um._undo_stack.append(ToggleMinimizeCommand([(uid, False)]))
    assert um.undo()
    _process_events(120)
    assert not um._restoring, "ToggleMinimize undo must skip the fence wait"

    # ── Dataflow undo still waits for the fence… ────────────────────
    class FakeDataflowCommand(UndoCommand):
        def undo(self, canvas) -> None:
            pass

        def redo(self, canvas) -> None:
            pass

    assert FakeDataflowCommand.affects_dataflow is True
    um._undo_stack.append(FakeDataflowCommand())
    assert um.undo()
    _process_events(120)
    assert um._restoring, "dataflow undo must wait while the fence is held"

    # …and resumes promptly once the compute finishes.
    ctx.release()
    _process_events(200)
    assert not um._restoring, "restore must finalize once the fence clears"
    assert ctx.is_idle

    print("OK: undo fence decoupling tests passed")


def test_fence_leak_recovery():
    """A leaked fence token (positive count, no live holder) must be
    repaired by the breaker's holder audit instead of degrading every
    future restore to a ~10 s timeout."""
    from PySide6.QtWidgets import QApplication

    app = QApplication.instance() or QApplication([])  # noqa: F841

    from weave.canvas.core import Canvas
    from weave.canvas.undo_commands import UndoCommand
    from weave.evalcontext import get_eval_context

    canvas = Canvas()
    ctx = get_eval_context(canvas)
    um = canvas.undo_manager
    um._max_fence_retries = 2  # shorten the breaker budget for the test

    # Orphan token: acquired on the context, owned by no node.
    ctx.acquire()
    assert ctx.count == 1

    class FakeDataflowCommand(UndoCommand):
        def undo(self, canvas) -> None:
            pass

        def redo(self, canvas) -> None:
            pass

    um._undo_stack.append(FakeDataflowCommand())
    assert um.undo()
    for _ in range(20):
        _process_events(200)
        if not um._restoring and ctx.count == 0:
            break

    assert ctx.count == 0, "breaker audit must force-reset a provably leaked fence"
    assert not um._restoring, "restore must finalize after the audit repair"

    print("OK: fence leak recovery test passed")


def test_worker_deleted_runtimeerror_releases_fence():
    """A compute() raising a Qt 'already deleted' RuntimeError must not
    leak the worker's fence token (the worker signals cancelled instead
    of returning silently)."""
    from PySide6.QtWidgets import QApplication

    app = QApplication.instance() or QApplication([])  # noqa: F841

    from weave.canvas.core import Canvas
    from weave.node.threaded import ThreadedNode
    from weave.evalcontext import get_eval_context

    canvas = Canvas()
    ctx = get_eval_context(canvas)

    class DeletedTouchingNode(ThreadedNode):
        def __init__(self):
            super().__init__("DeletedToucher")
            self.add_output("out", datatype="any")

        def compute(self, inputs):
            raise RuntimeError("Internal C++ object (PySide6.QtWidgets."
                               "QGraphicsProxyWidget) already deleted.")

    node = DeletedTouchingNode()
    canvas.add_node(node, (0, 0))
    node.set_dirty("test")

    for _ in range(30):
        _process_events(100)
        if ctx.count == 0 and not node._is_computing:
            break

    assert ctx.count == 0, (
        "fence must be released when compute dies on a deleted Qt object")
    assert not node._is_computing

    print("OK: worker deleted-RuntimeError fence release test passed")


if __name__ == "__main__":
    try:
        test_undo_fence_decoupling()
        test_fence_leak_recovery()
        test_worker_deleted_runtimeerror_releases_fence()
    except AssertionError as e:
        print(f"FAIL: {e}", file=sys.stderr)
        sys.exit(1)
