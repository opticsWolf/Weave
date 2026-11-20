# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

``python -m weave.control serve --canvas``: an offscreen Qt canvas serving
its control API over TCP, the host the GPUI window opens graphs of Qt node
classes on (``weave-gpui --legacy``; ``tests/legacy.rs`` there).
"""
from __future__ import annotations

import json
import subprocess
import sys
import threading
from pathlib import Path

import pytest

weave_rs = pytest.importorskip("weave_rs")
pytest.importorskip("PySide6.QtWidgets", reason="Qt required")

from weave.control import ControlClient  # noqa: E402
from weave.control.canvas_host import LISTENING  # noqa: E402

ROOT = Path(__file__).resolve().parent.parent


def _start(*args: str) -> tuple:
    proc = subprocess.Popen([sys.executable, "-m", "weave.control", "serve", "--canvas", *args],
                            cwd=ROOT, stderr=subprocess.PIPE, text=True, encoding="utf-8", errors="replace")
    tail = []
    for line in proc.stderr:
        if line.startswith(LISTENING):
            # Keep reading: a full pipe would stop the host.
            threading.Thread(target=lambda: [None for _ in proc.stderr], daemon=True).start()
            return proc, line[len(LISTENING):].strip()
        tail.append(line)
    proc.wait(timeout=30)
    pytest.fail("the host stopped before it listened:\n" + "".join(tail[-30:]))


def test_a_canvas_host_serves_a_session_of_qt_node_classes_and_stops_after_its_client(tmp_path):
    # A session with a canvas node class, saved by one host ...
    proc, addr = _start("--bundled")
    try:
        host, port = addr.rsplit(":", 1)
        with ControlClient.connect(host, int(port)) as c:
            kinds = {k["kind"] if isinstance(k, dict) else k for k in c.call("graph.kinds")["kinds"]}
            assert "PythonArithmeticNode" in kinds
            uid = c.call("node.add", kind="PythonArithmeticNode", pos=[10, 20])["uid"]
            text = c.call("session.save")["text"]
        assert proc.wait(timeout=30) == 0, "it stops once its client has gone"
    finally:
        if proc.poll() is None:
            proc.kill()
    session = tmp_path / "legacy.json"
    session.write_text(text, encoding="utf-8")
    assert json.loads(text)["nodes"]

    # ... is loaded by another with --session, through its file commands.
    proc, addr = _start("--bundled", "--session", str(session))
    try:
        host, port = addr.rsplit(":", 1)
        with ControlClient.connect(host, int(port)) as c:
            nodes = c.call("graph.describe")["nodes"]
            assert [n["kind"] for n in nodes] == ["PythonArithmeticNode"]
            assert nodes[0]["uid"] == uid
            # A load from the client replaces the graph, as File → Open does.
            c.call("session.load", text=text)
            assert len(c.call("graph.describe")["nodes"]) == 1
        assert proc.wait(timeout=30) == 0
    finally:
        if proc.poll() is None:
            proc.kill()


def test_a_session_with_a_missing_class_loads_without_a_dialog(tmp_path):
    """The load summary a person gets on File → Open is no part of an API
    load: offscreen, nobody could close it, and the host never listened."""
    proc, addr = _start("--bundled")
    try:
        host, port = addr.rsplit(":", 1)
        with ControlClient.connect(host, int(port)) as c:
            c.call("node.add", kind="PythonArithmeticNode", pos=[10, 20])
            data = json.loads(c.call("session.save")["text"])
    finally:
        proc.kill()
        proc.wait(timeout=30)
    data["nodes"][0]["class"] = data["nodes"][0]["document"]["class"] = "NoSuchPluginNode"
    session = tmp_path / "missing.json"
    session.write_text(json.dumps(data), encoding="utf-8")

    proc = subprocess.Popen([sys.executable, "-m", "weave.control", "serve", "--canvas", "--bundled",
                             "--session", str(session)],
                            cwd=ROOT, stderr=subprocess.PIPE, text=True, encoding="utf-8", errors="replace")
    heard: list = []

    def listen() -> None:
        for line in proc.stderr:
            if line.startswith(LISTENING) and not heard:
                heard.append(line[len(LISTENING):].strip())
    threading.Thread(target=listen, daemon=True).start()
    try:
        for _ in range(1200):
            if heard or proc.poll() is not None:
                break
            threading.Event().wait(0.1)
        assert heard, "the host did not listen: the load waited on a dialog"
        addr = heard[0]
        host, port = addr.rsplit(":", 1)
        with ControlClient.connect(host, int(port)) as c:
            loaded = c.call("session.load", text=json.dumps(data))
            assert [n["placeholder"] for n in loaded["nodes"]] == [True]
    finally:
        proc.kill()
        proc.wait(timeout=30)
