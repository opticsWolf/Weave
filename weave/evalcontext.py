# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

EvaluationContext — the single owner of scene-wide evaluation state.

Historically the eval fence (``scene._eval_fence``) and the restore
flag (``scene._restoring``) were ad-hoc attributes injected onto the
``QGraphicsScene`` and read with ``getattr`` defaults from eleven
different modules.  This class encapsulates both with real invariants:

* ``acquire()`` / ``release()`` — counting fence around in-flight
  evaluations.  ``release()`` emits :attr:`idle` when the count
  returns to zero and never lets the count go negative.
* ``restore_batch()`` — re-entrant context manager marking a batch
  restore (deserialize, clone, undo/redo) so restore-aware code can
  suppress premature evaluations.
* ``force_reset()`` — circuit-breaker escape hatch for a leaked
  fence; logs loudly so leaks stay visible.

The context lives on the scene as ``scene.eval_context``.  Use
:func:`ensure_eval_context` from code that may run on a plain
``QGraphicsScene`` (tests, demos) — it attaches a context on demand.
"""

from __future__ import annotations

from contextlib import contextmanager
from typing import Iterator, Optional

from PySide6.QtCore import QObject, Signal

from weave.logger import get_logger

log = get_logger("EvalContext")


class EvaluationContext(QObject):
    """Owns the eval fence counter and the batch-restore flag for one scene."""

    #: Emitted when the fence count returns to zero.
    idle = Signal()

    def __init__(self, parent: Optional[QObject] = None) -> None:
        super().__init__(parent)
        self._count: int = 0
        self._restore_depth: int = 0

    # ── Fence ────────────────────────────────────────────────────────

    @property
    def count(self) -> int:
        """Number of currently held fence tokens."""
        return self._count

    @property
    def is_idle(self) -> bool:
        return self._count == 0

    def acquire(self) -> None:
        """Take one fence token (an evaluation is in flight)."""
        self._count += 1

    def release(self) -> None:
        """Return one fence token; emits :attr:`idle` at zero.

        Releasing an already-idle fence is logged (it indicates an
        acquire/release imbalance) but does not go negative.
        """
        if self._count <= 0:
            log.warning("EvaluationContext.release() called while idle — "
                        "acquire/release imbalance upstream.")
            self._count = 0
            return
        self._count -= 1
        if self._count == 0:
            self.idle.emit()

    def force_reset(self, reason: str = "") -> None:
        """Circuit breaker: zero a leaked fence and emit :attr:`idle`.

        Only for recovery paths (e.g. UndoManager's stuck-fence
        breaker).  Logs at error level so leaks remain visible.
        """
        if self._count != 0:
            log.error("EvaluationContext.force_reset: clearing %d leaked "
                      "fence token(s)%s", self._count,
                      f" ({reason})" if reason else "")
            self._count = 0
            self.idle.emit()

    # ── Restore flag ─────────────────────────────────────────────────

    @property
    def is_restoring(self) -> bool:
        return self._restore_depth > 0

    @contextmanager
    def restore_batch(self) -> Iterator[None]:
        """Mark a batch restore; re-entrant (nested batches stack)."""
        self._restore_depth += 1
        try:
            yield
        finally:
            self._restore_depth -= 1


def get_eval_context(scene: Optional[QObject]) -> Optional[EvaluationContext]:
    """Return the scene's :class:`EvaluationContext`, or ``None``."""
    if scene is None:
        return None
    ctx = getattr(scene, "eval_context", None)
    return ctx if isinstance(ctx, EvaluationContext) else None


def ensure_eval_context(scene: QObject) -> EvaluationContext:
    """Return the scene's context, attaching a new one if absent.

    Lets fence-aware nodes work on plain ``QGraphicsScene`` instances
    (tests, demos) that were never constructed as a weave ``Canvas``.
    """
    ctx = get_eval_context(scene)
    if ctx is None:
        ctx = EvaluationContext(scene)
        # Dynamic attribute by design: plain scenes gain the context.
        scene.eval_context = ctx  # type: ignore[attr-defined]
    return ctx
