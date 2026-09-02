# -*- coding: utf-8 -*-
"""What a fan-out tells the model, and what it does to a shared budget.

Spec D52 catalogues four ways ``delegate_parallel`` was silently wrong with
more than one assignment; D53 rules that it runs sequentially until there is
more than one backend to be concurrent across; D54 wires the two hooks
``run_subagent`` already accepted and the orchestrator never passed. These
tests pin the reported behaviour -- what the model is told -- because every
one of the four defects was invisible from the model's side.
"""

from __future__ import annotations

import asyncio
import json
import os
import sys
import threading
from types import SimpleNamespace

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from weave.plugins.silk.functions.orchestrator import (
    _MAX_PARALLEL,
    attach_orchestrator_tools,
    set_orchestrator_observers,
)
from weave.plugins.silk.functions.role import DEFAULT_ROLE
from weave.plugins.silk.functions.subagent import AgentSpec
from weave.plugins.silk.functions.tool_box import ToolBox
from weave.plugins.silk.functions.usage_limits import UsageLimitExceeded, UsageLimits


class _Model:
    def __init__(self, responses, on_request=None):
        self._responses = list(responses)
        self._on_request = on_request

    def create_chat_completion(self, messages, stream=False, **kw):
        if self._on_request is not None:
            self._on_request()
        text = self._responses.pop(0) if self._responses else "(exhausted)"

        def gen():
            yield {"choices": [{"delta": {"content": text}}]}
            yield {"choices": [{"delta": {}, "finish_reason": "stop"}]}

        return gen()

    def tokenize(self, b):
        return [0] * max(1, len(b) // 4)


def _worker(name, responses, on_request=None):
    return AgentSpec(
        model_handle={"backend": "gguf", "model": _Model(responses, on_request)},
        toolset=None, role=DEFAULT_ROLE, name=name,
    )


def _orchestrator(workers, **kw):
    tb = ToolBox(db_pool=None, user_session={"agent_id": "orchestrator"})
    attach_orchestrator_tools(tb, workers=workers, **kw)
    return tb


def _call(tb, name, args):
    tc = SimpleNamespace(
        id="c1", function=SimpleNamespace(name=name, arguments=json.dumps(args)),
    )
    out = asyncio.run(tb.execute_tool_calls_async([tc]))
    return json.loads(out[0]["content"])


def _assign(*names):
    return {"assignments": [{"worker": n, "task": f"do {n}"} for n in names]}


# -- D52.3: refuse, never trim --------------------------------------------

def test_a_fan_out_over_the_cap_is_refused_rather_than_silently_trimmed():
    names = [f"w{i}" for i in range(_MAX_PARALLEL + 4)]
    tb = _orchestrator([_worker(n, ["done"]) for n in names])
    r = _call(tb, "delegate_parallel", _assign(*names))
    assert not r["ok"]
    assert not r["results"], "nothing ran"
    assert str(len(names)) in r["message"] and str(_MAX_PARALLEL) in r["message"]


# -- D52.1: a same-worker fan-out is an error the model can act on --------

def test_the_same_worker_twice_in_one_fan_out_is_refused_with_the_remedy():
    tb = _orchestrator([_worker("w", ["a", "b"]), _worker("other", ["c"])])
    r = _call(tb, "delegate_parallel", _assign("w", "other", "w"))
    assert not r["ok"] and not r["results"]
    assert "w" in r["message"] and "sequentially" in r["message"].lower()


# -- D53: sequential, and it says so by running in order -------------------

def test_assignments_run_one_at_a_time_in_the_order_given():
    order: list[str] = []
    live: list[str] = []
    overlapped: list[bool] = []

    def watcher(name):
        def _hit():
            live.append(name)
            overlapped.append(len(live) > 1)
            order.append(name)
            live.remove(name)
        return _hit

    tb = _orchestrator([_worker(n, ["done"], watcher(n)) for n in ("a", "b", "c")])
    r = _call(tb, "delegate_parallel", _assign("a", "b", "c"))
    assert r["ok"] and order == ["a", "b", "c"]
    assert not any(overlapped), "no two workers were in the model at once"


# -- D54: the two hooks that already existed ------------------------------

def test_worker_events_reach_the_orchestrator_tagged_with_the_worker():
    tb = _orchestrator([_worker("a", ["hello"]), _worker("b", ["there"])])
    seen: list[str] = []
    set_orchestrator_observers(tb, on_event=lambda worker, ev: seen.append(worker))
    _call(tb, "delegate_parallel", _assign("a", "b"))
    assert set(seen) == {"a", "b"}, "a fan-out is observable while it runs"


def test_stop_reaches_the_fan_out_instead_of_running_every_worker():
    ran: list[str] = []
    tb = _orchestrator([
        _worker(n, ["done"], (lambda n=n: ran.append(n))) for n in ("a", "b", "c")
    ])
    # Stop after the first worker has been into the model.
    set_orchestrator_observers(tb, should_stop=lambda: bool(ran))
    r = _call(tb, "delegate_parallel", _assign("a", "b", "c"))
    assert ran == ["a"], "the remaining workers never started"
    assert not r["ok"]
    assert [x["ok"] for x in r["results"]] == [True, False, False]
    assert "Stopped" in r["results"][1]["error"]


# -- D52.4: one budget, several claimants ---------------------------------

def test_a_shared_budget_cannot_be_overrun_by_concurrent_claims():
    """check-then-record is a race; reserve is not.

    Twelve threads racing for a budget of four. With the old
    check-then-record pair several could pass the same check before any of
    them recorded; a reservation makes exactly four succeed, every time.
    """
    budget = UsageLimits(request_limit=4)
    barrier = threading.Barrier(12)
    granted: list[int] = []
    lock = threading.Lock()

    def claim():
        barrier.wait()
        try:
            budget.reserve_request()
        except UsageLimitExceeded:
            return
        with lock:
            granted.append(1)

    threads = [threading.Thread(target=claim) for _ in range(12)]
    for t in threads:
        t.start()
    for t in threads:
        t.join()
    assert len(granted) == 4
    assert budget.snapshot()["_request_count"] == 4
