# -*- coding: utf-8 -*-
"""The owners of exclusive resources, on the shutdown registry.

The registry existed in Phase 5 with a single participant, which meant
its two real guarantees — ordering between owners, and release on the
*relaunch* path and not just on quit — were unavailable to the two
things that actually hold hardware: the worker process pool and the GGUF
model server.  These tests pin the contract each of them now has to
honour, without starting either.
"""

from __future__ import annotations

import pytest

from weave.engine import shutdown as sd
from weave.node.multiprocess_bridge import _PoolManager


class _FakeWorker:
    def __init__(self, alive: bool) -> None:
        self._alive = alive
        self.pid = 4242
        self.joined = False
        self.killed = False

    def is_alive(self) -> bool:
        return self._alive

    def join(self, timeout=None) -> None:
        self.joined = True


class _FakePool:
    """An ``mp.Pool`` as far as the shutdown path is concerned."""

    def __init__(self, *, workers_stop: bool) -> None:
        self._pool = [_FakeWorker(alive=not workers_stop)]
        self.closed = False
        self.terminated = False

    def close(self) -> None:
        self.closed = True

    def terminate(self) -> None:
        self.terminated = True
        for worker in self._pool:
            worker._alive = False


@pytest.fixture
def pool_state():
    """Restore the class-level singleton whatever a test does to it."""
    saved = (_PoolManager._instance, _PoolManager._dying,
             _PoolManager._participant, _PoolManager._shutdown_initiated)
    _PoolManager._instance = None
    _PoolManager._dying = None
    _PoolManager._participant = None
    _PoolManager._shutdown_initiated = False
    yield
    (_PoolManager._instance, _PoolManager._dying,
     _PoolManager._participant, _PoolManager._shutdown_initiated) = saved


# ── the installer's two tiers ─────────────────────────────────────────────

def test_a_bare_install_does_not_swallow_the_hosts_app(monkeypatch):
    """The bug a single "installed" flag would have caused.

    A resource owner installs the atexit tier when it registers, long
    before the host wires its ``QApplication``.  If that first call
    marked the whole thing done, Qt would quit with nobody listening.
    """
    registered = []
    monkeypatch.setattr(sd, "_ATEXIT_INSTALLED", False)
    monkeypatch.setattr(sd, "_APP_CONNECTED", False)
    monkeypatch.setattr(sd.atexit, "register", lambda fn: registered.append(fn))

    class _Signal:
        def __init__(self) -> None:
            self.slots = []

        def connect(self, slot) -> None:
            self.slots.append(slot)

    class _App:
        aboutToQuit = _Signal()

    sd.install_shutdown_handlers()              # the owner, with no app
    app = _App()
    sd.install_shutdown_handlers(app)           # the host, later

    assert len(registered) == 1, "the atexit tier is installed exactly once"
    assert app.aboutToQuit.slots == [sd.get_shutdown_registry().run]


# ── the process pool ──────────────────────────────────────────────────────

def test_the_pool_registers_itself_and_releases_cleanly(pool_state, monkeypatch):
    registry = sd.ShutdownRegistry()
    monkeypatch.setattr(sd, "get_shutdown_registry", lambda: registry)
    _PoolManager._instance = _FakePool(workers_stop=True)
    _PoolManager._register_with_registry()

    assert registry.run() is True
    assert _PoolManager._instance is None


def test_a_pool_that_will_not_stop_is_reported_and_forced(pool_state, monkeypatch):
    """Terminating is not releasing cleanly.

    ``shutdown`` used to return None, so every outcome looked the same
    to a caller.  The registry reads the return value: a pool that had
    to be terminated must report False, and must still be *reachable*
    when the forceful tier runs — a pool dropped on the floor cannot
    have its workers killed.
    """
    registry = sd.ShutdownRegistry()
    monkeypatch.setattr(sd, "get_shutdown_registry", lambda: registry)
    pool = _FakePool(workers_stop=False)
    _PoolManager._instance = pool
    _PoolManager._register_with_registry()

    assert registry.run() is False
    assert pool.terminated
    assert _PoolManager._instance is None and _PoolManager._dying is None


def test_a_rebuilt_pool_can_be_shut_down_again(pool_state, monkeypatch):
    """The latch is per pool, not per process."""
    monkeypatch.setattr(sd, "get_shutdown_registry", lambda: sd.ShutdownRegistry())
    _PoolManager._instance = _FakePool(workers_stop=True)
    assert _PoolManager.shutdown() is True

    second = _FakePool(workers_stop=True)
    monkeypatch.setattr(_PoolManager, "_context", type(
        "_Ctx", (), {"Pool": staticmethod(lambda **kw: second)})())
    _PoolManager.get_pool()
    assert _PoolManager.shutdown() is True
    assert second.closed, "the second pool was closed, not silently skipped"


# ── ordering between owners ───────────────────────────────────────────────

def test_the_pool_is_released_before_the_session_snapshot(pool_state, monkeypatch):
    """Reverse registration order, on the two real owners.

    The session registers when persistence installs; the pool registers
    lazily, on first use.  So the pool must go first — the snapshot's
    deletion is what means "this process exited cleanly", and it must
    not be able to say that while workers are still running.
    """
    registry = sd.ShutdownRegistry()
    monkeypatch.setattr(sd, "get_shutdown_registry", lambda: registry)
    order = []
    registry.register("session snapshot", lambda t: order.append("session") or True)
    _PoolManager._instance = _FakePool(workers_stop=True)
    _PoolManager._register_with_registry()
    monkeypatch.setattr(_PoolManager, "shutdown",
                        classmethod(lambda cls, **kw: order.append("pool") or True))

    registry.run()
    assert order == ["pool", "session"]


# ── shared memory ─────────────────────────────────────────────────────────


class _FakeSegment:
    """A ``SharedMemoryHandle`` as far as release_all is concerned."""

    def __init__(self, *, unlinks: bool) -> None:
        self.name = "seg"
        self._unlinks = unlinks
        self._unlink_on_exit = True
        self.unlinked = False

    def unlink(self) -> None:
        if not self._unlinks:
            raise OSError("still mapped")
        self.unlinked = True
        self._unlink_on_exit = False


@pytest.fixture
def segments():
    from weave.node.multiprocess_bridge import SharedMemoryHandle

    saved = (list(SharedMemoryHandle._global_handles),
             SharedMemoryHandle._participant)
    SharedMemoryHandle._global_handles = []
    SharedMemoryHandle._participant = None
    yield SharedMemoryHandle
    SharedMemoryHandle._global_handles, SharedMemoryHandle._participant = saved


def test_every_segment_is_unlinked_by_one_participant(segments, monkeypatch):
    """One participant for all of them, not one atexit hook per segment.

    Per-segment registration left a dead callback holding every handle
    the process ever created, and ran only at exit -- never before a
    relaunch spawned the process that would inherit the names.
    """
    registry = sd.ShutdownRegistry()
    monkeypatch.setattr(sd, "get_shutdown_registry", lambda: registry)
    first, second = _FakeSegment(unlinks=True), _FakeSegment(unlinks=True)
    segments._global_handles.extend([first, second])
    segments._register_with_registry()
    segments._register_with_registry()          # idempotent

    assert registry.run() is True
    assert first.unlinked and second.unlinked


def test_a_segment_that_will_not_unlink_is_reported(segments, monkeypatch):
    """And does not stop the next one: this runs while the process dies."""
    registry = sd.ShutdownRegistry()
    monkeypatch.setattr(sd, "get_shutdown_registry", lambda: registry)
    stuck, fine = _FakeSegment(unlinks=False), _FakeSegment(unlinks=True)
    segments._global_handles.extend([stuck, fine])
    segments._register_with_registry()

    assert registry.run() is False
    assert fine.unlinked


# ── the task ledger ───────────────────────────────────────────────────────


@pytest.fixture
def ledger():
    from weave.plugins.silk.functions.task_store import LEDGER

    LEDGER.reopen()
    yield LEDGER
    LEDGER.reopen()


def test_a_released_ledger_refuses_further_writes(ledger, monkeypatch):
    """The point of the gate.

    A relaunch spawns a second writer; this process must stop being one
    first, and say so rather than writing anyway.
    """
    from weave.plugins.silk.functions.task_store import LedgerClosed

    registry = sd.ShutdownRegistry()
    monkeypatch.setattr(sd, "get_shutdown_registry", lambda: registry)
    with ledger.writing():
        pass                                    # registers on first use

    assert registry.run() is True
    with pytest.raises(LedgerClosed):
        with ledger.writing():
            pass


def test_release_waits_for_the_write_in_flight(ledger):
    """A half-written plan is what one writer per process exists to avoid."""
    import threading

    started, may_finish = threading.Event(), threading.Event()
    finished = []

    def _write():
        with ledger.writing():
            started.set()
            may_finish.wait(2.0)
            finished.append(True)

    worker = threading.Thread(target=_write)
    worker.start()
    started.wait(2.0)

    assert ledger.release(timeout=0.2) is False, "it was still writing"
    may_finish.set()
    worker.join(2.0)
    assert finished == [True], "the write ran to completion, uninterrupted"


def test_a_plan_write_after_shutdown_is_a_refusal_not_a_crash(ledger, tmp_path,
                                                              monkeypatch):
    """What the agent sees: 'blocked', through the channel it already has."""
    from weave.plugins.silk.functions.task_store import (
        LedgerClosed, SqliteTaskStore,
    )

    store = SqliteTaskStore(root=tmp_path)
    store.start(goal="ship it", tasks=[{"title": "first"}])
    ledger.release(timeout=0.1)

    with pytest.raises(LedgerClosed):
        store.add_task(title="second", actor="test", rationale="because")
