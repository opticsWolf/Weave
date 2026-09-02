# -*- coding: utf-8 -*-
"""The canvas half of graph authoring (real Qt, subprocess) — D70, D72.

The policy tests run against a fake resolver; this one runs against a
real `Canvas`, because the claim that matters cannot be faked: every
edit the agent makes is **one undoable command on the canvas's own undo
stack**, so the human takes it back with the gesture they take back their
own work. An agent whose edits could not be undone would be a different
and much more dangerous tool.
"""
from __future__ import annotations

import os
import subprocess
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))


def _run_checks() -> None:
    os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")

    from PySide6.QtCore import Qt
    from PySide6.QtWidgets import QApplication

    app = QApplication.instance() or QApplication([])  # noqa: F841

    import weave.plugins.silk  # noqa: F401  (registers nodes)
    from weave.canvas.core import Canvas
    from weave.plugins.silk.functions.graph_author import (
        OP_CONNECT, OP_DESCRIBE, OP_LIST, OP_PLACE, OP_REMOVE, OP_SET_VALUE,
        OP_SETTINGS,
    )
    from weave.plugins.silk.functions.main_thread_call import (
        CallRequest, MainThreadCall,
    )
    from weave.plugins.silk.nodes.graph_canvas import CanvasAuthor
    from weave.registry import NODE_REGISTRY

    canvas = Canvas()
    agent = NODE_REGISTRY.instantiate("SilkAgentNode")
    canvas.add_node(agent, (0.0, 0.0))

    seam = MainThreadCall(timeout_s=5.0)
    author = CanvasAuthor(agent, seam)

    def perform(op, **args):
        """Run one op inline -- this test *is* the main thread."""
        return author._perform(CallRequest(call_id="t", op=op, args=args))

    def settle(timeout_s: float = 5.0):
        """Let the canvas finish grouping.

        `UndoManager.push` opens a macro and closes it a tick or two later,
        once the evaluation fence is clear and the macro has stopped
        growing -- that is how a cascade (a node plus the edges its
        placement rewires) becomes *one* entry. So an agent edit is one
        undo step only after the canvas has settled, and the honest test
        is to let it.
        """
        manager = canvas.undo_manager
        deadline = time.monotonic() + timeout_s
        while time.monotonic() < deadline:
            app.processEvents()
            if not manager._in_macro and not manager._deferred_pushes:
                return
            time.sleep(0.01)
        raise AssertionError("the canvas never closed its macro")

    def undo_depth():
        settle()
        return len(canvas.undo_manager._undo_stack)

    # ── the agent can see the graph it is in ──
    described = perform(OP_DESCRIBE)
    assert described["ok"], described
    assert described["value"]["agent_id"] == str(agent.unique_id)
    assert any(n["class_name"] == "SilkAgentNode"
               for n in described["value"]["nodes"])
    print("PASS the agent can read the canvas it is running on")

    listed = perform(OP_LIST, allowed=["SilkTaskNode"])
    assert listed["ok"] and listed["value"]["total"] == 1
    entry = listed["value"]["nodes"][0]
    assert entry["display_name"] and (entry["inputs"] or entry["outputs"]), (
        "the descriptions the model reads are the ones already written "
        "for the node UI (D69)"
    )
    print("PASS the whitelist renders with ports the model can use")

    # ── a placement is one undo step ──
    before = undo_depth()
    placed = perform(OP_PLACE, class_name="SilkTaskNode",
                     position=[120.0, 40.0], title="plan")
    assert placed["ok"], placed
    new_id = placed["value"]["id"]
    assert undo_depth() == before + 1, "one tool call, one undo step (D72)"
    assert any(str(getattr(item, "unique_id", "")) == new_id
               for item in canvas.items()), "the node is really on the canvas"
    print("PASS a placement is one undoable command")

    canvas.undo_manager.undo()
    settle()
    assert not any(str(getattr(item, "unique_id", "")) == new_id
                   for item in canvas.items()), (
        "the human undoes the agent's edit with the same gesture they "
        "undo their own -- the primary safety property of D72"
    )
    canvas.undo_manager.redo()
    settle()
    print("PASS the human can undo what the agent placed")

    # ── an illegal connection is refused with a reason, not a broken graph ──
    task_id = perform(OP_PLACE, class_name="SilkTaskNode",
                      position=[300.0, 40.0])["value"]["id"]
    bad = perform(OP_CONNECT, src_id=task_id, src_port="plan",
                  dst_id=str(agent.unique_id), dst_port="inbox")
    assert not bad["ok"] and "connect" in bad["error"], bad
    print("PASS the port type system refuses with a reason the model can act on")

    missing = perform(OP_CONNECT, src_id=task_id, src_port="nope",
                      dst_id=str(agent.unique_id), dst_port="inbox")
    assert not missing["ok"] and "it has:" in missing["error"], (
        "a wrong port name comes back with the names that exist"
    )
    print("PASS a bad port name is answered with the real ones")

    # ── removal takes the node and its edges in one step ──
    before = undo_depth()
    removed = perform(OP_REMOVE, id=task_id)
    assert removed["ok"], removed
    assert undo_depth() == before + 1
    assert not any(str(getattr(item, "unique_id", "")) == task_id
                   for item in canvas.items())
    canvas.undo_manager.undo()
    settle()
    assert any(str(getattr(item, "unique_id", "")) == task_id
               for item in canvas.items()), "and undo puts it back"
    print("PASS a removal is one undoable command too")

    # ── no canvas: refuse, never half-build ──
    orphan = NODE_REGISTRY.instantiate("SilkAgentNode")
    lonely = CanvasAuthor(orphan, MainThreadCall(timeout_s=1.0))
    answer = lonely._perform(CallRequest(call_id="t", op=OP_PLACE,
                                         args={"class_name": "SilkTaskNode"}))
    assert not answer["ok"] and "no canvas" in answer["error"], answer
    print("PASS a node with no scene refuses instead of guessing")

    # ── the seam delivers across threads and comes back with the result ──
    import threading

    seam2 = MainThreadCall(timeout_s=5.0)
    author2 = CanvasAuthor(agent, seam2)
    seam2.attach(lambda request: author2._serve(request))  # inline resolver
    results: list = []
    worker = threading.Thread(
        target=lambda: results.append(seam2.call(OP_DESCRIBE)))
    worker.start()
    worker.join(timeout=5.0)
    assert results and results[0].ok, "the worker got an answer back"
    print("PASS a worker thread reaches the canvas and gets a result")

    # ── the whitelist widget follows a hot load (D74) ──
    from weave.plugins.silk.widgets.node_whitelist import NodeWhitelistWidget

    picker = NodeWhitelistWidget()
    picker.set_value(["SilkTaskNode", "GoneNode"])
    assert picker.get_value() == ["GoneNode", "SilkTaskNode"]
    assert picker.missing() == ["GoneNode"], (
        "a ticked class the registry lost is reported here, not as a "
        "refusal the agent hits halfway through building something (D71)"
    )

    def tree_names():
        names = set()
        for i in range(picker._tree.topLevelItemCount()):
            parent = picker._tree.topLevelItem(i)
            for j in range(parent.childCount()):
                names.add(parent.child(j).data(
                    0, Qt.ItemDataRole.UserRole))
        return names

    assert "SilkTaskNode" in tree_names()

    class HotLoadedProbeNode(NODE_REGISTRY.get_node_class("SilkTaskNode")):
        node_category = "Probe"

    NODE_REGISTRY.register(HotLoadedProbeNode)
    settle_widget = time.monotonic() + 2.0
    while time.monotonic() < settle_widget:
        app.processEvents()
        if "HotLoadedProbeNode" in tree_names():
            break
        time.sleep(0.01)
    assert "HotLoadedProbeNode" in tree_names(), (
        "a suite loaded into the running session is placeable by the "
        "tools immediately; without this the user could not tick it "
        "without rebuilding the graph (D74)"
    )
    NODE_REGISTRY.unregister(HotLoadedProbeNode.__name__)
    print("PASS the whitelist picks up a class loaded into the session")

    # ── a placed node can be configured, and only within limits (q9) ──
    settings = perform(OP_SETTINGS, id=task_id)
    assert settings["ok"], settings
    rows = {row["name"]: row for row in settings["value"]["settings"]}
    assert rows, "a node with widgets reports them"
    settable = [name for name, row in rows.items() if row["settable"]]
    assert all(rows[name]["why_not"] for name, row in rows.items()
               if not row["settable"]), (
        "a refusal without a reason sends the model round the same loop"
    )
    print("PASS a node's settings are readable with values and reasons")

    text_port = "plan_name" if "plan_name" in settable else next(
        (name for name in settable
         if rows[name]["datatype"] in ("string", "str", "text")), "")
    assert text_port, "the task node has at least one text setting"

    before = undo_depth()
    written = perform(OP_SET_VALUE, id=task_id, port=text_port,
                      value="from the agent")
    assert written["ok"], written
    assert written["value"]["value"] == "from the agent"
    assert undo_depth() == before + 1, "one call, one undo step (D72)"

    canvas.undo_manager.undo()
    settle()
    back = perform(OP_SETTINGS, id=task_id)["value"]["settings"]
    assert next(r for r in back if r["name"] == text_port)["value"] != (
        "from the agent"), "the user undoes a setting like any other edit"
    canvas.undo_manager.redo()
    settle()
    print("PASS a setting is written through one undoable command")

    typed = perform(OP_SET_VALUE, id=task_id, port=text_port, value=17)
    assert typed["ok"], "a number is fine as text"

    if "plan_choice" in settable:
        # A combo box takes the items it has and nothing else. The tool
        # reports what the widget *holds* afterwards rather than what was
        # asked for: an agent that believes it set a value the user never
        # sees is the failure this avoids.
        picky = perform(OP_SET_VALUE, id=task_id, port="plan_choice",
                        value="no such plan")
        assert picky["ok"] and picky["value"]["value"] != "no such plan"
        assert picky["value"]["note"], (
            "and it says so, instead of letting the model believe it"
        )
        print("PASS a widget that adjusts a value says what it now holds")
    missing = perform(OP_SET_VALUE, id=task_id, port="not_a_port", value="x")
    assert not missing["ok"] and "Settable here" in missing["error"], missing
    print("PASS an unknown setting is refused with the list of real ones")

    internal = [name for name, row in rows.items()
                if row["role"] in ("INTERNAL", "DISPLAY")]
    for name in internal:
        refused = perform(OP_SET_VALUE, id=task_id, port=name, value="x")
        assert not refused["ok"], (
            "internal state is where the permission switches live, so it "
            "is readable and never writable"
        )
    print("PASS display and internal widgets are read-only")

    # ── the session ops ride the same resolver (§19, D70) ──
    import tempfile

    from weave.plugins.silk.functions.self_modify import (
        OP_LOAD_SUITE, OP_RELAUNCH, capability_for,
    )

    with tempfile.TemporaryDirectory() as tmp:
        suite = os.path.join(tmp, "silk_probe_suite")
        os.makedirs(suite)
        with open(os.path.join(suite, "__init__.py"), "w",
                  encoding="utf-8") as handle:
            handle.write("PROBE = 1" + chr(10))
        os.environ["WEAVE_USER_PLUGIN_DIR"] = tmp

        loaded = author._perform(CallRequest(
            call_id="t", op=OP_LOAD_SUITE,
            args={"name": "silk_probe_suite",
                  "capability": capability_for("silk_probe_suite")}))
        assert loaded["ok"], loaded
        assert loaded["value"]["ok"], loaded
        print("PASS a suite the agent wrote loads through the same seam")

        refused = author._perform(CallRequest(
            call_id="t", op=OP_LOAD_SUITE,
            args={"name": "silk", "capability": capability_for("silk_probe_suite")}))
        assert not refused["value"]["ok"], refused
        assert "capability" in refused["value"]["note"], (
            "the handle Silk issues names one user suite, so naming "
            "another suite refuses at the verb, not at good intentions"
        )
        print("PASS a scoped capability refuses a suite it does not name")

    queued = author._perform(CallRequest(call_id="t", op=OP_RELAUNCH,
                                         args={"reason": "new dependency"}))
    assert queued["ok"] and queued["value"]["state"] == "queued", queued
    print("PASS a relaunch is queued, and nothing restarts")

    agent.cleanup()
    orphan.cleanup()


def test_graph_canvas():
    proc = subprocess.run(
        [sys.executable, os.path.abspath(__file__)],
        capture_output=True, text=True, timeout=180,
    )
    assert proc.returncode == 0, (
        f"Graph canvas check failed (exit {proc.returncode}):\n"
        f"{proc.stdout}\n{proc.stderr}"
    )


if __name__ == "__main__":
    _run_checks()
    print("PASS test_graph_canvas")
