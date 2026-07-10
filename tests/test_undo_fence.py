# -*- coding: utf-8 -*-
"""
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

    from weave.node.basenode import ActiveNode
    from weave.canvas.canvas_core import Canvas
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


if __name__ == "__main__":
    try:
        test_undo_fence_decoupling()
    except AssertionError as e:
        print(f"FAIL: {e}", file=sys.stderr)
        sys.exit(1)
