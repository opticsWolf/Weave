# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

A failure while *gathering* inputs is a failed evaluation.

``_gather_inputs`` runs before ``compute()`` and can raise for reasons
that have nothing to do with the node's own code: an upstream
``request_data()`` propagating, a widget read, or -- once the engine
applies the cast table -- a converter.  Three node families call it, and
until this was unified each answered differently:

* :class:`NodeDataFlow` had it inside the evaluation ``try`` and turned
  it into ERROR (the correct contract, and the reference here);
* :class:`ThreadedNode` had it outside any ``try``, so the exception
  escaped into the scheduler with ``_is_computing`` set and the eval
  fence held -- a node stuck forever, and a stalled undo manager;
* the multiprocess mixin caught it, logged one line and returned, which
  left the node looking idle while producing nothing, still dirty, ready
  to run the same deterministic failure on the next pass.

These tests pin one contract for all three: ERROR state, ``last_error``
recorded, the fence returned to idle, and no auto-retry.
"""

from __future__ import annotations

import os
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

import pytest  # noqa: E402


def _process_events(app, ms: int = 80) -> None:
    from PySide6.QtCore import QEventLoop, QTimer

    loop = QEventLoop()
    QTimer.singleShot(ms, loop.quit)
    loop.exec()


def _make_app():
    from PySide6.QtWidgets import QApplication

    return QApplication.instance() or QApplication([])


class _GatherBoom(Exception):
    """Distinct type, so the assertions cannot pass on someone else's bug."""


def _canvas():
    from weave.canvas.core import Canvas
    from weave.evalcontext import get_eval_context

    canvas = Canvas()
    return canvas, get_eval_context(canvas)


def test_sync_gather_failure_is_the_reference_contract():
    app = _make_app()
    from weave.node.base import BaseControlNode
    from weave.node.enums import NodeState

    canvas, ctx = _canvas()

    class Node(BaseControlNode):
        def __init__(self):
            super().__init__("SyncGather")
            self.add_output("out", datatype="any")
            self.compute_calls = 0

        def _gather_inputs(self, visited=None):
            raise _GatherBoom("gather failed")

        def compute(self, inputs):
            self.compute_calls += 1
            return {"out": 1}

    node = Node()
    canvas.add_node(node, (0, 0))
    _process_events(app)

    assert node._state == NodeState.ERROR
    assert isinstance(node.last_error[0], _GatherBoom)
    assert node.compute_calls == 0, "compute() must not run without inputs"
    assert ctx.is_idle, "fence must not leak"


def test_threaded_gather_failure_does_not_strand_the_node():
    """The bug this closes: the exception escaped and nothing cleaned up."""
    app = _make_app()
    from weave.node.threaded import ThreadedNode
    from weave.node.enums import NodeState

    canvas, ctx = _canvas()

    class Node(ThreadedNode):
        def __init__(self):
            super().__init__("ThreadedGather")
            self.add_output("out", datatype="any")

        def _gather_inputs(self, visited=None):
            raise _GatherBoom("gather failed")

        def compute(self, inputs):
            return {"out": 1}

    errors = []
    node = Node()
    canvas.add_node(node, (0, 0))
    node.node_error.connect(errors.append)
    _process_events(app)

    assert node._state == NodeState.ERROR, "a gather failure is a failed run"
    assert isinstance(node.last_error[0], _GatherBoom)
    assert errors, "node_error must fire, as it does for a compute failure"

    # The three things that used to leak, and why each one mattered:
    assert not node._is_computing, "a stuck flag makes set_dirty a no-op"
    assert node._worker_fence_token is None, "a held fence stalls undo"
    assert ctx.is_idle

    # And no auto-retry: a deterministic failure must not loop.
    assert not node._is_dirty
    assert not node._pending_dirty


def test_threaded_node_recovers_on_the_next_explicit_dirty():
    """ERROR is a stop, not a death -- the node must still be drivable."""
    app = _make_app()
    from weave.node.threaded import ThreadedNode
    from weave.node.enums import NodeState

    canvas, ctx = _canvas()

    class Node(ThreadedNode):
        def __init__(self):
            super().__init__("Recovers")
            self.add_output("out", datatype="any")
            self.fail = True

        def _gather_inputs(self, visited=None):
            if self.fail:
                raise _GatherBoom("gather failed")
            return {}

        def compute(self, inputs):
            return {"out": 42}

    node = Node()
    canvas.add_node(node, (0, 0))
    _process_events(app)
    assert node._state == NodeState.ERROR

    node.fail = False
    node.set_dirty("user_fixed_it")
    _process_events(app, 200)

    assert node._state != NodeState.ERROR, "a good run must clear ERROR"
    assert node.request_data("out") == 42
    assert ctx.is_idle


try:
    from weave.node.multiprocess import MultiprocessingNode
except ImportError:                                       # pragma: no cover
    MultiprocessingNode = None

_needs_mp = pytest.mark.skipif(MultiprocessingNode is None,
                               reason="multiprocessing node unavailable")


if MultiprocessingNode is not None:

    # Module level on purpose: the pickle gate rejects a compute() defined
    # inside a test function, because a subprocess could not import it --
    # and the gate runs before the gather, so a locally-defined class would
    # never reach the code under test.

    class _MPGatherBoom(MultiprocessingNode):
        def __init__(self):
            super().__init__("MPGather")
            self.add_output("out", datatype="any")

        def _gather_inputs(self, visited=None):
            raise _GatherBoom("gather failed")

        @staticmethod
        def compute(inputs):
            return {"out": 1}

    class _MPUnpicklableInputs(MultiprocessingNode):
        def __init__(self):
            super().__init__("MPPickle")
            self.add_output("out", datatype="any")

        def _gather_inputs(self, visited=None):
            return {"lock": _thread_lock()}

        @staticmethod
        def compute(inputs):
            return {"out": 1}

    class _MPUnpicklableCompute(MultiprocessingNode):
        """compute() is a bound method, so the gate refuses it."""

        def __init__(self):
            super().__init__("MPBadCompute")
            self.add_output("out", datatype="any")

        def compute(self, inputs):
            return {"out": 1}


def _thread_lock():
    """A value no pickler will take."""
    import threading

    return threading.Lock()


@_needs_mp
def test_multiprocess_gather_failure_is_loud():
    """It used to log one line and return, leaving the node silently idle."""
    app = _make_app()
    from weave.node.enums import NodeState

    canvas, ctx = _canvas()
    node = _MPGatherBoom()
    canvas.add_node(node, (0, 0))
    _process_events(app)

    assert node._state == NodeState.ERROR
    assert isinstance(node.last_error[0], _GatherBoom)
    assert not node._is_computing
    assert node._worker_fence_token is None
    assert ctx.is_idle
    assert not node._is_dirty, "a deterministic failure must not auto-retry"


@_needs_mp
def test_unpicklable_inputs_reach_error_rather_than_silence():
    """Some casts can only fail this way -- QImage crosses no process."""
    app = _make_app()
    from weave.node.enums import NodeState

    canvas, ctx = _canvas()
    node = _MPUnpicklableInputs()
    canvas.add_node(node, (0, 0))
    _process_events(app)

    assert node._state == NodeState.ERROR
    assert node.last_error is not None
    assert not node._is_computing
    assert node._worker_fence_token is None
    assert ctx.is_idle


@_needs_mp
def test_an_unpicklable_compute_says_so():
    """The third quiet return in the same function, now loud.

    Permanent by construction -- this node class can never dispatch --
    so a silent return left it NORMAL, empty and mute for the session.
    """
    app = _make_app()
    from weave.node.enums import NodeState

    canvas, ctx = _canvas()
    node = _MPUnpicklableCompute()
    canvas.add_node(node, (0, 0))
    _process_events(app)

    assert node._state == NodeState.ERROR
    assert isinstance(node.last_error[0], TypeError)
    assert "picklable" in str(node.last_error[0])
    assert ctx.is_idle
