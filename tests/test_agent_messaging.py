# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

AgentMessage envelope — provenance, correlation threading, round-trip.

Qt-free, no model. Guards the "clean A2A" contract: a reply stays in the same
correlation thread, to_dict/from_dict round-trips, and a loose hand-authored
edge payload still parses.
"""
from __future__ import annotations

import os
import sys

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from weave.plugins.silk.functions.messaging import BROADCAST, AgentMessage


def test_defaults_open_a_correlation_thread():
    m = AgentMessage(content="do X")
    assert m.correlation_id == m.id, "a first message opens its own thread"
    assert m.recipient == BROADCAST and m.kind == "task"
    assert m.id and m.ts > 0


def test_reply_stays_in_thread_and_swaps_parties():
    req = AgentMessage(content="research Y", sender="orchestrator",
                       recipient="researcher", kind="task")
    rep = req.reply("found Y", sender="researcher")
    assert rep.correlation_id == req.correlation_id, "reply joins the request thread"
    assert rep.parent_id == req.id
    assert rep.sender == "researcher" and rep.recipient == "orchestrator"
    assert rep.kind == "result"


def test_reply_default_sender_is_the_original_recipient():
    req = AgentMessage(content="t", sender="a", recipient="b")
    rep = req.reply("done")  # no explicit sender
    assert rep.sender == "b" and rep.recipient == "a"


def test_round_trip_preserves_identity():
    m = AgentMessage(content="c", sender="a", recipient="b", kind="status",
                     artifacts={"k": 1})
    d = m.to_dict()
    back = AgentMessage.from_dict(d)
    assert back.id == m.id and back.correlation_id == m.correlation_id
    assert back.kind == "status" and back.artifacts == {"k": 1}
    assert back.sender == "a" and back.recipient == "b"
    assert abs(back.ts - m.ts) < 1e-6


def test_from_dict_tolerates_a_bare_payload():
    back = AgentMessage.from_dict({"content": "hi"})
    assert back.content == "hi"
    assert back.recipient == BROADCAST and back.kind == "task"
    assert back.correlation_id == back.id, "missing correlation → own id"


def test_context_header_names_sender_and_kind():
    m = AgentMessage(content="c", sender="orchestrator", kind="task")
    assert m.context_header() == "[Message from orchestrator - task]"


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
