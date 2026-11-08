# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Orchestrator delegation tools — list_workers + delegate.

Driven through a real ToolBox (validation + dispatch), so the tests also prove
the integration claims: delegate is observable via before/after_tool_execute and
gate-able via wrap_tool_execute — because it is an ordinary tool. See
functions/orchestrator.py.
"""
from __future__ import annotations

import asyncio
import json
import os
import sys
from types import SimpleNamespace

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from pydantic import BaseModel, Field

from weave.plugins.silk.functions.hooks import (
    HOOK_BEFORE_TOOL_EXECUTE,
    HOOK_WRAP_TOOL_EXECUTE,
)
from weave.plugins.silk.functions.orchestrator import (
    _CHAIN_ATTR,
    _DEPTH_ATTR,
    attach_orchestrator_tools,
    set_orchestrator_observers,
    set_orchestrator_workers,
)
from weave.plugins.silk.functions.role import DEFAULT_ROLE
from weave.plugins.silk.functions.subagent import WorkerSpec
from weave.plugins.silk.functions.tool_box import ToolBox
from weave.plugins.silk.functions.usage_limits import UsageLimits


class FakeModel:
    def __init__(self, responses):
        self._responses = list(responses)

    def create_chat_completion(self, messages, stream=False, **kw):
        text = self._responses.pop(0) if self._responses else "(exhausted)"
        if not stream:
            return {"choices": [{"message": {"content": text}}]}

        def gen():
            yield {"choices": [{"delta": {"content": text}}]}
            yield {"choices": [{"delta": {}, "finish_reason": "stop"}]}

        return gen()

    def tokenize(self, b):
        return [0] * max(1, len(b) // 4)


def _handle(responses):
    return {"backend": "gguf", "model": FakeModel(responses)}


def _worker(name, responses, description="", toolset=None):
    return WorkerSpec(
        model_handle=_handle(responses), toolset=toolset, role=DEFAULT_ROLE,
        name=name, description=description,
    )


def _fence(name, **args):
    return "```tool_call\n" + json.dumps({"name": name, "arguments": args}) + "\n```"


class EchoArgs(BaseModel):
    text: str = Field(..., description="Text to echo.")


def _echo_toolbox():
    tb = ToolBox(db_pool=None, user_session={"agent_id": "worker"})

    @tb.register(name="echo", description="Echo text back.", args_model=EchoArgs,
                 category="util")
    def _echo(db_pool, user_session, text: str):
        return {"echoed": text}

    return tb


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


# ── registration & discovery ─────────────────────────────────────────────

def test_tools_registered():
    tb = _orchestrator([_worker("researcher", ["r"], "researches things")])
    assert "list_workers" in tb.tools and "delegate" in tb.tools
    assert "delegate_parallel" in tb.tools


def test_list_workers_reports_roster():
    tb = _orchestrator([
        _worker("researcher", ["r"], "web research"),
        _worker("writer", ["w"], "drafts prose"),
    ])
    r = _call(tb, "list_workers", {})
    assert r["ok"]
    names = {w["name"]: w["description"] for w in r["workers"]}
    assert names == {"researcher": "web research", "writer": "drafts prose"}


# ── delegate happy path ──────────────────────────────────────────────────

def test_delegate_runs_worker_and_returns_answer():
    tb = _orchestrator([_worker("researcher", ["the capital is Paris"])])
    r = _call(tb, "delegate", {"worker": "researcher", "task": "capital of France?"})
    assert r["ok"] and r["answer"].strip() == "the capital is Paris"
    assert r["error"] is None and r["correlation_id"]


def test_delegate_to_worker_with_tools_nested_asyncio():
    # The whole reason delegate is a *sync* tool: the nested AgentLoop calls
    # asyncio.run on its own thread (offloaded via to_thread). A worker with a
    # real toolset exercises that path end to end.
    tb = _orchestrator([
        _worker("echoer", [_fence("echo", text="hi"), "echoed hi"],
                toolset=_echo_toolbox()),
    ])
    r = _call(tb, "delegate", {"worker": "echoer", "task": "echo hi"})
    assert r["ok"] and r["answer"].strip() == "echoed hi"
    assert r["tools_used"] == ["echo"]


def test_delegate_prepends_context():
    tb = _orchestrator([_worker("w", ["ack"])])
    r = _call(tb, "delegate",
              {"worker": "w", "task": "do it", "context": "background here"})
    assert r["ok"]


# ── guard rails ──────────────────────────────────────────────────────────

def test_unknown_worker_is_reported_not_raised():
    tb = _orchestrator([_worker("researcher", ["r"])])
    r = _call(tb, "delegate", {"worker": "ghost", "task": "x"})
    assert not r["ok"] and "Unknown worker" in r["error"] and "researcher" in r["error"]


def test_blank_task_rejected_at_validation():
    tb = _orchestrator([_worker("w", ["r"])])
    r = _call(tb, "delegate", {"worker": "w", "task": "   "})
    assert bool(r.get("error")) and "schema" in r["error"].lower()


def test_one_delegation_depth_default():
    """D55: the runtime used to default to 1 while the node shipped 2.

    Two defaults for one concept, which is why this is a test rather than a
    comment -- the divergence was re-discovered rather than noticed.
    """
    from weave.plugins.silk.functions.orchestrator import DEFAULT_MAX_DEPTH
    from weave.plugins.silk.nodes.orchestrator import SilkOrchestratorNode

    assert DEFAULT_MAX_DEPTH == 2
    assert SilkOrchestratorNode.DELEGATION_MAX_DEPTH == DEFAULT_MAX_DEPTH


def test_an_unconfigured_toolbox_allows_one_nested_hop():
    """The default reaches the guard, not only the signature."""
    tb = _orchestrator([_worker("w", ["r"])])
    delattr(tb, "_orchestrator_max_depth")      # never configured at all
    setattr(tb, _DEPTH_ATTR, 1)                 # one level deep already
    r = _call(tb, "delegate", {"worker": "w", "task": "x"})
    assert r["ok"], "depth 1 of a default 2 is still allowed"


def test_depth_limit_blocks_recursion():
    tb = _orchestrator([_worker("w", ["r"])], max_depth=1)
    setattr(tb, _DEPTH_ATTR, 1)  # simulate being one level deep already
    r = _call(tb, "delegate", {"worker": "w", "task": "x"})
    assert not r["ok"] and "depth limit" in r["error"].lower()


def test_delegate_marks_child_depth_for_the_run_and_takes_it_off_again():
    """The mark is run-scoped; the toolset it is written on is not.

    A worker's toolset is a live graph object reused by every later run. It
    has to see the incremented depth *while* it runs -- that is what stops a
    worker-that-is-an-orchestrator recursing -- and must not keep it
    afterwards, or its next run starts pre-charged and a worker later used
    as a top-level orchestrator refuses to delegate at all (spec D52.2).
    """
    child = _echo_toolbox()
    tb = _orchestrator([_worker("echoer", [_fence("echo", text="h"), "ok"],
                                toolset=child)])
    during: list[int] = []
    set_orchestrator_observers(
        tb, on_event=lambda worker, ev: during.append(getattr(child, _DEPTH_ATTR, 0)),
    )
    _call(tb, "delegate", {"worker": "echoer", "task": "go"})
    assert during and set(during) == {1}, "child toolset marked one deeper while it ran"
    assert not hasattr(child, _DEPTH_ATTR), "and the mark does not outlive the run"
    assert not hasattr(child, _CHAIN_ATTR)


# ── integration: observable & gate-able because delegate is a normal tool ─

def test_delegate_fires_observability_hooks():
    tb = _orchestrator([_worker("w", ["answer"])])
    seen = []
    tb.hooks.register(HOOK_BEFORE_TOOL_EXECUTE,
                      lambda **kw: seen.append(kw.get("tool_name")))
    _call(tb, "delegate", {"worker": "w", "task": "t"})
    assert "delegate" in seen, "delegation shows up on the tool-events stream"


def test_wrap_middleware_can_gate_delegate():
    tb = _orchestrator([_worker("w", ["should not run"])])

    async def deny(handler=None, tool_name="", tool_args=None, **kw):
        if tool_name == "delegate":
            return json.dumps({"ok": False, "worker": tool_args.get("worker"),
                               "error": "blocked by policy"})
        return await handler()

    tb.hooks.register_middleware(HOOK_WRAP_TOOL_EXECUTE, deny)
    r = _call(tb, "delegate", {"worker": "w", "task": "t"})
    assert not r["ok"] and r["error"] == "blocked by policy"


# ── Phase E: parallel, cycle detection, shared budget, roster refresh ─────

def test_delegate_parallel_runs_all():
    tb = _orchestrator([
        _worker("a", ["answer A"], "a"),
        _worker("b", ["answer B"], "b"),
    ])
    r = _call(tb, "delegate_parallel", {"assignments": [
        {"worker": "a", "task": "ta"},
        {"worker": "b", "task": "tb"},
    ]})
    assert r["ok"] and len(r["results"]) == 2
    got = {res["worker"]: res["answer"].strip() for res in r["results"]}
    assert got == {"a": "answer A", "b": "answer B"}


def test_delegate_parallel_reports_partial_failure():
    tb = _orchestrator([_worker("a", ["ok"], "a")])
    r = _call(tb, "delegate_parallel", {"assignments": [
        {"worker": "a", "task": "ta"},
        {"worker": "ghost", "task": "tb"},
    ]})
    assert not r["ok"]
    by = {res["worker"]: res for res in r["results"]}
    assert by["a"]["ok"] and not by["ghost"]["ok"]


def test_cycle_detected_when_worker_already_in_chain():
    tb = _orchestrator([_worker("researcher", ["r"])], max_depth=5)
    # Simulate being mid-chain: researcher already active upstream.
    setattr(tb, _CHAIN_ATTR, ["researcher"])
    r = _call(tb, "delegate", {"worker": "researcher", "task": "loop"})
    assert not r["ok"] and "cycle" in r["error"].lower()


def test_shared_usage_limit_propagates_to_worker():
    # A request_limit of 0 makes the worker's first model request trip the
    # usage gate — proving the shared budget reaches the sub-agent's engine.
    budget = UsageLimits(request_limit=0)
    tb = _orchestrator([_worker("w", ["never reached"])], usage_limits=budget)
    r = _call(tb, "delegate", {"worker": "w", "task": "x"})
    assert not r["ok"] and r["error"]


def test_set_orchestrator_workers_refreshes_roster():
    tb = _orchestrator([_worker("old", ["o"], "old worker")])
    set_orchestrator_workers(tb, [_worker("new", ["n"], "new worker")])
    r = _call(tb, "list_workers", {})
    names = {w["name"] for w in r["workers"]}
    assert names == {"new"}, "roster refreshed live without re-registering tools"
    got = _call(tb, "delegate", {"worker": "new", "task": "t"})
    assert got["ok"] and got["answer"].strip() == "n"


def _run() -> int:
    failures = 0
    for name, fn in sorted(globals().items()):
        if name.startswith("test_") and callable(fn):
            try:
                fn()
                print(f"PASS {name}")
            except Exception as exc:  # noqa: BLE001
                import traceback
                failures += 1
                print(f"FAIL {name}: {exc}")
                traceback.print_exc()
    return failures


if __name__ == "__main__":
    sys.exit(1 if _run() else 0)
