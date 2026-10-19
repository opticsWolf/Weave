# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

Threaded node base classes.
===========================

Provides background ``compute()`` execution with proper undo / fence
discipline, plus a **streaming side-channel** for live previews to
downstream nodes during long-running computation.

Streaming model
---------------
A ``compute()`` running on the worker thread can call
:meth:`ThreadedNode.emit_stream` to push a preview value through one of
its **output** ports.  The signal bounces to the main thread via a
queued connection, the dispatcher walks the outgoing traces from that
port, and each downstream node's :meth:`BaseControlNode.on_upstream_stream`
is invoked.  By default, downstream writes the value into the bound
widget (honoring :attr:`BindingPolicy.accepts_stream`) without touching
the cache, the eval fence, or downstream ``compute()``.

Streaming values are **previews, never truth** — the canonical value
arrives through the normal evaluation path when the worker completes.
The streaming dispatcher is automatically gated by ``_is_computing``
and ``_is_restoring`` so cancelled / undone workers can't leak stale
frames.
"""

from __future__ import annotations

import time
import traceback
from typing import Any, Dict, Optional, Set

from PySide6.QtCore import (
    Qt, QObject, Signal, Slot, QRunnable, QThreadPool,
)

from weave.node.base import BaseControlNode, NodeDataFlow, CacheEntry
from weave.node.enums import NodeState, VerticalSizePolicy, DisabledBehavior

# ─────────────────────────────────────────────────────────────────────────────
# EXPORT FACADE
# ─────────────────────────────────────────────────────────────────────────────
__all__ = [
    "ThreadedNode",
    "ThreadedManualNode",

    # Re-exported structural enums for clean facade imports by node authors
    "NodeState",
    "VerticalSizePolicy",
    "DisabledBehavior",
]

from weave.logger import get_logger
log = get_logger("ThreadedNode")

_HAS_COMPUTING_STATE: bool = hasattr(NodeState, "COMPUTING")


# ══════════════════════════════════════════════════════════════════════
# Cooperative cancellation — lives in the Qt-free engine; re-exported
# here so existing `from weave.node.threaded import CancellationToken`
# imports keep working.
# ══════════════════════════════════════════════════════════════════════

from weave.engine.cancellation import CancellationToken  # noqa: F401


# ══════════════════════════════════════════════════════════════════════
# Worker plumbing
# ══════════════════════════════════════════════════════════════════════

class WorkerSignals(QObject):
    finished  = Signal(object)
    #: payload is ``(exception, traceback_str)`` — same shape as the
    #: sync path's ``last_error`` so the host node can store it verbatim.
    error     = Signal(object)
    progress  = Signal(int)
    cancelled = Signal()


class ComputeWorker(QRunnable):
    """Worker that runs ``compute_fn(inputs)`` and emits one of finished / error / cancelled."""

    def __init__(
        self,
        compute_fn,
        inputs: Dict[str, Any],
        cancel_token: CancellationToken,
    ) -> None:
        super().__init__()
        self.setAutoDelete(True)
        self._compute_fn = compute_fn
        self._inputs = inputs
        self._cancel_token = cancel_token
        self.signals = WorkerSignals()

    def run(self) -> None:
        # All emits go through _safe_emit: during application teardown a
        # worker whose compute ignores cancellation can outlive its
        # signals' C++ side — the result has nowhere to go, drop it.
        if self._cancel_token.is_cancelled():
            self._safe_emit(lambda: self.signals.cancelled.emit())
            return

        try:
            results = self._compute_fn(self._inputs)
            if self._cancel_token.is_cancelled():
                self._safe_emit(lambda: self.signals.cancelled.emit())
            else:
                self._safe_emit(lambda: self.signals.finished.emit(results))
        except RuntimeError as exc:
            if "deleted" in str(exc).lower():
                # Qt objects gone mid-compute. Usually teardown — but if
                # the node was merely deleted from the scene (undo-able
                # delete keeps the host alive), returning silently would
                # leak the worker's fence token forever. Emit cancelled so
                # the host releases the fence; in true teardown the
                # signals object is dead and _safe_emit drops it.
                self._safe_emit(lambda: self.signals.cancelled.emit())
                return
            self._emit_error(exc)
        except Exception as exc:
            self._emit_error(exc)

    def _emit_error(self, exc: Exception) -> None:
        if self._cancel_token.is_cancelled():
            self._safe_emit(lambda: self.signals.cancelled.emit())
        else:
            tb = traceback.format_exc()
            self._safe_emit(lambda: self.signals.error.emit((exc, tb)))

    @staticmethod
    def _safe_emit(emit_fn) -> None:
        try:
            emit_fn()
        except RuntimeError:
            pass  # signals object deleted during teardown


# ══════════════════════════════════════════════════════════════════════
# Cross-thread streaming bouncer
# ══════════════════════════════════════════════════════════════════════
# Now lives in weave.node.base as part of BaseControlNode.  ThreadedNode
# inherits both the signaller and ``emit_stream``; it only overrides
# ``_on_stream_dispatch`` to add the ``_is_computing`` gate so cancelled
# or unfinished workers can't leak frames.


# ══════════════════════════════════════════════════════════════════════
# ThreadedNode
# ══════════════════════════════════════════════════════════════════════

class ThreadedNode(BaseControlNode):
    """Auto-evaluating node with background ``compute()``.

    Manages the eval fence around the worker lifecycle so undo / redo
    waits for in-flight computations.  Inherits the streaming +
    pulse infrastructure from :class:`BaseControlNode`; only adds an
    ``_is_computing`` gate on stream dispatch so cancelled workers
    can't leak frames.
    """

    compute_started   = Signal()
    compute_finished  = Signal()
    compute_cancelled = Signal()
    compute_error     = Signal(str)
    compute_progress  = Signal(int)

    #: compute() runs on a QThreadPool worker, so the gather site will
    #: refuse a cast whose result may only be touched on the GUI thread.
    #: Inputs are still *gathered* on this thread -- it is the value's
    #: destination that is constrained, not where the conversion runs.
    _compute_context = "thread"

    def __init__(self, title: str = "Threaded Node", **kwargs: Any) -> None:
        super().__init__(title, **kwargs)
        self._manual_mode = False

        self._cancel_token: CancellationToken = CancellationToken()
        self._current_worker: Optional[ComputeWorker] = None
        self._thread_pool: QThreadPool = QThreadPool.globalInstance()
        # Qt's pool shares the thread budget with the engine (P4).
        from weave.engine import budget as _budget
        _budget.cap_qt_pool()
        self._pending_dirty: bool = False
        self._pre_compute_state: Optional[NodeState] = None
        # The running worker's FenceHold (None when no worker holds one).
        self._worker_fence_token: Optional[Any] = None

    # ══════════════════════════════════════════════════════════════
    # Cancellation
    # ══════════════════════════════════════════════════════════════

    def is_compute_cancelled(self) -> bool:
        return self._cancel_token.is_cancelled()

    def cancel_compute(self) -> None:
        if self._is_computing:
            self._cancel_token.cancel()

    # ══════════════════════════════════════════════════════════════
    # Progress + streaming side-channel
    # ══════════════════════════════════════════════════════════════

    def report_progress(self, percent: int) -> None:
        worker = self._current_worker
        if worker is not None:
            try:
                worker.signals.progress.emit(max(0, min(100, percent)))
            except RuntimeError:
                # Signals object already deleted (teardown while a rude
                # compute is still running) — nothing left to notify.
                pass

    # ``emit_stream`` and ``pulse`` are inherited from BaseControlNode.
    # We only override the dispatch slot to add the ``_is_computing``
    # gate: stale frames from a cancelled or already-finished worker
    # must not reach downstream nodes.

    @Slot(str, object)
    def _on_stream_dispatch(self, port_name: str, value: Any) -> None:
        """Main-thread fan-out, gated by ``_is_computing``."""
        if self._is_restoring() or not self._is_computing:
            return
        self._fan_out_stream(port_name, value)

    # ══════════════════════════════════════════════════════════════
    # Widget input snapshot
    # ══════════════════════════════════════════════════════════════

    def snapshot_widget_inputs(self) -> Dict[str, Any]:
        wc = getattr(self, '_widget_core', None)
        if wc is not None:
            try:
                return wc.get_state()
            except Exception:
                pass
        return {}

    # ══════════════════════════════════════════════════════════════
    # Set-dirty (manages fence around worker lifecycle)
    # ══════════════════════════════════════════════════════════════

    def set_dirty(self, reason: str = "value_change") -> None:
        """Cancel in-flight worker, queue a fresh evaluation."""
        if self._is_restoring():
            log.debug("set_dirty: skipped, canvas is restoring")
            return

        NodeDataFlow.set_dirty(self, reason)

        if self._is_computing:
            self._pending_dirty = True
            self.cancel_compute()
        elif not self._manual_mode and not self._eval_pending:
            self._schedule_eval()

    def _eval_entrypoint(self) -> None:
        """Scheduled evaluation entry: start a worker (or forward
        synchronously when in PASSTHROUGH, where no compute runs)."""
        if self._state == NodeState.PASSTHROUGH:
            self._fenced_evaluate()
        else:
            self._start_worker_evaluation()

    def _start_worker_evaluation(self) -> None:
        """Start worker with proper fence acquisition + dependency barrier."""
        self._eval_pending = False
        self._clear_barrier_wait()  # drop any stale wait from a prior defer

        if not self._is_dirty or self._state == NodeState.DISABLED:
            return

        # Wait for upstream nodes to finish — event-driven (see
        # BaseControlNode._defer_at_barrier), not a per-frame poll.
        if not self._are_inputs_ready():
            self._defer_at_barrier()
            return

        # Hold the fence for this worker; any worker callback releases it.
        # A node linked to the engine (R5c) holds the engine job's token
        # instead, taken once its inputs are gathered.
        linked = self._engine_link is not None
        if not linked:
            self._worker_fence_token = self._hold_eval_fence("worker")

        self._is_computing = True
        link = self._engine_link
        job = None
        try:
            if link is not None and link.gathers:
                # The engine gathers (R5c-2) and the job holds the fence.
                job = link.begin_gathered(self, None, "worker")
                self._worker_fence_token = job
                input_params = job.inputs()
            else:
                input_params = self._gather_inputs()
        except Exception as exc:
            # Gathering can raise for reasons that have nothing to do
            # with this node's compute(): an upstream request_data()
            # propagating, a widget read, or -- once casting is applied
            # here -- a converter. The synchronous path (NodeDataFlow
            # .evaluate) has always had this inside its try and turns it
            # into ERROR; without the same handling here the exception
            # escapes into whatever scheduled the evaluation, leaving
            # the node with _is_computing set and the eval fence held.
            # Nothing ever releases either, so the node is stuck and
            # every later set_dirty only sets _pending_dirty.
            #
            # A gather failure is a failed evaluation, so it takes the
            # failed-evaluation path verbatim: fence released, cache
            # invalidated, ERROR entered, no auto-retry.
            log.error("_gather_inputs() failed on %s: %s\n%s",
                      type(self).__name__, exc, traceback.format_exc())
            self._on_worker_error((exc, traceback.format_exc()))
            return

        # A re-run from ERROR is a recovery attempt — never restore back
        # into ERROR when the worker finishes successfully.
        self._pre_compute_state = (
            NodeState.NORMAL if self._state == NodeState.ERROR else self._state
        )
        if _HAS_COMPUTING_STATE and self._state != NodeState.COMPUTING:
            try:
                if hasattr(self, '_start_computing_pulse'):
                    self._start_computing_pulse()
                super(BaseControlNode, self).set_state(NodeState.COMPUTING)
            except Exception as e:
                log.exception(f"Failed to set computing state/pulse: {e}")

        self._cancel_token = CancellationToken()
        compute_fn = self.compute
        if linked:
            # The compute runs as an engine job on the worker; the job's
            # token is this worker's fence hold (released by any callback).
            if job is None:
                try:
                    job = link.begin(input_params, "worker")
                except Exception as exc:
                    log.error("engine job could not start on %s: %s", type(self).__name__, exc)
                    self._on_worker_error((exc, traceback.format_exc()))
                    return
                self._worker_fence_token = job
            compute_fn = job.run
        worker = ComputeWorker(
            compute_fn=compute_fn,
            inputs=input_params,
            cancel_token=self._cancel_token,
        )

        worker.signals.finished.connect(self._on_worker_finished, Qt.ConnectionType.QueuedConnection)
        worker.signals.error.connect(self._on_worker_error, Qt.ConnectionType.QueuedConnection)
        worker.signals.cancelled.connect(self._on_worker_cancelled, Qt.ConnectionType.QueuedConnection)
        worker.signals.progress.connect(self.compute_progress.emit, Qt.ConnectionType.QueuedConnection)

        self._current_worker = worker
        self.compute_started.emit()
        self._thread_pool.start(worker)

    def _release_worker_fence(self) -> None:
        hold, self._worker_fence_token = self._worker_fence_token, None
        if hold is not None:
            hold.release()

    # Note on ``_is_restoring``: the implementation now lives on
    # :class:`BaseControlNode` and is inherited.  The early-return
    # check at the top of ``set_dirty`` above stays here (rather than
    # being delegated to ``super().set_dirty()``) because
    # ``ThreadedNode.set_dirty`` calls ``NodeDataFlow.set_dirty``
    # directly to bypass ``BaseControlNode.set_dirty``'s auto-eval
    # branch — so the parent-class restoring check would never run
    # for this subclass.

    # ══════════════════════════════════════════════════════════════
    # State transition routing
    # ══════════════════════════════════════════════════════════════

    def _handle_state_transition(self, old_state: NodeState, new_state: NodeState) -> None:
        """Route state transitions through the correct evaluation path.

        Entering DISABLED or PASSTHROUGH while a worker is in flight
        cancels it: its compute result belongs to the state the node
        just left and must not land in the cache (and a disabled node
        must not keep holding the eval fence).  Cancellation is
        cooperative — a compute that never polls the token runs to
        completion, but its results are discarded (see
        ``_on_worker_finished``).
        """
        if new_state == NodeState.DISABLED:
            if self._is_computing:
                self._pending_dirty = False   # disabled: no auto-recompute
                self.cancel_compute()
            self._mark_downstream_dirty("upstream_disabled")
            return

        if new_state == NodeState.PASSTHROUGH:
            if self._is_computing:
                self.cancel_compute()
            if old_state != NodeState.DISABLED:
                self._cached_values.clear()
            self._is_dirty = True
            if not self._manual_mode:
                self._schedule_eval()
            return

        if old_state == NodeState.DISABLED or old_state == NodeState.PASSTHROUGH:
            if old_state == NodeState.PASSTHROUGH:
                self._cached_values.clear()
            self._is_dirty = True
            if not self._manual_mode:
                self._schedule_eval()

    # ══════════════════════════════════════════════════════════════
    # Worker callbacks (main thread)
    # ══════════════════════════════════════════════════════════════

    @Slot(object)
    def _on_worker_finished(self, results) -> None:
        self._release_worker_fence()

        if self._is_restoring() or not self._is_scene_valid():
            self._cleanup_after_worker(skip_results=True)
            return

        # State changed to DISABLED/PASSTHROUGH mid-flight (rude compute
        # that ignored cancellation): the result belongs to the state the
        # node left — discard it so it can't mask disabled/passthrough
        # semantics in the cache.
        if self._state in (NodeState.DISABLED, NodeState.PASSTHROUGH):
            self._cleanup_after_worker(skip_results=True)
            return

        applied = False
        try:
            results = self._normalize_results(results)
            timestamp = time.time()
            new_cache: Dict[str, CacheEntry] = {}
            for port_name, value in results.items():
                new_cache[port_name] = CacheEntry(
                    value=value,
                    is_valid=True,
                    timestamp=timestamp,
                    source_state=self._pre_compute_state or NodeState.NORMAL,
                )

            self._cached_values = new_cache
            self._is_dirty = False
            self.last_error = None  # parity with the sync path's success clear
            applied = True

            for port_name, entry in new_cache.items():
                self._last_valid_values[port_name] = entry.value

            self._restore_pre_compute_state()

            if hasattr(self, "on_evaluate_finished"):
                self.on_evaluate_finished()

        except Exception as e:
            log.error(f"Result application failed: {e}")
            self._restore_pre_compute_state()

        finally:
            if applied:
                self._mark_downstream_dirty("upstream_threaded_result")
            self._cleanup_after_worker()

    @Slot(object)
    def _on_worker_error(self, error: object) -> None:
        self._release_worker_fence()
        if not self._is_restoring():
            # Payload is (exception, traceback_str) — stored verbatim so
            # last_error has the same shape as the sync path's.
            exc, tb = error if isinstance(error, tuple) else (error, "")
            error_msg = f"{exc}\n{tb}" if tb else str(exc)
            self.last_error = (exc, tb)
            log.error(f"Compute error in {self.__class__.__name__}: {error_msg}")
            self._invalidate_cached_entries()
            self._enter_error_state()
            self.compute_error.emit(error_msg)
            try:
                self.node_error.emit(error_msg)
            except RuntimeError:
                pass
            # A failed run must not auto-retry via _cleanup_after_worker's
            # still-dirty reschedule — that loops a deterministic failure
            # forever. Recovery is the next explicit set_dirty (input,
            # widget, or state change).
            self._is_dirty = False
            self._pending_dirty = False
        self._cleanup_after_worker()

    @Slot()
    def _on_worker_cancelled(self) -> None:
        self._release_worker_fence()
        if not self._is_restoring():
            self._restore_pre_compute_state()
            self.compute_cancelled.emit()
        self._cleanup_after_worker()

    def _cleanup_after_worker(self, skip_results: bool = False) -> None:
        self._is_computing = False
        self._current_worker = None
        # Clear stream throttle timestamps so the next worker starts fresh.
        self._stream_throttle.clear()
        self.compute_finished.emit()

        if self._pending_dirty and not self._is_restoring():
            self._pending_dirty = False
            self._is_dirty = True
            self.set_dirty("pending_recompute")
        elif (self._is_dirty and not self._manual_mode
              and self._state != NodeState.DISABLED
              and not self._is_restoring()):
            # An evaluation request arrived while the worker was running
            # and was dropped by evaluate()'s _is_computing guard (e.g. a
            # PASSTHROUGH transition scheduled its forward pass mid-run).
            # Re-schedule now that the worker has exited, or the node
            # stays dirty and stale forever.
            self._schedule_eval()

    def _restore_pre_compute_state(self) -> None:
        target = self._pre_compute_state or NodeState.NORMAL
        self._pre_compute_state = None

        if _HAS_COMPUTING_STATE and self._state == NodeState.COMPUTING:
            try:
                if hasattr(self, '_stop_computing_pulse'):
                    self._stop_computing_pulse()
                super(BaseControlNode, self).set_state(target)
            except Exception as e:
                log.exception(f"Failed to restore pre-compute state/pulse: {e}")

    def _enter_error_state(self) -> None:
        """Visual-only switch to ERROR after a failed worker run.

        Uses the same visual-layer setter as ``_restore_pre_compute_state``
        so no dataflow transition (re-eval scheduling) fires.  Cleared by
        the next successful evaluation or a user state change.
        """
        self._pre_compute_state = None
        try:
            if hasattr(self, '_stop_computing_pulse'):
                self._stop_computing_pulse()
            super(BaseControlNode, self).set_state(NodeState.ERROR)
        except Exception as e:
            log.exception(f"Failed to enter ERROR state: {e}")

    # ══════════════════════════════════════════════════════════════
    # Synchronous evaluate (passthrough fallback)
    # ══════════════════════════════════════════════════════════════

    def evaluate(self, visited: Optional[Set[int]] = None) -> None:
        if self._state == NodeState.PASSTHROUGH:
            super().evaluate(visited)
        # Otherwise: handled asynchronously via set_dirty → _start_worker_evaluation.

    def cleanup(self) -> None:
        """Cancel worker, drain pool, then super cleanup."""
        self.cancel_compute()
        self._thread_pool.waitForDone(100)
        self._current_worker = None
        super().cleanup()


# ══════════════════════════════════════════════════════════════════════
# ThreadedManualNode
# ══════════════════════════════════════════════════════════════════════

class ThreadedManualNode(ThreadedNode):
    """Button-triggered threaded node."""

    def __init__(self, title: str = "Threaded Manual Node", **kwargs: Any) -> None:
        super().__init__(title, **kwargs)
        self._manual_mode = True

    def execute(self) -> None:
        """Trigger execution manually."""
        if self._is_restoring():
            log.debug("execute: skipped, canvas is restoring")
            return

        if not self._is_computing:
            self._is_dirty = True
            self._start_worker_evaluation()
        else:
            self._pending_dirty = True
            self.cancel_compute()

    def on_pulse(
        self,
        port_name: str,
        sender: 'BaseControlNode',
        payload: Any = None,
    ) -> None:
        """An upstream pulse on a threaded manual node fires its
        ``execute()`` so its worker is started as if the user clicked.

        If a worker is already running, the existing ``execute()``
        logic queues a re-run via ``_pending_dirty`` and cancels the
        in-flight worker — so a stream of pulses degrades gracefully
        to "kick again when the current one finishes."
        """
        self.execute()
