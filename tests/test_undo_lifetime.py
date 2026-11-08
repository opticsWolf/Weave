# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Deferred undo callbacks outlive the scene that scheduled them.

``UndoManager`` schedules six callbacks with a bare
``QTimer.singleShot(0, self._method)``.  A bare single-shot is owned by
nobody the scene can take with it, so every one of them survives the
scene it was scheduled for and fires afterwards regardless — and then
touches ``self._canvas``.  Closing a window while a restore is still
settling is enough to reach it, and if the collector happens to be
running when it raises, the interpreter aborts rather than reporting a
traceback.
"""

from __future__ import annotations

import os
import sys

import pytest

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

DEFERRED = [
    "_do_fence_wakeup",
    "_try_close_macro",
    "_finish_restore_ui_only",
    "_try_finish_restore",
    "_restore_final_check",
    "_exit_quiescence",
]


@pytest.fixture
def orphaned_manager():
    """An undo manager whose scene has been destroyed under it."""
    import shiboken6
    from PySide6.QtWidgets import QApplication

    QApplication.instance() or QApplication([])
    from weave.canvas.core import Canvas

    scene = Canvas()
    manager = scene.undo_manager
    # The states each callback would otherwise bail out of early, so the
    # test reaches the canvas access rather than an unrelated guard.
    manager._restoring = True
    manager._in_macro = True
    manager._macro_check_scheduled = True
    manager._restore_check_scheduled = True

    shiboken6.delete(scene)
    QApplication.processEvents()
    return manager


@pytest.mark.parametrize("name", DEFERRED)
def test_a_deferred_callback_survives_its_scene(orphaned_manager, name):
    getattr(orphaned_manager, name)()


def test_the_scene_is_really_gone(orphaned_manager):
    """Otherwise the test above would pass for the wrong reason."""
    assert orphaned_manager._canvas_alive() is False
