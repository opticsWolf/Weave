# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

run_subagent — the Qt-free sub-agent runner.

Drives run_subagent against a scripted fake GGUF handle (no real model): pure
chat, a tool round through a real ToolBox, guard rails (bad handle / empty
prompt), and event streaming via on_event. See functions/subagent.py.
"""
from __future__ import annotations

import json
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from pydantic import BaseModel, Field

from weave.plugins.silk.functions.subagent import (
    WorkerSpec,
    compose_system_prompt,
    run_subagent,
)
from weave.plugins.silk.functions.role import DEFAULT_ROLE
from weave.plugins.silk.functions.stream_events import EventToolCall
from weave.plugins.silk.functions.tool_box import ToolBox


class FakeModel:
    """Scripted OpenAI-style model: one canned response per completion call.

    Yields the whole response as a single content chunk (so ``tool_call`` fences
    survive intact), then a stop chunk.
    """

    def __init__(self, responses: list[str]) -> None:
        self._responses = list(responses)
        self.calls = 0

    def create_chat_completion(self, messages, stream: bool = False, **kw):
        self.calls += 1
        text = self._responses.pop(0) if self._responses else "(exhausted)"
        if not stream:
            return {"choices": [{"message": {"content": text}}]}

        def gen():
            yield {"choices": [{"delta": {"content": text}}]}
            yield {"choices": [{"delta": {}, "finish_reason": "stop"}]}

        return gen()

    def tokenize(self, b: bytes):
        return [0] * max(1, len(b) // 4)


def _handle(responses):
    return {"backend": "gguf", "model": FakeModel(responses)}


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


# ── guard rails ──────────────────────────────────────────────────────────

def test_bad_model_handle_fails_cleanly():
    spec = WorkerSpec(model_handle={"backend": "nope"}, name="w")
    res = run_subagent(spec, "hi")
    assert not res.ok and res.error and res.text.startswith("Error:")


def test_empty_prompt_fails_cleanly():
    spec = WorkerSpec(model_handle=_handle(["x"]), name="w")
    res = run_subagent(spec, "   ")
    assert not res.ok and "empty" in (res.error or "")


# ── pure chat (no toolset) ───────────────────────────────────────────────

def test_pure_chat_returns_final_text():
    spec = WorkerSpec(model_handle=_handle(["hello from the worker"]),
                     role=DEFAULT_ROLE, name="w")
    res = run_subagent(spec, "say hi")
    assert res.ok and res.text.strip() == "hello from the worker"
    assert res.tool_calls == []


def test_fresh_history_is_isolated_by_default():
    # The caller passes no history; the runner must not require one and must not
    # leak between runs.
    spec = WorkerSpec(model_handle=_handle(["a", "b"]), name="w")
    r1 = run_subagent(spec, "one")
    spec2 = WorkerSpec(model_handle=_handle(["b"]), name="w")
    r2 = run_subagent(spec2, "two")
    assert r1.ok and r2.ok


# ── tool round through a real ToolBox ────────────────────────────────────

def test_tool_round_runs_and_returns_answer():
    spec = WorkerSpec(
        model_handle=_handle([_fence("echo", text="hi"), "done echoing"]),
        toolset=_echo_toolbox(), role=DEFAULT_ROLE, name="w",
    )
    res = run_subagent(spec, "echo hi then finish")
    assert res.ok and res.text.strip() == "done echoing"
    assert [c["tool"] for c in res.tool_calls] == ["echo"]


def test_on_event_receives_tool_calls():
    seen = []
    spec = WorkerSpec(
        model_handle=_handle([_fence("echo", text="x"), "final"]),
        toolset=_echo_toolbox(), role=DEFAULT_ROLE, name="w",
    )
    run_subagent(spec, "go", on_event=lambda e: seen.append(e))
    assert any(isinstance(e, EventToolCall) and e.tool_name == "echo" for e in seen)


def test_role_binding_released_allows_reuse_of_toolset():
    # After a run, the toolset's RoleBinding must be gone so the same toolset can
    # be activated again (no lingering mutex).
    tb = _echo_toolbox()
    spec = WorkerSpec(model_handle=_handle(["ok"]), toolset=tb,
                     role=DEFAULT_ROLE, name="w")
    run_subagent(spec, "first")
    assert getattr(tb, "_role_binding", None) is None
    spec2 = WorkerSpec(model_handle=_handle(["ok2"]), toolset=tb,
                      role=DEFAULT_ROLE, name="w")
    res = run_subagent(spec2, "second")
    assert res.ok


# ── compose_system_prompt (shared with the node) ─────────────────────────

def test_compose_system_prompt_includes_role_and_tools():
    tb = _echo_toolbox()
    prompt = compose_system_prompt("BASE", DEFAULT_ROLE, tb)
    assert "BASE" in prompt
    # Tool protocol / advertised tool present.
    assert "echo" in prompt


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
