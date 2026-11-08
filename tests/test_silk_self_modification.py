# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

The agent extends Weave -- and the floor under that (§19, D75-D81).

The one sentence this whole file is about: **`import` is an execution
boundary the sandbox does not cross.** Everything asserted here follows
from it -- the agent writes only into its own root, a load always asks,
the request carries the code rather than a name, the linter's verdict is
a hard stop, and a relaunch is a request rather than an action.

The canvas half runs behind the D70 seam, so a fake resolver stands in
for the main thread; what it does with a `SuiteReport` is Weave's, and
Weave has its own tests for it.
"""
from __future__ import annotations

import asyncio
import json
from types import SimpleNamespace

import pytest

from weave.plugins.silk.functions.decision_seam import Decision, DecisionSeam
from weave.plugins.silk.functions.graph_author import (
    CanvasBinding, RunScope, bind_canvas,
)
from weave.plugins.silk.functions.load_floor import attach_load_floor
from weave.plugins.silk.functions.main_thread_call import MainThreadCall
from weave.plugins.silk.functions.self_modify import (
    ALWAYS_APPROVE, BLOCKING_CODES, OP_LIST_SUITES, OP_LOAD_SUITE,
    OP_RELAUNCH,
    OP_RELOAD_SUITE, ChangeSet, LintOutcome, annotate, capability_for,
    check_suite, clear_quarantine, lint_suite, load_request_detail,
    read_quarantine, record_quarantine,
)
from weave.plugins.silk.functions.tool_box import ToolBox
from weave.plugins.silk.functions.tools.suite_tools import (
    attach_suite_tools, suite_tool_names,
)


# ── a suite tree and a resolver, both fake ───────────────────────────────

@pytest.fixture
def plugin_root(tmp_path, monkeypatch):
    """A user plugin dir with one suite in it, and nothing else."""
    root = tmp_path / "plugins"
    (root / "my_nodes").mkdir(parents=True)
    (root / "my_nodes" / "__init__.py").write_text("", encoding="utf-8")
    (root / "my_nodes" / "nodes.py").write_text(
        "VALUE = 1\n", encoding="utf-8")
    monkeypatch.setenv("WEAVE_USER_PLUGIN_DIR", str(root))
    return root


@pytest.fixture(autouse=True)
def isolated_pins(tmp_path, monkeypatch):
    """Keep approvals out of the developer's real ~/.weave/silk.

    A successful load pins the bytes a human approved (§22 q10), and a
    test suite that writes into the user's home is a test suite that
    changes what their next start loads.
    """
    monkeypatch.setattr("weave.plugins.silk.functions.suite_pins.GRANT_DIR",
                        tmp_path / "silk-home")
    return tmp_path / "silk-home"


class FakeMainThread:
    """The session ops, without a session. Records what reached it."""

    def __init__(self, ok: bool = True) -> None:
        self.ok = ok
        self.calls: list = []

    def deliver(self, request) -> None:
        self.seam.serve(request, self.perform)

    def perform(self, request) -> dict:
        self.calls.append((request.op, dict(request.args)))
        if request.op == OP_RELAUNCH:
            return {"ok": True, "value": {"state": "queued",
                                          "reason": request.args["reason"]}}
        return {"ok": True, "value": {
            "ok": self.ok, "committed": self.ok,
            "name": request.args.get("name", ""),
            "classes": ["MyNode"] if self.ok else [],
            "note": "" if self.ok else "import failed",
            "tracebacks": {} if self.ok else {"my_nodes": "boom"},
        }}


class Answers:
    """A decision seam that answers without a human."""

    def __init__(self, approved: bool = True) -> None:
        self.approved = approved
        self.seen: list = []

    def await_decision(self, request):
        self.seen.append(request)
        return Decision(decision_id=request.decision_id,
                        approved=self.approved,
                        reason="" if self.approved else "not this time")


def make_box(main_thread=None, answers=None, *, validate=False):
    box = ToolBox()
    attach_suite_tools(box, sandbox=None, validate=validate)
    if main_thread is not None:
        seam = MainThreadCall(main_thread.deliver, timeout_s=5.0)
        main_thread.seam = seam
        bind_canvas(box, CanvasBinding(seam=seam, scope=RunScope(),
                                       agent_uid="agent"))
    if answers is not None:
        box._decision_seam = answers
    return box


def call(box, tool, **args):
    request = SimpleNamespace(
        id="c1",
        function=SimpleNamespace(name=tool, arguments=json.dumps(args)),
    )
    out = asyncio.run(box.execute_tool_calls_async([request]))
    return json.loads(out[0]["content"])


# ── D76: the agent writes into its own root, and nowhere else ────────────


def test_a_shipped_suite_is_not_the_agents_to_load(plugin_root):
    refusal = check_suite("silk")
    assert refusal is not None and "shipped suite" in refusal.reason, (
        "D73's guard, one layer down: the code that is running the agent "
        "is not material the agent replaces"
    )


def test_a_suite_that_does_not_exist_says_where_to_put_one(plugin_root):
    refusal = check_suite("nope")
    assert refusal is not None
    assert str(plugin_root) in refusal.reason, (
        "a refusal that names the directory is a refusal the agent can act "
        "on without guessing"
    )


def test_an_agent_authored_suite_passes_the_check(plugin_root):
    assert check_suite("my_nodes") is None


def test_the_capability_names_exactly_one_suite(plugin_root):
    handle = capability_for("my_nodes")
    assert handle.allows("my_nodes")
    assert not handle.allows("silk") and not handle.unscoped, (
        "Silk issues the narrowest handle that does the job: never core, "
        "never another vendor's plugin, never unscoped"
    )


def test_the_listing_says_which_suites_are_writable(plugin_root):
    box = make_box()
    rows = call(box, "list_suites")["result"]["suites"]
    mine = next(r for r in rows if r["name"] == "my_nodes")
    assert mine["writable"] and mine["origin"] == "user"
    assert not any(r["writable"] for r in rows if r["origin"] == "builtin")


# ── D77: loading always asks, and the request carries the code ───────────


def test_the_floor_asks_even_with_no_policy_at_all(plugin_root):
    """No tool policy, no Role, no gate -- and it still asks."""
    answers = Answers(approved=True)
    main = FakeMainThread()
    box = make_box(main, answers)

    result = call(box, OP_LOAD_SUITE, name="my_nodes")
    assert result["ok"], result
    assert len(answers.seen) == 1, (
        "the load verbs are not gated by policy; they have a floor no "
        "policy can lower (D77)"
    )


def test_a_denial_loads_nothing_and_says_so(plugin_root):
    answers = Answers(approved=False)
    main = FakeMainThread()
    box = make_box(main, answers)

    result = call(box, OP_LOAD_SUITE, name="my_nodes")
    assert result["applied"] is False and result["approval_required"] is True
    assert main.calls == [], (
        "denial is cheap and normal: the files stay on disk and nothing "
        "was imported"
    )


def test_without_a_seam_a_load_refuses_rather_than_proceeding(plugin_root):
    main = FakeMainThread()
    box = make_box(main)                      # no decision seam bound
    result = call(box, OP_LOAD_SUITE, name="my_nodes")
    assert result["applied"] is False and "no way to ask" in result["message"]
    assert main.calls == [], "D36: no UI, no load"


def test_a_grant_cannot_pre_authorise_a_load():
    """The floor consults no grant, so there is nothing to grant.

    This is the difference between I6 and D77 in one assertion: I6 is a
    ceiling nobody may raise, this is a floor nobody may lower.
    """
    from weave.plugins.silk.functions import load_floor

    source = load_floor.__doc__ or ""
    assert "remember" in source
    assert "grants" not in attach_load_floor.__code__.co_names


def test_the_request_shows_the_diff_not_the_name(plugin_root):
    changes = ChangeSet()
    target = plugin_root / "my_nodes" / "nodes.py"
    changes.before(target)
    target.write_text("VALUE = 2\n", encoding="utf-8")
    changes.after(target)

    detail = load_request_detail("my_nodes", plugin_root / "my_nodes",
                                 changes=changes)
    assert detail["changed_files"] == 1
    diff = detail["diffs"][0]["diff"]
    assert "-VALUE = 1" in diff and "+VALUE = 2" in diff, (
        "a human approving 'load my_nodes' has approved nothing; a human "
        "approving a diff has approved something"
    )
    assert any(f["path"] == "__init__.py" for f in detail["files"]), (
        "and the listing shows what else is in the directory -- including "
        "a file some earlier run left there"
    )


def test_a_created_file_reads_as_created(tmp_path):
    changes = ChangeSet()
    target = tmp_path / "new.py"
    changes.before(target)
    target.write_text("x = 1\n", encoding="utf-8")
    changes.after(target)
    [change] = changes.within(tmp_path)
    assert change.created and "+x = 1" in change.diff()


def test_the_first_snapshot_is_the_baseline(tmp_path):
    """Two edits in one run diff against what the run found, not the
    last write -- otherwise the approval shows the smallest change."""
    changes = ChangeSet()
    target = tmp_path / "f.py"
    target.write_text("one\n", encoding="utf-8")
    changes.before(target)
    target.write_text("two\n", encoding="utf-8")
    changes.after(target)
    changes.before(target)
    target.write_text("three\n", encoding="utf-8")
    changes.after(target)
    [change] = changes.within(tmp_path)
    assert change.before == "one\n" and change.after == "three\n"


def test_a_huge_diff_is_truncated_with_a_line_that_says_so(tmp_path):
    changes = ChangeSet()
    target = tmp_path / "big.py"
    changes.before(target)
    target.write_text("\n".join(f"line {i}" for i in range(5000)),
                      encoding="utf-8")
    changes.after(target)
    text = changes.diffs(tmp_path)[0]["diff"]
    assert "more diff lines" in text, (
        "a human reading a 5000-line diff in a dialog is approving by "
        "scroll position"
    )


# ── D78: the linter is the review a machine author gets ──────────────────


def test_a_state_version_finding_stops_the_load(plugin_root, monkeypatch):
    answers = Answers(approved=True)
    main = FakeMainThread()
    box = ToolBox()
    attach_suite_tools(box, sandbox=None, validate=False)
    seam = MainThreadCall(main.deliver, timeout_s=5.0)
    main.seam = seam
    bind_canvas(box, CanvasBinding(seam=seam, scope=RunScope(),
                                   agent_uid="agent"))
    box._decision_seam = answers

    monkeypatch.setattr(
        "weave.plugins.silk.functions.load_floor.lint_suite",
        lambda path, **kw: LintOutcome(
            ran=True, ok=False, errors=1,
            blocking=[{"code": "WV521", "file": "nodes.py", "line": 3,
                       "message": "ports changed without a state bump"}],
            note="state-version findings"),
    )

    result = call(box, OP_LOAD_SUITE, name="my_nodes")
    assert result["applied"] is False and "WV521" in result["message"]
    assert "node_state_api" in result["message"], (
        "the refusal names the two ways out, because the agent has to "
        "pick one of them"
    )
    assert answers.seen == [], (
        "there is no point asking a person to approve something the "
        "linter already knows breaks saved graphs"
    )
    assert main.calls == []


def test_a_linter_that_cannot_run_refuses_the_load(plugin_root, monkeypatch):
    answers = Answers(approved=True)
    box = make_box(FakeMainThread(), answers)
    monkeypatch.setattr(
        "weave.plugins.silk.functions.load_floor.lint_suite",
        lambda path, **kw: LintOutcome(ran=False, note="it was not found"),
    )
    result = call(box, OP_LOAD_SUITE, name="my_nodes")
    assert result["applied"] is False
    assert "not a check that passed" in result["message"], (
        "fail closed: loading because the check could not be made turns "
        "the one review a machine author gets into an optional one"
    )


def test_the_real_linter_reports_on_a_real_tree(plugin_root):
    outcome = lint_suite(plugin_root / "my_nodes")
    assert outcome.ran and outcome.ok, outcome.note
    assert outcome.blocking == []


def test_the_blocking_codes_are_the_state_rules():
    assert BLOCKING_CODES == ("WV520", "WV521", "WV522")


def test_the_linter_is_in_the_toolchain(plugin_root):
    from weave.plugins.silk.functions.tools.toolchains import (
        KNOWN_TOOLCHAINS, SPEC_PACKS,
    )

    assert "weave_lint" in KNOWN_TOOLCHAINS
    [spec] = SPEC_PACKS["weave_lint"]
    assert spec.tool_name == "weave_lint_check" and not spec.writes_files


# ── the verbs themselves ─────────────────────────────────────────────────


def test_all_four_verbs_are_registered(plugin_root):
    box = make_box()
    assert set(suite_tool_names()) <= set(box.tools)


def test_the_tools_and_the_floor_arrive_together(plugin_root):
    """Registering the verbs without the floor would be registering a way
    to run arbitrary code with no human in it."""
    box = ToolBox()
    attach_suite_tools(box, sandbox=None, validate=False)
    entries = box.hooks._middleware.get("wrap_tool_execute", [])
    assert any(set(ALWAYS_APPROVE) <= set(entry.tools) and entry.essential
               for entry in entries), "and a Role cannot drop it (I7)"


def test_a_load_reaches_the_main_thread_with_its_capability(plugin_root):
    main = FakeMainThread()
    box = make_box(main, Answers(True))
    assert call(box, OP_LOAD_SUITE, name="my_nodes")["ok"]
    op, args = main.calls[-1]
    assert op == OP_LOAD_SUITE and args["name"] == "my_nodes"
    assert args["capability"].allows("my_nodes")


def test_a_reload_is_the_same_road(plugin_root):
    main = FakeMainThread()
    box = make_box(main, Answers(True))
    assert call(box, OP_RELOAD_SUITE, name="my_nodes")["ok"]
    assert main.calls[-1][0] == OP_RELOAD_SUITE


def test_without_a_main_thread_nothing_is_loaded(plugin_root):
    box = make_box(None, Answers(True))          # approved, but no seam
    result = call(box, OP_LOAD_SUITE, name="my_nodes")
    assert not result["ok"] and "main thread" in result["message"]


def test_a_failed_load_comes_back_as_the_traceback(plugin_root):
    main = FakeMainThread(ok=False)
    box = make_box(main, Answers(True))
    result = call(box, OP_LOAD_SUITE, name="my_nodes")
    assert not result["ok"] and "import failed" in result["message"], (
        "the worst outcome of bad generated code is a failed call "
        "carrying a traceback -- which is also the feedback the "
        "generator needs"
    )


# ── D79: relaunch is a request, never an action ──────────────────────────


def test_a_relaunch_is_queued_not_performed(plugin_root):
    main = FakeMainThread()
    box = make_box(main, Answers(True))
    result = call(box, OP_RELAUNCH, reason="new dependency installed")
    assert result["ok"] and result["result"]["state"] == "queued"
    assert "turn boundary" in result["message"], (
        "the agent cannot observe the far side, so the wait has to be "
        "visible rather than implied (D53, I12)"
    )


def test_a_relaunch_needs_no_approval_of_its_own(plugin_root):
    """The human confirms the restart itself; asking twice for the same
    decision is a dialog nobody reads the second time."""
    answers = Answers(approved=False)
    box = make_box(FakeMainThread(), answers)
    assert call(box, OP_RELAUNCH, reason="because")["ok"]
    assert answers.seen == []


# ── D81: the quarantine fact ─────────────────────────────────────────────


def test_a_quarantined_suite_is_written_down(tmp_path):
    record_quarantine(["broken"], traceback_text="ZeroDivisionError",
                      root=tmp_path)
    facts = read_quarantine(tmp_path)
    assert facts["broken"]["traceback"] == "ZeroDivisionError"


def test_the_next_run_is_told_in_the_listing(plugin_root):
    record_quarantine(["my_nodes"], traceback_text="boom",
                      root=plugin_root)
    box = make_box()
    rows = call(box, "list_suites")["result"]["suites"]
    mine = next(r for r in rows if r["name"] == "my_nodes")
    assert mine["quarantined"] and "boom" in mine["quarantine_note"], (
        "a self-improving loop with no feedback on failure does not "
        "improve; it repeats"
    )


def test_loading_again_clears_the_fact(plugin_root):
    record_quarantine(["my_nodes"], root=plugin_root)
    main = FakeMainThread()
    box = make_box(main, Answers(True))
    assert call(box, OP_LOAD_SUITE, name="my_nodes")["ok"]
    assert read_quarantine(plugin_root) == {}


def test_a_failed_load_leaves_the_fact_alone(plugin_root):
    record_quarantine(["my_nodes"], traceback_text="boom", root=plugin_root)
    main = FakeMainThread(ok=False)
    box = make_box(main, Answers(True))
    call(box, OP_LOAD_SUITE, name="my_nodes")
    assert "my_nodes" in read_quarantine(plugin_root)


def test_clearing_something_that_was_never_quarantined_is_false(tmp_path):
    assert clear_quarantine("nobody", tmp_path) is False


def test_the_fact_reaches_the_plan_when_there_is_one(tmp_path):
    added: list = []

    class Store:
        def add_task(self, **kwargs):
            added.append(kwargs)

    record_quarantine(["broken"], traceback_text="tb", root=tmp_path,
                      store=Store())
    assert added and "quarantined" in added[0]["title"]
    assert added[0]["rationale"], "every plan write carries its reason"


def test_a_store_that_raises_does_not_break_a_start(tmp_path):
    class Angry:
        def add_task(self, **kwargs):
            raise RuntimeError("no plan")

    assert record_quarantine(["broken"], root=tmp_path, store=Angry())


def test_annotating_leaves_clean_suites_alone(tmp_path):
    rows = annotate([{"name": "fine"}], tmp_path)
    assert "quarantined" not in rows[0]


# ── the seam is the same one §18 uses ────────────────────────────────────


def test_the_load_verbs_ride_the_canvas_seam(plugin_root):
    """One seam per run, two tool families. A second main-thread channel
    would be a second implementation of the ordering rule (D70)."""
    main = FakeMainThread()
    box = make_box(main, Answers(True))
    call(box, OP_LOAD_SUITE, name="my_nodes")
    bind_canvas(box, None)
    assert not call(box, OP_LOAD_SUITE, name="my_nodes")["ok"]


def test_the_decision_seam_type_is_the_real_one():
    assert issubclass(DecisionSeam, object)
    assert hasattr(DecisionSeam, "await_decision")


# ── D80: Silk's share of the release protocol ────────────────────────────


def test_ledger_handles_are_released_before_a_handoff(tmp_path):
    """Two processes on one ledger file is the thing that cannot happen.

    One write actor per process is the whole of Macrame's concurrency
    model, and a relaunch produces the overlap if the outgoing process
    still holds the file. So the registry is a shutdown participant, not
    something GC gets to for free.
    """
    macrame = pytest.importorskip("macrame")
    assert macrame

    from weave.engine.shutdown import get_shutdown_registry
    from weave.plugins.silk.functions.ledger import LedgerRegistry

    registry = LedgerRegistry()
    registry.acquire(tmp_path / "probe.mac")
    try:
        assert registry._participant is not None
        names = [p.name for p in get_shutdown_registry()._participants]
        assert "Macrame ledger handles" in names
        assert registry._participant.busy() is not None, (
            "and it says what would be interrupted, so a relaunch can "
            "report the wait instead of stalling silently (D53)"
        )
    finally:
        get_shutdown_registry().unregister(registry._participant)
        registry.close_all()


def test_an_mcp_server_is_released_before_a_handoff():
    from weave.engine.shutdown import get_shutdown_registry
    from weave.plugins.silk.functions.mcp_session import (
        MCPServerSpec, MCPSession,
    )

    session = MCPSession(MCPServerSpec(id="probe", transport="stdio",
                                       command="does-not-exist"))
    session._register_for_shutdown()
    try:
        assert session._participant is not None, (
            "a stdio server is a subprocess of this process; an orphan is "
            "what 'release before spawn' exists to prevent"
        )
    finally:
        get_shutdown_registry().unregister(session._participant)


def test_closing_a_session_takes_its_participant_with_it():
    from weave.engine.shutdown import get_shutdown_registry
    from weave.plugins.silk.functions.mcp_session import (
        MCPServerSpec, MCPSession,
    )

    session = MCPSession(MCPServerSpec(id="probe2", transport="stdio",
                                       command="does-not-exist"))
    session._register_for_shutdown()
    session.close()
    assert session._participant is None
    assert not any(p.name == "MCP server 'probe2'"
                   for p in get_shutdown_registry()._participants), (
        "a participant for a resource that is already gone makes the "
        "shutdown report lie about what is still held"
    )


# ── §22 q10: approving once, pinned to the bytes ─────────────────────────


def test_an_approved_load_pins_the_bytes_it_approved(plugin_root,
                                                     isolated_pins):
    """The approval buys the next start, and only for this code."""
    from weave.plugins.silk.functions.suite_pins import (
        STATUS_CHANGED, STATUS_OK, PinStore,
    )

    box = make_box(FakeMainThread(), Answers(True))
    result = call(box, OP_LOAD_SUITE, name="my_nodes")
    assert result["ok"] and result["result"]["pinned"] is True

    store = PinStore(isolated_pins)
    suite = plugin_root / "my_nodes"
    assert store.status("my_nodes", suite) == STATUS_OK

    (suite / "nodes.py").write_text("VALUE = 2\n", encoding="utf-8")
    assert store.status("my_nodes", suite) == STATUS_CHANGED, (
        "an edit between two starts must not ride an old approval"
    )


def test_a_denied_load_pins_nothing(plugin_root, isolated_pins):
    from weave.plugins.silk.functions.suite_pins import PinStore

    box = make_box(FakeMainThread(), Answers(approved=False))
    assert call(box, OP_LOAD_SUITE, name="my_nodes")["applied"] is False
    assert PinStore(isolated_pins).names() == []


def test_a_failed_load_pins_nothing(plugin_root, isolated_pins):
    """Code that did not import is not code a start should import alone."""
    from weave.plugins.silk.functions.suite_pins import PinStore

    box = make_box(FakeMainThread(ok=False), Answers(True))
    assert call(box, OP_LOAD_SUITE, name="my_nodes")["ok"] is False
    assert PinStore(isolated_pins).names() == []


def test_the_listing_says_what_the_next_start_will_do(plugin_root,
                                                      isolated_pins):
    box = make_box(FakeMainThread(), Answers(True))
    assert call(box, OP_LIST_SUITES)["result"]["next_start"] == []

    call(box, OP_LOAD_SUITE, name="my_nodes")
    plan = call(box, OP_LIST_SUITES)["result"]["next_start"]
    assert [(row["name"], row["status"]) for row in plan] == [
        ("my_nodes", "ok")]
    rows = call(box, OP_LIST_SUITES)["result"]["suites"]
    assert any(row["name"] == "my_nodes" and row["pinned"] for row in rows)


def test_the_request_says_what_approving_costs(plugin_root):
    """A human deciding must be told the approval outlives the call."""
    answers = Answers(approved=True)
    box = make_box(FakeMainThread(), answers)
    call(box, OP_LOAD_SUITE, name="my_nodes")
    assert "next start" in answers.seen[-1].detail["next_start"]
