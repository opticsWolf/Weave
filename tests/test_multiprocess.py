# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Unit tests for the multiprocessing dispatch fast-path (P4.2).

These exercise the serialization contract without spawning real
subprocesses:

* ``_run_pickled`` reconstitutes the user inputs from the pre-pickled
  payload, re-attaches the framework IPC objects, and calls compute — so
  the large input is serialized once (into the payload) instead of twice.
* ``_is_compute_picklable`` memoizes its pickle-probe per node class.
"""

from __future__ import annotations

import os
import pickle
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from weave.node.multiprocess import MultiprocessingNode  # noqa: E402


# A *module-level* node class so ``compute`` is picklable — a class defined
# inside a test function has a ``<locals>`` qualname that pickle rejects,
# which is exactly the failure the pickle-gate exists to catch. Defining the
# class needs no QApplication; only instantiating it does.
class _PicklableMPNode(MultiprocessingNode):
    def __init__(self):
        super().__init__("Picklable")
        self.add_output("out", datatype="any")

    @staticmethod
    def compute(inputs):
        return {"out": 1}


def test_run_pickled_round_trip():
    from weave.node.multiprocess_bridge import _run_pickled

    inputs = {"data": list(range(1000)), "scale": 3}
    payload = pickle.dumps(inputs)

    captured = {}

    def compute(inp):
        captured["cancel"] = inp.get("_cancel_event")
        captured["queue"] = inp.get("_intermediate_queue")
        captured["data_len"] = len(inp["data"])
        return {"out": inp["scale"] * 2}

    sentinel_evt = object()
    sentinel_q = object()
    result = _run_pickled(compute, payload, sentinel_evt, sentinel_q)

    assert result == {"out": 6}, result
    # IPC objects are re-attached inside the subprocess, not baked into the
    # pre-pickled payload.
    assert captured["cancel"] is sentinel_evt
    assert captured["queue"] is sentinel_q
    assert captured["data_len"] == 1000
    # The payload itself must NOT carry the IPC objects.
    assert "_cancel_event" not in pickle.loads(payload)


def test_compute_picklable_memoized():
    from PySide6.QtWidgets import QApplication

    QApplication.instance() or QApplication([])

    from weave.node.multiprocess import _COMPUTE_PICKLABLE_CACHE
    from weave.node import multiprocess as mp_mod

    _COMPUTE_PICKLABLE_CACHE.pop(_PicklableMPNode, None)

    # Count pickle probes so we can prove memoization.
    calls = {"n": 0}
    real_dumps = pickle.dumps

    def counting_dumps(obj, *a, **kw):
        calls["n"] += 1
        return real_dumps(obj, *a, **kw)

    node = _PicklableMPNode()
    mp_mod.pickle.dumps = counting_dumps
    try:
        assert node._is_compute_picklable() is True
        assert node._is_compute_picklable() is True
        assert node._is_compute_picklable() is True
    finally:
        mp_mod.pickle.dumps = real_dumps

    assert calls["n"] == 1, f"compute must be pickle-probed once per class, not {calls['n']}×"
    assert _COMPUTE_PICKLABLE_CACHE.get(_PicklableMPNode) is True


if __name__ == "__main__":
    try:
        test_run_pickled_round_trip()
        test_compute_picklable_memoized()
    except AssertionError as e:
        print(f"FAIL: {e}", file=sys.stderr)
        sys.exit(1)
    print("OK: multiprocess dispatch tests passed")
