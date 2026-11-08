# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Multiprocessing nodes really dispatch to a subprocess.

The other multiprocess tests check the pickling contract and never start
a process. They could not: ``MultiprocessingWorker`` handed a plain
``mp.Event`` (the cancel token) and ``mp.Queue`` (intermediate frames) to
``Pool.apply_async``, which refuses both ("Condition objects should only
be shared between processes through inheritance"), so every real run
ended in ERROR. The IPC objects are now Manager proxies.

These tests spawn real pool workers, with and without the Rust canvas
(``WEAVE_RUST_CANVAS``): a result, progress and intermediate frames, a
cancelled run, and a clean shutdown of pool and manager.
"""
from __future__ import annotations

import os
import sys
import time

import pytest

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from weave.node.multiprocess import MultiprocessingNode  # noqa: E402
from weave.node.multiprocess_bridge import (  # noqa: E402
    emit_intermediate, is_cancelled_from_inputs, report_progress,
)


# ── nodes (module level: the subprocess unpickles compute by reference) ──

class Triple(MultiprocessingNode):
    def __init__(self):
        super().__init__("Triple")
        self.add_input("x", datatype="any")
        self.add_output("out", datatype="any")

    @staticmethod
    def compute(inputs):
        return {"out": (inputs.get("x") or 0) * 3}


class Stepper(MultiprocessingNode):
    """Reports progress and a preview frame, then finishes."""

    def __init__(self):
        super().__init__("Stepper")
        self.add_output("out", datatype="any")

    @staticmethod
    def compute(inputs):
        report_progress(inputs, 50)
        emit_intermediate(inputs, {"out": "preview"})
        time.sleep(0.3)
        return {"out": "final"}


class Waiter(MultiprocessingNode):
    """Runs until cancelled (or 20 s)."""

    def __init__(self):
        super().__init__("Waiter")
        self.add_output("out", datatype="any")

    @staticmethod
    def compute(inputs):
        deadline = time.monotonic() + 20
        while time.monotonic() < deadline:
            if is_cancelled_from_inputs(inputs):
                return {"out": "cancelled"}
            time.sleep(0.02)
        return {"out": "timeout"}


# ── harness ──────────────────────────────────────────────────────────

@pytest.fixture(scope="module")
def qapp():
    os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
    from PySide6.QtWidgets import QApplication
    return QApplication.instance() or QApplication([])


@pytest.fixture(params=["0", "1"], ids=["python-canvas", "rust-canvas"])
def canvas(qapp, monkeypatch, request):
    monkeypatch.setenv("WEAVE_RUST_CANVAS", request.param)
    from weave.canvas.core import Canvas
    yield Canvas()


@pytest.fixture(scope="module", autouse=True)
def _release_pool_after():
    yield
    from weave.node.multiprocess_bridge import _PoolManager
    _PoolManager.release()
    _PoolManager.release_manager()


def _until(cond, timeout=30.0):
    from PySide6.QtCore import QCoreApplication
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        QCoreApplication.processEvents()
        if cond():
            return True
        time.sleep(0.01)
    return cond()


def _source(value):
    from weave.node.base import BaseControlNode

    class Src(BaseControlNode):
        def __init__(self):
            super().__init__("Src")
            self.add_output("out", datatype="any")

        def compute(self, inputs):
            return {"out": value}

    return Src()


# ── tests ────────────────────────────────────────────────────────────

def test_a_result_comes_back_from_the_subprocess(canvas):
    from weave.node.port_utils import ConnectionFactory
    src, node = _source(21), Triple()
    canvas.add_node(src, (0, 0))
    canvas.add_node(node, (200, 0))
    assert ConnectionFactory.create(canvas, src.outputs[0], node.inputs[0])
    assert _until(lambda: node.request_data("out") == 63 and not node._is_computing
                  and canvas.eval_context.is_idle)
    assert node.last_error is None
    assert node._worker_fence_token is None


def test_progress_and_a_preview_frame_arrive_before_the_result(canvas):
    node = Stepper()
    progress, values = [], []
    node.compute_progress.connect(progress.append)
    node.data_updated.connect(lambda: values.append(node._get_cached_value("out")))
    canvas.add_node(node, (0, 0))
    assert _until(lambda: node.request_data("out") == "final" and not node._is_computing)
    assert 50 in progress
    assert "preview" in values, "the intermediate frame reached the cache first"


def test_a_running_subprocess_is_cancelled(canvas):
    node = Waiter()
    canvas.add_node(node, (0, 0))
    assert _until(lambda: node._is_computing)
    _until(lambda: False, 1.0)              # let it reach the subprocess
    started = time.monotonic()
    node.cancel_compute()
    assert _until(lambda: not node._is_computing, 10.0)
    assert time.monotonic() - started < 5.0, "cancelled, not run to its 20 s deadline"
    assert canvas.eval_context.is_idle
    assert node._worker_fence_token is None


def test_pool_and_manager_shut_down_cleanly_after_work(qapp, canvas):
    from weave.node.multiprocess_bridge import _PoolManager
    node = Stepper()
    canvas.add_node(node, (0, 0))
    assert _until(lambda: node.request_data("out") == "final" and not node._is_computing)
    manager = _PoolManager._manager
    assert manager is not None
    assert _PoolManager.release() is True, "the pool released cleanly"
    assert _PoolManager.release_manager() is True
    assert not manager._process.is_alive(), "the manager's server process is gone"


def test_the_registry_releases_the_pool_before_its_manager(qapp, canvas, monkeypatch):
    """Reverse registration order: the manager is made (for the first
    task's IPC objects) before the pool, so the pool goes first and no
    worker is left holding a proxy to a stopped manager."""
    from weave.engine import shutdown as sd
    from weave.node.multiprocess_bridge import _PoolManager
    _PoolManager.release()
    _PoolManager.release_manager()
    registry = sd.ShutdownRegistry()
    monkeypatch.setattr(sd, "get_shutdown_registry", lambda: registry)
    order = []
    monkeypatch.setattr(_PoolManager, "release",
                        classmethod(lambda cls, timeout=5.0: order.append("pool")
                                    or cls.shutdown(graceful=True, timeout=timeout)))
    monkeypatch.setattr(_PoolManager, "release_manager",
                        classmethod(lambda cls, timeout=5.0: order.append("manager")
                                    or _real_release_manager(cls)))
    node = Triple()
    canvas.add_node(node, (0, 0))
    assert _until(lambda: node.request_data("out") == 0 and not node._is_computing)
    assert registry.run() is True
    assert order == ["pool", "manager"]


def _real_release_manager(cls):
    cls._manager_participant = None
    manager, cls._manager = cls._manager, None
    if manager is not None:
        manager.shutdown()
    return True
