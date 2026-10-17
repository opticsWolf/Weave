# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

The only Qt in the Rust undo path: a timer that steps the history clock.

``weave_core::history`` decides everything the Python ``UndoManager``
decides with its timers -- when a macro closes, when a restore has
settled, when the merge window expires -- but it never waits on its own.
This object calls :meth:`RustDocument.tick` from the Qt event loop and
hands it the canvas fence (``EvaluationContext.count``) for evaluations
that still run as Qt workers rather than engine jobs.

Fast while something is pending (0 ms), slow while idle (``idle_ms``),
like the Python manager's event-driven wakeup with a slow poll behind it.
"""
from __future__ import annotations

from typing import Any, Callable, Optional

from PySide6.QtCore import QObject, QTimer

__all__ = ["HistoryPump"]


class HistoryPump(QObject):
    def __init__(self, document: Any, host_fence: Optional[Callable[[], int]] = None,
                 idle_ms: int = 250, parent: Optional[QObject] = None) -> None:
        super().__init__(parent)
        self.document = document
        self.host_fence = host_fence or (lambda: 0)
        self.idle_ms = idle_ms
        self._timer = QTimer(self)
        self._timer.setSingleShot(True)
        self._timer.timeout.connect(self._step)
        self.ticks = 0

    @classmethod
    def for_canvas(cls, document: Any, canvas: Any, **kw: Any) -> "HistoryPump":
        """Count the canvas fence (Qt workers) as well as engine jobs."""
        from weave.evalcontext import get_eval_context

        def fence() -> int:
            ctx = get_eval_context(canvas)
            return ctx.count if ctx is not None else 0
        return cls(document, fence, parent=canvas, **kw)

    def start(self) -> None:
        self._timer.start(0)

    def stop(self) -> None:
        self._timer.stop()

    def poke(self) -> None:
        """Something happened (an edit, a compute finished): step soon."""
        self._timer.start(0)

    def _busy(self) -> bool:
        d = self.document
        return bool(d.in_macro or d.restoring)

    def _step(self) -> None:
        self.ticks += 1
        self.document.tick(self.host_fence())
        self._timer.start(0 if self._busy() else self.idle_ms)
