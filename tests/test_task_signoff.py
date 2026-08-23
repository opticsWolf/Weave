# -*- coding: utf-8 -*-
"""Configurable user sign-off gate (Qt-free).

The gate is a wrap_tool_execute middleware attached with a handle to the ToolBox
(so it can read plan state and park the task itself). It converts a gated
``task_complete`` into a sign-off request — the model cannot mark its own work
done. Modes: auto / requested (no gate) → completions (every task) → final (only
the completion that would close the plan). See docs/TASK_TRACKER_PLAN.md.
"""
from __future__ import annotations

import asyncio
import json
import os
import sys
import tempfile
from types import SimpleNamespace

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from weave.plugins.silk.functions.tool_box import ToolBox
from weave.plugins.silk.functions.tools.task_tracker import attach_task_tools
from weave.plugins.silk.functions.signoff import (
    attach_signoff_gate, preset_policy, normalize_policy,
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
    assert SIGNOFF_LEVELS == ("agent", "human")  # two levels; no 'notify'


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
    assert r.get("signoff_required") and r["task_id"] == "goal"  # gated + held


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
    assert r.get("signoff_required") is True
    assert _status(tmp, "t1") == "awaiting_signoff"


def test_completions_mode_parks_every_completion():
    tb, tmp = _box("completions", [{"title": "A"}, {"title": "B"}])
    r = _call(tb, "task_complete", {"id": "t1", "rationale": "did A, verified"})
    assert r.get("signoff_required") is True and r.get("error") is None
    assert _status(tmp, "t1") == "awaiting_signoff"
    # the completion rationale becomes the reviewer's summary
    t1 = next(t for t in SqliteTaskStore(tmp).load().tasks if t.id == "t1")
    assert "did A" in t1.signoff_summary


def test_final_mode_gates_only_the_last_open_task():
    tb, tmp = _box("final", [{"title": "A"}, {"title": "B"}])
    r = _call(tb, "task_complete", {"id": "t1", "rationale": "A done"})
    assert r["ok"] is True and not r.get("signoff_required")   # not last → completes
    assert _status(tmp, "t1") == "done"
    r = _call(tb, "task_complete", {"id": "t2", "rationale": "B done"})
    assert r.get("signoff_required") is True                   # last open → parked
    assert _status(tmp, "t2") == "awaiting_signoff"


def test_auto_and_requested_modes_do_not_gate():
    for mode in ("auto", "requested"):
        tb, tmp = _box(mode, [{"title": "A"}])
        r = _call(tb, "task_complete", {"id": "t1", "rationale": "done"})
        assert r["ok"] is True and not r.get("signoff_required"), mode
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
    assert r["ok"] and not r.get("signoff_required")
    assert _status(tmp, "t2") == "dropped"


def test_strict_mode_holds_rescope_until_approved():
    tb, tmp = _box("strict", [{"title": "A"}, {"title": "B"}])
    r = _call(tb, "task_rescope", {"id": "t2", "new_status": "dropped",
                                   "rationale": "out of scope"})
    assert r.get("signoff_required") is True and r["task_id"] == "t2"
    # held, not applied; no deviation yet
    plan = SqliteTaskStore(tmp).load()
    t2 = next(t for t in plan.tasks if t.id == "t2")
    assert t2.status == "awaiting_signoff" and t2.signoff_action["kind"] == "rescope"
    assert not any(d.target == "t2" for d in plan.deviations)
    # approve → applied + deviation recorded (human actor)
    plan = SqliteTaskStore(tmp).sign_off(task_id="t2", approved=True, by="frank")
    t2 = next(t for t in plan.tasks if t.id == "t2")
    assert t2.status == "dropped"
    assert any(d.kind == "drop_task" and d.target == "t2" for d in plan.deviations)


def test_strict_mode_holds_goal_revise_until_approved():
    tb, tmp = _box("strict", [{"title": "A"}])
    r = _call(tb, "goal_revise", {"new_text": "New goal", "rationale": "pivot"})
    assert r.get("signoff_required") is True and r["task_id"] == "goal"
    s = SqliteTaskStore(tmp)
    plan = s.load()
    assert plan.goal.text == "g" and plan.pending_goal["new_text"] == "New goal"
    assert any(i["id"] == "goal" for i in s.pending_signoffs())
    # reject leaves the goal unchanged and clears the hold
    plan = s.sign_off(task_id="goal", approved=False, by="frank", note="later")
    assert plan.goal.text == "g" and plan.pending_goal is None
    # re-request via the tool + approve → applied
    _call(tb, "goal_revise", {"new_text": "New goal", "rationale": "pivot"})
    plan = s.sign_off(task_id="goal", approved=True, by="frank")
    assert plan.goal.text == "New goal" and plan.goal.revised
    assert any(d.kind == "revise_goal" for d in plan.deviations)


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
