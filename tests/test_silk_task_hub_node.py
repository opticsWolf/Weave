# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

The Task Hub node (real Qt, subprocess).

Subprocess-isolated like the other node tests. What is checked here is the
node half of D58: one wire (`ToolBox.root_paths`) brings the whole graph's
plans in, the board comes out as an honest port value, and the node counts
decision requests without ever being able to answer one (D59).
"""
from __future__ import annotations

import os
import subprocess
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))


def _run_checks() -> None:
    os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
    import tempfile
    from pathlib import Path

    from PySide6.QtWidgets import QApplication

    app = QApplication.instance() or QApplication([])  # noqa: F841

    import weave.plugins.silk  # noqa: F401  (registers nodes)
    from weave.registry import NODE_REGISTRY
    from weave.plugins.silk.functions.stream_events import EventType
    from weave.plugins.silk.functions.task_store import SqliteTaskStore

    def node(class_name):
        made = NODE_REGISTRY.instantiate(class_name)
        assert made is not None, f"{class_name} is not registered"
        return made

    tmp = Path(tempfile.mkdtemp(prefix="silk-hub-"))
    one, two = tmp / "one", tmp / "two"
    one.mkdir(), two.mkdir()

    def plan(root, goal, stem, titles):
        store = SqliteTaskStore(root, db_path=root / f"{stem}.db")
        store.start(goal=goal, acceptance=["ok"],
                    tasks=[{"title": t} for t in titles])
        return store

    store_a = plan(one, "build the parser", "plan-a", ["lex", "parse"])
    plan(two, "write the docs", "plan-b", ["outline"])
    first = store_a.load().tasks[0].id
    store_a.claim_task(task_id=first, actor="agent-a")

    hub = node("SilkTaskHubNode")

    # ── one wire carries the whole graph ──
    out = hub.compute({"roots": [str(one), str(two)]})
    data = out["plans_json"]
    assert data["plan_count"] == 2, "root_paths is already the aggregation point"
    assert data["open_tasks"] == 3
    assert data["actors"] == ["agent-a"], (
        "claimed_by is the whole reason this node exists"
    )
    print("PASS hub scans every root on one wire")

    # The port's value is the board, not a rendering of it (rule 1).
    assert isinstance(data, dict) and "plans" in data
    labels = sorted(p["label"] for p in data["plans"])
    assert labels == ["plan-a", "plan-b"]
    print("PASS the plans_json port carries the board itself")

    # ── the hub counts decisions, and cannot answer one ──
    assert out["pending"] == 0
    hub.on_upstream_stream("event", {
        "type": EventType.DECISION_REQUEST.value,
        "decision_id": "d1", "run_id": "run-a",
    })
    hub.on_upstream_stream("event", {
        "type": EventType.DECISION_REQUEST.value,
        "decision_id": "d2", "run_id": "run-b",
    })
    assert hub._pending.count == 2
    assert hub.compute({"roots": [str(one), str(two)]})["pending"] == 2, (
        "a rescan must not forget who is waiting"
    )

    hub.on_upstream_stream("event", {
        "type": EventType.DECISION_RESPONSE.value,
        "decision_id": "d1", "run_id": "run-a", "approved": True,
    })
    assert hub._pending.count == 1

    for name in dir(hub):
        assert "resolve" not in name and "approve" not in name.lower(), (
            f"the hub exposes {name}; D59 says only the asking node -- or "
            f"its dock mirror -- may answer a decision"
        )
    print("PASS hub counts decisions without answering them")

    # ── it renders, and survives an empty wire ──
    hub.on_evaluate_finished()
    text = hub._board.get_value() if hasattr(hub._board, "get_value") else ""
    assert "build the parser" in str(text) and "agent-a" in str(text)
    # The lane glyphs went through mordant: emoji, not shortcode text.
    from weave.plugins.silk.functions.task_board import _LANE_GLYPH
    assert not any(code in str(text) for code in _LANE_GLYPH.values()), text

    empty = node("SilkTaskHubNode")
    blank = empty.compute({})
    assert blank["plans_json"]["plan_count"] == 0 and blank["pending"] == 0
    empty.cleanup()
    hub.cleanup()
    print("PASS hub renders a board and tolerates an empty wire")


def test_task_hub_node():
    proc = subprocess.run(
        [sys.executable, os.path.abspath(__file__)],
        capture_output=True, text=True, timeout=180,
    )
    assert proc.returncode == 0, (
        f"Task Hub node check failed (exit {proc.returncode}):\n"
        f"{proc.stdout}\n{proc.stderr}"
    )


if __name__ == "__main__":
    _run_checks()
    print("PASS test_task_hub_node")
