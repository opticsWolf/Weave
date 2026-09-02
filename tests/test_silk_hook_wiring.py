# -*- coding: utf-8 -*-
"""The error family fires, and a hook that could not fire is refused.

Spec D15 / gap G3. Eleven of nineteen declared hook events were never
emitted, and the consequence was not the missing events themselves: it was
that registering on one succeeded. A hook that looks installed and never
runs is worse than an error, because what you have to notice is an
*absence*. So the error family is wired, and registration on anything
nothing emits raises.
"""

from __future__ import annotations

import asyncio
import json
import os
import sys
from types import SimpleNamespace

import pytest

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from pydantic import BaseModel, Field

from weave.plugins.silk.functions.agent_loop import AgentLoop
from weave.plugins.silk.functions.hooks import (
    HOOK_AFTER_MODEL_REQUEST,
    HOOK_ON_MODEL_REQUEST_ERROR,
    HOOK_ON_TOOL_EXECUTE_ERROR,
    HOOK_ON_TOOL_VALIDATE_ERROR,
    HOOK_WRAP_MODEL_REQUEST,
    HOOK_WRAP_OUTPUT_VALIDATE,
    UNWIRED_EVENTS,
    WIRED_EVENTS,
    HookRegistry,
    UnwiredHookEvent,
    register_hook_map,
)
from weave.plugins.silk.functions.reflection import ReflectionConfig
from weave.plugins.silk.functions.tool_box import ToolBox
from weave.plugins.silk.functions.usage_limits import UsageLimits


# -- registration refuses what it cannot honour ---------------------------

def test_registering_on_an_unwired_event_raises_with_the_reason():
    registry = HookRegistry()
    with pytest.raises(UnwiredHookEvent) as exc:
        registry.register_middleware(HOOK_WRAP_MODEL_REQUEST, lambda **kw: None)
    assert "nothing emits it" in str(exc.value)


def test_registering_on_a_misspelled_event_raises_too():
    registry = HookRegistry()
    with pytest.raises(UnwiredHookEvent) as exc:
        registry.register("after_toool_execute", lambda **kw: None)
    assert "no such hook event" in str(exc.value)


def test_a_wired_event_still_registers_normally():
    registry = HookRegistry()
    seen = []
    for event in sorted(WIRED_EVENTS):
        if event.startswith("wrap_"):
            continue
        registry.register(event, lambda **kw: seen.append(1))
    registry.emit(HOOK_AFTER_MODEL_REQUEST, round_index=0)
    assert seen


def test_a_hook_map_naming_an_unwired_event_registers_nothing_at_all():
    """Half-installed is a state nobody described."""
    registry = HookRegistry()
    good = lambda **kw: None                              # noqa: E731
    with pytest.raises(UnwiredHookEvent):
        register_hook_map(registry, {
            "before_run": good,
            HOOK_WRAP_OUTPUT_VALIDATE: good,
        })
    assert not registry._hooks.get("before_run")


def test_the_unwired_set_is_exactly_the_open_wrap_events():
    assert UNWIRED_EVENTS == {
        "wrap_model_request", "wrap_tool_validate", "wrap_output_validate",
        "wrap_output_process", "wrap_run_event_stream",
    }


# -- the model-request half fires -----------------------------------------

class _Engine:
    def __init__(self, behaviour):
        self._behaviour = behaviour
        self.usage_limits = UsageLimits()
        self.reflection_config = ReflectionConfig()
        self.history: list[dict] = []
        self.last_stats: dict = {}

    def stream_response(self, gen_params):
        if self._behaviour == "raise":
            raise RuntimeError("Requested tokens exceed context window")
        yield "hello"
        self.last_stats = {"finish_reason": "stop", "tokens": 1}

    def append_message(self, role, content, **stats):
        self.history.append({"role": role, "content": content})

    def count_prompt_tokens(self):
        return 1

    def request_stop(self):
        pass

    def stop_requested(self):
        return False


class _Box:
    def __init__(self):
        self.hooks = HookRegistry()
        self.tools: dict = {}

    async def execute_tool_calls_async(self, tool_calls):
        return []


def test_after_model_request_fires_once_per_request():
    box = _Box()
    seen = []
    box.hooks.register(HOOK_AFTER_MODEL_REQUEST,
                       lambda **kw: seen.append(kw.get("ok")))
    list(AgentLoop(_Engine("ok"), box).run("go"))
    assert seen == [True]


def test_a_failed_request_reaches_the_error_hook_with_its_classification():
    box = _Box()
    seen = []
    box.hooks.register(HOOK_ON_MODEL_REQUEST_ERROR,
                       lambda **kw: seen.append((kw.get("kind"), kw.get("round_index"))))
    list(AgentLoop(_Engine("raise"), box).run("go"))
    assert seen == [("overflow", 0)]


# -- and the tool half ----------------------------------------------------

class _Args(BaseModel):
    text: str = Field(..., description="Text.")


def _box_with_tools():
    box = ToolBox(db_pool=None, user_session={})

    @box.register(name="ok_tool", description="Echo.", args_model=_Args,
                  category="util")
    def _ok(db_pool, user_session, text: str):
        return {"echoed": text}

    @box.register(name="boom", description="Fail.", args_model=_Args,
                  category="util")
    def _boom(db_pool, user_session, text: str):
        raise RuntimeError("nope")

    return box


def _call(box, name, arguments):
    tc = SimpleNamespace(id="c1",
                         function=SimpleNamespace(name=name, arguments=arguments))
    return asyncio.run(box.execute_tool_calls_async([tc]))


def test_bad_arguments_reach_the_validate_error_hook():
    box = _box_with_tools()
    seen = []
    box.hooks.register(HOOK_ON_TOOL_VALIDATE_ERROR,
                       lambda **kw: seen.append(kw.get("tool_name")))
    _call(box, "ok_tool", json.dumps({"wrong": 1}))
    assert seen == ["ok_tool"]


def test_unparseable_arguments_reach_it_too():
    box = _box_with_tools()
    seen = []
    box.hooks.register(HOOK_ON_TOOL_VALIDATE_ERROR,
                       lambda **kw: seen.append(kw.get("tool_name")))
    _call(box, "ok_tool", "{not json")
    assert seen == ["ok_tool"]


def test_a_raising_tool_reaches_the_execute_error_hook():
    box = _box_with_tools()
    seen = []
    box.hooks.register(HOOK_ON_TOOL_EXECUTE_ERROR,
                       lambda **kw: seen.append(kw.get("error")))
    out = _call(box, "boom", json.dumps({"text": "x"}))
    assert seen == ["nope"]
    assert "Execution failed" in out[0]["content"]
