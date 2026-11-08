# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Orchestrator / Agent-Spec nodes + Agent inbox-outbox (real Qt, subprocess).

Subprocess-isolated (real Qt nodes) like test_signoff_node / test_plan_viewer.
Covers: the Agent Spec node accumulates a worker chain; the Orchestrator node
mounts the delegation tools on its toolset and runs an end-to-end delegation with
scripted fake models; and the Agent node turns an inbound message into the task
and emits a threaded outbox reply.
"""
from __future__ import annotations

import json
import os
import subprocess
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))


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


def _fence(name, **args):
    return "```tool_call\n" + json.dumps({"name": name, "arguments": args}) + "\n```"


def _run_checks() -> None:
    os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
    from PySide6.QtWidgets import QApplication

    app = QApplication.instance() or QApplication([])  # noqa: F841

    import weave.plugins.silk  # noqa: F401  (registers nodes)
    from weave.registry import NODE_REGISTRY
    from weave.plugins.silk.functions.role import DEFAULT_ROLE
    from weave.plugins.silk.functions.stream_events import EventType
    from weave.plugins.silk.functions.subagent import WorkerSpec
    from weave.plugins.silk.functions.tool_box import ToolBox
    from weave.plugins.silk.functions.messaging import AgentMessage

    def node(cls):
        n = NODE_REGISTRY.instantiate(cls)
        assert n is not None, cls
        return n

    # ── Agent Spec node: accumulates a chain, skips an invalid model ──
    spec_node = node("SilkWorkerNode")
    out = spec_node.compute({"model_obj": _handle(["x"]),
                             "worker_name": "researcher",
                             "description": "web research", "workers_in": []})
    chain = out["workers"]
    assert len(chain) == 1 and chain[0].name == "researcher"
    assert chain[0].description == "web research"
    out2 = spec_node.compute({"model_obj": _handle(["x"]),
                              "worker_name": "writer", "workers_in": chain})
    assert [s.name for s in out2["workers"]] == ["researcher", "writer"]
    # An invalid model does not add a worker (chain passes through).
    out3 = spec_node.compute({"model_obj": {"backend": "no"}, "workers_in": chain})
    assert out3["workers"] == chain
    spec_node.cleanup()
    print("PASS agent spec chain")

    # ── Orchestrator node: attaches delegate tools + runs a delegation ──
    orch = node("SilkOrchestratorNode")
    orch.title = "Coordinator"
    streamed = []
    orch.emit_stream = (  # detach from graph plumbing, keep the payloads
        lambda port, payload=None, **k: streamed.append((port, payload))
    )
    orch_toolset = ToolBox(db_pool=None, user_session={"agent_id": "orchestrator"})
    worker = WorkerSpec(model_handle=_handle(["the worker's finding"]),
                       role=DEFAULT_ROLE, name="researcher", description="research")
    result = orch.compute({
        "model_obj": _handle([_fence("delegate", worker="researcher",
                                     task="find X"), "done: integrated finding"]),
        "toolset": orch_toolset, "role": DEFAULT_ROLE,
        "user_prompt": "coordinate the work", "workers": [worker],
    })
    assert "delegate" in orch_toolset.tools, "delegation tools mounted on toolset"
    assert result["response"].strip() == "done: integrated finding"

    # Every line names who produced it: title for a human, uuid because
    # titles are not unique, so merged streams stay attributable (D60.1).
    # One typed vocabulary on one port (D2/D3): every line carries `type`.
    events = [p for port, p in streamed if port == "events"]
    assert events, "the run streamed something"
    assert all(e.get("type") for e in events), "every event is typed"
    assert all(e.get("agent") == "Coordinator" for e in events)
    assert all(e.get("agent_id") == orch.unique_id for e in events)

    kinds = {e["type"] for e in events}
    assert EventType.RUN_START.value in kinds, "the loop's events ride the port"
    assert EventType.RUN_FINISHED.value in kinds, "and so do the hook path's"
    assert EventType.CHAT_TURN.value in kinds, "the chat turn is an event now"

    # And the worker's own events came back up, tagged with the worker (D54).
    worker_lines = [e for e in events if e["type"] == EventType.WORKER.value]
    assert worker_lines, "a fan-out is observable while it runs"
    assert {e["worker"] for e in worker_lines} == {"researcher"}
    assert all("digest" in e for e in worker_lines), "content-light, but says what"

    # The observers are run-scoped; they must not outlive the run.
    from weave.plugins.silk.functions.orchestrator import (
        _ON_EVENT_ATTR, _SHOULD_STOP_ATTR,
    )
    assert getattr(orch_toolset, _ON_EVENT_ATTR, None) is None
    assert getattr(orch_toolset, _SHOULD_STOP_ATTR, None) is None
    # Delegation depth is an editable port, and the value that reaches the
    # toolbox is the one the graph shows (D55).
    from weave.plugins.silk.functions.orchestrator import (
        DEFAULT_MAX_DEPTH, _DEPTH_CAP_ATTR,
    )
    assert getattr(orch_toolset, _DEPTH_CAP_ATTR) == DEFAULT_MAX_DEPTH, (
        "the spin box seeds the depth when nothing is wired to the port"
    )
    assert orch.delegation_depth({"max_depth": 3}) == 3, "the port wins"
    assert orch.delegation_depth({}) == DEFAULT_MAX_DEPTH
    assert orch.delegation_depth({"max_depth": "not a number"}) == DEFAULT_MAX_DEPTH
    assert orch.delegation_depth({"max_depth": 0}) == 1, (
        "a depth of zero would disable delegation on a delegating node"
    )

    orch.compute({
        "model_obj": _handle(["done"]),
        "toolset": orch_toolset, "role": DEFAULT_ROLE,
        "user_prompt": "again", "workers": [worker], "max_depth": 4,
    })
    assert getattr(orch_toolset, _DEPTH_CAP_ATTR) == 4, (
        "a re-run refreshes the depth in place, like the roster"
    )

    orch.cleanup()
    print("PASS orchestrator delegates end-to-end")
    print("PASS delegation depth is an editable port")

    # ── Orchestrator with workers but no toolset: runs as a plain agent ──
    orch2 = node("SilkOrchestratorNode")
    orch2.emit_stream = lambda *a, **k: None  # noqa: ARG005
    r2 = orch2.compute({
        "model_obj": _handle(["just answering directly"]),
        "toolset": None, "role": DEFAULT_ROLE,
        "user_prompt": "hi", "workers": [worker],
    })
    assert r2["response"].strip() == "just answering directly"
    orch2.cleanup()
    print("PASS orchestrator degrades without toolset")

    # ── D26: a budget is something a person can type ──────────────────
    #
    # The nesting mechanism shipped with nothing to construct a budget, so
    # a running graph had no caps at all. These are the fields.
    from weave.plugins.silk.functions.orchestrator import _BUDGET_ATTR

    spec_node2 = node("SilkWorkerNode")
    added = spec_node2.compute({
        "model_obj": _handle(["x"]), "worker_name": "capped",
        "budget": "requests=3, tools=5", "workers_in": [],
    })["workers"]
    assert added[0].usage_limits.request_limit == 3, "the worker's own share"
    assert added[0].usage_limits.tool_calls_limit == 5
    # A budget nobody can read must not register an uncapped worker.
    assert spec_node2.compute({
        "model_obj": _handle(["x"]), "worker_name": "typo",
        "budget": "req=3", "workers_in": [],
    })["workers"] == [], "a worker with an unreadable budget is not added"
    spec_node2.cleanup()
    print("PASS agent spec carries a typed budget")

    orch3 = node("SilkOrchestratorNode")
    orch3.emit_stream = lambda *a, **k: None  # noqa: ARG005
    box3 = ToolBox(db_pool=None, user_session={"agent_id": "orchestrator"})
    orch3.compute({
        "model_obj": _handle(["done"]), "toolset": box3, "role": DEFAULT_ROLE,
        "user_prompt": "go", "workers": [worker], "budget": "requests=9",
    })
    shared = getattr(box3, _BUDGET_ATTR, None)
    assert shared is not None and shared.request_limit == 9, (
        "the orchestrator's field is the fan-out's shared cap"
    )
    assert shared._request_count >= 1, (
        "the orchestrator's own requests count against it -- a cap it spent "
        "from separately would not be a cap on the fan-out"
    )
    # And it is the run's, not the node's: a second run starts unspent.
    orch3.compute({
        "model_obj": _handle(["done again"]), "toolset": box3,
        "role": DEFAULT_ROLE, "user_prompt": "go", "workers": [worker],
        "budget": "requests=9",
    })
    assert getattr(box3, _BUDGET_ATTR) is not shared, (
        "a second run gets its own counters, not the first run's leftovers"
    )
    orch3.cleanup()
    print("PASS orchestrator budget is shared and run-scoped")

    # An unreadable budget refuses the run rather than running uncapped.
    agent2 = node("SilkAgentNode")
    agent2.emit_stream = lambda *a, **k: None  # noqa: ARG005
    refused = agent2.compute({
        "model_obj": _handle(["should never be asked"]),
        "user_prompt": "hi", "budget": "requests=lots",
    })
    assert refused["response"].startswith("Error: budget not readable"), refused
    ok = agent2.compute({
        "model_obj": _handle(["capped answer"]),
        "user_prompt": "hi", "budget": "requests=4",
    })
    assert ok["response"].strip() == "capped answer"
    agent2.cleanup()
    print("PASS an unreadable budget refuses the run")

    # ── Agent node: inbox becomes the task, outbox threads the reply ──
    agent = node("SilkAgentNode")
    agent.emit_stream = lambda *a, **k: None
    inbox = AgentMessage(content="please summarise", sender="boss",
                         recipient="agent", kind="task")
    res = agent.compute({
        "model_obj": _handle(["here is the summary"]),
        "user_prompt": "", "inbox": inbox.to_dict(),
    })
    assert res["response"].strip() == "here is the summary"
    ob = res["outbox"]
    assert ob["kind"] == "result" and ob["content"].strip() == "here is the summary"
    assert ob["correlation_id"] == inbox.correlation_id, "reply threads the inbox"
    assert ob["recipient"] == "boss", "reply goes back to the sender"
    agent.cleanup()
    print("PASS agent inbox->task, outbox reply")


def test_orchestrator_nodes():
    proc = subprocess.run(
        [sys.executable, os.path.abspath(__file__)],
        capture_output=True, text=True, timeout=180,
    )
    assert proc.returncode == 0, (
        f"orchestrator node check failed (exit {proc.returncode}):\n"
        f"{proc.stdout}\n{proc.stderr}"
    )


if __name__ == "__main__":
    _run_checks()
    print("PASS test_orchestrator_nodes")
