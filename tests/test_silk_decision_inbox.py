# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

The Decision Inbox dock and the blocked-agent canvas state (real Qt).

Subprocess-isolated like the other node tests. What is checked here is the
part D59 actually promises: the dock lists every waiting agent, clicking
an answer in the dock *is* clicking it in the node (same method, same
seam), and closing the dock strands nothing — the node's own surface was
never taken away.
"""
from __future__ import annotations

import os
import subprocess
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))


def _run_checks() -> None:
    os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")

    from lace import DockManager
    from PySide6.QtWidgets import QApplication, QMainWindow, QPushButton

    app = QApplication.instance() or QApplication([])  # noqa: F841

    import weave.plugins.silk  # noqa: F401  (registers nodes)
    from weave.registry import NODE_REGISTRY
    from weave.plugins.silk.functions.decision_registry import DecisionRegistry
    from weave.plugins.silk.functions.decision_seam import DecisionSeam
    from weave.plugins.silk.functions.grants import SCOPE_ONCE, SCOPE_RUN
    from weave.plugins.silk.widgets.decision_inbox import (
        ANSWERS, EMPTY_TEXT, DecisionInboxDock,
    )

    def node(class_name):
        made = NODE_REGISTRY.instantiate(class_name)
        assert made is not None, f"{class_name} is not registered"
        return made

    registry = DecisionRegistry()
    window = QMainWindow()
    docks = DockManager(window)
    window.setCentralWidget(docks.root_container())
    window.dock_manager = docks
    dock = DecisionInboxDock.attach(window, registry=registry)

    # ── the dock is in the host's docking system, not beside it ──
    assert docks.find_dock_widget("SilkDecisionInbox") is dock, (
        "Lace looks a dock up by objectName, and so does a restored "
        "layout: a dock the manager cannot name is one the next start "
        "cannot put back"
    )
    assert dock.dock_area_widget() is not None, "placed, not orphaned"
    print("PASS the dock is placed in the host's dock manager")

    # ── it cannot be closed, but it can go to a sidebar ──
    from lace import DockWidgetArea, DockWidgetFeature
    assert not dock.features() & DockWidgetFeature.closable, (
        "an inbox that can be closed is one a waiting agent hides behind"
    )
    assert dock.features() & DockWidgetFeature.pinnable
    side_window = QMainWindow()
    side_docks = DockManager(side_window)
    side_window.setCentralWidget(side_docks.root_container())
    pinned = DecisionInboxDock.attach(side_window, manager=side_docks,
                                      area=DockWidgetArea.right, pinned=True,
                                      registry=DecisionRegistry())
    assert pinned.is_in_sidebar(), "pinned=True puts it in the sidebar"
    pinned.detach()
    print("PASS the dock is not closable and pins to a sidebar")

    # ── and a host with no manager is told, not humoured ──
    try:
        DecisionInboxDock.attach(QMainWindow(), registry=registry)
    except RuntimeError as exc:
        assert "dock manager" in str(exc)
    else:
        raise AssertionError(
            "a Lace dock with nowhere to go is invisible, not placed; "
            "attach must refuse rather than hand back a dock nobody sees"
        )
    print("PASS attaching without a dock manager refuses loudly")

    # ── an empty inbox says so ──
    assert dock._empty.text() == EMPTY_TEXT and dock._rows == []
    print("PASS an empty inbox says nobody is waiting")

    # ── two waiting agents, two rows ──
    agent_a = node("SilkAgentNode")
    agent_b = node("SilkAgentNode")
    agent_a.title = "researcher"
    agent_b.title = "builder"

    for who, decision_id in ((agent_a, "d1"), (agent_b, "d2")):
        registry.register(
            {"decision_id": decision_id, "run_id": f"run-{decision_id}",
             "kind": "approval", "prompt": f"{who.title}: run pytest?",
             "tool_name": "run_command"},
            node=who, agent=who.title,
        )
    dock.refresh()
    assert len(dock._rows) == 2, "one row per blocked agent"
    assert "2 agent(s)" in dock._empty.text()
    print("PASS the inbox lists every waiting agent")

    # ── answering in the dock answers through the node's own seam ──
    answered: list[tuple] = []

    class _Seam:
        def approve(self, decision_id, **kw):
            answered.append(("approve", decision_id, kw.get("remember")))
            return True

        def deny(self, decision_id, **kw):
            answered.append(("deny", decision_id, kw.get("reason")))
            return True

        def cancel(self, reason):
            answered.append(("cancel", reason, None))

    agent_a._seam = _Seam()
    agent_a._pending_decision = {"decision_id": "d1", "kind": "approval"}

    entry = next(e for e in registry.entries() if e.decision_id == "d1")
    assert dock.answer(entry, True, SCOPE_RUN)
    assert answered == [("approve", "d1", SCOPE_RUN)], (
        "the dock must resolve through the asking node's seam, not a "
        "channel of its own (D51, D59)"
    )
    assert hasattr(DecisionSeam, "approve"), (
        "and the seam is still where answering lives"
    )
    print("PASS answering in the dock answers through the node")

    # The dock offers exactly the node's four answers, deny first.
    assert [label for label, _, _ in ANSWERS][0] == "Deny"
    assert [(a, r) for _, a, r in ANSWERS][0] == (False, SCOPE_ONCE)
    print("PASS the dock offers the node's answers, safe one first")

    # ── the classifier's advice is shown, and a reason travels ──
    from PySide6.QtWidgets import QLabel, QLineEdit
    registry.register(
        {"decision_id": "d5", "run_id": "run-d5", "prompt": "delete x?",
         "detail": {"priority": 0.8, "suggestion": "deny", "why": "irreversible"}},
        node=agent_b, agent="builder",
    )
    dock.refresh()
    texts = [label.text() for row in dock._rows for label in row.findChildren(QLabel)]
    assert any("Classifier suggests: deny" in t for t in texts), texts
    agent_b._seam = _Seam()
    agent_b._pending_decision = {"decision_id": "d5", "kind": "approval"}
    row = dock._rows[[e.decision_id for e in registry.entries()].index("d5")]
    row.findChild(QLineEdit).setText("fixtures are generated")
    next(b for b in row.findChildren(QPushButton) if b.text() == "Deny").click()
    assert answered[-1] == ("deny", "d5", "fixtures are generated"), answered
    agent_b._seam = None
    print("PASS the advice is shown and the reason reaches the seam")

    # ── a node that is gone leaves no live button ──
    class _Gone:
        """Something weakly referenceable that the test can drop."""

        def _answer_decision(self, approved, remember, reason=None):  # pragma: no cover
            raise AssertionError("a deleted node must never be called")

    doomed = _Gone()
    stale = registry.register(
        {"decision_id": "d3", "run_id": "run-x", "prompt": "gone?"},
        node=doomed, agent="builder",
    )
    del doomed
    import gc

    gc.collect()
    assert not dock.answer(stale, True, SCOPE_ONCE), (
        "a deleted node cannot be answered; the row goes rather than "
        "pretending it resolved something"
    )
    assert registry.get("d3") is None
    print("PASS a dead row is cleared, not clicked")

    # ── closing the dock strands nothing ──
    # Lace closes through ``toggle_view`` -> ``closed`` and delivers no
    # QCloseEvent, so this is the path the tab's close button takes.
    dock.toggle_view(False)
    assert dock._unsubscribe is None, "closing unsubscribed"
    agent_a._pending_decision = {"decision_id": "d1", "kind": "approval"}
    agent_a._answer_decision(False, SCOPE_ONCE)
    assert answered[-1][0] == "deny", (
        "the node's own surface is untouched by the dock closing"
    )
    app.processEvents()          # drain anything queued before the close
    settled = len(dock._rows)
    registry.register({"decision_id": "d4", "run_id": "r"}, node=agent_a)
    app.processEvents()
    assert len(dock._rows) == settled, "a closed dock stopped listening"
    print("PASS closing the dock takes away a shortcut, not the answer")

    # ── the canvas shows who is waiting ──
    agent_a._enter_waiting_state(True)
    assert agent_a.get_pulse_waveform() == "heartbeat", (
        "the canvas is the 'who needs me' dashboard (D59)"
    )
    agent_a._enter_waiting_state(False)
    assert agent_a.get_pulse_waveform() != "heartbeat", (
        "and it goes back to the theme's waveform afterwards"
    )
    agent_a._seam = None
    agent_a.cleanup()
    agent_b.cleanup()
    print("PASS a blocked node pulses differently on the canvas")


def test_decision_inbox():
    proc = subprocess.run(
        [sys.executable, os.path.abspath(__file__)],
        capture_output=True, text=True, timeout=180,
    )
    assert proc.returncode == 0, (
        f"Decision inbox check failed (exit {proc.returncode}):\n"
        f"{proc.stdout}\n{proc.stderr}"
    )


if __name__ == "__main__":
    _run_checks()
    print("PASS test_decision_inbox")
