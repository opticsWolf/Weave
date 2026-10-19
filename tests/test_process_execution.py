# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

Process execution hosted by the engine (C2, plan R9).

A definition declared ``Execution.PROCESS`` (or ``PROCESS_MANUAL``)
computes in a worker process -- on the canvas and, with no Qt, on
``RustGraph`` / ``RustDocument``:

* the result comes back, and so do its displays, progress and streamed
  previews; ``on_finished`` and the buttons run in this process;
* an engine cancel reaches the worker, and a worker's exception is the
  node's error;
* several process nodes of one level compute at the same time under
  ``run_parallel``;
* the pool needs no Qt: ``weave.engine.process_pool`` imports none, and
  the canvas's bridge is the same pool.

These tests spawn real pool workers.
"""
from __future__ import annotations

import os
import subprocess
import sys
import time
from typing import Any, ClassVar, Dict

import pytest

from weave.spec import (Action, Display, Execution, Float, Input, NodeDef,  # noqa: E402
                        NodeUI, Output, Progress)

# ── definitions (module level: a worker imports them by reference) ─────


class Square(NodeDef):
    node_class: ClassVar[str] = "Test"
    node_name: ClassVar[str] = "Process square"
    execution = Execution.PROCESS
    inputs = (Input("x", "float"),)
    outputs = (Output("y", "float"), Output("pid", "int"))
    controls = (
        Float("x", "X", default=3.0),
        Display("status", "Status", default="idle"),
        Progress("bar"),
        Action("reset", "Reset", on_click="reset"),
    )

    def __init__(self) -> None:
        self.finished = 0

    def compute(self, inputs: Dict[str, Any], ctx: Any) -> Dict[str, Any]:
        ctx.progress(50)
        ctx.display("status", "squaring")
        ctx.stream("y", -1.0)
        return {"y": float(inputs["x"]) ** 2, "pid": os.getpid()}

    def on_finished(self, ui: NodeUI) -> None:
        self.finished += 1
        ui.display("status", f"done: {ui.cached('y')}")

    def reset(self, ui: NodeUI) -> None:
        ui.set("x", 3.0)


class Sleeper(NodeDef):
    node_class: ClassVar[str] = "Test"
    node_name: ClassVar[str] = "Process sleeper"
    execution = Execution.PROCESS
    inputs = (Input("seconds", "float"),)
    outputs = (Output("pid", "int"),)
    controls = (Float("seconds", "Seconds", default=0.6),)

    def compute(self, inputs: Dict[str, Any], ctx: Any) -> Dict[str, Any]:
        deadline = time.monotonic() + float(inputs["seconds"])
        while time.monotonic() < deadline:
            if ctx.is_cancelled():
                return {"pid": -1}
            time.sleep(0.01)
        return {"pid": os.getpid()}


class Fails(NodeDef):
    node_class: ClassVar[str] = "Test"
    node_name: ClassVar[str] = "Process failure"
    execution = Execution.PROCESS_MANUAL
    outputs = (Output("y", "float"),)

    def compute(self, inputs: Dict[str, Any], ctx: Any) -> Dict[str, Any]:
        raise ValueError("raised in the worker")


@pytest.fixture(scope="module", autouse=True)
def _release_pool():
    yield
    from weave.engine.process_pool import _PoolManager
    _PoolManager.release()
    _PoolManager.release_manager()


def test_the_execution_modes():
    assert Execution.PROCESS.is_process and not Execution.PROCESS.is_manual
    assert Execution.PROCESS_MANUAL.is_process and Execution.PROCESS_MANUAL.is_manual
    assert not Execution.THREADED.is_process


def test_the_pool_imports_no_qt():
    code = ("import sys; import weave.engine.process_pool, weave.engine.rust_backend; "
            "print(any(m.startswith('PySide6') for m in sys.modules))")
    out = subprocess.run([sys.executable, "-c", code], capture_output=True, text=True,
                         cwd=os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
                         timeout=120)
    assert out.returncode == 0, out.stderr
    assert out.stdout.strip() == "False"


def test_the_canvas_bridge_is_the_same_pool():
    pytest.importorskip("PySide6.QtCore", reason="Qt required")
    from weave.engine import process_pool
    from weave.node import multiprocess_bridge
    assert multiprocess_bridge._PoolManager is process_pool._PoolManager
    assert multiprocess_bridge.emit_intermediate is process_pool.emit_intermediate


# ── on the engine, without Qt ──────────────────────────────────────────

weave_rs = pytest.importorskip("weave_rs")

from weave.engine.rust_backend import RustGraph  # noqa: E402
from weave.engine.rust_document import RustDocument  # noqa: E402


def test_a_process_node_computes_in_a_worker_on_the_engine():
    g = RustGraph()
    node = g.add(Square)
    node.set_param("x", 4.0)
    assert node.request("y") == 16.0
    assert node.cached("pid") != os.getpid(), "computed in another process"
    assert node.displays["status"] == "done: 16.0", "on_finished ran here, after the worker's display"
    assert g.engine.progress(node.id) == 50
    streams = g.engine.take_streams(node.id)
    assert ("y", -1.0) in streams, "a streamed preview came back"
    node.set_param("x", 5.0)
    node.click("reset")
    assert node.param("x") == 3.0 and node.request("y") == 9.0


def test_a_workers_exception_is_the_nodes_error():
    g = RustGraph()
    node = g.add(Fails)
    node.execute()
    assert node.state == "ERROR"
    assert "raised in the worker" in node.last_error[0]


def test_an_engine_cancel_reaches_the_worker():
    import threading
    g = RustGraph()
    node = g.add(Sleeper)
    node.set_param("seconds", 20.0)
    eng = g.engine
    job = eng.prepare(node.id)
    done = threading.Event()

    def run():
        job.run()
        done.set()

    worker = threading.Thread(target=run)
    worker.start()
    time.sleep(1.0)                       # the worker is spawned and waiting
    started = time.monotonic()
    eng.cancel(node.id)
    assert done.wait(10.0), "the cancel reached the worker"
    assert time.monotonic() - started < 5.0
    worker.join()
    eng.finish(job)
    assert node.state == "ERROR" and "cancelled" in node.last_error[0]


def test_process_nodes_of_one_level_run_at_the_same_time():
    workers = 2                           # the pool is one worker per core: at least two here
    g = RustGraph()
    nodes = [g.add(Sleeper) for _ in range(workers)]
    for n in nodes:
        n.set_param("seconds", 0.05)
    g.run(parallel=True, threads=workers)  # start the pool's workers
    for n in nodes:
        n.set_param("seconds", 1.0)
    started = time.monotonic()
    g.run(parallel=True, threads=workers)
    elapsed = time.monotonic() - started
    pids = {n.cached("pid") for n in nodes}
    assert os.getpid() not in pids and len(pids) == workers, "each in its own worker"
    assert elapsed < 1.0 * workers * 0.85, f"{elapsed:.2f}s: they overlapped"


def test_a_document_rebuilds_a_process_node():
    doc = RustDocument()
    uid = doc.add(Square)
    doc.settle()
    doc.set_param(uid, "x", 2.0)
    doc.settle()
    assert doc.request(uid, "y") == 4.0
    doc.remove(uid)
    doc.settle()
    doc.undo()
    doc.settle()
    assert doc.request(uid, "y") == 4.0, "undo of a delete brings back a process node"


# ── on the canvas ──────────────────────────────────────────────────────

def test_a_process_definition_runs_in_a_worker_on_the_canvas():
    pytest.importorskip("PySide6.QtWidgets", reason="Qt required")
    os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
    from PySide6.QtCore import QCoreApplication
    from PySide6.QtWidgets import QApplication
    from weave.canvas.core import Canvas
    from weave.node.multiprocess import MultiprocessingNode
    from weave.spec.registration import canvas_class
    QApplication.instance() or QApplication([])
    canvas = Canvas()
    node = canvas_class(Square)()
    assert isinstance(node, MultiprocessingNode)
    canvas.add_node(node, (0, 0))
    node._widget_core.apply_port_value("x", 6.0, user_edit=True)
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline:
        QCoreApplication.processEvents()
        if node._get_cached_value("y") == 36.0 and node.logic.finished:
            break
        time.sleep(0.01)
    assert node._get_cached_value("y") == 36.0
    assert node._get_cached_value("pid") != os.getpid()
    assert node.logic.finished >= 1, "on_finished ran on the canvas"
    canvas.undo_manager.clear()
