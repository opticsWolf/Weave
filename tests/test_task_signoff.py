# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Configurable user sign-off gate (Qt-free).

The gate is a wrap_tool_execute middleware attached with a handle to the ToolBox
(so it can read plan state). It stops a gated ``task_complete`` -- the model
cannot mark its own work done. Modes: auto / requested (no gate) -> completions
(every task) -> final (only the completion that would close the plan).

**Nothing is parked** (spec D31-D33): a gated change is *refused*, carrying
``approval_required`` and the change type, rather than held in an
``awaiting_signoff`` row for a later ``sign_off`` call. The park/apply path is
deleted, so what these tests assert is that the change did not happen and the
model was told why.
"""
from __future__ import annotations

import asyncio
import json
import os
import sys
import tempfile
from types import SimpleNamespace

import pytest

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from weave.plugins.silk.functions.tool_box import ToolBox
from weave.plugins.silk.functions.tools.task_tracker import attach_task_tools
from weave.plugins.silk.functions.approval import attach_signoff_gate
from weave.plugins.silk.functions.signoff import (
    preset_policy, normalize_policy,
    SIGNOFF_MODES, SIGNOFF_LEVELS, CHANGE_TYPES,
)
from weave.plugins.silk.functions.hook_catalog import (
    SignoffConfig, signoff_policy_from_config, attach_catalog_hooks,
)
from weave.plugins.silk.functions.task_store import SqliteTaskStore


def _box(mode: str, tasks):
    tmp = tempfile.mkdtemp()
    tb = ToolBox(None, {"agent_id": "ag"})
    sb = SimpleNamespace(root_dir=tmp)
    attach_task_tools(tb, sb)
    attach_signoff_gate(tb, sb, mode=mode)
    _call(tb, "plan_start", {"goal": "g", "tasks": tasks})
    return tb, tmp


def _call(tb, name, args):
    tc = SimpleNamespace(
        id="c1", function=SimpleNamespace(name=name, arguments=json.dumps(args)),
    )
    return json.loads(asyncio.run(tb.execute_tool_calls_async([tc]))[0]["content"])


def _status(tmp, task_id):
    plan = SqliteTaskStore(tmp).load()
    return next(t for t in plan.tasks if t.id == task_id).status


def test_modes_and_levels():
    assert SIGNOFF_MODES == ("auto", "requested", "completions", "final", "strict")
    assert SIGNOFF_LEVELS == ("agent", "triage", "human")  # no 'notify'


def test_policy_presets_and_custom_config():
    assert preset_policy("auto") == {t: "agent" for t in CHANGE_TYPES}
    strict = preset_policy("strict")
    assert strict["complete"] == strict["rescope"] == strict["goal"] == "human"
    assert strict["add"] == "agent"
    # a preset config resolves to that preset
    assert signoff_policy_from_config(SignoffConfig(preset="strict")) == strict
    # custom uses the per-type levels
    cfg = SignoffConfig(preset="custom", goal="human", rescope="human")
    pol = signoff_policy_from_config(cfg)
    assert pol["goal"] == "human" and pol["rescope"] == "human"
    assert pol["complete"] == "agent"
    # normalize drops junk, fills missing with agent
    assert normalize_policy({"goal": "human", "bogus": "x", "complete": "nope"}) == {
        **{t: "agent" for t in CHANGE_TYPES}, "goal": "human",
    }


def test_custom_policy_gates_only_configured_types():
    tmp = tempfile.mkdtemp()
    tb = ToolBox(None, {"agent_id": "ag"})
    sb = SimpleNamespace(root_dir=tmp)
    attach_task_tools(tb, sb)
    # only goal needs human approval; completions self-signed by the agent
    attach_signoff_gate(tb, sb, policy={"goal": "human"})
    _call(tb, "plan_start", {"goal": "g", "tasks": [{"title": "A"}]})
    assert _call(tb, "task_complete", {"id": "t1", "rationale": "done"})["ok"]
    assert _status(tmp, "t1") == "done"                      # not gated
    r = _call(tb, "goal_revise", {"new_text": "G2", "rationale": "pivot"})
    assert r.get("approval_required") and r["target"] == "goal"  # gated
    assert r["change_type"] == "goal" and r["applied"] is False
    assert SqliteTaskStore(tmp).load().goal.text == "g", "refused, not applied"


def test_signoff_configured_as_a_catalog_hook():
    # The ToolBox path: 'signoff' selected in the hook list with a config.
    tmp = tempfile.mkdtemp()
    tb = ToolBox(None, {"agent_id": "ag"})
    sb = SimpleNamespace(root_dir=tmp)
    attach_task_tools(tb, sb)
    attach_catalog_hooks(tb, sb, names=("signoff",),
                         configs={"signoff": {"preset": "completions"}})
    _call(tb, "plan_start", {"goal": "g", "tasks": [{"title": "A"}]})
    r = _call(tb, "task_complete", {"id": "t1", "rationale": "done"})
    assert r.get("approval_required") is True
    assert _status(tmp, "t1") != "done"


def test_completions_mode_refuses_every_completion():
    tb, tmp = _box("completions", [{"title": "A"}, {"title": "B"}])
    r = _call(tb, "task_complete", {"id": "t1", "rationale": "did A, verified"})
    assert r.get("approval_required") is True and r.get("error") is None
    assert r["change_type"] == "complete" and r["target"] == "t1"
    assert _status(tmp, "t1") != "done", "the completion must not have applied"


def test_final_mode_gates_only_the_last_open_task():
    tb, tmp = _box("final", [{"title": "A"}, {"title": "B"}])
    r = _call(tb, "task_complete", {"id": "t1", "rationale": "A done"})
    assert r["ok"] is True and not r.get("approval_required")  # not last -> completes
    assert _status(tmp, "t1") == "done"
    r = _call(tb, "task_complete", {"id": "t2", "rationale": "B done"})
    assert r.get("approval_required") is True                  # last open -> refused
    assert r["change_type"] == "complete_final"
    assert _status(tmp, "t2") != "done"


def test_auto_and_requested_modes_do_not_gate():
    for mode in ("auto", "requested"):
        tb, tmp = _box(mode, [{"title": "A"}])
        r = _call(tb, "task_complete", {"id": "t1", "rationale": "done"})
        assert r["ok"] is True and not r.get("approval_required"), mode
        assert _status(tmp, "t1") == "done"


def test_gate_never_touches_non_completion_tools():
    tb, tmp = _box("completions", [{"title": "A"}])
    # task_add / task_update pass straight through the gate
    assert _call(tb, "task_add", {"title": "B", "rationale": "more"})["ok"]
    assert _call(tb, "task_update", {"id": "t1", "status": "in_progress"})["ok"]


def test_completions_mode_does_not_gate_deviations():
    # rescope / goal_revise apply immediately unless mode is strict
    tb, tmp = _box("completions", [{"title": "A"}, {"title": "B"}])
    r = _call(tb, "task_rescope", {"id": "t2", "rationale": "drop it"})
    assert r["ok"] and not r.get("approval_required")
    assert _status(tmp, "t2") == "dropped"


def test_strict_mode_refuses_a_rescope_and_leaves_no_trace():
    """The point of deleting the parked path: nothing half-happened."""
    tb, tmp = _box("strict", [{"title": "A"}, {"title": "B"}])
    r = _call(tb, "task_rescope", {"id": "t2", "new_status": "dropped",
                                   "rationale": "out of scope"})
    assert r.get("approval_required") is True and r["target"] == "t2"
    plan = SqliteTaskStore(tmp).load()
    t2 = next(t for t in plan.tasks if t.id == "t2")
    assert t2.status == "pending", "unchanged, not held in a parked status"
    assert not any(d.target == "t2" for d in plan.deviations)


def test_strict_mode_refuses_a_goal_revision():
    tb, tmp = _box("strict", [{"title": "A"}])
    r = _call(tb, "goal_revise", {"new_text": "New goal", "rationale": "pivot"})
    assert r.get("approval_required") is True and r["target"] == "goal"
    plan = SqliteTaskStore(tmp).load()
    assert plan.goal.text == "g" and not plan.goal.revised
    assert not plan.deviations


def test_the_gate_is_essential_and_bound_to_the_plan_tools():
    """D11/D13/D14: a Role cannot drop it, and it only sees the plan tools."""
    from weave.plugins.silk.functions.hooks import (
        HOOK_WRAP_TOOL_EXECUTE, EssentialHookError,
    )

    tb, _tmp = _box("strict", [{"title": "A"}])
    entries = tb.hooks.middleware_entries(HOOK_WRAP_TOOL_EXECUTE)
    gate = next(e for e in entries if e.essential)
    assert gate.tools == frozenset(
        {"task_add", "task_complete", "task_rescope", "goal_revise"}
    )
    with pytest.raises(EssentialHookError):
        tb.hooks.unregister_middleware(HOOK_WRAP_TOOL_EXECUTE, gate)


def _run() -> int:
    failures = 0
    for name, fn in sorted(globals().items()):
        if name.startswith("test_") and callable(fn):
            try:
                fn()
                print(f"PASS {name}")
            except Exception as exc:  # noqa: BLE001
                failures += 1
                print(f"FAIL {name}: {exc}")
    return failures


if __name__ == "__main__":
    sys.exit(1 if _run() else 0)
