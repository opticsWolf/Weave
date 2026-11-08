# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

SceneScheduler — topologically ordered evaluation for a live canvas.

Before this scheduler, every node self-scheduled with
``QTimer.singleShot(0, ...)`` and correctness emerged from event-loop
tick ordering plus a per-node dependency barrier that busy-respun at
0ms whenever upstream was still working.  The scheduler centralizes
that: dirty nodes enqueue here, and each tick evaluates the whole
pending batch in topological order (via the pure ``weave.engine.graph``
core), so a synchronous cascade settles in one tick with each node
computed exactly once.

Async nodes (``ThreadedNode`` workers) are unchanged: their entrypoint
starts a worker and returns; downstream nodes wait at the dependency
barrier.  That wait is event-driven (the blocked node subscribes to each
threaded upstream's ``compute_finished`` and re-enqueues here when it
fires — see ``BaseControlNode._defer_at_barrier``), so a long worker no
longer respins the scheduler every frame.

The scheduler is per-scene and owned by ``Canvas``
(``scene.scheduler``).  Nodes fall back to the legacy
``QTimer.singleShot(0, ...)`` path on scenes without one.
"""

from __future__ import annotations

from typing import Any, Dict, List, Optional

from PySide6.QtCore import QObject, QTimer

from weave.engine.graph import topological_order
from weave.logger import get_logger

log = get_logger("SceneScheduler")

#: Debounce for the re-tick that drains nodes re-enqueued *during* a tick
#: (cascades discovered mid-batch).  A small delay avoids a tight re-tick
#: loop; the common synchronous cascade already settles in one tick via the
#: topological batch, so this rarely fires.
_CASCADE_RETICK_MS = 16


def _downstream_dataflow_nodes(node: Any) -> List[Any]:
    """Successors of *node* in the live dataflow graph (via its traces)."""
    result: List[Any] = []
    try:
        outputs = node.outputs
    except (AttributeError, RuntimeError):
        return result
    for port in outputs:
        for trace in port.connected_traces:
            target = trace.target
            if target is not None and target.node is not None:
                result.append(target.node)
    return result


def get_scene_scheduler(scene: Optional[QObject]) -> Optional["SceneScheduler"]:
    """Return the scene's :class:`SceneScheduler`, or ``None``."""
    if scene is None:
        return None
    sched = getattr(scene, "scheduler", None)
    return sched if isinstance(sched, SceneScheduler) else None


class SceneScheduler(QObject):
    """Coalesces evaluation requests and runs them in topological order."""

    def __init__(self, scene: QObject) -> None:
        super().__init__(scene)
        self._scene = scene
        # Ordered, deduped pending set (dict preserves insertion order).
        self._pending: Dict[int, Any] = {}
        self._tick_scheduled = False
        self._in_tick = False

    # ── Enqueue ──────────────────────────────────────────────────────

    def request_eval(self, node: Any) -> None:
        """Queue *node*'s evaluation entrypoint for the next (0ms) tick.

        Args:
            node: A dataflow node exposing ``_eval_entrypoint()``.
        """
        self._pending[id(node)] = node
        self._schedule_tick(0)

    def cancel(self, node: Any) -> None:
        """Drop *node* from the pending queue.

        Called when a node leaves the scene.  The queue is keyed by
        ``id()`` and holds a strong reference, so a node removed while
        still pending would otherwise outlive the scene it belonged to
        and be freed in the same cycle collection as that scene —
        whichever half the collector clears first leaves the other with
        a dangling C++ object.  A stale key is also a correctness
        hazard: the next object allocated at that address inherits the
        entry.

        Args:
            node: The node being removed.  Not being queued is normal.
        """
        self._pending.pop(id(node), None)

    def _schedule_tick(self, delay_ms: int) -> None:
        if self._tick_scheduled or self._in_tick:
            return
        self._tick_scheduled = True
        QTimer.singleShot(delay_ms, self._tick)

    # ── Tick ─────────────────────────────────────────────────────────

    def _tick(self) -> None:
        self._tick_scheduled = False
        if not self._pending:
            return

        batch = list(self._pending.values())
        self._pending.clear()

        order = topological_order(batch, _downstream_dataflow_nodes)

        self._in_tick = True
        try:
            for node in order:
                try:
                    node._eval_entrypoint()
                except RuntimeError:
                    # C++ side of the node was deleted mid-batch.
                    continue
                except Exception as e:
                    log.error("Scheduler: evaluation entrypoint failed on "
                              f"{type(node).__name__}: {e}")
        finally:
            self._in_tick = False

        # Entrypoints may have re-enqueued nodes (cascades discovered
        # during evaluation).
        if self._pending:
            self._schedule_tick(_CASCADE_RETICK_MS)
