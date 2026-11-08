# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Plan Viewer node: renders the plan and emits it on json/text/html ports.

Runs in a subprocess (like test_silk_nodes_spawn / test_file_tree_widget) because
it builds a real Qt node; leaving that state in the shared in-process
QApplication can corrupt later Qt tests. Verifies the three data paths (root DB,
explicit plan dict, event stream), that the ports agree with the one renderer,
and that a mordant-absent environment degrades to a plain-text fallback.
"""
from __future__ import annotations

import os
import subprocess
import sys
import tempfile

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))


def _run_checks() -> None:
    os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
    from PySide6.QtWidgets import QApplication

    app = QApplication.instance() or QApplication([])  # noqa: F841

    import weave.plugins.silk  # noqa: F401  (registers nodes)
    from weave.registry import NODE_REGISTRY
    from weave.plugins.silk.functions import plan_render
    from weave.plugins.silk.functions.task_store import SqliteTaskStore, plan_to_json

    # A plan on disk to view.
    root = tempfile.mkdtemp()
    store = SqliteTaskStore(root)
    store.start(goal="Add CSV export", acceptance=["utf-8"],
                tasks=[{"title": "Wire port"}, {"title": "Serialize"}], actor="a")
    store.complete_task(task_id="t1", actor="a", rationale="wired")
    snapshot = plan_to_json(store.load())

    def new_node():
        n = NODE_REGISTRY.instantiate("SilkPlanViewerNode")
        assert n is not None
        return n

    # ── path 1: load from a root working dir ──
    node = new_node()
    out = node.compute({"root": root})
    assert out["plan_json"]["goal"]["text"] == "Add CSV export"
    assert "# Plan: Add CSV export" in out["plan_text"]
    assert out["plan_text"].isascii()                       # shortcodes, not raw emoji
    assert plan_render.MORDANT_AVAILABLE, "test env is expected to have mordant"
    assert out["plan_html"] and out["plan_html"].lstrip().startswith("<")
    # ports agree with the one renderer
    assert out["plan_html"] == plan_render.markdown_to_html(out["plan_text"])
    # Qt draws no <input>: task items are ballot boxes it can draw (t1 done)
    assert plan_render.BOX_CHECKED in out["plan_html"]
    assert plan_render.BOX_OPEN in out["plan_html"]
    assert "<input" not in out["plan_html"]
    node.on_evaluate_finished()                             # applies to widget, no crash
    node.cleanup()
    print("PASS root path")

    # ── path 2: explicit plan dict input ──
    node = new_node()
    out = node.compute({"plan": snapshot})
    assert out["plan_json"]["revision"] == snapshot["revision"]
    assert "Wire port" in out["plan_text"]
    node.cleanup()
    print("PASS plan-dict path")

    # ── path 3: event stream emits on the ports ──
    node = new_node()
    node._root = root
    emitted = {}
    node.emit_stream = lambda port, val: emitted.__setitem__(port, val)  # spy
    node.on_upstream_stream("event", {"event": "plan_summary", "plan": snapshot})
    assert set(emitted) == {"plan_json", "plan_text", "plan_html"}
    assert emitted["plan_json"]["goal"]["text"] == "Add CSV export"
    assert emitted["plan_html"] == plan_render.markdown_to_html(emitted["plan_text"])
    node.cleanup()
    print("PASS event-stream path")

    # ── fallback: mordant absent -> html None, node still works ──
    saved = plan_render.mordant
    plan_render.mordant = None
    try:
        assert plan_render.markdown_to_html("# x") is None
        node = new_node()
        out = node.compute({"root": root})
        assert out["plan_html"] is None                     # no mordant -> no html
        assert "# Plan:" in out["plan_text"]                 # text still produced
        node.on_evaluate_finished()                         # set_markdown fallback, no crash
        node.cleanup()
    finally:
        plan_render.mordant = saved
    print("PASS mordant-absent fallback")

    # ── no plan -> placeholder, empty ports, no crash ──
    node = new_node()
    out = node.compute({"root": tempfile.mkdtemp()})
    assert out["plan_json"] is None and out["plan_text"] is None
    node.on_evaluate_finished()
    node.cleanup()
    print("PASS empty path")


def test_plan_viewer_node():
    proc = subprocess.run(
        [sys.executable, os.path.abspath(__file__)],
        capture_output=True, text=True, timeout=180,
    )
    assert proc.returncode == 0, (
        f"plan viewer check failed (exit {proc.returncode}):\n"
        f"{proc.stdout}\n{proc.stderr}"
    )


if __name__ == "__main__":
    _run_checks()
    print("PASS test_plan_viewer_node")
