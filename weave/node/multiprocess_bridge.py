# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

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
import time
import traceback
import pickle
from typing import Any, Dict, Callable, List

from PySide6.QtCore import QRunnable, Signal, QCoreApplication

from weave.node.threaded import WorkerSignals as BaseWorkerSignals
from weave.logger import get_logger

log = get_logger("MultiprocessingBridge")

# ═══════════════════════════════════════════════════════════════════════════════
# CONFIGURATION
# ═══════════════════════════════════════════════════════════════════════════════

# The pool, its IPC objects and the task helpers are Qt-free and live in
# ``weave.engine.process_pool`` (C2), where the engine uses them too; the
# names stay importable from here.
from weave.engine.process_pool import (  # noqa: E402,F401 - re-exported
    MAX_TASKS_PER_CHILD,
    POOL_SHUTDOWN_TIMEOUT,
    _PoolManager,
    get_multiprocessing_pool,
)

# ═══════════════════════════════════════════════════════════════════════════════
# SIGNALS
# ═══════════════════════════════════════════════════════════════════════════════

class MPWorkerSignals(BaseWorkerSignals):
    """Extended signals with intermediate result channel."""
    intermediate = Signal(object)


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


from weave.engine.process_pool import (  # noqa: E402,F401 - re-exported
    MultiprocessingCancellationToken,
    _run_pickled,
    emit_intermediate,
    is_cancelled_from_inputs,
    report_progress,
)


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
