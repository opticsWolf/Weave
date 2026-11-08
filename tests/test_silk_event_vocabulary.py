# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

One typed event vocabulary on one port (spec D2/D3, Phase 1 item 2).

Three vocabularies used to exist -- typed dataclasses from the loop,
untyped hook dicts on ``tool_events``, plan snapshots on ``plan_events``.
These tests pin the single one that replaced them: every event has a type,
every type has a class, the wire format is content-light except where
content *is* the point, and the envelope always says which run and which
agent a line came from.
"""

from __future__ import annotations

import os
import sys

import pytest

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from weave.plugins.silk.functions.stream_events import (
    EVENT_TYPES,
    TYPE_FIELD,
    EventChatTurn,
    EventCompaction,
    EventDecisionRequest,
    EventDecisionResponse,
    EventDelta,
    EventPlan,
    EventStart,
    EventToolCall,
    EventToolResult,
    EventType,
    EventWorker,
    UnknownEvent,
    event_type,
    to_wire,
    wire_kind,
)


# ── the vocabulary is closed ──────────────────────────────────────────────


def test_every_event_type_has_exactly_one_class():
    members = [EVENT_TYPES[cls] for cls in EVENT_TYPES]
    assert len(members) == len(set(members)), "two classes claim one type"
    assert set(members) == set(EventType), (
        "an EventType with no class cannot be emitted; a class with no type "
        "cannot be put on the wire"
    )


def test_an_unnamed_object_cannot_be_emitted():
    class Rogue:
        pass

    with pytest.raises(UnknownEvent):
        to_wire(Rogue())


def test_event_type_reads_the_member():
    assert event_type(EventPlan()) is EventType.PLAN


# ── the wire format ───────────────────────────────────────────────────────


def test_wire_carries_the_type_and_a_float_timestamp():
    wire = to_wire(EventStart(settings={"temperature": 0.7}))
    assert wire[TYPE_FIELD] == EventType.RUN_START.value
    assert isinstance(wire["ts"], float) and wire["ts"] > 0
    assert wire["settings"] == {"temperature": 0.7}
    assert "timestamp" not in wire, "datetime does not travel the graph"


def test_wire_kind_of_a_non_event():
    assert wire_kind({"type": "plan.summary"}) == "plan.summary"
    assert wire_kind({}) == ""
    assert wire_kind("not a dict") == ""


def test_the_envelope_wins_over_the_event():
    """A run cannot be misattributed by an event that carries the field."""
    wire = to_wire(EventWorker(worker="researcher"), run_id="r1", seq=7,
                   agent="Coordinator", worker="researcher")
    assert wire["run_id"] == "r1" and wire["seq"] == 7
    assert wire["agent"] == "Coordinator"


def test_the_system_prompt_is_on_the_event_and_not_on_the_wire():
    """§22 q3: populated, then held back at the port.

    G10 asked whether the field should be filled or deleted. Both, in
    different places: an in-process consumer that wants to know what the
    model was told can read it off the typed event, and the ``events``
    port -- which reaches logs, files and other people's nodes -- gets a
    length, the same treatment a tool result gets.
    """
    prompt = "You are a careful assistant. The passphrase is hunter2."
    event = EventStart(system_prompt=prompt)
    assert event.system_prompt == prompt

    wire = to_wire(event)
    assert "system_prompt" not in wire, (
        "the observability rule does not make an exception for the one "
        "message the graph author wrote"
    )
    assert wire["system_prompt_chars"] == len(prompt)


def test_no_system_prompt_is_a_length_of_zero_not_a_missing_key():
    wire = to_wire(EventStart())
    assert wire["system_prompt_chars"] == 0, (
        "a consumer reading this field should not have to ask whether "
        "the run had instructions or the field was forgotten"
    )


def test_a_tool_result_reports_size_not_content():
    wire = to_wire(EventToolResult(tool_name="read_file", result="x" * 120))
    assert wire["chars"] == 120
    assert "result" not in wire, "the observability rule: how much, not what"
    assert wire["tool_name"] == "read_file"


def test_a_delta_reports_size_not_text():
    wire = to_wire(EventDelta(delta="hello", cumulative_text="hello world"))
    assert wire["chars"] == 5
    assert "cumulative_text" not in wire


def test_a_tool_call_keeps_its_arguments():
    """Arguments are what a call *is*; a monitor showing none shows nothing."""
    wire = to_wire(EventToolCall(tool_name="read_file",
                                 tool_args={"path": "a.txt"}))
    assert wire["tool_args"] == {"path": "a.txt"}


@pytest.mark.parametrize("event, field", [
    (EventPlan(revision=2, plan={"goal": {"text": "g"}}), "plan"),
    (EventChatTurn(user="hi", ai="hello"), "ai"),
])
def test_the_two_content_carrying_events_keep_their_content(event, field):
    """A plan snapshot and a chat turn are content by definition."""
    assert to_wire(event)[field]


def test_decision_events_pair_by_id_and_carry_a_kind():
    request = EventDecisionRequest(decision_id="d1", kind="approval",
                                   tool_name="write_file", prompt="ok?")
    response = EventDecisionResponse(decision_id="d1", kind="approval",
                                     approved=True, actor="user")
    assert to_wire(request)["decision_id"] == to_wire(response)["decision_id"]
    # One pair for every question, distinguished by kind, not one pair per
    # question type (spec D48).
    assert to_wire(request)["kind"] == "approval"
    assert to_wire(EventDecisionRequest(kind="acknowledge"))["kind"] == "acknowledge"


def test_compaction_reports_its_cost():
    wire = to_wire(EventCompaction(turns_dropped=6, tokens_before=9000,
                                   tokens_after=2400, summary_ref="sum-1"))
    assert wire["tokens_before"] == 9000 and wire["tokens_after"] == 2400
    assert wire["turns_dropped"] == 6


# ── the port ──────────────────────────────────────────────────────────────


def test_the_agent_node_has_one_events_port_and_none_of_the_old_three():
    """D3 is a hard break: the old ports are gone, not deprecated."""
    os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
    from PySide6.QtWidgets import QApplication

    QApplication.instance() or QApplication([])
    import weave.plugins.silk  # noqa: F401  (registers the nodes)
    from weave.registry import NODE_REGISTRY

    node = NODE_REGISTRY.instantiate("SilkAgentNode")
    assert node is not None
    try:
        outputs = {port.name for port in node.outputs}
        assert "events" in outputs
        assert not ({"tool_events", "plan_events", "chat_turn"} & outputs)
    finally:
        node.cleanup()
