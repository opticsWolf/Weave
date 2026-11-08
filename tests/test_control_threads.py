# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

The control API in this process, called from another thread
(``weave.control.OwnerThread``): an agent's tool runs on a worker, the
server and its plugin host belong to the thread that made them.
"""
from __future__ import annotations

import os
import threading
import time

import pytest

weave_rs = pytest.importorskip("weave_rs")

from weave.control import ControlError, LocalControl, headless_document  # noqa: E402


def _in_thread(fn):
    out = {}

    def run():
        try:
            out["value"] = fn()
        except BaseException as exc:  # noqa: BLE001
            out["error"] = exc
    t = threading.Thread(target=run)
    t.start()
    return t, out


def test_a_call_from_another_thread_runs_on_the_owner_when_it_pumps():
    from weave.plugin import PluginHost
    control = LocalControl(headless_document(), plugins=PluginHost(), drafts=True)
    control.pump()
    t, out = _in_thread(lambda: [control.call("node.add", kind="weave.core.constant")["uid"],
                                 control.call("plugins.list")["sets"]])
    deadline = time.monotonic() + 30
    while t.is_alive() and time.monotonic() < deadline:
        control.pump(wait=0.05)
    t.join()
    assert "error" not in out, out.get("error")
    uid, sets = out["value"]
    assert sets == [], "the unsendable plugin host was reached on its own thread"
    assert [n["uid"] for n in control.call("graph.describe")["nodes"]] == [uid]


def test_errors_come_back_to_the_calling_thread():
    control = LocalControl(headless_document())
    control.pump()
    t, out = _in_thread(lambda: control.call("node.describe", uid="nope"))
    while t.is_alive():
        control.pump(wait=0.05)
    t.join()
    assert isinstance(out.get("error"), ControlError)


def test_a_call_nobody_pumps_fails_instead_of_hanging():
    control = LocalControl(headless_document())
    control.pump()  # the owner says it pumps: other threads' calls queue from now on
    control.timeout = 0.2
    t, out = _in_thread(lambda: control.call("graph.describe"))
    t.join(10)
    assert isinstance(out.get("error"), ControlError) and "pump()" in out["error"].message
    assert control.pump() == 0, "the timed-out call was dropped, not run late"
    t, out = _in_thread(lambda: control.pump())
    t.join(10)
    assert isinstance(out.get("error"), ControlError), "only the owner pumps"


def test_a_canvas_serves_calls_from_a_worker_on_its_timer(monkeypatch):
    pytest.importorskip("PySide6.QtWidgets", reason="Qt required")
    os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
    from PySide6.QtWidgets import QApplication
    app = QApplication.instance() or QApplication([])
    monkeypatch.setenv("WEAVE_RUST_UNDO", "1")
    monkeypatch.setenv("WEAVE_RUST_CANVAS", "1")
    from weave.canvas import rust_canvas
    if not rust_canvas.available():
        pytest.skip("weave_rs is not built")
    from weave.canvas.core import Canvas
    from weave.canvas.rust_control import serve_canvas
    canvas = Canvas()
    control = serve_canvas(canvas, interval_ms=5)
    try:
        t, out = _in_thread(lambda: control.call("graph.describe"))
        deadline = time.monotonic() + 30
        while t.is_alive() and time.monotonic() < deadline:
            app.processEvents()
            time.sleep(0.005)
        t.join()
        assert "error" not in out, out.get("error")
        assert out["value"]["nodes"] == []
    finally:
        control.close()
        canvas.undo_manager.clear()


def test_until_the_owner_pumps_a_call_from_another_thread_runs_directly():
    control = LocalControl(headless_document())
    t, out = _in_thread(lambda: control.call("graph.describe"))
    t.join(30)
    assert out.get("value", {}).get("nodes") == [], out
