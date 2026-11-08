# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

SqliteTaskStore: the Qt-free store of record for the agent task tracker.

Covers the plan lifecycle (start → add → update → complete → rescope →
revise-goal), the conflict semantics that make one plan safe to share, the
append-only history/audit trail, and the md/json projections. See
docs/TASK_TRACKER_PLAN.md.
"""
from __future__ import annotations

import json
import os
import sqlite3
import sys
import tempfile

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from weave.plugins.silk.functions.task_store import (
    PLAN_SCHEMA_VERSION,
    STATUSES,
    Conflict, PlanSchemaVersionError, SqliteTaskStore, open_task_ids,
    plan_changed_event, plan_to_json, render_markdown,
)


def _store():
    return SqliteTaskStore(root=tempfile.mkdtemp())


def test_start_and_load():
    s = _store()
    p = s.start(goal="Add CSV export", acceptance=["utf-8", "empty ok"],
                tasks=[{"title": "Wire port"}, {"title": "Serialize"}],
                actor="agentA")
    assert p.revision == 2 and len(p.tasks) == 2
    assert p.tasks[0].id == "t1" and p.tasks[0].origin == "initial"
    assert p.tasks[0].added_by == "agentA"
    assert p.goal.text == p.goal.original_text and not p.goal.revised
    # reload from a fresh instance (shared-plan discovery)
    p2 = SqliteTaskStore(root=str(s.root)).load()
    assert p2 is not None and p2.revision == 2 and len(p2.tasks) == 2


def test_start_twice_raises():
    s = _store()
    s.start(goal="x", actor="a")
    try:
        s.start(goal="y", actor="a")
        raise AssertionError("second plan_start must raise")
    except ValueError:
        pass


def test_add_update_complete():
    s = _store()
    s.start(goal="g", tasks=[{"title": "seed"}], actor="a")
    p = s.add_task(title="write tests", actor="b", rationale="cover it")
    t = next(x for x in p.tasks if x.title == "write tests")
    assert t.origin == "added" and t.added_by == "b"
    p = s.update_task(task_id=t.id, status="in_progress", note="halfway", actor="b")
    t = next(x for x in p.tasks if x.id == t.id)
    assert t.status == "in_progress" and t.note == "halfway"
    p = s.complete_task(task_id=t.id, actor="b", rationale="green")
    t = next(x for x in p.tasks if x.id == t.id)
    assert t.status == "done" and t.done_by == "b"


def test_update_refuses_done_and_dropped():
    s = _store()
    s.start(goal="g", tasks=[{"title": "seed"}], actor="a")
    c = s.update_task(task_id="t1", status="done", actor="a")
    assert isinstance(c, Conflict) and "task_complete" in c.reason
    c = s.update_task(task_id="t1", status="dropped", actor="a")
    assert isinstance(c, Conflict) and "task_rescope" in c.reason


def test_complete_twice_conflicts():
    s = _store()
    s.start(goal="g", tasks=[{"title": "seed"}], actor="a")
    assert not isinstance(s.complete_task(task_id="t1", actor="a", rationale="x"),
                          Conflict)
    c = s.complete_task(task_id="t1", actor="b", rationale="again")
    assert isinstance(c, Conflict) and "already done" in c.reason


def test_rescope_records_deviation():
    s = _store()
    s.start(goal="g", tasks=[{"title": "seed"}], actor="a")
    p = s.rescope_task(task_id="t1", new_status="dropped", actor="a",
                       rationale="out of scope")
    assert next(t for t in p.tasks if t.id == "t1").status == "dropped"
    devs = [d for d in p.deviations if d.target == "t1"]
    assert len(devs) == 1 and devs[0].kind == "drop_task"
    assert devs[0].rationale == "out of scope" and devs[0].actor == "a"
    # already dropped -> conflict
    c = s.rescope_task(task_id="t1", new_status="dropped", actor="a", rationale="y")
    assert isinstance(c, Conflict) and "already dropped" in c.reason


def test_revise_goal_preserves_original():
    s = _store()
    s.start(goal="Add CSV", acceptance=["utf-8"], actor="a")
    p = s.revise_goal(new_text="Add CSV + TSV", acceptance_add=["tabs ok"],
                      actor="a", rationale="also TSV")
    assert p.goal.text == "Add CSV + TSV" and p.goal.original_text == "Add CSV"
    assert p.goal.revised and "tabs ok" in p.goal.acceptance
    dev = next(d for d in p.deviations if d.kind == "revise_goal")
    assert dev.from_val["text"] == "Add CSV" and dev.to_val["text"] == "Add CSV + TSV"
    # no-op revise -> conflict
    c = s.revise_goal(new_text="Add CSV + TSV", actor="a", rationale="same")
    assert isinstance(c, Conflict)


def test_claim_advisory_conflict():
    s = _store()
    s.start(goal="g", tasks=[{"title": "seed"}], actor="a")
    p = s.claim_task(task_id="t1", actor="agentB")
    assert next(t for t in p.tasks if t.id == "t1").claimed_by == "agentB"
    c = s.claim_task(task_id="t1", actor="agentA")
    assert isinstance(c, Conflict) and "agentB" in c.reason
    # re-claim by same actor is fine
    assert not isinstance(s.claim_task(task_id="t1", actor="agentB"), Conflict)


def test_history_newest_first_with_rationale():
    s = _store()
    s.start(goal="g", tasks=[{"title": "seed"}], actor="a")
    s.add_task(title="x", actor="b", rationale="need x")
    s.complete_task(task_id="t1", actor="a", rationale="done seed")
    h = s.history()
    assert h[0]["op"] == "task_complete" and h[0]["actor"] == "a"
    assert h[0]["rationale"] == "done seed"
    assert any(e["op"] == "plan_start" for e in h)
    assert s.history(limit=1) == h[:1]


def test_projections_match_db():
    s = _store()
    p = s.start(goal="g", tasks=[{"title": "seed"}], actor="a")
    p = s.add_task(title="x", actor="a", rationale="r")
    db = s._db_path
    md_path, js_path = db.with_suffix(".md"), db.with_suffix(".json")
    assert md_path.exists() and js_path.exists()
    snap = json.loads(js_path.read_text(encoding="utf-8"))
    assert snap == plan_to_json(p)           # json projection == current snapshot
    assert md_path.read_text(encoding="utf-8") == render_markdown(p)


def test_projections_off():
    s = SqliteTaskStore(root=tempfile.mkdtemp(), direct_write=False)
    s.start(goal="g", tasks=[{"title": "seed"}], actor="a")
    assert not s._db_path.with_suffix(".md").exists()
    assert not s._db_path.with_suffix(".json").exists()


def test_markdown_renders_gfm():
    s = _store()
    s.start(goal="Ship it", acceptance=["a"], tasks=[{"title": "root"}], actor="a")
    s.add_task(title="child", parent="t1", actor="a", rationale="sub")
    s.complete_task(task_id="t1", actor="a", rationale="ok")
    md = render_markdown(s.load())
    assert "# Plan: Ship it" in md
    assert "- [x] :white_check_mark: root" in md
    assert "  - [ ]" in md                    # nested subtask, indented
    assert md.isascii()                       # mordant expands the shortcodes


def test_the_parked_signoff_surface_is_gone():
    """D31-D33: deleted, not deprecated -- and forward-only, so no column
    lingers for a migration that will never be written."""
    s = _store()
    s.start(goal="g", tasks=[{"title": "A"}], actor="ag")
    for name in ("request_signoff", "request_goal_signoff", "sign_off",
                 "pending_signoffs"):
        assert not hasattr(s, name), f"{name} survived the deletion"

    plan = s.load()
    assert not hasattr(plan, "pending_goal")
    assert not hasattr(plan.tasks[0], "signoff_summary")
    assert "awaiting_signoff" not in STATUSES

    columns = {row[1] for row in s._connect(s._locate_db()).execute(
        "PRAGMA table_info(task)"
    )}
    assert not {c for c in columns if c.startswith("signoff")}


def test_open_task_ids_excludes_terminal_states():
    s = _store()
    s.start(goal="g", tasks=[{"title": "A"}, {"title": "B"}, {"title": "C"}],
            actor="ag")
    s.complete_task(task_id="t1", actor="ag", rationale="did it")
    s.rescope_task(task_id="t2", new_status="dropped", actor="ag", rationale="no")
    assert open_task_ids(s.load()) == ["t3"]                    # only C open


def test_plan_changed_event_dedups_by_revision():
    s = _store()
    # no plan yet -> no event
    assert plan_changed_event(s, None) is None
    s.start(goal="ship", tasks=[{"title": "a"}], actor="x")
    e = plan_changed_event(s, None)
    assert e["event"] == "plan_summary" and e["plan"]["goal"]["text"] == "ship"
    last = e["revision"]
    # unchanged -> no re-emit (reads don't bump the revision)
    assert s.load() is not None
    assert plan_changed_event(s, last) is None
    # a mutation advances the revision -> new event
    s.add_task(title="b", actor="x", rationale="need b")
    e2 = plan_changed_event(s, last)
    assert e2 is not None and e2["revision"] > last
    assert any(t["title"] == "b" for t in e2["plan"]["tasks"])


# -- the schema stamp (spec D39) -------------------------------------------


def _plan_db(store) -> str:
    return str(store._locate_db())


def test_a_new_plan_file_is_stamped_with_its_schema_version():
    s = _store()
    s.start(goal="g", tasks=[{"title": "a"}], actor="x")
    con = sqlite3.connect(_plan_db(s))
    try:
        assert con.execute("PRAGMA user_version").fetchone()[0] ==             PLAN_SCHEMA_VERSION
    finally:
        con.close()


def test_an_unstamped_file_is_adopted_not_refused():
    """Every plan file written before D39 reads back zero, and the schema it
    carries *is* version 1 -- there is nothing to migrate, so it is stamped."""
    s = _store()
    s.start(goal="g", tasks=[{"title": "a"}], actor="x")
    path = _plan_db(s)
    con = sqlite3.connect(path)
    con.execute("PRAGMA user_version=0")
    con.close()

    reopened = SqliteTaskStore(root=s.root)
    assert reopened.load() is not None
    con = sqlite3.connect(path)
    try:
        assert con.execute("PRAGMA user_version").fetchone()[0] ==             PLAN_SCHEMA_VERSION
    finally:
        con.close()


def test_a_file_from_another_schema_says_so_on_open():
    """D39's whole point: the failure names the file and what to do about it,
    instead of surfacing as an OperationalError from inside a column list."""
    s = _store()
    s.start(goal="g", tasks=[{"title": "a"}], actor="x")
    path = _plan_db(s)
    con = sqlite3.connect(path)
    con.execute(f"PRAGMA user_version={PLAN_SCHEMA_VERSION + 1}")
    con.close()

    reopened = SqliteTaskStore(root=s.root)
    try:
        reopened.load()
    except PlanSchemaVersionError as exc:
        assert "delete it" in str(exc) and "newer" in str(exc)
        assert exc.found == PLAN_SCHEMA_VERSION + 1
    else:
        raise AssertionError("a plan file from another schema must not load")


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
