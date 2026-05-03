# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis 
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: Apache-2.0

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
import threading
import traceback
from typing import Any, Dict, Optional, Set, ClassVar

from PySide6.QtCore import (
    Qt, QObject, Signal, Slot, QRunnable, QThreadPool, QTimer,
)

from weave.basenode import BaseControlNode, NodeDataFlow, CacheEntry
from weave.node.node_enums import NodeState

# ─────────────────────────────────────────────────────────────────────────────
# EXPORT FACADE
# ─────────────────────────────────────────────────────────────────────────────
__all__ = [
    "ThreadedNode",
    "ThreadedManualNode",
]

from weave.logger import get_logger
log = get_logger("ThreadedNode")

_HAS_COMPUTING_STATE: bool = hasattr(NodeState, "COMPUTING")


# ══════════════════════════════════════════════════════════════════════
# Cooperative cancellation
# ══════════════════════════════════════════════════════════════════════

class CancellationToken:
    """Thread-safe cooperative cancellation flag."""
    __slots__ = ("_event",)

    def __init__(self) -> None:
        self._event = threading.Event()

    def cancel(self) -> None:
        self._event.set()

    def is_cancelled(self) -> bool:
        return self._event.is_set()

    def reset(self) -> None:
        self._event.clear()

    def __bool__(self) -> bool:
        return self._event.is_set()


# ══════════════════════════════════════════════════════════════════════
# Worker plumbing
# ══════════════════════════════════════════════════════════════════════

class WorkerSignals(QObject):
    finished  = Signal(object)
    error     = Signal(str)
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
        if self._cancel_token.is_cancelled():
            self.signals.cancelled.emit()
            return

        try:
            results = self._compute_fn(self._inputs)
            if self._cancel_token.is_cancelled():
                self.signals.cancelled.emit()
            else:
                self.signals.finished.emit(results)
        except Exception as exc:
            if self._cancel_token.is_cancelled():
                self.signals.cancelled.emit()
            else:
                tb = traceback.format_exc()
                self.signals.error.emit(f"{exc}\n{tb}")


# ══════════════════════════════════════════════════════════════════════
# Cross-thread streaming bouncer
# ══════════════════════════════════════════════════════════════════════

class _StreamSignaller(QObject):
    """Bounces ``emit_stream`` calls from worker thread to main thread."""
    streamed = Signal(str, object)


# ══════════════════════════════════════════════════════════════════════
# ThreadedNode
# ══════════════════════════════════════════════════════════════════════

class ThreadedNode(BaseControlNode):
    """Auto-evaluating node with background ``compute()``.

    Manages the eval fence around the worker lifecycle so undo / redo
    waits for in-flight computations.  Provides a streaming
    side-channel (:meth:`emit_stream`) for live downstream UI previews.
    """

    compute_started   = Signal()
    compute_finished  = Signal()
    compute_cancelled = Signal()
    compute_error     = Signal(str)
    compute_progress  = Signal(int)

    # Public stream signal — local listeners (e.g. node body widgets) can subscribe.
    node_streamed = Signal(str, object)   # (port_name, value)

    def __init__(self, title: str = "Threaded Node", **kwargs: Any) -> None:
        super().__init__(title, **kwargs)
        self._manual_mode = False

        self._cancel_token: CancellationToken = CancellationToken()
        self._current_worker: Optional[ComputeWorker] = None
        self._thread_pool: QThreadPool = QThreadPool.globalInstance()
        self._pending_dirty: bool = False
        self._pre_compute_state: Optional[NodeState] = None
        self._worker_fence_token: Optional[int] = None

        # ── Streaming infrastructure ─────────────────────────────
        self._stream_signaller = _StreamSignaller()
        self._stream_signaller.streamed.connect(
            self._on_stream_dispatch,
            Qt.ConnectionType.QueuedConnection,
        )
        self._stream_throttle: Dict[str, float] = {}     # port_name → last emit ms
        self._stream_min_interval_ms: int = 50            # default ~20 fps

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
            worker.signals.progress.emit(max(0, min(100, percent)))

    def emit_stream(
        self,
        port_name: str,
        value: Any,
        throttle_ms: Optional[int] = None,
    ) -> None:
        """Push a preview value for *port_name* to downstream subscribers.

        Safe to call from the compute worker thread.

        * Does **not** update this node's cache.
        * Does **not** trigger downstream ``compute()``.
        * Throttled per-port to avoid drowning the event loop;
          override ``throttle_ms`` for a specific call, or set
          ``self._stream_min_interval_ms`` to change the default.

        Use for live UI feedback during long-running computations
        (e.g. progressive parser output to a downstream display node).
        Final values still arrive through the normal evaluation path
        when the worker completes.
        """
        interval = throttle_ms if throttle_ms is not None else self._stream_min_interval_ms
        now_ms = time.monotonic() * 1000.0
        last = self._stream_throttle.get(port_name, 0.0)
        if (now_ms - last) < interval:
            return
        self._stream_throttle[port_name] = now_ms
        self._stream_signaller.streamed.emit(port_name, value)

    @Slot(str, object)
    def _on_stream_dispatch(self, port_name: str, value: Any) -> None:
        """Main-thread fan-out: notify each downstream subscriber."""
        if self._is_restoring() or not self._is_computing:
            return

        # Local listeners (node body, UI widgets directly bound to the node).
        self.node_streamed.emit(port_name, value)

        output_port = self._find_output_port(port_name)
        if output_port is None:
            return

        for trace in getattr(output_port, 'connected_traces', []):
            target_port = getattr(trace, 'target', None)
            if target_port is None:
                continue
            target_node = getattr(target_port, 'node', None)
            if target_node is None:
                continue
            target_port_name = getattr(target_port, 'name', None)
            if target_port_name is None:
                continue
            handler = getattr(target_node, 'on_upstream_stream', None)
            if handler is None:
                continue
            try:
                handler(target_port_name, value)
            except Exception as e:
                log.warning(
                    f"Stream handler failed on {type(target_node).__name__}: {e}"
                )

    def _find_output_port(self, port_name: str):
        """Locate an output port by name.  Override if your port lookup differs."""
        for port in getattr(self, 'outputs', []):
            if getattr(port, 'name', None) == port_name:
                return port
        return None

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
            self._eval_pending = True
            QTimer.singleShot(0, self._start_worker_evaluation)

    def _start_worker_evaluation(self) -> None:
        """Start worker with proper fence acquisition + dependency barrier."""
        self._eval_pending = False

        if not self._is_dirty or self._state == NodeState.DISABLED:
            return

        # Wait for upstream nodes to finish.  Reschedule on next tick.
        if not self._are_inputs_ready():
            if not self._eval_pending:
                self._eval_pending = True
                QTimer.singleShot(0, self._start_worker_evaluation)
            return

        # Acquire fence for this worker.
        self._increment_eval_fence()
        self._worker_fence_token = 1

        self._is_computing = True
        input_params = self._gather_inputs()

        self._pre_compute_state = self._state
        if _HAS_COMPUTING_STATE and self._state != NodeState.COMPUTING:
            try:
                super(BaseControlNode, self).set_state(NodeState.COMPUTING)
                if hasattr(self, '_start_computing_pulse'):
                    self._start_computing_pulse()
            except Exception:
                pass

        self._cancel_token = CancellationToken()
        worker = ComputeWorker(
            compute_fn=self.compute,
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
        if self._worker_fence_token is not None:
            self._decrement_eval_fence()
            self._worker_fence_token = None

    def _is_restoring(self) -> bool:
        try:
            canvas = self.scene()
            if canvas is not None:
                return getattr(canvas, '_restoring', False)
        except RuntimeError:
            pass
        return False

    # ══════════════════════════════════════════════════════════════
    # State transition routing
    # ══════════════════════════════════════════════════════════════

    def _handle_state_transition(self, old_state: NodeState, new_state: NodeState) -> None:
        """Route state transitions through the correct evaluation path."""
        if new_state == NodeState.DISABLED:
            self._mark_downstream_dirty("upstream_disabled")
            return

        if new_state == NodeState.PASSTHROUGH:
            if old_state != NodeState.DISABLED:
                self._cached_values.clear()
            self._is_dirty = True
            if not self._manual_mode:
                self._eval_pending = True
                QTimer.singleShot(0, self._fenced_evaluate)
            return

        if old_state == NodeState.DISABLED or old_state == NodeState.PASSTHROUGH:
            if old_state == NodeState.PASSTHROUGH:
                self._cached_values.clear()
            self._is_dirty = True
            if not self._manual_mode:
                self._eval_pending = True
                QTimer.singleShot(0, self._start_worker_evaluation)

    # ══════════════════════════════════════════════════════════════
    # Worker callbacks (main thread)
    # ══════════════════════════════════════════════════════════════

    @Slot(object)
    def _on_worker_finished(self, results) -> None:
        self._release_worker_fence()

        if self._is_restoring() or not self._is_scene_valid():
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

    @Slot(str)
    def _on_worker_error(self, error_msg: str) -> None:
        self._release_worker_fence()
        if not self._is_restoring():
            log.info(f"Compute error in {self.__class__.__name__}: {error_msg}")
            for entry in self._cached_values.values():
                if isinstance(entry, CacheEntry):
                    entry.is_valid = False
            self._restore_pre_compute_state()
            self.compute_error.emit(error_msg)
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

    def _restore_pre_compute_state(self) -> None:
        target = self._pre_compute_state or NodeState.NORMAL
        self._pre_compute_state = None

        if _HAS_COMPUTING_STATE and self._state == NodeState.COMPUTING:
            try:
                if hasattr(self, '_stop_computing_pulse'):
                    self._stop_computing_pulse()
                super(BaseControlNode, self).set_state(target)
            except Exception:
                pass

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
