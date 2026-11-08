# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Session snapshots: the dirty flag, autosave and recovery
(HOT_RELOAD_PLAN §3.12, Phase 5).

The phase's acceptance criterion: *kill the process mid-edit, restart,
and be offered the session back with the dirty mark intact and the
user's file untouched; close a modified session and be asked, which
today does not happen at all.*  The last two tests here are those two
sentences, executed — a killed process being represented, as it is in
the code, by a snapshot whose owning pid is gone.
"""

from __future__ import annotations

import json
import os
import sys

import pytest

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from weave.engine import session_snapshot as ss  # noqa: E402
from weave.engine.shutdown import ShutdownRegistry  # noqa: E402


def _app():
    from PySide6.QtWidgets import QApplication
    return QApplication.instance() or QApplication([])


def _pump(ms):
    from PySide6.QtCore import QDeadlineTimer, QEventLoop
    from PySide6.QtWidgets import QApplication

    app = QApplication.instance()
    deadline = QDeadlineTimer(ms)
    while not deadline.hasExpired():
        app.processEvents(QEventLoop.ProcessEventsFlag.AllEvents, 10)


class _Cmd:
    """One committed edit, with nothing to do."""

    description = "edit"
    affects_dataflow = False

    def redo(self, canvas):
        pass

    def undo(self, canvas):
        pass

    def try_merge(self, other):
        return False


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


def _commit(manager, count=1):
    """Push *count* commands and let the auto-macro close each one."""
    for _ in range(count):
        manager.push(_Cmd())
        manager._force_close_macro()


# ── the dirty flag ────────────────────────────────────────────────────────

def test_a_new_session_is_clean(canvas):
    assert canvas.undo_manager.is_dirty is False


def test_an_edit_makes_it_dirty(canvas):
    manager = canvas.undo_manager
    _commit(manager)
    assert manager.is_dirty is True


def test_undoing_back_to_the_saved_state_is_clean_again(canvas):
    """The property a boolean flag always gets wrong."""
    manager = canvas.undo_manager
    _commit(manager)
    manager.mark_clean()

    _commit(manager)
    assert manager.is_dirty is True

    manager.undo()
    assert manager.is_dirty is False

    manager.redo()
    assert manager.is_dirty is True


def test_saving_marks_the_session_clean(canvas, tmp_path):
    from weave.canvas.session import commands_for

    provider = commands_for(canvas)
    manager = canvas.undo_manager
    _commit(manager)
    assert manager.is_dirty

    provider.save_file(str(tmp_path / "graph.json"))
    assert manager.is_dirty is False


def test_listeners_hear_every_change(canvas):
    manager = canvas.undo_manager
    seen = []
    manager.add_change_listener(lambda m: seen.append(m.is_dirty))

    _commit(manager)
    manager.mark_clean()
    assert seen and seen[-1] is False
    assert True in seen

    manager.remove_change_listener(manager._change_listeners[0])
    before = len(seen)
    _commit(manager)
    assert len(seen) == before


def test_a_listener_that_raises_does_not_break_undo(canvas):
    """Undo is the last thing standing between a user and their edit."""
    manager = canvas.undo_manager

    def _bad(_manager):
        raise RuntimeError("no")

    manager.add_change_listener(_bad)
    _commit(manager)
    assert manager.is_dirty is True
    assert manager.undo() is True


# ── the artefact ──────────────────────────────────────────────────────────

def test_a_snapshot_round_trips(tmp_path):
    snap = ss.Snapshot(session_id=ss.new_session_id(),
                       graph={"nodes": [{"id": "a"}]},
                       origin_path=str(tmp_path / "x.json"))
    path = ss.write_snapshot(snap, tmp_path)
    assert path is not None and path.exists()

    back = ss.read_snapshot(path)
    assert back.graph == snap.graph
    assert back.origin_path == snap.origin_path
    assert back.pid == os.getpid()
    assert back.node_count == 1
    assert back.label == "x.json"


def test_the_previous_snapshot_is_kept_in_the_ring(tmp_path):
    session = ss.new_session_id()
    for count in (1, 2, 3):
        ss.write_snapshot(
            ss.Snapshot(session_id=session,
                        graph={"nodes": [{}] * count}), tmp_path)

    assert ss.read_session(session, tmp_path).node_count == 3
    assert ss._ring_path(session, 1, tmp_path).exists()
    # The ring is bounded: it is not version control.
    assert not ss._ring_path(session, ss.RING_DEPTH + 1, tmp_path).exists()


def test_a_snapshot_from_a_newer_weave_is_skipped(tmp_path):
    """Half-reading a future payload silently drops what it added."""
    path = tmp_path / "future.json"
    path.write_text(json.dumps({"session_id": "x",
                                "version": ss.SNAPSHOT_VERSION + 1}),
                    encoding="utf-8")
    assert ss.read_snapshot(path) is None


def test_only_a_dead_owner_is_recoverable(tmp_path):
    """A snapshot whose pid is alive belongs to a running window."""
    live = ss.Snapshot(session_id=ss.new_session_id())
    ss.write_snapshot(live, tmp_path)
    assert ss.discover_recoverable(tmp_path) == []

    dead = ss.Snapshot(session_id=ss.new_session_id(), pid=0x7FFFFFFE)
    ss.write_snapshot(dead, tmp_path)
    assert [s.session_id for s in ss.discover_recoverable(tmp_path)] == \
        [dead.session_id]


def test_pid_is_alive_never_touches_the_process():
    """os.kill(pid, 0) is a probe on POSIX and a kill on Windows."""
    assert ss.pid_is_alive(os.getpid()) is True
    assert ss.pid_is_alive(0) is False


def test_deleting_a_session_takes_its_ring(tmp_path):
    session = ss.new_session_id()
    for _ in range(3):
        ss.write_snapshot(ss.Snapshot(session_id=session), tmp_path)

    ss.delete_session(session, tmp_path)
    assert list(tmp_path.iterdir()) == []


# ── the shutdown registry ─────────────────────────────────────────────────

def test_participants_release_in_reverse_order():
    registry = ShutdownRegistry()
    order = []
    registry.register("first", lambda t: order.append("first") or True)
    registry.register("second", lambda t: order.append("second") or True)
    assert registry.run() is True
    assert order == ["second", "first"]


def test_running_twice_releases_once():
    registry = ShutdownRegistry()
    calls = []
    registry.register("only", lambda t: calls.append(1) or True)
    registry.run()
    registry.run()
    assert calls == [1]


def test_one_failing_participant_does_not_strand_the_rest():
    registry = ShutdownRegistry()
    order = []

    def _boom(_timeout):
        raise RuntimeError("no")

    registry.register("early", lambda t: order.append("early") or True)
    registry.register("broken", _boom, force=lambda: order.append("forced"))
    assert registry.run() is False
    assert order == ["forced", "early"]


# ── autosave ──────────────────────────────────────────────────────────────

@pytest.fixture
def autosave(canvas, tmp_path):
    from weave.canvas.session import SessionAutosave

    made = []

    def _build(**kw):
        kw.setdefault("directory", tmp_path)
        kw.setdefault("idle_ms", 80)
        kw.setdefault("ceiling_ms", 5000)
        saver = SessionAutosave(canvas, **kw)
        made.append(saver)
        return saver

    yield _build

    for saver in made:
        saver.stop()
        saver.discard()


def test_a_quiet_session_writes_nothing(autosave, tmp_path):
    autosave()
    _pump(300)
    assert list(tmp_path.glob("*.json")) == []


def test_an_edit_is_snapshotted_once_the_burst_stops(canvas, autosave,
                                                    tmp_path):
    saver = autosave()
    _commit(canvas.undo_manager, 3)
    _pump(400)

    written = list(tmp_path.glob(f"{saver.session_id}.json"))
    assert len(written) == 1
    assert ss.read_snapshot(written[0]).dirty is True


def test_an_open_macro_defers_the_write(canvas, autosave, tmp_path):
    """A snapshot of half a compound edit is worse than no snapshot.

    The write is driven directly here rather than by waiting: the
    manager closes a macro as soon as the fence settles, so the window
    in which one is genuinely open is a tick or two wide.
    """
    manager = canvas.undo_manager
    saver = autosave()

    manager.begin_macro("compound")
    manager.push(_Cmd())
    assert manager.in_macro is True

    saver._write_due()
    assert not (tmp_path / f"{saver.session_id}.json").exists()
    assert saver._idle.isActive()           # it comes back for it

    manager._force_close_macro()
    saver._write_due()
    assert (tmp_path / f"{saver.session_id}.json").exists()


def test_saving_removes_the_snapshot(canvas, autosave, tmp_path):
    from weave.canvas.session import commands_for

    saver = autosave()
    _commit(canvas.undo_manager)
    _pump(300)
    assert (tmp_path / f"{saver.session_id}.json").exists()

    commands_for(canvas).save_file(str(tmp_path / "graph.json"))
    _pump(200)
    assert not (tmp_path / f"{saver.session_id}.json").exists()


def test_a_clean_shutdown_leaves_no_snapshot(canvas, tmp_path):
    """Which is exactly what makes a surviving one mean 'crash'."""
    from weave.canvas.session import SessionAutosave
    from weave.engine import shutdown

    registry = ShutdownRegistry()
    saver = None
    original = shutdown._REGISTRY
    shutdown._REGISTRY = registry
    try:
        saver = SessionAutosave(canvas, directory=tmp_path, idle_ms=40)
        _commit(canvas.undo_manager)
        _pump(300)
        assert (tmp_path / f"{saver.session_id}.json").exists()

        registry.run()
        assert not (tmp_path / f"{saver.session_id}.json").exists()
    finally:
        if saver is not None:
            saver.stop()
        shutdown._REGISTRY = original


# ── recovery ──────────────────────────────────────────────────────────────

def test_recovery_is_offered_with_the_dirty_mark_intact(canvas, tmp_path):
    """The acceptance criterion, minus the actual task manager.

    A process killed mid-edit is, from the next start's point of view,
    exactly a snapshot whose owning pid is gone.
    """
    from weave.canvas.recovery import offer_recovery
    from weave.canvas.session import commands_for

    provider = commands_for(canvas)
    origin = tmp_path / "work.json"
    provider.save_file(str(origin))
    before = origin.read_text(encoding="utf-8")

    _commit(canvas.undo_manager)
    graph = json.loads(provider._get_serializer().serialize(canvas, None))
    crashed = ss.Snapshot(session_id=ss.new_session_id(), graph=graph,
                          origin_path=str(origin), dirty=True,
                          pid=0x7FFFFFFE)
    ss.write_snapshot(crashed, tmp_path)

    canvas.undo_manager.clear()
    assert canvas.undo_manager.is_dirty is False

    choice = offer_recovery(canvas, directory=tmp_path,
                            snapshot=crashed, prompt=False)

    assert choice.action == "recover" and choice.restored
    assert canvas.undo_manager.is_dirty is True
    assert provider.current_filepath == str(origin)
    # Recovery never writes to the user's file.
    assert origin.read_text(encoding="utf-8") == before
    # ...and the recovered session is not offered a second time.
    assert ss.discover_recoverable(tmp_path) == []


def test_nothing_to_recover_is_not_a_prompt(canvas, tmp_path):
    from weave.canvas.recovery import offer_recovery

    choice = offer_recovery(canvas, directory=tmp_path)
    assert choice.action == "later" and choice.snapshot is None


def test_closing_a_modified_session_asks(canvas, monkeypatch):
    """Today Weave closes on an hour of unsaved work without a word."""
    from PySide6.QtWidgets import QMessageBox, QWidget
    from weave.canvas import session as session_mod

    window = QWidget()
    guard = session_mod.install_close_guard(window, canvas)
    assert guard is not None

    asked = []
    monkeypatch.setattr(
        QMessageBox, "exec",
        lambda self: (asked.append(self.text()),
                      QMessageBox.StandardButton.Cancel)[1])

    _commit(canvas.undo_manager)
    assert window.close() is False          # the close was refused
    assert asked and "not saved" in asked[0]

    asked.clear()
    monkeypatch.setattr(
        QMessageBox, "exec",
        lambda self: (asked.append(self.text()),
                      QMessageBox.StandardButton.Discard)[1])
    assert window.close() is True
    window.deleteLater()


def test_closing_a_clean_session_asks_nothing(canvas, monkeypatch):
    from PySide6.QtWidgets import QMessageBox, QWidget
    from weave.canvas import session as session_mod

    window = QWidget()
    session_mod.install_close_guard(window, canvas)

    def _never(self):
        raise AssertionError("a clean session must close silently")

    monkeypatch.setattr(QMessageBox, "exec", _never)
    assert window.close() is True
    window.deleteLater()
