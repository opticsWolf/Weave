# -*- coding: utf-8 -*-
"""
Weave Multiprocessing Bridge — Hardened Edition
===============================================
Implements two-tier shutdown (Qt graceful + atexit emergency, both run
by ``weave.engine.shutdown``) and zombie process prevention via
maxtasksperchild and aggressive termination.

Usage:
    import multiprocessing
    multiprocessing.set_start_method('spawn')

    from weave.multiprocessing_interface import (
        setup_multiprocessing_cleanup,
        MultiprocessingNode,  # if importing nodes directly
    )

    app = QApplication(sys.argv)
    setup_multiprocessing_cleanup(app)  # Registers both Qt and atexit handlers
"""

import multiprocessing as mp
import queue as queue_module
import signal
import os
import time
import traceback
import pickle
import sys
import weakref
from typing import Any, Dict, Optional, Callable, List

from PySide6.QtCore import QRunnable, Signal, QCoreApplication

from weave.node.threaded import WorkerSignals as BaseWorkerSignals
from weave.logger import get_logger

log = get_logger("MultiprocessingBridge")

# ═══════════════════════════════════════════════════════════════════════════════
# CONFIGURATION
# ═══════════════════════════════════════════════════════════════════════════════

# Recycle workers after N tasks to prevent memory leaks (None = unlimited)
MAX_TASKS_PER_CHILD = 100

# Timeout for graceful pool shutdown (seconds)
POOL_SHUTDOWN_TIMEOUT = 5.0

# ═══════════════════════════════════════════════════════════════════════════════
# SIGNALS
# ═══════════════════════════════════════════════════════════════════════════════

class MPWorkerSignals(BaseWorkerSignals):
    """Extended signals with intermediate result channel."""
    intermediate = Signal(object)


# ═══════════════════════════════════════════════════════════════════════════════
# POOL MANAGER (released through the shutdown registry)
# ═══════════════════════════════════════════════════════════════════════════════

class _PoolManager:
    """
    Lazy-initialized singleton ProcessPool with emergency cleanup.

    Both tiers of the Hybrid Shutdown Strategy are now run by the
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
        if cls._instance is None:
            ctx = cls.get_context()
            # A pool that was shut down and is being built again is a new
            # pool; leaving the latch set would make its shutdown a no-op.
            cls._shutdown_initiated = False

            # Initialize pool with worker recycling to prevent memory bloat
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
    """Public accessor for the shared process pool."""
    return _PoolManager.get_pool(processes)

def setup_multiprocessing_cleanup(app: QCoreApplication):
    """
    Initialize the Hybrid Shutdown Strategy.
    Call this once after creating QApplication.

    Both tiers now come from ``weave.engine.shutdown``: the pool is one
    participant among the other owners of exclusive resources, released
    in reverse registration order so it goes before anything it was
    built on top of, and released by the *relaunch* path too — which a
    handler wired only to ``aboutToQuit`` never was.

    Kept as the public entry point because it is the documented one, and
    because a host that calls only this still gets a correctly wired
    application.
    """
    from weave.engine.shutdown import install_shutdown_handlers

    install_shutdown_handlers(app)
    _PoolManager._register_with_registry()

    log.debug("Multiprocessing cleanup initialized (shutdown registry)")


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

    The user inputs are serialized exactly once on the main thread (in
    :meth:`MultiprocessingWorker.__init__`) and shipped here as ``bytes`` —
    so ``pool.apply_async`` copies a buffer instead of running a second
    structured pickle over large ndarray inputs.  The framework IPC objects
    (cancel event + intermediate queue) are Manager proxies, passed
    separately: a proxy reconnects to the manager when it is unpickled
    here, which the pre-pickled blob would not do for it.
    """
    inputs = pickle.loads(inputs_payload)
    inputs['_cancel_event'] = cancel_event
    inputs['_intermediate_queue'] = intermediate_queue
    return compute_fn(inputs)


# ═══════════════════════════════════════════════════════════════════════════════
# WORKER (with zombie tracking)
# ═══════════════════════════════════════════════════════════════════════════════

class MultiprocessingWorker(QRunnable):
    """
    QRunnable wrapper for multiprocessing with intermediate result support.
    Registers itself with PoolManager for emergency tracking.
    """

    # Grace period (seconds) given to the subprocess to notice a cancel
    # event and return before we abandon ``async_result``.  Keeps the
    # mp.Queue feeder thread from racing with our ``_cleanup()`` close.
    CANCEL_GRACE_PERIOD: float = 0.5

    def __init__(
        self,
        compute_fn: Callable[[Dict[str, Any]], Any],
        inputs: Dict[str, Any],
        cancel_token: MultiprocessingCancellationToken,
    ):
        super().__init__()
        self.setAutoDelete(True)
        self._compute_fn = compute_fn
        self._token = cancel_token
        self.signals = MPWorkerSignals()

        # Register with manager for emergency cleanup
        _PoolManager._active_workers.add(self)

        # Setup IPC: a Manager queue proxy, which pickles into the pool
        # worker with the task (a plain ctx.Queue() would be refused).
        self._intermediate_queue = _PoolManager.get_manager().Queue(maxsize=100)

        # Serialize the user inputs exactly ONCE, here.  ``run()`` ships
        # these bytes verbatim through ``_run_pickled`` so ``apply_async``
        # copies a buffer rather than running a second structured pickle
        # over large ndarray inputs (P4.2).  This also doubles as the early
        # picklability check — it raises *before* dispatch, i.e. before the
        # node commits to the COMPUTING state and the eval fence (which the
        # caller releases on failure).  The compute function's picklability
        # is gated once-per-class on the node side (``_is_compute_picklable``)
        # and is not re-checked here.
        try:
            self._inputs_payload: bytes = pickle.dumps(inputs)
        except (pickle.PicklingError, TypeError, AttributeError) as e:
            raise RuntimeError(
                f"input data must be picklable for subprocess dispatch: {e}"
            ) from e

    def run(self) -> None:
        """Execute in QThreadPool thread."""
        if self._token.is_cancelled():
            self.signals.cancelled.emit()
            self._cleanup()
            return

        pool = get_multiprocessing_pool()

        async_result = None
        try:
            # Ship the pre-pickled user inputs + framework IPC objects to
            # ``_run_pickled``.  ``apply_async`` re-pickles its args, but the
            # bulky user payload is already ``bytes`` (a buffer copy) rather
            # than a second structured serialize of the ndarray inputs.
            async_result = pool.apply_async(
                _run_pickled,
                (self._compute_fn, self._inputs_payload,
                 self._token._event, self._intermediate_queue),
            )

            # Poll loop: check completion, cancellation, and intermediate queue
            poll_interval = 0.005
            while not async_result.ready():
                # Drain intermediate queue
                self._drain_queue()

                if self._token.is_cancelled():
                    # Grace period: give the subprocess a chance to notice
                    # the cancel event, return its (possibly partial) result,
                    # and stop writing to the intermediate queue *before*
                    # ``_cleanup()`` closes the parent end.  Without this,
                    # the subprocess racks up ``BrokenPipeError`` on its
                    # next ``put_nowait`` and ``async_result`` is abandoned
                    # un-consumed.
                    try:
                        async_result.get(timeout=self.CANCEL_GRACE_PERIOD)
                    except mp.TimeoutError:
                        # Subprocess didn't respond in time — abandon it.
                        # The pool will recycle the worker eventually
                        # (or it will finish and the result is discarded).
                        pass
                    except Exception:
                        # Subprocess raised after seeing the cancel — fine.
                        pass
                    self.signals.cancelled.emit()
                    self._cleanup()
                    return

                time.sleep(poll_interval)

            # Final drain
            self._drain_queue(final=True)

            # Get result.  ``ready()`` returning True guarantees this is
            # non-blocking on healthy pools; the timeout is defence in
            # depth against a hung result handler thread.
            try:
                result = async_result.get(timeout=5.0)
            except mp.TimeoutError:
                if not self._token.is_cancelled():
                    self.signals.error.emit((
                        TimeoutError(
                            "Worker result not retrievable within 5s of ready()"
                        ),
                        "",
                    ))
                return

            if self._token.is_cancelled():
                self.signals.cancelled.emit()
            else:
                self.signals.finished.emit(result)

        except Exception as exc:
            if not self._token.is_cancelled():
                tb = traceback.format_exc()
                self.signals.error.emit((exc, tb))
        finally:
            self._cleanup()

    def _drain_queue(self, final: bool = False):
        """Pull items from intermediate queue."""
        timeout = 0.1 if final else 0.001
        q = self._intermediate_queue
        if q is None:
            return
        try:
            while True:
                try:
                    data = q.get(timeout=timeout) if final else q.get_nowait()
                    self.signals.intermediate.emit(data)
                    if not final:
                        break
                except queue_module.Empty:
                    break
        except Exception:
            pass

    def _cleanup(self):
        """Cleanup resources."""
        # A Manager proxy has no feeder thread to close or join: dropping
        # the reference releases the manager's queue.
        self._intermediate_queue = None
        # Remove from tracking
        _PoolManager._active_workers.discard(self)


# ═══════════════════════════════════════════════════════════════════════════════
# SHARED MEMORY (released through the shutdown registry)
# ═══════════════════════════════════════════════════════════════════════════════

class SharedMemoryHandle:
    """
    Shared memory handle with automatic cleanup registration.
    Prevents shared memory leaks if the app crashes.

    Segments are released through the ``ShutdownRegistry`` as one
    participant covering all of them, rather than one ``atexit``
    callback per segment.  Per-segment registration had two problems: a
    process that creates and unlinks many segments accumulated a dead
    callback (holding the handle alive) for every one of them, since
    ``atexit`` has no practical unregister-by-value for a bound method;
    and ``atexit`` alone never ran before a relaunch spawned its
    replacement.

    Ordering against the pool is deliberately not fought over.  Unlink
    removes a *name*: a worker that already mapped the segment keeps
    reading it, and at shutdown no worker is attaching by name any more.
    """

    _global_handles: List['SharedMemoryHandle'] = []
    _participant = None  # ShutdownRegistry handle, set on first create()

    def __init__(self, shm: 'mp.shared_memory.SharedMemory', name: str, size: int):
        self.shm = shm
        self.name = name
        self.size = size
        self._closed = False
        self._unlink_on_exit = True

        # Register for emergency cleanup
        SharedMemoryHandle._global_handles.append(self)

    @classmethod
    def create(cls, size: int) -> 'SharedMemoryHandle':
        """Create new shared memory block."""
        ctx = _PoolManager.get_context()
        shm = ctx.shared_memory.SharedMemory(create=True, size=size)
        handle = cls(shm, shm.name, size)
        cls._register_with_registry()
        return handle

    @classmethod
    def _register_with_registry(cls):
        """One participant for every segment, registered on first use."""
        if cls._participant is not None:
            return
        from weave.engine.shutdown import (
            get_shutdown_registry, install_shutdown_handlers,
        )
        install_shutdown_handlers()
        cls._participant = get_shutdown_registry().register(
            "shared memory", cls.release_all,
        )
        log.debug("Shared memory registered with the shutdown registry")

    @classmethod
    def release_all(cls, timeout: float = 0.0) -> bool:
        """Unlink every segment this process still owns.

        Returns True when nothing is left holding a name, which is the
        only outcome the registry can escalate from -- and there is
        nothing forceful to escalate *to*: a name that will not unlink
        will not unlink harder.
        """
        for handle in list(cls._global_handles):
            try:
                handle.unlink()
            except Exception as e:            # noqa: BLE001 - see shutdown docs
                log.error(f"Could not unlink shared memory {handle.name}: {e}")
        left = [h for h in cls._global_handles if h._unlink_on_exit]
        if left:
            log.warning(f"{len(left)} shared memory segment(s) still named")
        return not left

    def copy_from(self, buffer):
        self.shm.buf[:len(buffer)] = buffer

    def to_numpy(self, dtype, shape):
        """View as numpy array (zero-copy)."""
        import numpy as np
        return np.ndarray(shape, dtype=dtype, buffer=self.shm.buf)

    def close(self):
        """Close this reference (call from subprocess)."""
        if not self._closed:
            self.shm.close()
            self._closed = True

    def unlink(self):
        """Permanently remove (call from main process when done)."""
        if self._unlink_on_exit:
            try:
                self.shm.unlink()
                self._unlink_on_exit = False
            except Exception:
                pass
            # Remove from tracking
            if self in SharedMemoryHandle._global_handles:
                SharedMemoryHandle._global_handles.remove(self)

    def _emergency_unlink(self):
        """Kept for callers that registered this with atexit directly."""
        if self._unlink_on_exit:
            try:
                self.shm.unlink()
            except Exception:
                pass

    def __getstate__(self):
        return {'name': self.name, 'size': self.size}

    def __setstate__(self, state):
        self.name = state['name']
        self.size = state['size']
        ctx = mp.get_context('spawn')
        self.shm = ctx.shared_memory.SharedMemory(name=self.name)
        self._closed = False
        self._unlink_on_exit = False  # Only creator unlinks


def check_picklable(obj: Any, name: str = "object") -> bool:
    """Debug helper."""
    try:
        pickle.dumps(obj)
        return True
    except Exception as e:
        log.warning(f"{name} is not picklable: {e}")
        return False
