# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Multiprocessing node base classes.
==================================

Provides ``compute()`` execution in a separate **process**, with the
same fence / barrier / cancellation discipline as :class:`ThreadedNode`,
plus a subprocess→main-thread **intermediate result** side-channel for
live cache previews during long-running computation.

Architecture
------------
:class:`MultiprocessingNode` and :class:`MultiprocessingManualNode`
inherit nearly all behaviour from their threaded counterparts and only
swap the worker dispatch path: ``_start_worker_evaluation`` is overridden
to acquire the eval fence, gather inputs on the main thread, and hand
the picklable ``compute()`` off to a :class:`MultiprocessingWorker`
running on top of the shared :class:`_PoolManager` process pool.
PASSTHROUGH still runs synchronously through :class:`BaseControlNode`
because it never executes ``compute()`` — there is nothing to ship to a
subprocess.

The ``COMPUTING`` marker state is set via
``super(BaseControlNode, self).set_state`` so it bypasses
``BaseControlNode.set_state``'s full dataflow cascade
(``_handle_state_transition`` + ``_notify_downstream_state_change``).
A transient compute indicator should not invalidate downstream caches.

Intermediate results
--------------------
Subprocesses can call :func:`emit_intermediate` (or
:func:`report_progress`) on their ``inputs`` dict to push preview values
through an :class:`mp.Queue`.  The :class:`MultiprocessingWorker` drains
that queue on the Qt thread-pool thread and re-emits each item as the
``intermediate`` Qt signal, which lands on
:meth:`_MultiprocessingMixin._on_intermediate_result` on the main
thread.  Special key ``_progress`` is stripped and re-emitted via the
standard :attr:`compute_progress` signal; everything else updates the
local cache (with ``source_state=COMPUTING`` to mark provisional values)
and wakes downstream consumers via ``_mark_downstream_dirty``.  Stale
frames from cancelled or already-finished workers are dropped by the
``_is_computing`` and ``_is_restoring`` gates.
"""

from __future__ import annotations

import time
import pickle
import traceback
from typing import Any

from PySide6.QtCore import Qt, Slot, QTimer

from weave.node.base import BaseControlNode, CacheEntry
from weave.node.threaded import (
    ThreadedNode,
    ThreadedManualNode,
    _HAS_COMPUTING_STATE,
)
from weave.node.enums import NodeState
from weave.node.multiprocess_bridge import (
    MultiprocessingWorker,
    MultiprocessingCancellationToken,
    emit_intermediate,
    report_progress,
    setup_multiprocessing_cleanup,
)

# ─────────────────────────────────────────────────────────────────────────────
# EXPORT FACADE
# ─────────────────────────────────────────────────────────────────────────────
__all__ = [
    # Node classes
    "MultiprocessingNode",
    "MultiprocessingManualNode",
    # Re-exports for user compute() functions and app bootstrap
    "emit_intermediate",
    "report_progress",
    "setup_multiprocessing_cleanup",
]

from weave.logger import get_logger
log = get_logger("MultiprocessingNodes")

#: Per-class memo for ``_is_compute_picklable`` (P4.2).  ``compute`` is a
#: class-level ``@staticmethod``, so its picklability is invariant across
#: instances and dispatches — pickle-probe it once per class, then O(1).
_COMPUTE_PICKLABLE_CACHE: dict = {}


# ══════════════════════════════════════════════════════════════════════
# Mixin: process-based dispatch + intermediate result handling
# ══════════════════════════════════════════════════════════════════════

class _MultiprocessingMixin:
    """Shared machinery for process-based nodes.

    Mixed into both :class:`MultiprocessingNode` (auto-eval) and
    :class:`MultiprocessingManualNode` (button-triggered).  All other
    behaviour — ``set_dirty``, ``execute``, ``cleanup``, fence
    management, worker callbacks, COMPUTING-state restoration — is
    inherited unchanged from :class:`ThreadedNode` /
    :class:`ThreadedManualNode`.

    Two responsibilities only:
      1. Override ``_start_worker_evaluation`` so the worker dispatched
         is a :class:`MultiprocessingWorker` (subprocess) instead of
         the in-process :class:`ComputeWorker`.
      2. Provide ``_on_intermediate_result`` to receive queued preview
         frames from the running subprocess.
    """

    #: compute() runs in a subprocess, so every gathered value has to
    #: survive a pickle. The gather site refuses a cast that would
    #: produce one that cannot -- earlier than the dispatch-time pickle
    #: gate, and with the wire named rather than the node.
    _compute_context = "process"

    # Sanity check at class-definition time: subclasses must keep
    # compute() callable.  (Inheritance from BaseControlNode guarantees
    # one exists, but a subclass could shadow it with a non-callable
    # attribute by mistake.)
    def __init_subclass__(cls, **kwargs: Any) -> None:
        super().__init_subclass__(**kwargs)
        if hasattr(cls, "compute") and not callable(cls.compute):
            raise TypeError(f"{cls.__name__}.compute must be callable")

    # ── Pickle gate ────────────────────────────────────────────────

    def _is_compute_picklable(self) -> bool:
        """True if ``self.compute`` survives pickling (memoized per class).

        Required because the worker is dispatched into a fresh
        subprocess via :func:`mp.Pool.apply_async`, which pickles the
        function and its inputs.  Bound methods, lambdas, and closures
        over the node instance fail this check; ``@staticmethod`` is
        the canonical winning shape.

        The result is cached per node class (``compute`` is class-level,
        so the probe is invariant) — the pickle-probe runs once, not on
        every dispatch (P4.2).
        """
        cls = type(self)
        cached = _COMPUTE_PICKLABLE_CACHE.get(cls)
        if cached is not None:
            return cached
        try:
            fn = self.compute
            if isinstance(fn, staticmethod):
                fn = fn.__func__
            pickle.dumps(fn)
            result = True
        except Exception:
            result = False
        _COMPUTE_PICKLABLE_CACHE[cls] = result
        return result

    # ══════════════════════════════════════════════════════════════
    # Worker dispatch (mirrors ThreadedNode but uses MP worker)
    # ══════════════════════════════════════════════════════════════

    def _start_worker_evaluation(self) -> None:
        """Start a subprocess worker with proper fence + barrier.

        Mirrors :meth:`ThreadedNode._start_worker_evaluation` step for
        step but dispatches a :class:`MultiprocessingWorker` instead of
        the in-process :class:`ComputeWorker`.  PASSTHROUGH is still
        evaluated synchronously through :class:`BaseControlNode`
        because it never invokes ``compute()`` and therefore has
        nothing to ship to a subprocess.
        """
        self._eval_pending = False

        if not self._is_dirty or self._state == NodeState.DISABLED:
            return

        # Barrier: wait for upstream to finish.  Reschedule on next tick.
        if not self._are_inputs_ready():
            if not self._eval_pending:
                self._eval_pending = True
                QTimer.singleShot(0, self._start_worker_evaluation)
            return

        # PASSTHROUGH → synchronous (no subprocess needed).
        # Fence + sync evaluate via the base class.
        if self._state == NodeState.PASSTHROUGH:
            with self._hold_eval_fence("evaluate"):
                BaseControlNode.evaluate(self, None)
            return

        # ── NORMAL → subprocess dispatch ──────────────────────────
        # If a worker is still running, queue a re-run via
        # ``_pending_dirty`` and cancel the in-flight one.
        # ``_cleanup_after_worker`` will then call
        # ``set_dirty("pending_recompute")``, which re-arms us.
        if self._is_computing:
            self._pending_dirty = True
            self.cancel_compute()
            return

        # Pickle-gate before any expensive setup.
        #
        # ERROR rather than a quiet return, for the same reason as the
        # two failures below it: the condition is permanent -- a node
        # class whose compute() cannot be pickled will never dispatch --
        # so returning silently leaves the node NORMAL, empty and mute
        # for the rest of the session.
        if not self._is_compute_picklable():
            exc = TypeError(
                f"{type(self).__name__}.compute() must be picklable "
                f"(typically a @staticmethod) to run in a subprocess"
            )
            log.error("%s", exc)
            self._on_worker_error((exc, ""))
            return

        # Hold the fence — released by inherited ``_release_worker_fence``
        # in any of the worker callbacks.  ``_worker_fence_token`` is the
        # FenceHold (``None`` once released).  A node linked to the engine
        # (R5c-4) holds an engine job instead: its token is the fence hold,
        # the engine gathers the inputs, and the subprocess computes them.
        link = self._engine_link
        if link is None:
            self._worker_fence_token = self._hold_eval_fence("subprocess")

        self._is_computing = True

        # Inputs must be gathered on the main thread (widget reads).
        #
        # A gather failure is a failed evaluation and takes the same path
        # the other two gather sites take: ERROR, ``last_error`` set, the
        # error signals emitted, no auto-retry. Releasing the fence and
        # returning quietly -- what this did before -- left the node
        # looking idle and correct while producing nothing, and left it
        # dirty, so the next scheduler pass ran the same deterministic
        # failure again.
        try:
            if link is not None and link.gathers:
                job = link.begin_gathered(self, None, "subprocess")
                self._worker_fence_token = job
                input_params = job.inputs()
            else:
                input_params = self._gather_inputs()
                if link is not None:
                    self._worker_fence_token = link.begin(input_params, "subprocess")
        except Exception as exc:
            log.error("_gather_inputs() failed on %s: %s\n%s",
                      type(self).__name__, exc, traceback.format_exc())
            self._on_worker_error((exc, traceback.format_exc()))
            return

        # Save state and transition to COMPUTING for visual feedback.
        # Bypass BaseControlNode.set_state so the full dataflow cascade
        # (``_handle_state_transition`` + ``_notify_downstream_state_change``)
        # does not run for a transient marker state.
        # A re-run from ERROR is a recovery attempt — never restore back
        # into ERROR when the worker finishes successfully.
        self._pre_compute_state = (
            NodeState.NORMAL if self._state == NodeState.ERROR else self._state
        )
        if _HAS_COMPUTING_STATE and self._state != NodeState.COMPUTING:
            try:
                if hasattr(self, "_start_computing_pulse"):
                    self._start_computing_pulse()
                super(BaseControlNode, self).set_state(NodeState.COMPUTING)
            except Exception as e:
                log.exception(f"Failed to set computing state/pulse: {e}")

        # Build a fresh process-safe cancel token + worker.
        self._cancel_token = MultiprocessingCancellationToken()

        compute_fn = self.compute
        if isinstance(compute_fn, staticmethod):
            compute_fn = compute_fn.__func__

        # Worker construction serializes the inputs once (the single
        # dispatch-time pickle of the payload, P4.2).  If that fails the
        # inputs are unpicklable — release the fence and restore state so an
        # unpicklable input can't strand the node in COMPUTING with a held
        # fence (which would stall undo).
        try:
            worker = MultiprocessingWorker(
                compute_fn=compute_fn,
                inputs=input_params,
                cancel_token=self._cancel_token,
            )
        except Exception as exc:
            # Also ERROR rather than a quiet return, and for a sharper
            # reason than the gather case: an unpicklable input is a
            # property of the *graph*, not of a transient condition, so a
            # silent no-op here is a node that never produces and never
            # says why. Some port types can only fail this way -- QImage
            # and QPixmap values cross no process boundary.
            log.error("%s: inputs not picklable for subprocess dispatch: %s",
                      type(self).__name__, exc)
            self._on_worker_error((exc, traceback.format_exc()))
            return

        # Wire signals — inherited slots from ThreadedNode plus the
        # intermediate channel we own here.
        worker.signals.finished.connect(
            self._on_worker_finished, Qt.ConnectionType.QueuedConnection)
        worker.signals.error.connect(
            self._on_worker_error, Qt.ConnectionType.QueuedConnection)
        worker.signals.cancelled.connect(
            self._on_worker_cancelled, Qt.ConnectionType.QueuedConnection)
        worker.signals.progress.connect(
            self.compute_progress.emit, Qt.ConnectionType.QueuedConnection)
        worker.signals.intermediate.connect(
            self._on_intermediate_result, Qt.ConnectionType.QueuedConnection)

        self._current_worker = worker
        self.compute_started.emit()
        self._thread_pool.start(worker)

    # ══════════════════════════════════════════════════════════════
    # Intermediate results (subprocess → main thread via mp.Queue)
    # ══════════════════════════════════════════════════════════════

    @Slot(object)
    def _on_intermediate_result(self, results: object) -> None:
        """Apply a preview frame from the running subprocess.

        Updates the node cache with provisional values (tagged with
        ``source_state=COMPUTING``) so downstream consumers can pull
        them through the normal ``request_data`` path, then marks
        downstream dirty to wake any auto-evaluating consumers.

        Special key ``_progress`` (an int 0–100) is stripped and
        re-emitted through the regular :attr:`compute_progress` signal
        instead of going into the cache.

        Stale frames from cancelled / already-finished workers are
        dropped by the ``_is_computing`` gate; mid-restore frames are
        dropped by ``_is_restoring``.

        Routes through :meth:`_normalize_results` (the same coercion
        applied to final results in :meth:`_on_worker_finished`) so
        previews and final values share a single shape contract.
        """
        if not self._is_computing or self._is_restoring():
            return
        if not isinstance(results, dict):
            return

        # Pull out _progress and re-emit through the standard channel.
        if "_progress" in results:
            try:
                self.compute_progress.emit(int(results["_progress"]))
            except (TypeError, ValueError):
                pass
            results = {k: v for k, v in results.items() if k != "_progress"}
            if not results:
                return

        # Normalize the same way the final-result path does, so a
        # compute that returns scalars/tuples gets coerced identically
        # for previews and the final value.  Failures here are logged
        # and the frame dropped — better than corrupting the cache.
        try:
            results = self._normalize_results(results)
        except Exception as e:
            log.error(f"Intermediate result normalization failed: {e}")
            return
        if not isinstance(results, dict):
            return

        # Cache update — atomic per port, marked provisional via
        # source_state so downstream consumers can distinguish previews
        # from final values if they care.
        timestamp = time.time()
        for port_name, value in results.items():
            self._cached_values[port_name] = CacheEntry(
                value=value,
                is_valid=True,
                timestamp=timestamp,
                source_state=NodeState.COMPUTING,
            )

        # Wake downstream + local listeners.
        self._mark_downstream_dirty("intermediate_update")
        self.data_updated.emit()

    # ══════════════════════════════════════════════════════════════
    # Cleanup
    # ══════════════════════════════════════════════════════════════

    def cleanup(self) -> None:
        """Cancel subprocess worker, wait for the polling thread, then super.

        Overrides the inherited :meth:`ThreadedNode.cleanup` because its
        100 ms ``waitForDone`` is too short here: our QRunnable doesn't
        run ``compute()`` itself, it runs a *poll loop* (5 ms cadence)
        that blocks on the subprocess via ``async_result``.  The cancel
        event has to propagate over IPC, the subprocess has to notice
        it on its next cancellation check, return, and let the polling
        thread observe ``async_result.ready()`` — all before the runnable
        exits and the QThreadPool slot frees up.  A more generous
        deadline avoids leaving the worker mid-flight when the node is
        torn down.

        Skips ``ThreadedNode.cleanup``'s own (redundant) cancel + wait
        and proceeds directly to :class:`BaseControlNode.cleanup`.
        """
        # Best-effort cancel.  Safe even when no worker is in flight.
        try:
            self.cancel_compute()
        except Exception as e:
            log.debug(f"cancel_compute during cleanup raised: {e}")

        # Generous deadline — must cover the cancellation grace period
        # inside MultiprocessingWorker.run() (~0.5 s) plus IPC latency.
        try:
            self._thread_pool.waitForDone(2000)
        except Exception as e:
            log.debug(f"waitForDone during cleanup raised: {e}")

        self._current_worker = None

        # Skip ThreadedNode.cleanup (we just did cancel + a longer wait)
        # and continue up the chain to BaseControlNode.
        super(ThreadedNode, self).cleanup()


# ══════════════════════════════════════════════════════════════════════
# Auto-evaluating multiprocessing node
# ══════════════════════════════════════════════════════════════════════

class MultiprocessingNode(_MultiprocessingMixin, ThreadedNode):
    """Auto-evaluating node that runs ``compute()`` in a subprocess.

    Behaves identically to :class:`ThreadedNode` from the graph's
    perspective: ``set_dirty`` queues a fresh evaluation, in-flight
    workers are cancelled when inputs change, the eval fence is held
    around the worker lifecycle, and downstream nodes are notified
    when results land.  The only difference is that ``compute()`` runs
    in a separate **process** and therefore must be picklable —
    ``@staticmethod`` is the canonical shape.

    Subprocesses can stream preview values back to the main thread via
    :func:`emit_intermediate` (or :func:`report_progress`) called on
    their ``inputs`` dict; those frames update the node cache and wake
    downstream consumers without waiting for the worker to finish.

    Example::

        @register_node
        class ImageBlurNode(MultiprocessingNode):
            node_class    = "Image"
            node_subclass = "Filter"

            def __init__(self, **kw):
                super().__init__("Gaussian Blur", **kw)
                self.add_input("image", "ndarray")
                self.add_output("result", "ndarray")

            @staticmethod
            def compute(inputs):
                from weave.node.multiprocess import (
                    emit_intermediate, report_progress,
                )
                from weave.node.multiprocess_bridge import is_cancelled_from_inputs

                img = inputs["image"]
                h, _ = img.shape[:2]
                out = img.copy()

                for y in range(h):
                    if is_cancelled_from_inputs(inputs):
                        return {"result": None}
                    out[y] = blur_row(img[y])
                    if y % 16 == 0:
                        report_progress(inputs, int(100 * y / h))
                        emit_intermediate(inputs, {"result": out})

                return {"result": out}
    """

    def __init__(self, title: str = "Multiprocessing Node", **kwargs: Any) -> None:
        super().__init__(title, **kwargs)


# ══════════════════════════════════════════════════════════════════════
# Manually-triggered multiprocessing node
# ══════════════════════════════════════════════════════════════════════

class MultiprocessingManualNode(_MultiprocessingMixin, ThreadedManualNode):
    """Button-triggered node that runs ``compute()`` in a subprocess.

    Same behaviour as :class:`ThreadedManualNode` (clicking ``execute``
    starts a worker; clicking again while running cancels it) but the
    worker runs in a separate **process**.  Suitable for heavy
    operations that should never block the GUI and should never
    auto-fire when upstream changes — exports, batch renders, training
    runs, etc.

    Like :class:`MultiprocessingNode`, ``compute()`` must be picklable
    (``@staticmethod``) and may stream previews back via
    :func:`emit_intermediate` / :func:`report_progress`.

    Manual-node cancel semantics: clicking during a run cancels the
    in-flight worker via ``set_dirty``'s in-progress branch; the
    pending dirty flag is set but does not auto-restart (manual mode).
    The user clicks ``execute`` again to start the next run.
    """

    def __init__(self, title: str = "Multiprocessing Manual", **kwargs: Any) -> None:
        super().__init__(title, **kwargs)
