# -*- coding: utf-8 -*-
"""Sign-Off node: the human Approve/Reject gate for parked tasks.

Subprocess-isolated (real Qt node) like test_plan_viewer / test_silk_nodes_spawn.
Drives the node against a plan with an awaiting_signoff task and checks that a
decision reaches the store (human as actor), refreshes the pending list, emits the
updated plan, and pulses `signed`.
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
    from weave.plugins.silk.functions.task_store import SqliteTaskStore

    def new_plan(n_parked=1):
        root = tempfile.mkdtemp()
        s = SqliteTaskStore(root)
        s.start(goal="g", tasks=[{"title": "A"}, {"title": "B"}], actor="ag")
        for i in range(n_parked):
            s.request_signoff(task_id=f"t{i + 1}", summary=f"did t{i + 1}", actor="ag")
        return root

    def node():
        n = NODE_REGISTRY.instantiate("SilkSignOffNode")
        assert n is not None
        return n

    # ── compute loads pending; the list populates on evaluate-finished ──
    root = new_plan(n_parked=2)
    n = node()
    out = n.compute({"root": root})
    assert out["plan_json"]["revision"] >= 3
    n.on_evaluate_finished()
    assert n._list.count() == 2, "both parked tasks listed"
    n.cleanup()
    print("PASS compute + list")

    # ── Approve: task -> done (human actor), pulses signed, emits plan ──
    root = new_plan(n_parked=1)
    n = node()
    pulses, emits = [], {}
    n.pulse = lambda port, **kw: pulses.append(port)
    n.emit_stream = lambda port, val, **kw: emits.__setitem__(port, val)
    n.compute({"root": root})
    n.on_evaluate_finished()
    n._by.setText("frank")
    n._list.setCurrentRow(0)
    n._decide(True)
    t1 = next(t for t in SqliteTaskStore(root).load().tasks if t.id == "t1")
    assert t1.status == "done" and t1.done_by == "frank", t1
    assert pulses == ["signed"]
    assert emits["plan_json"]["tasks"][0]["done_by"] == "frank"
    assert n._list.count() == 0, "no longer pending after approval"
    n.cleanup()
    print("PASS approve")

    # ── Reject: task -> in_progress + note, still pulses signed ──
    root = new_plan(n_parked=1)
    n = node()
    pulses = []
    n.pulse = lambda port, **kw: pulses.append(port)
    n.compute({"root": root})
    n.on_evaluate_finished()
    n._by.setText("frank")
    n._note.setText("needs tests")
    n._list.setCurrentRow(0)
    n._decide(False)
    t1 = next(t for t in SqliteTaskStore(root).load().tasks if t.id == "t1")
    assert t1.status == "in_progress" and t1.signoff_note == "needs tests", t1
    assert pulses == ["signed"]
    n.cleanup()
    print("PASS reject")

    # ── event stream refreshes the pending list live ──
    root = new_plan(n_parked=1)
    n = node()
    n._root = root
    n.on_upstream_stream("event", {"event": "plan_summary"})
    assert n._list.count() == 1
    n.cleanup()
    print("PASS event refresh")

    # ── sign-off config dialog renders the per-type policy as dropdowns ──
    from PySide6.QtWidgets import QComboBox
    from weave.plugins.silk.widgets.config_dialog import PydanticConfigDialog
    from weave.plugins.silk.functions.hook_catalog import SignoffConfig
    dlg = PydanticConfigDialog(SignoffConfig,
                               values={"preset": "custom", "goal": "human"})
    assert isinstance(dlg._editors["preset"], QComboBox)
    assert isinstance(dlg._editors["goal"], QComboBox)
    assert dlg._editors["goal"].currentText() == "human"
    read = {k: PydanticConfigDialog._read_editor(e) for k, e in dlg._editors.items()}
    assert read["preset"] == "custom" and read["goal"] == "human"
    print("PASS signoff config dialog")


def test_signoff_node():
    proc = subprocess.run(
        [sys.executable, os.path.abspath(__file__)],
        capture_output=True, text=True, timeout=180,
    )
    assert proc.returncode == 0, (
        f"sign-off node check failed (exit {proc.returncode}):\n"
        f"{proc.stdout}\n{proc.stderr}"
    )


if __name__ == "__main__":
    _run_checks()
    print("PASS test_signoff_node")
