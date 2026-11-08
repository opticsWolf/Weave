# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Process execution without Qt (C2, plan R9).

The worker processes Weave computes in, and how one computation is
shipped to them, waited for, cancelled and previewed -- what the canvas's
``MultiprocessingWorker`` (a ``QRunnable``) did around a pool, minus the
Qt signals. Both hosts use it:

* the canvas's multiprocess nodes (``weave.node.multiprocess``), whose
  bridge re-exports these names;
* the engine (``weave.engine.rust_backend``): a definition declared
  ``Execution.PROCESS`` / ``PROCESS_MANUAL`` computes in a worker
  process from ``RustGraph`` and ``RustDocument``, with no Qt loaded.

**The pool** (:class:`_PoolManager`) is one lazily started ``spawn`` pool
that recycles its workers, released through the shutdown registry
(``weave.engine.shutdown``) after the IPC manager that carries each task's
cancel event and preview queue.

**One computation** (:func:`run_in_process`) pickles the inputs once,
ships them with the cancel event and the preview queue, and polls: each
preview frame goes to ``on_frame`` on the calling thread, a cancel request
(``cancelled()``) is passed on, and the result or the worker's exception
comes back.

**A definition's compute** (:func:`definition_compute`) runs in the worker
on a fresh instance of the definition, with a ``ComputeContext`` whose
``display`` / ``stream`` / ``progress`` calls are preview frames and whose
``is_cancelled`` reads the cancel event.
"""
from __future__ import annotations

import multiprocessing as mp
import os
import pickle
import queue as queue_module
import signal
import sys
import threading
import time
import weakref
from typing import Any, Callable, Dict, Optional

from weave.engine import budget
from weave.logger import get_logger

log = get_logger("ProcessPool")

__all__ = [
    "MAX_TASKS_PER_CHILD", "POOL_SHUTDOWN_TIMEOUT", "ProcessCancelled",
    "MultiprocessingCancellationToken", "get_multiprocessing_pool",
    "is_cancelled_from_inputs", "emit_intermediate", "report_progress",
    "run_in_process", "definition_compute",
]

# Recycle workers after N tasks to prevent memory leaks (None = unlimited)
MAX_TASKS_PER_CHILD = 100

# Timeout for graceful pool shutdown (seconds)
POOL_SHUTDOWN_TIMEOUT = 5.0

#: The keys of the framework's IPC objects in a task's inputs.
_IPC_KEYS = ("_cancel_event", "_intermediate_queue")


class ProcessCancelled(RuntimeError):
    """The computation was cancelled before it returned."""


# ═══════════════════════════════════════════════════════════════════════════════
# POOL MANAGER (released through the shutdown registry)
# ═══════════════════════════════════════════════════════════════════════════════

class _PoolManager:
    """
    Lazy-initialized singleton ProcessPool with emergency cleanup.

    Both tiers of the Hybrid Shutdown Strategy are run by the
    ``ShutdownRegistry`` (``weave/engine/shutdown.py``), which this class
    is the original prototype of: :meth:`release` is the graceful tier
    and :meth:`force` the emergency one.  What moving there buys is
    *ordering* against the other owners of exclusive resources, and
    being released by the relaunch path — which spawns a replacement
    process and so must not leave this one's workers running.
    """
    _instance: Optional[mp.Pool] = None
    _context = None
    _shutdown_initiated: bool = False
    _emergency_cleanup_registered: bool = False
    _participant = None  # ShutdownRegistry handle, set on first use
    _dying: Optional[mp.Pool] = None  # released uncleanly, awaiting force
    _active_workers: weakref.WeakSet = weakref.WeakSet()  # Track live workers
    # The per-task IPC objects (cancel event, intermediate queue) come from
    # a Manager: its proxies pickle into a pool worker for any task. Plain
    # ``ctx.Event()`` / ``ctx.Queue()`` cross into a process only by
    # inheritance -- ``Pool.apply_async`` refuses them ("Condition objects
    # should only be shared between processes through inheritance"), so no
    # task could ever be dispatched.
    _manager = None
    _manager_participant = None
    # Starting the pool or the manager spawns processes and lets go of the
    # GIL: without a lock, two threads dispatching at once (engine jobs
    # under run_parallel, two canvas workers) would each start one.
    _start_lock = threading.RLock()

    @classmethod
    def get_context(cls):
        """Get spawn context (cross-platform safe with Qt).

        Note: ``mp.get_context('spawn')`` already returns a configured
        spawn context.  Earlier versions of this file called
        ``cls._context.set_start_method('spawn', force=True)`` here, but
        ``set_start_method`` is a module-level function on
        ``multiprocessing``, not a method on a context object — that line
        raised ``AttributeError`` on CPython and has been removed.
        """
        if cls._context is None:
            cls._context = mp.get_context('spawn')
        return cls._context

    @classmethod
    def get_manager(cls):
        """The shared Manager whose proxies carry per-task IPC objects.

        Started on first use and registered with the shutdown registry
        *before* the pool is (a pool is only built when a worker runs, and
        the worker's IPC objects are made first), so the registry, which
        releases in reverse order, shuts the pool down first and the
        manager after it -- no worker is left holding a dead proxy.
        """
        with cls._start_lock:
            if cls._manager is None:
                cls._manager = cls.get_context().Manager()
                log.info("Started the multiprocessing IPC manager")
                cls._register_manager()
            return cls._manager

    @classmethod
    def _register_manager(cls):
        if cls._manager_participant is not None:
            return
        from weave.engine.shutdown import (
            get_shutdown_registry, install_shutdown_handlers,
        )
        install_shutdown_handlers()
        cls._manager_participant = get_shutdown_registry().register(
            "process IPC manager", cls.release_manager, force=cls.force_manager,
            timeout_s=POOL_SHUTDOWN_TIMEOUT,
        )

    @classmethod
    def release_manager(cls, timeout: float = POOL_SHUTDOWN_TIMEOUT) -> bool:
        """Stop the manager's server process. True when it exited cleanly."""
        cls._manager_participant = None
        manager, cls._manager = cls._manager, None
        if manager is None:
            return True
        try:
            manager.shutdown()
        except Exception as e:  # noqa: BLE001 - shutdown must not raise
            log.error(f"Error stopping the IPC manager: {e}")
            cls._manager = manager      # keep it reachable for force_manager
            return False
        return True

    @classmethod
    def force_manager(cls) -> None:
        manager, cls._manager = cls._manager, None
        process = getattr(manager, "_process", None)
        if process is not None and process.is_alive():
            try:
                process.terminate()
                process.join(1.0)
            except Exception:  # noqa: BLE001
                pass

    @classmethod
    def get_pool(cls, processes: Optional[int] = None) -> mp.Pool:
        """Return global process pool with maxtasksperchild for stability."""
        with cls._start_lock:
            return cls._get_pool_locked(processes)

    @classmethod
    def _get_pool_locked(cls, processes: Optional[int]) -> mp.Pool:
        if cls._instance is None:
            ctx = cls.get_context()
            # A pool that was shut down and is being built again is a new
            # pool; leaving the latch set would make its shutdown a no-op.
            cls._shutdown_initiated = False

            # Initialize pool with worker recycling to prevent memory bloat
            if processes is None:
                # One worker per thread of the budget (P4), not per core.
                processes = budget.process_count()
            cls._instance = ctx.Pool(
                processes=processes,
                maxtasksperchild=MAX_TASKS_PER_CHILD,
                initializer=cls._init_worker_process,
                initargs=()
            )

            log.info(f"Started multiprocessing pool "
                     f"(workers={processes or 'auto'}, "
                     f"maxtasksperchild={MAX_TASKS_PER_CHILD})")

            cls._register_with_registry()

        return cls._instance

    @staticmethod
    def _init_worker_process():
        """
        Initialize each worker process.
        - Ignore SIGINT so parent controls shutdown
        - Set process name for easier debugging
        """
        signal.signal(signal.SIGINT, signal.SIG_IGN)
        try:
            from setproctitle import setproctitle
            setproctitle("weave_worker")
        except ImportError:
            pass
        log.debug(f"Worker process started (PID: {os.getpid()})")

    @classmethod
    def _register_with_registry(cls):
        """Hand the pool to the ShutdownRegistry (both tiers).

        The registry owns the escalation and the ordering now: it calls
        :meth:`release` and, when that reports it had to terminate
        workers, :meth:`force`.  ``install_shutdown_handlers()`` is
        called here *without* an app so the ``atexit`` tier exists even
        in a process that never installs anything — the safety net this
        class used to register for itself.  The host's own call, with a
        ``QApplication``, still adds the graceful tier.
        """
        if cls._participant is not None:
            return
        from weave.engine.shutdown import (
            get_shutdown_registry, install_shutdown_handlers,
        )
        install_shutdown_handlers()
        cls._participant = get_shutdown_registry().register(
            "process pool", cls.release, force=cls.force,
            timeout_s=POOL_SHUTDOWN_TIMEOUT + 2.0,
        )
        log.debug("Process pool registered with the shutdown registry")

    @classmethod
    def release(cls, timeout: float = POOL_SHUTDOWN_TIMEOUT) -> bool:
        """The registry's graceful tier."""
        cls._participant = None
        return cls.shutdown(graceful=True, timeout=timeout)

    @classmethod
    def force(cls) -> None:
        """The registry's forceful tier: kill whatever is still standing."""
        cls._terminate_now("FORCED CLEANUP")

    @staticmethod
    def _join_pool_with_deadline(pool: mp.Pool, timeout: float) -> bool:
        """Join an ``mp.Pool`` by joining its worker processes individually.

        ``mp.Pool.join()`` does **not** accept a ``timeout`` argument on
        CPython — calling ``pool.join(timeout=…)`` raises ``TypeError``.
        We walk ``pool._pool`` and apply per-process ``join(timeout=…)``
        deadlines that sum to roughly ``timeout`` total.

        Returns True if every worker process exited within the deadline.
        """
        deadline = time.monotonic() + max(0.0, timeout)
        workers = list(getattr(pool, '_pool', []) or [])

        if not workers:
            # Private attr unavailable (future Python?) — fall back to a
            # blocking join.  We can't bound the wait without it.
            try:
                pool.join()
            except Exception:
                pass
            return True

        for p in workers:
            remaining = max(0.0, deadline - time.monotonic())
            try:
                p.join(timeout=remaining)
            except Exception:
                pass

        return all(not p.is_alive() for p in workers)

    @classmethod
    def shutdown(cls, graceful: bool = True,
                 timeout: float = POOL_SHUTDOWN_TIMEOUT) -> bool:
        """
        Tier 1: Graceful shutdown (run by the ShutdownRegistry).

        Args:
            graceful: If True, uses close()+join(); else terminate()
            timeout: Seconds to wait for workers to finish

        Returns True when every worker exited of its own accord.  The
        registry reads that value: anything else escalates to
        :meth:`force`, so "we had to terminate" must not be reported as
        a clean release.
        """
        if cls._shutdown_initiated:
            return True

        cls._shutdown_initiated = True
        log.info(f"Initiating pool shutdown (graceful={graceful})...")

        if cls._instance is None:
            return True

        clean = True

        try:
            # Cancel any running workers first (cooperative). A WeakSet
            # yields the workers themselves, not references to them.
            for worker in list(cls._active_workers):
                if worker is not None and hasattr(worker, '_token'):
                    try:
                        worker._token.cancel()
                    except Exception:
                        pass

            if graceful:
                cls._instance.close()
                joined_cleanly = cls._join_pool_with_deadline(
                    cls._instance, timeout=timeout
                )

                # If workers didn't finish gracefully, escalate to terminate
                if not joined_cleanly:
                    log.warning("Graceful shutdown failed, escalating to terminate")
                    clean = False
                    cls._instance.terminate()
                    cls._join_pool_with_deadline(cls._instance, timeout=2.0)
            else:
                clean = False
                cls._instance.terminate()
                cls._join_pool_with_deadline(cls._instance, timeout=timeout)

        except Exception as e:
            log.error(f"Error during pool shutdown: {e}")
            clean = False
        finally:
            # An unclean release keeps the object reachable: the
            # registry's forceful tier runs *after* this returns False,
            # and it cannot SIGKILL workers whose pool we already
            # dropped on the floor.
            cls._dying = None if clean else cls._instance
            cls._instance = None
            log.info("Pool shutdown complete")
        return clean

    @classmethod
    def _emergency_atexit_cleanup(cls):
        """Kept for callers that registered this directly with atexit."""
        if cls._instance is not None and not cls._shutdown_initiated:
            cls._terminate_now("EMERGENCY CLEANUP")

    @classmethod
    def _terminate_now(cls, what: str):
        """Kill the pool immediately — no patience for zombies.

        Unconditional, because this is what the registry escalates to
        *after* a graceful release already reported that it could not
        finish: re-checking ``_shutdown_initiated`` here would make the
        forceful tier a no-op in exactly the case it exists for.
        """
        pool = cls._instance if cls._instance is not None else cls._dying
        if pool is not None:
            log.warning(f"{what}: Terminating orphaned pool")
            try:
                # Kill immediately - don't wait in atexit context
                pool.terminate()
                # Short wait then force kill if needed
                cls._join_pool_with_deadline(pool, timeout=1.0)

                # Force SIGKILL on Unix if still alive
                if sys.platform != 'win32' and hasattr(pool, '_pool'):
                    for p in pool._pool:
                        if p.is_alive():
                            try:
                                os.kill(p.pid, signal.SIGKILL)
                            except Exception:
                                pass
            except Exception as e:
                log.error(f"{what} failed: {e}")
            finally:
                cls._instance = None
                cls._dying = None


def get_multiprocessing_pool(processes: Optional[int] = None) -> mp.Pool:
    return _PoolManager.get_pool(processes)


# ═══════════════════════════════════════════════════════════════════════════════
# CANCELLATION & INTERMEDIATE RESULTS
# ═══════════════════════════════════════════════════════════════════════════════

class MultiprocessingCancellationToken:
    """Process-safe cancellation token: a Manager ``Event`` proxy, which
    pickles into a pool worker with the task (see ``_PoolManager``)."""
    __slots__ = ("_event",)

    def __init__(self):
        self._event = _PoolManager.get_manager().Event()

    def cancel(self) -> None:
        try:
            self._event.set()
        except (OSError, EOFError, BrokenPipeError):
            pass    # the manager is gone (shutdown): nothing left to cancel

    def is_cancelled(self) -> bool:
        try:
            return self._event.is_set()
        except (OSError, EOFError, BrokenPipeError):
            return True     # the manager is gone: treat the task as cancelled


def is_cancelled_from_inputs(inputs: Dict[str, Any]) -> bool:
    """Check cancellation from subprocess."""
    evt = inputs.get('_cancel_event')
    return evt is not None and evt.is_set()


def emit_intermediate(inputs: Dict[str, Any], results: Dict[str, Any]) -> bool:
    """
    Emit intermediate results from subprocess.
    Non-blocking; returns False if queue is full.
    """
    q = inputs.get('_intermediate_queue')
    if q is not None:
        try:
            q.put_nowait(results)
            return True
        except (queue_module.Full, AttributeError, BrokenPipeError):
            pass
    return False


def report_progress(inputs: Dict[str, Any], percent: int) -> bool:
    """Convenience wrapper for progress updates."""
    return emit_intermediate(inputs, {'_progress': max(0, min(100, percent))})


def _run_pickled(
    compute_fn: Callable[[Dict[str, Any]], Any],
    inputs_payload: bytes,
    cancel_event: Any,
    intermediate_queue: Any,
) -> Any:
    """Subprocess entrypoint: reconstitute inputs from pre-pickled bytes.

    The user inputs are serialized exactly once on the dispatching thread
    and shipped here as ``bytes`` — so ``pool.apply_async`` copies a buffer
    instead of running a second structured pickle over large ndarray
    inputs.  The framework IPC objects (cancel event + intermediate queue)
    are Manager proxies, passed separately: a proxy reconnects to the
    manager when it is unpickled here, which the pre-pickled blob would
    not do for it.
    """
    inputs = pickle.loads(inputs_payload)
    inputs['_cancel_event'] = cancel_event
    inputs['_intermediate_queue'] = intermediate_queue
    return compute_fn(inputs)


# ═══════════════════════════════════════════════════════════════════════════════
# ONE COMPUTATION, WITHOUT QT
# ═══════════════════════════════════════════════════════════════════════════════

class _Task:
    """What the pool's shutdown cancels while a computation is in flight."""
    __slots__ = ("_token", "__weakref__")

    def __init__(self, token: MultiprocessingCancellationToken) -> None:
        self._token = token


def run_in_process(compute_fn: Callable[[Dict[str, Any]], Any], inputs: Dict[str, Any], *,
                   cancelled: Callable[[], bool] = lambda: False,
                   on_frame: Optional[Callable[[Any], None]] = None,
                   poll: float = 0.005, grace: float = 0.5) -> Any:
    """Run ``compute_fn(inputs)`` in the pool and return what it returns.

    Blocks the calling thread (a worker thread or the engine's), not the
    process: it sleeps between polls. Each preview frame the computation
    emits (:func:`emit_intermediate`, :func:`report_progress`) goes to
    *on_frame*, on this thread, in order. When *cancelled* turns true the
    task's cancel event is set, the worker gets *grace* seconds to return,
    and :class:`ProcessCancelled` is raised. An exception in the worker is
    re-raised here.

    Raises:
        RuntimeError: the inputs cannot be pickled (before anything runs).
    """
    try:
        payload = pickle.dumps(inputs)
    except (pickle.PicklingError, TypeError, AttributeError) as e:
        raise RuntimeError(f"input data must be picklable for subprocess dispatch: {e}") from e
    token = MultiprocessingCancellationToken()
    task = _Task(token)
    _PoolManager._active_workers.add(task)
    frames = _PoolManager.get_manager().Queue(maxsize=100)

    def drain(timeout: float = 0.0) -> None:
        while True:
            try:
                frame = frames.get(timeout=timeout) if timeout else frames.get_nowait()
            except (queue_module.Empty, OSError, EOFError, BrokenPipeError):
                return
            if on_frame is not None:
                on_frame(frame)

    try:
        if cancelled():
            raise ProcessCancelled("cancelled before it started")
        # The worker computes on a core of the budget (P4): held while it
        # runs, so library and process plugin kernels see it taken.
        with budget.reserve(1):
            result = get_multiprocessing_pool().apply_async(
                _run_pickled, (compute_fn, payload, token._event, frames))
            while not result.ready():
                drain()
                if cancelled() or token.is_cancelled():
                    token.cancel()
                    try:
                        result.get(timeout=grace)
                    except Exception:  # noqa: BLE001 - abandoned either way
                        pass
                    raise ProcessCancelled("cancelled while computing")
                time.sleep(poll)
            drain(timeout=0.05)
            return result.get(timeout=5.0)
    finally:
        _PoolManager._active_workers.discard(task)


# ═══════════════════════════════════════════════════════════════════════════════
# A DEFINITION'S COMPUTE IN A WORKER (Execution.PROCESS)
# ═══════════════════════════════════════════════════════════════════════════════

class _ProcessContext:
    """``ComputeContext`` in a worker process: its calls are preview
    frames for the host (``_display``, ``_progress``, an output's value)."""

    __slots__ = ("_inputs",)

    def __init__(self, inputs: Dict[str, Any]) -> None:
        self._inputs = inputs

    def display(self, name: str, value: Any) -> None:
        emit_intermediate(self._inputs, {"_display": {name: value}})

    def is_cancelled(self) -> bool:
        try:
            return is_cancelled_from_inputs(self._inputs)
        except (OSError, EOFError, BrokenPipeError):
            return True

    def stream(self, port: str, value: Any, throttle_ms: Optional[int] = None) -> None:
        emit_intermediate(self._inputs, {port: value})

    def progress(self, percent: int) -> None:
        report_progress(self._inputs, int(percent))


def definition_compute(defn: type, inputs: Dict[str, Any]) -> Any:
    """The worker's end of an ``Execution.PROCESS`` node: ``compute`` on a
    fresh instance of *defn* (a definition's ``self`` does not cross into
    the worker: a process node's compute keeps no state between runs)."""
    ctx = _ProcessContext(inputs)
    args = {k: v for k, v in inputs.items() if k not in _IPC_KEYS}
    return defn().compute(args, ctx)


def apply_frame(frame: Any, ctx: Any) -> None:
    """Hand one preview frame to a host's ``ComputeContext``."""
    if not isinstance(frame, dict):
        return
    for key, value in frame.items():
        if key == "_progress":
            ctx.progress(int(value))
        elif key == "_display" and isinstance(value, dict):
            for name, shown in value.items():
                ctx.display(name, shown)
        else:
            ctx.stream(key, value)
