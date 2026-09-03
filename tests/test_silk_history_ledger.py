# -*- coding: utf-8 -*-
"""Turns and runs as memory, and the ``recall`` tool over them (§17, D66).

Two claims are under test. The first is that compaction stops being
destructive: a compacted round is superseded, not deleted, so *what did
the model actually see at round 7* stays answerable after the context was
squeezed -- which is the thing history-on-the-node could never do (D24/D25,
I11). The second is that ``recall`` reaches past the run it is called in;
memory that only spans the current prompt is called scrollback.
"""
from __future__ import annotations

import pytest

from weave.plugins.silk.functions import ledger as ledger_mod
from weave.plugins.silk.functions.ledger import (
    BACKEND_ENV, BACKEND_LEDGER, DISTRIBUTION, HistoryLedger,
    KIND_RUN, LedgerRegistry, TaskLedger, _related, _run_cid,
    history_path, ledger_path, open_history, open_task_store,
    requested_backend,
)

pytestmark = pytest.mark.skipif(
    not ledger_mod.available(),
    reason=f"the {DISTRIBUTION} extra is not installed",
)


@pytest.fixture
def registry():
    reg = LedgerRegistry()
    yield reg
    reg.close_all()


@pytest.fixture
def history(registry, tmp_path):
    return HistoryLedger(tmp_path, registry=registry)


@pytest.fixture
def conversation(history):
    history.start_run("r1", agent="researcher", session="s1",
                      goal="ship the parser")
    history.record_turn("r1", index=0, role="user",
                        text="how should the lexer handle nested quotes?")
    history.record_turn("r1", index=1, role="assistant",
                        text="the lexer keeps a quote stack",
                        tools=["read_file"], files=["src/lex.py"])
    history.record_turn("r1", index=2, role="assistant",
                        text="the parser consumes those tokens",
                        tools=["read_file", "write_file"],
                        files=["src/parse.py"])
    return history


# ── a run is a graph, not a log line ─────────────────────────────────────


def test_a_run_remembers_its_turns_in_order(conversation):
    turns = conversation.turns("r1")
    assert [(t["index"], t["role"]) for t in turns] == [
        (0, "user"), (1, "assistant"), (2, "assistant")]
    assert conversation.run("r1")["turns"] == 3


def test_what_a_run_touched_is_a_traversal(conversation):
    assert conversation.touched("r1") == ["src/lex.py", "src/parse.py"]
    assert conversation.used("r1") == ["read_file", "write_file"]


def test_a_tool_used_twice_is_still_one_fact(conversation):
    """Re-asserting an open edge is refused, and rightly (Doctrine III)."""
    conversation.record_turn("r1", index=3, role="assistant", text="again",
                             tools=["read_file"], files=["src/lex.py"])
    assert conversation.used("r1") == ["read_file", "write_file"], (
        "using a tool a second time is the same edge, not a second one"
    )


def test_the_run_and_its_agent_are_linked(conversation, registry, tmp_path):
    db = conversation._db()
    from weave.plugins.silk.functions.ledger import EDGE_BY_AGENT, _agent_id

    agents = _related(db, _run_cid("r1"), EDGE_BY_AGENT)
    assert [node.id for node in agents] == [_agent_id("researcher")], (
        "D60's identity plumbing and the ledger's keys are the same thing"
    )


def test_a_turn_without_a_start_run_still_lands(history):
    """A crash before start_run must not lose the turn that followed."""
    history.record_turn("orphan", index=0, role="user", text="hello")
    assert [t["index"] for t in history.turns("orphan")] == [0]
    assert history.run("orphan")["kind"] == KIND_RUN


def test_a_finished_run_supersedes_its_status(conversation):
    conversation.finish_run("r1", status="finished", summary="shipped")
    run = conversation.run("r1")
    assert (run["status"], run["summary"]) == ("finished", "shipped")
    assert run["started_at"], "and the start is still there to read"


# ── compaction: supersession, not deletion (D24/D25, I11) ────────────────


def test_compaction_hides_rounds_without_destroying_them(conversation):
    conversation.compacted("r1", dropped=[0, 1], kept=1,
                           rationale="context pressure")

    assert [t["index"] for t in conversation.turns(
        "r1", include_superseded=False)] == [2], (
        "what the model sees now is the un-compacted tail"
    )
    assert [t["index"] for t in conversation.turns("r1")] == [0, 1, 2], (
        "but the dropped rounds stay addressable -- which is the whole "
        "reason history moved off the node (§17)"
    )
    dropped = conversation.turns("r1")[0]
    assert "nested quotes" in dropped["text"], (
        "and readable, not just countable"
    )


def test_the_compaction_itself_is_on_the_record(conversation):
    conversation.compacted("r1", dropped=[0], kept=2, rationale="too long")
    events = conversation.compactions("r1")
    assert len(events) == 1
    assert (events[0]["dropped"], events[0]["rationale"]) == ([0], "too long")


def test_two_compactions_are_two_events(conversation):
    conversation.compacted("r1", dropped=[0], kept=2, rationale="first")
    conversation.compacted("r1", dropped=[1], kept=1, rationale="second")
    assert [e["rationale"] for e in conversation.compactions("r1")] == [
        "first", "second"], "the second does not overwrite the first"
    assert [t["index"] for t in conversation.turns(
        "r1", include_superseded=False)] == [2]


# ── recall ───────────────────────────────────────────────────────────────


def test_recall_finds_a_turn_by_its_words(conversation):
    hits = conversation.recall("lexer")
    assert hits and hits[0]["run_id"] == "r1"
    assert "lexer" in hits[0]["text"], "the hit carries the text, not just an id"
    assert {h["index"] for h in hits} == {0, 1}, (
        "both turns that said 'lexer' come back; ranking decides the "
        "order, recall decides the set"
    )


def test_recall_reaches_across_runs(conversation):
    """Memory that stops at the current run is scrollback, not memory."""
    conversation.start_run("r2", agent="builder", goal="write the emitter")
    conversation.record_turn("r2", index=0, role="assistant",
                             text="the emitter walks the parser's tree")
    runs = {hit["run_id"] for hit in conversation.recall("emitter", top_k=10)}
    assert runs == {"r2"}
    assert {h["run_id"] for h in conversation.recall("parser", top_k=10)} == {
        "r1", "r2"}, "one query, both runs"


def test_recall_finds_a_compacted_turn(conversation):
    conversation.compacted("r1", dropped=[0, 1], kept=1, rationale="pressure")
    assert conversation.recall("nested quotes"), (
        "the point of the ledger: the agent can look up what it was made "
        "to forget"
    )


def test_recall_can_search_runs_instead_of_turns(conversation):
    hits = conversation.recall("ship the parser", kinds=(KIND_RUN,))
    assert [h["id"] for h in hits] == [_run_cid("r1")]


def test_an_empty_query_searches_nothing(conversation):
    assert conversation.recall("   ") == []


def test_recall_respects_top_k(conversation):
    assert len(conversation.recall("the", top_k=1)) <= 1


# ── placement and the seam ───────────────────────────────────────────────


def test_history_and_tasks_are_separate_files(tmp_path):
    assert history_path(tmp_path) != ledger_path(tmp_path), (
        "one Write Actor each: a chatty turn writer must not queue behind "
        "a plan read (and a graph may keep its plan while dropping memory)"
    )
    assert history_path(tmp_path).parent == tmp_path


def test_the_backend_is_chosen_by_the_environment(monkeypatch, tmp_path):
    monkeypatch.delenv(BACKEND_ENV, raising=False)
    assert requested_backend() == "sqlite", (
        "plan discovery is still file-shaped (T4, D58), so the flip is a "
        "separate change; the ledger is opt-in until then"
    )
    assert type(open_task_store(tmp_path)).__name__ == "SqliteTaskStore"

    monkeypatch.setenv(BACKEND_ENV, BACKEND_LEDGER)
    assert isinstance(open_task_store(tmp_path), TaskLedger)


def test_a_missing_extra_falls_back_loudly(monkeypatch, tmp_path, caplog):
    monkeypatch.setattr(ledger_mod, "_macrame", None)
    monkeypatch.setattr(ledger_mod, "_IMPORT_ERROR", None)
    monkeypatch.setenv(BACKEND_ENV, BACKEND_LEDGER)

    with caplog.at_level("WARNING"):
        store = open_task_store(tmp_path)
    assert type(store).__name__ == "SqliteTaskStore"
    assert any(DISTRIBUTION in record.getMessage() for record in caplog.records), (
        "D66: the graph degrades to today's behaviour loudly -- one line, "
        "never silently"
    )
    assert open_history(tmp_path) is None, (
        "and history has nothing to degrade to, so it says no rather than "
        "answering 'nothing happened'"
    )


def test_the_tools_never_import_macrame():
    """D66's seam: only functions/ledger.py knows the library exists."""
    from pathlib import Path

    from weave.plugins.silk.functions.tools import recall_tool

    source = Path(recall_tool.__file__).read_text(encoding="utf-8")
    assert "import macrame" not in source
    assert "functions.ledger import" in source


# ── where memory lives (§22 q7) ──────────────────────────────────────────


class _Sandbox:
    """The two attributes recall reads off a FileToolSandbox."""

    def __init__(self, root, allowed):
        self.root_dir = root
        self.allowed_paths = list(allowed)


def _box():
    from weave.plugins.silk.functions.tool_box import ToolBox

    return ToolBox(None, {"agent_id": "ag"})


def _remember(root, registry, run, text):
    ledger = HistoryLedger(root, registry=registry)
    ledger.start_run(run, agent="a", session="s", goal=text)
    ledger.record_turn(run, index=0, role="assistant", text=text)
    return ledger


def _call_recall(box, **kw):
    import asyncio
    import json
    from types import SimpleNamespace

    call = SimpleNamespace(id="c1", function=SimpleNamespace(
        name="recall", arguments=json.dumps(kw)))
    out = asyncio.run(box.execute_tool_calls_async([call]))
    return json.loads(out[0]["content"])


def test_memory_reaches_every_root_the_box_was_given(registry, tmp_path):
    """§22 q7: no per-user store -- memory follows the sandbox roots.

    Crossing projects is a wire the graph author drew (a second folder on
    the ToolBox), never a default, and every hit says which root it came
    from so one project's turn can never be read as another's.
    """
    from weave.plugins.silk.functions.tools.recall_tool import attach_recall_tool

    here, there = tmp_path / "here", tmp_path / "there"
    here.mkdir()
    there.mkdir()
    _remember(here, registry, "r1", "the lexer keeps a quote stack")
    _remember(there, registry, "r2", "the lexer was rewritten in rust")

    box = _box()
    attach_recall_tool(box, _Sandbox(here, [here, there]))
    body = _call_recall(box, query="lexer", top_k=10)

    assert body["ok"]
    roots = {hit["root"] for hit in body["hits"]}
    assert len(body["hits"]) == 2 and len(roots) == 2, (
        "both roots remembered something about the lexer"
    )
    assert all(hit["root"] for hit in body["hits"]), (
        "a hit with no provenance is one project's memory wearing "
        "another's name"
    )


def test_a_root_that_was_not_given_is_not_remembered(registry, tmp_path):
    from weave.plugins.silk.functions.tools.recall_tool import attach_recall_tool

    here, elsewhere = tmp_path / "here", tmp_path / "elsewhere"
    here.mkdir()
    elsewhere.mkdir()
    _remember(here, registry, "r1", "the lexer keeps a quote stack")
    _remember(elsewhere, registry, "r2", "the lexer belongs to another client")

    box = _box()
    attach_recall_tool(box, _Sandbox(here, [here]))
    body = _call_recall(box, query="lexer", top_k=10)

    assert [hit["run_id"] for hit in body["hits"]] == ["r1"], (
        "file access is the ceiling for memory too (I6): a root this box "
        "cannot read is a root it cannot remember"
    )


def test_a_root_with_no_memory_is_not_given_one(tmp_path):
    """Opening a ledger creates a file; a folder nobody asked to remember
    anything about should stay as it was found."""
    from weave.plugins.silk.functions.tools.recall_tool import memory_roots

    here, fresh = tmp_path / "here", tmp_path / "fresh"
    here.mkdir()
    fresh.mkdir()

    assert memory_roots(_Sandbox(here, [here, fresh]), here) == []
    assert not history_path(fresh).exists()


def test_the_working_root_is_not_read_twice(registry, tmp_path):
    from weave.plugins.silk.functions.tools.recall_tool import memory_roots

    here = tmp_path / "here"
    here.mkdir()
    _remember(here, registry, "r1", "the lexer keeps a quote stack")

    sandbox = _Sandbox(here, [here, here / "..", here])
    assert [str(root) for root in memory_roots(sandbox, here)] == []


def test_one_unreadable_root_does_not_lose_the_rest(registry, tmp_path):
    """Another project's memory is a bonus, never a dependency."""
    from weave.plugins.silk.functions.tools import recall_tool

    here, there = tmp_path / "here", tmp_path / "there"
    here.mkdir()
    there.mkdir()
    _remember(here, registry, "r1", "the lexer keeps a quote stack")
    _remember(there, registry, "r2", "the lexer was rewritten in rust")

    class _Broken:
        root = there

        def recall(self, *_a, **_kw):
            raise RuntimeError("that disk is gone")

    box = _box()
    recall_tool.attach_recall_tool(box, _Sandbox(here, [here]))
    box._history_ledgers_read = (_Broken(),)

    body = _call_recall(box, query="lexer", top_k=10)
    assert body["ok"] and [hit["run_id"] for hit in body["hits"]] == ["r1"]
