# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

The programmatic surface and relaunch (HOT_RELOAD_PLAN §3.10/§3.11,
Phase 6 acceptance).

The phase's acceptance criterion has two halves: *edit something in
engine/ — a deliberate non-goal of reload — click Restart, and come back
to the same graph with unsaved edits intact and the dirty marker still
set; separately, a child that fails to start leaves the parent alive,
reports why, and discards nothing.*  Both are here, the first split into
the handoff the parent writes and the recovery the child performs, since
one test process cannot be both.
"""

from __future__ import annotations

import json
import os
import sys
import textwrap

import pytest

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from weave.engine import relaunch as engine_relaunch  # noqa: E402
from weave.engine import session_snapshot as ss  # noqa: E402
from weave.engine import suite_loader  # noqa: E402
from weave.engine.capability import HOST, for_suite, for_suites  # noqa: E402
from weave.registry.core import NodeRegistry  # noqa: E402


def _app():
    from PySide6.QtWidgets import QApplication
    return QApplication.instance() or QApplication([])


SUITE = textwrap.dedent('''
    from weave.node.base import BaseControlNode
    from weave.registry import register_node


    @register_node
    class RelaunchableNode(BaseControlNode):
        node_class = "Test"
        node_subclass = "Relaunchable"
        node_name = "Relaunchable"
        node_description = "A suite for Phase 6."
        node_tags = ()

        def __init__(self, title: str = "Relaunchable", **kw):
            super().__init__(title, **kw)
            self.add_output("out", datatype="any")

        def compute(self, inputs):
            return {"out": 1}
''')


@pytest.fixture
def suite(tmp_path, monkeypatch):
    name = f"phase6_{abs(hash(tmp_path)) % 10 ** 8}"
    root = tmp_path / "plugins"
    (root / name / "nodes").mkdir(parents=True)
    (root / name / "__init__.py").write_text("", encoding="utf-8")
    (root / name / "nodes" / "__init__.py").write_text("", encoding="utf-8")
    (root / name / "nodes" / "n.py").write_text(SUITE, encoding="utf-8")
    monkeypatch.setenv(suite_loader.USER_DIR_ENV, str(root))
    return name, root / name


@pytest.fixture
def canvas():
    from PySide6.QtWidgets import QApplication

    _app()
    from weave.canvas.core import Canvas
    scene = Canvas()
    yield scene
    try:
        scene._node_manager.clear_all()
    except Exception:                       # noqa: BLE001 — best effort
        pass
    QApplication.processEvents()


class _Cmd:
    description = "edit"
    affects_dataflow = False

    def redo(self, canvas):
        pass

    def undo(self, canvas):
        pass

    def try_merge(self, other):
        return False


def _commit(manager):
    manager.push(_Cmd())
    manager._force_close_macro()


# ── the report is the return value ────────────────────────────────────────

def test_a_report_survives_a_json_round_trip(suite):
    name, _ = suite
    report = suite_loader.load_suite(name, NodeRegistry())
    assert report.ok

    back = suite_loader.SuiteReport.from_dict(json.loads(report.to_json()))
    assert back.name == report.name
    assert back.ok == report.ok
    assert back.classes == report.classes
    assert back.is_reload == report.is_reload


def test_a_failure_carries_its_traceback(suite):
    """The short reason is what a person reads; the traceback is what a
    generator needs to fix its own output."""
    name, path = suite
    (path / "nodes" / "n.py").write_text(
        "raise ValueError('deliberate')\n", encoding="utf-8")

    report = suite_loader.load_suite(name, NodeRegistry())
    assert not report.ok
    assert report.failures
    text = "\n".join(report.tracebacks.values())
    assert "ValueError" in text and "deliberate" in text
    assert "Traceback" in text


def test_list_suites_is_serialisable(suite):
    name, _ = suite
    listed = suite_loader.list_suites()
    json.dumps(listed)                      # must not raise
    assert name in [entry["name"] for entry in listed]
    assert all({"name", "origin", "loaded", "path"} <= set(entry)
               for entry in listed)


# ── the capability ────────────────────────────────────────────────────────

def test_a_handle_that_does_not_name_the_suite_refuses(suite):
    """Without this, any plugin can replace any other plugin's classes."""
    name, _ = suite
    registry = NodeRegistry()

    report = suite_loader.load_suite(name, registry,
                                     capability=for_suite("something-else"))
    assert not report.ok
    assert "no capability" in report.note
    assert registry.get_all_nodes() == []

    assert suite_loader.load_suite(name, registry, capability=HOST).ok


def test_a_handle_naming_the_suite_allows_it(suite):
    name, _ = suite
    registry = NodeRegistry()
    assert suite_loader.load_suite(name, registry,
                                   capability=for_suite(name)).committed


def test_no_handle_is_granted_over_a_builtin(suite):
    """A shipped plugin is not something another plugin may replace."""
    name, _ = suite
    builtin = next((s.name for s in suite_loader.discover_suites()
                    if s.origin == "builtin"), None)
    if builtin is None:
        pytest.skip("this install ships no builtin suites")

    handle = for_suites([name, builtin], holder=name)
    assert handle.allows(name)
    assert not handle.allows(builtin)


def test_a_reload_without_the_capability_changes_nothing(suite, canvas):
    from weave.canvas.hot_reload import reload_suite_into_session

    name, _ = suite
    registry = NodeRegistry()
    suite_loader.load_suite(name, registry)

    report = reload_suite_into_session(name, canvas, registry,
                                       capability=for_suite("other"))
    assert not report.ok and "no capability" in report.note


# ── out-of-process validation ─────────────────────────────────────────────

@pytest.mark.timeout(180)
def test_validation_runs_in_another_interpreter(suite):
    """A validation step that can kill the session is not validation."""
    from weave.engine.validation import validate_suite

    name, _ = suite
    report = validate_suite(name)
    assert report.ok and report.committed
    assert "RelaunchableNode" in report.classes

    # ...and nothing was registered *here*: the child had its own
    # registry, in its own process.
    from weave.registry import NODE_REGISTRY
    assert NODE_REGISTRY.get_node_class("RelaunchableNode") is None


@pytest.mark.timeout(180)
def test_a_broken_suite_validates_as_broken(suite):
    from weave.engine.validation import validate_suite

    name, path = suite
    (path / "nodes" / "n.py").write_text(
        "import nonexistent_module_xyz\n", encoding="utf-8")

    report = validate_suite(name)
    assert not report.ok
    assert report.failures


@pytest.mark.timeout(180)
def test_a_suite_that_kills_the_interpreter_is_a_finding(suite):
    """Not an exception here — the whole point of the separate process."""
    from weave.engine.validation import validate_suite

    name, path = suite
    (path / "nodes" / "n.py").write_text(
        "import os\nos._exit(3)\n", encoding="utf-8")

    report = validate_suite(name)
    assert not report.ok
    assert "crashes the interpreter" in report.note


# ── the loop guard ────────────────────────────────────────────────────────

def test_a_fresh_start_has_no_handoff(monkeypatch):
    monkeypatch.delenv(engine_relaunch.HANDOFF_ENV, raising=False)
    assert engine_relaunch.read_handoff() is None
    assert engine_relaunch.handoff_count() == 0


def test_the_loop_guard_trips_on_a_short_chain(tmp_path, monkeypatch):
    """One crashing plugin plus auto-load must not become unbootable."""
    snapshot = ss.Snapshot(session_id=ss.new_session_id(), reason="relaunch",
                           relaunch_count=engine_relaunch.LOOP_LIMIT,
                           quarantine=["bad_suite"])
    path = ss.write_snapshot(snapshot, tmp_path)
    monkeypatch.setenv(engine_relaunch.HANDOFF_ENV, str(path))

    handoff = engine_relaunch.read_handoff()
    assert handoff is not None
    assert engine_relaunch.loop_tripped(handoff) is True
    assert handoff.quarantine == ["bad_suite"]


def test_an_old_handoff_does_not_count_towards_the_loop(tmp_path, monkeypatch):
    """A restart an hour later is a new decision, not the third step."""
    snapshot = ss.Snapshot(session_id=ss.new_session_id(), reason="relaunch",
                           relaunch_count=engine_relaunch.LOOP_LIMIT)
    path = ss.write_snapshot(snapshot, tmp_path)
    monkeypatch.setenv(engine_relaunch.HANDOFF_ENV, str(path))

    assert engine_relaunch.handoff_count(window_s=0.0) == 0
    handoff = engine_relaunch.read_handoff()
    assert engine_relaunch.loop_tripped(handoff, window_s=0.0) is False


# ── the handshake ─────────────────────────────────────────────────────────

@pytest.mark.timeout(120)
def test_a_child_that_dies_leaves_the_parent_alive(tmp_path):
    """Half the acceptance criterion, on its own.

    A replacement that fails to start must not take the session with
    it — so the spawn reports the exit code and refuses to say the
    parent may quit.
    """
    handoff = tmp_path / "handoff.json"
    handoff.write_text("{}", encoding="utf-8")

    result = engine_relaunch.spawn_replacement(
        handoff, timeout_s=60,
        argv=[sys.executable, "-c",
              "import sys; sys.stderr.write('no thanks'); sys.exit(7)"])

    assert result.ok is False
    assert result.should_exit is False
    assert "7" in result.note
    assert "no thanks" in result.detail
    # Nothing was discarded: the work is still on disk.
    assert handoff.exists()


@pytest.mark.timeout(120)
def test_a_child_that_reports_ready_lets_the_parent_go(tmp_path):
    handoff = tmp_path / "handoff.json"
    handoff.write_text("{}", encoding="utf-8")
    ready = tmp_path / "handoff.ready"

    child = ("import os, time\n"
             "open(os.environ['WEAVE_RELAUNCH_READY'], 'w').write('1')\n"
             "time.sleep(0.2)\n")
    result = engine_relaunch.spawn_replacement(
        handoff, ready_path=ready, timeout_s=60,
        argv=[sys.executable, "-c", child])

    assert result.ok is True and result.should_exit is True
    assert result.pid


def test_report_ready_is_a_no_op_without_a_relaunch(monkeypatch):
    monkeypatch.delenv(engine_relaunch.READY_ENV, raising=False)
    engine_relaunch.report_ready()          # must not raise


# ── the session half ──────────────────────────────────────────────────────

def test_a_programmatic_caller_only_ever_queues(canvas):
    """A relaunch destroys the calling thread; a mid-run one has no
    coherent semantics."""
    from weave.canvas.relaunch import (
        clear_request, pending_request, request_relaunch,
    )

    clear_request()
    assert request_relaunch("silk wrote a core patch") == "queued"
    assert pending_request() == "silk wrote a core patch"
    clear_request()
    assert pending_request() is None


def test_the_handoff_carries_the_session_and_its_dirty_mark(canvas, tmp_path,
                                                            monkeypatch):
    """The parent's half of the acceptance criterion.

    The graph, the origin path and the *unsaved* state all travel; the
    user's file is not touched.
    """
    from weave.canvas import relaunch as session_relaunch
    from weave.canvas.session import commands_for

    provider = commands_for(canvas)
    origin = tmp_path / "work.json"
    provider.save_file(str(origin))
    before = origin.read_text(encoding="utf-8")
    _commit(canvas.undo_manager)

    spawned = {}

    def _fake_spawn(handoff, **kw):
        spawned["handoff"] = handoff
        return engine_relaunch.SpawnResult(ok=True, pid=1234, note="ready")

    monkeypatch.setattr(session_relaunch, "spawn_replacement", _fake_spawn)

    outcome = session_relaunch.relaunch_session(
        canvas, "a core change", directory=tmp_path, quit_app=False)

    assert outcome.ok and outcome.handoff == spawned["handoff"]
    handed = ss.read_snapshot(outcome.handoff)
    assert handed.reason == "relaunch"
    assert handed.dirty is True
    assert handed.origin_path == str(origin)
    assert handed.relaunch_count == 1
    assert origin.read_text(encoding="utf-8") == before


def test_a_failed_spawn_keeps_the_session_and_the_handoff(canvas, tmp_path,
                                                          monkeypatch):
    from weave.canvas import relaunch as session_relaunch

    monkeypatch.setattr(
        session_relaunch, "spawn_replacement",
        lambda handoff, **kw: engine_relaunch.SpawnResult(
            note="the replacement exited with 1 before it was ready"))

    outcome = session_relaunch.relaunch_session(
        canvas, "a core change", directory=tmp_path, quit_app=False)

    assert outcome.ok is False
    assert outcome.handoff is not None and outcome.handoff.exists()
    assert "exited with 1" in outcome.note


def test_the_child_recovers_the_handoff_without_asking(canvas, tmp_path,
                                                       monkeypatch):
    """The child's half: same graph, unsaved edits intact, marker set."""
    from weave.canvas.recovery import recover_from_handoff
    from weave.canvas.session import commands_for

    provider = commands_for(canvas)
    origin = tmp_path / "work.json"
    provider.save_file(str(origin))
    graph = json.loads(provider._get_serializer().serialize(canvas, None))

    handed = ss.Snapshot(session_id=ss.new_session_id(), graph=graph,
                         origin_path=str(origin), dirty=True,
                         reason="relaunch", relaunch_count=1)
    path = ss.write_snapshot(handed, tmp_path)
    monkeypatch.setenv(engine_relaunch.HANDOFF_ENV, str(path))

    canvas.undo_manager.clear()
    choice = recover_from_handoff(canvas)

    assert choice is not None and choice.restored
    assert canvas.undo_manager.is_dirty is True
    assert provider.current_filepath == str(origin)
    assert choice.quarantine == []
    assert not path.exists()                # not offered a second time


def test_a_quarantined_suite_is_named_to_the_next_start(canvas, tmp_path,
                                                        monkeypatch):
    from weave.canvas.recovery import recover_from_handoff
    from weave.canvas.session import commands_for

    provider = commands_for(canvas)
    graph = json.loads(provider._get_serializer().serialize(canvas, None))
    handed = ss.Snapshot(session_id=ss.new_session_id(), graph=graph,
                         reason="relaunch", quarantine=["bad_suite"],
                         relaunch_count=engine_relaunch.LOOP_LIMIT)
    path = ss.write_snapshot(handed, tmp_path)
    monkeypatch.setenv(engine_relaunch.HANDOFF_ENV, str(path))

    choice = recover_from_handoff(canvas)
    assert choice.restored
    assert choice.quarantine == ["bad_suite"]


def test_a_relaunch_waits_rather_than_interrupting_a_write(canvas, tmp_path,
                                                           monkeypatch):
    """§3.8's rule, for the owners that are not nodes.

    Interrupting a transaction to save a second is a bad trade when the
    caller can simply be told to ask again -- which is the same answer
    the sequence already gives for a node that is still computing.
    """
    from weave.canvas import relaunch as session_relaunch
    from weave.engine.shutdown import get_shutdown_registry

    spawned = []
    monkeypatch.setattr(session_relaunch, "spawn_replacement",
                        lambda handoff, **kw: spawned.append(handoff))

    get_shutdown_registry().register(
        "busy owner", lambda t: True, busy=lambda: "a plan write is in flight")

    outcome = session_relaunch.relaunch_session(
        canvas, "a core change", directory=tmp_path, quit_app=False)

    assert outcome.ok is False
    assert "a plan write is in flight" in outcome.note
    assert "nothing was changed" in outcome.note
    assert spawned == [], "and nothing was released either"


def test_the_child_is_spawned_once_the_owners_are_free(canvas, tmp_path,
                                                       monkeypatch):
    """The other half: a probe that says None is not an obstacle."""
    from weave.canvas import relaunch as session_relaunch
    from weave.engine.shutdown import RELAUNCH, get_shutdown_registry

    monkeypatch.setattr(
        session_relaunch, "spawn_replacement",
        lambda handoff, **kw: engine_relaunch.SpawnResult(
            ok=True, pid=99, note="ready"))

    registry = get_shutdown_registry()
    registry.register("free owner", lambda t: True, busy=lambda: None)

    outcome = session_relaunch.relaunch_session(
        canvas, "a core change", directory=tmp_path, quit_app=False)

    assert outcome.ok
    assert registry.reason == RELAUNCH, "the owners were told which one it is"
