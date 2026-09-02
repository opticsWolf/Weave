# -*- coding: utf-8 -*-
"""The startup sequence a host gets in one call.

Phases 5 and 6 left their order written down in prose.  These tests are
what makes it a sequence rather than a suggestion: each one pins a step
whose omission is a specific, silent failure — a handoff overwritten by
the autosave that was installed too early, a parent process left waiting
out a handshake, a quarantined suite loaded anyway.
"""

from __future__ import annotations

import json
import os
import sys

import pytest

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from weave.engine import relaunch as rl                    # noqa: E402
from weave.engine import session_snapshot as ss            # noqa: E402


@pytest.fixture
def canvas():
    from PySide6.QtWidgets import QApplication

    QApplication.instance() or QApplication([])
    from weave.canvas.core import Canvas
    scene = Canvas()
    yield scene
    try:
        scene._node_manager.clear_all()
    except Exception:                       # noqa: BLE001 — best effort
        pass
    QApplication.processEvents()


@pytest.fixture
def window():
    from PySide6.QtWidgets import QApplication, QWidget

    QApplication.instance() or QApplication([])
    widget = QWidget()
    widget.setWindowTitle("Weave — [*]untitled")
    yield widget
    widget.deleteLater()


def _handoff(canvas, tmp_path, **kwargs) -> ss.Snapshot:
    """Write what a relaunching process would have left behind."""
    from weave.canvas.session import commands_for

    provider = commands_for(canvas)
    graph = json.loads(provider._get_serializer().serialize(canvas, None))
    snapshot = ss.Snapshot(session_id=ss.new_session_id(), graph=graph,
                           dirty=True, reason="relaunch", **kwargs)
    snapshot.path = ss.write_snapshot(snapshot, tmp_path)
    return snapshot


def test_a_relaunched_start_restores_without_asking(canvas, window, tmp_path,
                                                    monkeypatch):
    from weave.bootstrap import install_weave

    handoff = _handoff(canvas, tmp_path)
    monkeypatch.setenv(rl.HANDOFF_ENV, str(handoff.path))
    monkeypatch.setenv(ss.SESSION_DIR_ENV, str(tmp_path))

    asked = []
    monkeypatch.setattr("weave.canvas.recovery.RecoveryDialog",
                        lambda *a, **k: asked.append(1))

    session = install_weave(None, window, canvas, directory=tmp_path)

    assert session.relaunched is True
    assert session.recovered.restored is True
    assert asked == [], "a restart the user asked for is not a question"
    # The handoff is consumed, so the next start does not offer it again.
    assert not handoff.path.exists()
    assert ss.discover_recoverable(tmp_path) == []
    session.stop()


def test_the_replacement_reports_ready_only_once_it_is_up(canvas, window,
                                                          tmp_path, monkeypatch):
    """The parent is holding its own exit on this file.

    Reporting at import time would tell the parent a process is up that
    may still die building its UI — and by then the parent is gone.
    """
    from weave.bootstrap import install_weave

    ready = tmp_path / "ready"
    monkeypatch.setenv(rl.READY_ENV, str(ready))
    monkeypatch.setenv(ss.SESSION_DIR_ENV, str(tmp_path))
    assert not ready.exists()

    session = install_weave(None, window, canvas, directory=tmp_path)

    assert ready.read_text(encoding="utf-8") == str(os.getpid())
    session.stop()


def test_a_quarantined_suite_is_not_loaded(canvas, window, tmp_path,
                                           monkeypatch):
    """What the loop guard is for.

    A start that loads the suite that just took the process down does it
    again on the next start, and the application cannot boot.
    """
    from weave.bootstrap import install_weave

    handoff = _handoff(canvas, tmp_path, quarantine=["bad_suite"],
                       relaunch_count=rl.LOOP_LIMIT + 1)
    monkeypatch.setenv(rl.HANDOFF_ENV, str(handoff.path))
    monkeypatch.setenv(ss.SESSION_DIR_ENV, str(tmp_path))

    loaded = []
    from weave.canvas.session import commands_for
    provider = commands_for(canvas)
    monkeypatch.setattr(type(provider), "cmd_load_suite",
                        lambda self, name: loaded.append(name), raising=False)

    session = install_weave(None, window, canvas, directory=tmp_path,
                            suites=["good_suite", "bad_suite"])

    assert session.quarantine == ["bad_suite"]
    assert loaded == ["good_suite"]
    session.stop()


def test_autosave_starts_after_the_restore_not_before(canvas, window,
                                                      tmp_path, monkeypatch):
    """The ordering bug this module exists to make unrepeatable.

    An autosave installed first writes the *empty* canvas over the
    session it was about to restore.
    """
    from weave.bootstrap import install_weave

    handoff = _handoff(canvas, tmp_path)
    node_count = handoff.node_count
    monkeypatch.setenv(rl.HANDOFF_ENV, str(handoff.path))
    monkeypatch.setenv(ss.SESSION_DIR_ENV, str(tmp_path))

    session = install_weave(None, window, canvas, directory=tmp_path)
    written = session.persistence.autosave.snapshot()

    assert written.node_count == node_count
    assert written.dirty is True, "a recovered session still has unsaved work"
    session.stop()


def test_a_queued_relaunch_request_reaches_the_confirmation(canvas, window,
                                                            tmp_path,
                                                            monkeypatch):
    """``request_relaunch`` only queues, by design.

    Without something listening, the queue is where requests go to be
    forgotten.
    """
    from weave.bootstrap import install_weave
    from weave.canvas.relaunch import clear_request, request_relaunch
    from weave.canvas.session import commands_for

    monkeypatch.setenv(ss.SESSION_DIR_ENV, str(tmp_path))
    asked = []
    provider = commands_for(canvas)
    monkeypatch.setattr(type(provider), "cmd_restart_weave",
                        lambda self, reason="": asked.append(reason),
                        raising=False)

    session = install_weave(None, window, canvas, directory=tmp_path)
    request_relaunch("a core change")
    assert asked == ["a core change"]

    session.stop()
    request_relaunch("ignored now")
    assert asked == ["a core change"], "stop() unwires the connection"
    clear_request()
