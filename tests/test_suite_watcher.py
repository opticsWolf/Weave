# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

The reload-on-save watcher (HOT_RELOAD_PLAN §3.8, Phase 4).

The watcher's whole job is to turn "the author pressed Ctrl+S" into one
reload, and these tests are about the two ways that goes wrong: firing
per filesystem event instead of per save, and going deaf after the first
one because the editor replaced the file rather than writing into it.
"""

from __future__ import annotations

import os
import sys

import pytest

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from weave.engine import suite_loader  # noqa: E402


def _app():
    from PySide6.QtWidgets import QApplication
    return QApplication.instance() or QApplication([])


@pytest.fixture
def suite_dir(tmp_path, monkeypatch):
    """A suite on disk.  Nothing here imports it."""
    name = f"watched_{abs(hash(tmp_path)) % 10 ** 8}"
    root = tmp_path / "plugins"
    (root / name / "nodes").mkdir(parents=True)
    (root / name / "__init__.py").write_text("", encoding="utf-8")
    (root / name / "nodes" / "__init__.py").write_text("", encoding="utf-8")
    (root / name / "nodes" / "thing.py").write_text("X = 1\n", encoding="utf-8")
    monkeypatch.setenv(suite_loader.USER_DIR_ENV, str(root))
    return name, root / name


def _pump(ms):
    """Run the event loop for *ms*, the way a real save would be seen."""
    from PySide6.QtCore import QDeadlineTimer, QEventLoop
    from PySide6.QtWidgets import QApplication

    app = QApplication.instance()
    deadline = QDeadlineTimer(ms)
    while not deadline.hasExpired():
        app.processEvents(QEventLoop.ProcessEventsFlag.AllEvents, 10)


@pytest.fixture
def make_watcher():
    """Build watchers and take them fully down afterwards.

    A ``QFileSystemWatcher`` runs native watch machinery for as long as
    it holds paths.  Left to the Python collector, it is freed at
    whatever allocation happens to trip the threshold — in this suite,
    inside a later test's event pump, watching directories pytest has
    since deleted.  Stopping and deleting it here keeps that inside the
    test that made it.
    """
    from PySide6.QtWidgets import QApplication
    from weave.canvas.suite_watcher import SuiteWatcher

    made = []

    def _build(**kw):
        watcher = SuiteWatcher(**kw)
        made.append(watcher)
        return watcher

    yield _build

    for watcher in made:
        watcher.stop()
        watcher.deleteLater()
    QApplication.processEvents()


def test_watching_an_unknown_suite_is_refused(suite_dir, make_watcher):
    _app()
    watcher = make_watcher()
    assert watcher.watch("no-such-suite") is False
    assert watcher.watched() == []


def test_watch_and_unwatch_are_idempotent(suite_dir, make_watcher):
    _app()
    name, path = suite_dir
    watcher = make_watcher()

    assert watcher.watch(name, path) is True
    assert watcher.watch(name, path) is True           # already watching
    assert watcher.watched() == [name]

    watcher.unwatch(name)
    watcher.unwatch(name)                              # not an error
    assert watcher.watched() == []
    assert watcher.is_watching(name) is False


def test_a_burst_of_writes_produces_one_reload(suite_dir, make_watcher):
    """Three writes in quick succession are one save, not three."""
    _app()
    name, path = suite_dir
    watcher = make_watcher(debounce_ms=120)
    fired = []
    watcher.suite_changed.connect(fired.append)

    watcher.watch(name, path)

    target = path / "nodes" / "thing.py"
    for value in (2, 3, 4):
        target.write_text(f"X = {value}\n", encoding="utf-8")
        _pump(40)

    _pump(400)
    assert fired == [name]


def test_a_replaced_file_is_still_watched(suite_dir, make_watcher):
    """The atomic-save case: write to a temp name, then rename over.

    ``QFileSystemWatcher`` drops the path when the inode it points at is
    replaced, so without re-arming the *second* save would be silent.
    """
    _app()
    name, path = suite_dir
    watcher = make_watcher(debounce_ms=120)
    fired = []
    watcher.suite_changed.connect(fired.append)

    watcher.watch(name, path)
    target = path / "nodes" / "thing.py"

    for value in (2, 3):
        scratch = target.with_suffix(".tmp")
        scratch.write_text(f"X = {value}\n", encoding="utf-8")
        os.replace(scratch, target)
        _pump(400)

    assert fired == [name, name]


def test_a_new_file_is_noticed(suite_dir, make_watcher):
    """A module that did not exist when watching started still counts."""
    _app()
    name, path = suite_dir
    watcher = make_watcher(debounce_ms=120)
    fired = []
    watcher.suite_changed.connect(fired.append)

    watcher.watch(name, path)
    (path / "nodes" / "later.py").write_text("Y = 2\n", encoding="utf-8")
    _pump(400)
    assert fired == [name]


def test_unwatching_one_suite_keeps_the_other(tmp_path, monkeypatch,
                                             make_watcher):
    """Two suites under one parent must not share a switch."""
    _app()
    root = tmp_path / "plugins"
    made = []
    for label in ("alpha", "beta"):
        name = f"{label}_{abs(hash(tmp_path)) % 10 ** 8}"
        (root / name / "nodes").mkdir(parents=True)
        (root / name / "__init__.py").write_text("", encoding="utf-8")
        (root / name / "nodes" / "__init__.py").write_text("", encoding="utf-8")
        (root / name / "nodes" / "m.py").write_text("X = 1\n", encoding="utf-8")
        made.append((name, root / name))
    monkeypatch.setenv(suite_loader.USER_DIR_ENV, str(root))

    watcher = make_watcher(debounce_ms=120)
    fired = []
    watcher.suite_changed.connect(fired.append)

    for name, path in made:
        watcher.watch(name, path)
    watcher.unwatch(made[0][0])

    (made[1][1] / "nodes" / "m.py").write_text("X = 9\n", encoding="utf-8")
    _pump(400)

    assert fired == [made[1][0]]


def test_the_dialog_never_watches_until_asked(tmp_path, monkeypatch):
    """Opening the window must not start watching anything."""
    _app()
    from weave.canvas.plugin_manager import PluginManagerDialog

    monkeypatch.setenv(suite_loader.USER_DIR_ENV, str(tmp_path / "plugins"))
    dialog = PluginManagerDialog()
    try:
        assert dialog._watcher is None
        assert not dialog._watch_box.isChecked()
        assert not dialog._watch_box.isEnabled()
    finally:
        from PySide6.QtWidgets import QApplication
        dialog.close()
        dialog.deleteLater()
        QApplication.processEvents()
