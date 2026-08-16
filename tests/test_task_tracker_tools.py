# -*- coding: utf-8 -*-
"""Agent-facing task tools driven through a real ToolBox (validation + dispatch).

Verifies the structural discipline: the four consequential tools reject a blank
rationale at schema validation, plain progress needs none, task_update refuses
'done', collisions surface as informational conflicts (not errors), and actor
attribution comes from the user_session. See docs/TASK_TRACKER_PLAN.md.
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


def _box(agent="agentA"):
    tb = ToolBox(db_pool=None, user_session={"agent_id": agent})
    attach_task_tools(tb, SimpleNamespace(root_dir=tempfile.mkdtemp()))
    return tb


def _call(tb, name, args):
    tc = SimpleNamespace(
        id="c1", function=SimpleNamespace(name=name, arguments=json.dumps(args)),
    )
    out = asyncio.run(tb.execute_tool_calls_async([tc]))
    return json.loads(out[0]["content"])


def _is_validation_error(reply) -> bool:
    return bool(reply.get("error")) and "schema" in reply["error"].lower()


def test_tools_registered():
    tb = _box()
    for n in ("plan_start", "plan_view", "plan_history", "task_add",
              "task_update", "task_complete", "task_rescope", "goal_revise",
              "task_claim"):
        assert n in tb.tools, f"missing {n}"


def test_rationale_required_on_consequential_tools():
    tb = _box()
    assert _call(tb, "plan_start", {"goal": "g", "tasks": [{"title": "s"}]})["ok"]
    # blank / missing rationale -> validation error for each of the four
    assert _is_validation_error(_call(tb, "task_add", {"title": "x", "rationale": "  "}))
    assert _is_validation_error(_call(tb, "task_add", {"title": "x"}))
    assert _is_validation_error(_call(tb, "task_complete", {"id": "t1"}))
    assert _is_validation_error(_call(tb, "task_rescope", {"id": "t1"}))
    assert _is_validation_error(_call(tb, "goal_revise", {"new_text": "y"}))


def test_plain_progress_needs_no_rationale_and_refuses_done():
    tb = _box()
    _call(tb, "plan_start", {"goal": "g", "tasks": [{"title": "s"}]})
    assert _call(tb, "task_update", {"id": "t1", "status": "in_progress"})["ok"]
    r = _call(tb, "task_update", {"id": "t1", "status": "done"})
    assert r["ok"] is False and "task_complete" in (r.get("conflict") or "")


def test_plan_start_twice_errors():
    tb = _box()
    assert _call(tb, "plan_start", {"goal": "g"})["ok"]
    r = _call(tb, "plan_start", {"goal": "h"})
    assert r["ok"] is False and "already exists" in (r.get("message") or "")


def test_conflict_surfaces_not_error():
    tb = _box()
    _call(tb, "plan_start", {"goal": "g", "tasks": [{"title": "s"}]})
    assert _call(tb, "task_complete", {"id": "t1", "rationale": "done"})["ok"]
    r = _call(tb, "task_complete", {"id": "t1", "rationale": "again"})
    # A collision is informational: ok False, conflict set, error stays null so
    # reflection does not misread it as a malformed call.
    assert r["ok"] is False
    assert "already done" in (r.get("conflict") or "")
    assert r.get("error") is None


def test_actor_from_user_session_and_history():
    tb = _box(agent="worker-7")
    _call(tb, "plan_start", {"goal": "g", "tasks": [{"title": "s"}]})
    _call(tb, "task_complete", {"id": "t1", "rationale": "verified"})
    view = _call(tb, "plan_view", {})
    assert view["plan"]["tasks"][0]["done_by"] == "worker-7"
    hist = _call(tb, "plan_history", {"limit": 5})
    assert hist["history"][0]["actor"] == "worker-7"
    assert any(e["op"] == "task_complete" and e["rationale"] == "verified"
               for e in hist["history"])


def test_request_signoff_parks_task_and_needs_summary():
    tb = _box()
    _call(tb, "plan_start", {"goal": "g", "tasks": [{"title": "one"}]})
    # blank summary rejected at validation
    assert _is_validation_error(_call(tb, "request_signoff", {"id": "t1",
                                                              "summary": "  "}))
    r = _call(tb, "request_signoff", {"id": "t1", "summary": "built the thing"})
    assert r["ok"], r
    view = _call(tb, "plan_view", {})
    t1 = view["plan"]["tasks"][0]
    assert t1["status"] == "awaiting_signoff"
    assert t1["signoff_summary"] == "built the thing"


def test_plan_view_returns_snapshot_and_markdown():
    tb = _box()
    _call(tb, "plan_start", {"goal": "Do it", "acceptance": ["a"],
                             "tasks": [{"title": "one"}]})
    r = _call(tb, "plan_view", {})
    assert r["ok"] and r["plan"]["goal"]["text"] == "Do it"
    assert "# Plan: Do it" in r["markdown"]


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
