# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Task node, ToolBox plan wire and viewer precedence (real Qt, subprocess).

Subprocess-isolated like the other node tests. The graph-level half of
D23: a Task node names a plan, the ToolBox hands that name to the task
tools instead of letting them re-discover, and the Plan Viewer shows the
named plan rather than whichever file under the root was touched last.
"""
from __future__ import annotations

import os
import subprocess
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))


def _run_checks() -> None:
    os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
    import tempfile
    import time
    from pathlib import Path

    from PySide6.QtWidgets import QApplication

    app = QApplication.instance() or QApplication([])  # noqa: F841

    import weave.plugins.silk  # noqa: F401  (registers nodes)
    from weave.registry import NODE_REGISTRY
    from weave.plugins.silk.functions.task_store import PlanRef, SqliteTaskStore
    from weave.plugins.silk.nodes.task import NEW_PLAN, NEWEST

    def node(class_name):
        made = NODE_REGISTRY.instantiate(class_name)
        assert made is not None, f"{class_name} is not registered"
        return made

    tmp = Path(tempfile.mkdtemp(prefix="silk-plan-"))

    def make(stem, goal):
        store = SqliteTaskStore(tmp, db_path=tmp / f"{stem}.db")
        store.start(goal=goal, acceptance=["ok"], tasks=[{"title": "step"}])
        return store

    make("plan-alpha", "alpha goal")
    time.sleep(0.01)
    make("plan-beta", "beta goal")

    # ── the node names a plan ──
    task = node("SilkTaskNode")

    ref = task.compute({"root": str(tmp), "plan_choice": "plan-alpha"})["plan"]
    assert ref.is_explicit and Path(ref.db_path).stem == "plan-alpha"
    assert ref.plan_id, "choosing an existing plan carries its id, not just a path"
    print("PASS task node pins an existing plan by label")

    # A new name is a path that does not exist yet -- that is the point.
    fresh = task.compute({"root": str(tmp), "plan_choice": NEW_PLAN,
                          "plan_name": "refactor"})["plan"]
    assert fresh.is_explicit and Path(fresh.db_path).stem == "plan-refactor"
    assert not Path(fresh.db_path).exists()
    print("PASS task node names a plan that does not exist yet")

    # And the shared case stays reachable, unnamed on purpose.
    shared = task.compute({"root": str(tmp), "plan_choice": NEWEST})["plan"]
    assert not shared.is_explicit and shared.root == str(tmp)
    assert shared.store().load().goal.text == "beta goal"
    print("PASS task node keeps newest-under-root as the shared case")

    # root_paths (the ToolBox sandbox ceiling) outranks the loose root.
    assert task.resolve_root({"root": "/ignored",
                              "root_paths": [str(tmp)]}) == str(tmp)

    task.on_evaluate_finished()
    labels = [task._plan_choice.itemText(i)
              for i in range(task._plan_choice.count())]
    assert labels[:2] == [NEW_PLAN, NEWEST]
    assert "plan-alpha" in labels and "plan-beta" in labels, (
        "choosing a plan means seeing the ones that exist"
    )
    assert task.compute({"root": ""})["plan"] is None, "no root, no claim"
    task.cleanup()
    print("PASS task node offers the plans that exist")

    # ── the ToolBox hands the reference to the task tools ──
    box_node = node("SilkToolBoxNode")
    pinned = PlanRef(root=str(tmp), db_path=str(tmp / "plan-alpha.db"))
    # Ticking a task tool is what attaches the group -- the node has no
    # group switches any more, the selection is the only one there is.
    from weave.plugins.silk.functions.tool_groups import tools_of

    box = box_node.compute({
        "sandbox_roots": [str(tmp)],
        "enabled_tools": sorted(tools_of("task_tracker")),
        "plan": pinned,
    })["toolbox"]
    assert box._task_store.load().goal.text == "alpha goal", (
        "with a reference on the wire the tools must not re-discover"
    )
    assert any(name == "task_tracker" for name, _ in box.build_recipe)

    # A derived toolset replays the recipe -- and must keep the same plan.
    from weave.plugins.silk.functions.toolset_build import build_toolset

    derived = build_toolset(box, ["plan_start"])
    assert derived._task_store.load().goal.text == "alpha goal", (
        "if the recipe lost the reference, each agent would silently drift "
        "onto whichever plan was newest when it was built"
    )

    unwired = box_node.compute({
        "sandbox_roots": [str(tmp)],
        "enabled_tools": sorted(tools_of("task_tracker")),
    })["toolbox"]
    assert unwired._task_store.load().goal.text == "beta goal", (
        "unwired, discovery-by-newest is still the behaviour"
    )
    box_node.cleanup()
    print("PASS toolbox passes the plan reference through its recipe")

    # ── the viewer prefers the reference over the root ──
    viewer = node("SilkPlanViewerNode")
    shown = viewer.compute({"root": str(tmp), "plan_ref": pinned})
    assert shown["plan_json"]["goal"]["text"] == "alpha goal", (
        "a root alone would have shown beta, the newest"
    )
    assert viewer.compute({"root": str(tmp)})["plan_json"]["goal"]["text"] == (
        "alpha goal"
    ), "the reference is remembered across evaluations, like the root"

    plain = node("SilkPlanViewerNode")
    assert plain.compute({"root": str(tmp)})["plan_json"]["goal"]["text"] == (
        "beta goal"
    )
    viewer.cleanup()
    plain.cleanup()
    print("PASS plan viewer honours the reference over the root")


def test_task_node():
    proc = subprocess.run(
        [sys.executable, os.path.abspath(__file__)],
        capture_output=True, text=True, timeout=180,
    )
    assert proc.returncode == 0, (
        f"Task node check failed (exit {proc.returncode}):\n"
        f"{proc.stdout}\n{proc.stderr}"
    )


if __name__ == "__main__":
    _run_checks()
    print("PASS test_task_node")
