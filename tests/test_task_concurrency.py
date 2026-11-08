# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Multiple agents sharing one plan: no lost updates, deterministic conflicts.

The store makes ``apply`` a critical section (SQLite BEGIN IMMEDIATE + WAL +
busy-retry); independent ops from different agents all land, and a genuine
collision (racing to complete the same task) yields exactly one winner. See
docs/TASK_TRACKER_PLAN.md §4d.
"""
from __future__ import annotations

import os
import sys
import tempfile
import threading

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from weave.plugins.silk.functions.task_store import Conflict, SqliteTaskStore


def test_parallel_adds_no_lost_updates():
    root = tempfile.mkdtemp()
    SqliteTaskStore(root).start(goal="shared", tasks=[{"title": "seed"}], actor="a0")

    n, agents = 20, ("agentA", "agentB", "agentC")

    def worker(agent):
        store = SqliteTaskStore(root)   # own instance, shared dir
        for i in range(n):
            out = store.add_task(title=f"{agent}-{i}", actor=agent,
                                 rationale="parallel")
            assert not isinstance(out, Conflict), out

    threads = [threading.Thread(target=worker, args=(a,)) for a in agents]
    for t in threads:
        t.start()
    for t in threads:
        t.join()

    plan = SqliteTaskStore(root).load()
    assert len(plan.tasks) == 1 + n * len(agents)
    assert plan.revision == 1 + n * len(agents)     # start left revision at 1
    for a in agents:
        assert sum(1 for t in plan.tasks if t.added_by == a) == n


def test_same_task_race_one_winner():
    root = tempfile.mkdtemp()
    SqliteTaskStore(root).start(goal="g", tasks=[{"title": "seed"}], actor="a0")

    results, lock = [], threading.Lock()

    def racer(agent):
        out = SqliteTaskStore(root).complete_task(task_id="t1", actor=agent,
                                                  rationale="done")
        with lock:
            results.append(out)

    threads = [threading.Thread(target=racer, args=(f"agent{i}",))
               for i in range(6)]
    for t in threads:
        t.start()
    for t in threads:
        t.join()

    wins = [r for r in results if not isinstance(r, Conflict)]
    conflicts = [r for r in results if isinstance(r, Conflict)]
    assert len(wins) == 1
    assert len(conflicts) == 5
    assert all("already done" in c.reason for c in conflicts)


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
