# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

The P9 gate, end to end: the GPUI window (``rust/apps/weave-gpui``) against
Weaves served by Python.

* A headless Weave whose PySide6 import fails serves a saved Veil graph;
  the window opens it, evaluates it from its toolbar and edits a value in
  its inspector -- the edit is the server's undo step ("a GPUI window opens
  a saved graph and edits it through Document"; "it evaluates a Veil graph
  with Qt not loaded").
* A Qt canvas serves its control API over TCP; the window moves one of the
  canvas's nodes and types a value; the canvas shows both and undoes them
  as its user's own steps ("Qt and GPUI run side by side on one engine").

The window's half is ``tests/remote.rs`` in the GPUI crate, built with
cargo. These run when ``WEAVE_GPUI_GATE=1`` or the crate was built before
(its first build takes minutes).
"""
from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
import threading
import time
from pathlib import Path

import pytest

weave_rs = pytest.importorskip("weave_rs")

ROOT = Path(__file__).resolve().parent.parent
RUST_WORKSPACE = ROOT / "rust"


def _gpui_was_built() -> bool:
    exe = ".exe" if os.name == "nt" else ""
    debug = RUST_WORKSPACE / "target" / "debug"
    if (debug / f"weave-gpui{exe}").is_file():
        return True
    deps = debug / "deps"
    return deps.is_dir() and any(deps.glob("*gpui_kit*"))


@pytest.fixture(scope="module")
def remote_binary() -> Path:
    cargo = shutil.which("cargo")
    if cargo is None:
        pytest.skip("no cargo")
    if os.environ.get("WEAVE_GPUI_GATE") != "1" and not _gpui_was_built():
        pytest.skip("the GPUI crate is not built (WEAVE_GPUI_GATE=1 builds it)")
    out = subprocess.run([cargo, "test", "--manifest-path", str(RUST_WORKSPACE / "Cargo.toml"),
                          "-p", "weave-gpui", "--test", "remote",
                          "--no-run", "--message-format=json"], capture_output=True, text=True, timeout=3600,
                         env={**os.environ, "CARGO_INCREMENTAL": "0", "CARGO_PROFILE_DEV_DEBUG": "0"})
    assert out.returncode == 0, out.stderr[-3000:]
    for line in out.stdout.splitlines():
        msg = json.loads(line)
        if msg.get("reason") == "compiler-artifact" and msg.get("target", {}).get("name") == "remote" \
                and msg.get("executable"):
            return Path(msg["executable"])
    pytest.fail("no remote test binary")


def _run_window(binary: Path, test: str, env: dict, timeout: float = 300) -> subprocess.Popen:
    return subprocess.Popen([str(binary), "--exact", test, "--nocapture", "--test-threads=1"],
                            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
                            env={**os.environ, **env})


def _veil_stack(n1: float) -> dict:
    mat = lambda name, n: {"name": name, "model": "Konstant", "params": {"n": n, "k": 0.0}}  # noqa: E731
    return {"ambient": mat("Air", 1.0), "substrate": mat("Glass", 1.52),
            "layers": [{"material": mat("MgF2", n1), "thickness": 550.0 / (4 * n1)}]}


def test_the_window_opens_a_saved_veil_graph_without_qt_evaluates_and_edits_it(tmp_path, remote_binary):
    from weave.control import ControlClient
    if "veil.solve" not in weave_rs.kernels():
        pytest.skip("weave_rs without veil-kernels")
    blocked = tmp_path / "blocked" / "PySide6"
    blocked.mkdir(parents=True)
    (blocked / "__init__.py").write_text("raise ImportError('Qt is not allowed here', name='PySide6')\n")
    env = {k: v for k, v in os.environ.items() if k != "QT_QPA_PLATFORM"}
    env["PYTHONPATH"] = os.pathsep.join([str(blocked.parent), str(ROOT)])
    # A Veil graph, saved by one headless Weave ...
    n1 = 1.38
    with ControlClient.spawn([], env=env, cwd=str(ROOT)) as maker:
        s = maker.call("node.add", kind="weave.core.constant", params={"value": _veil_stack(n1)}, pos=[0, 0])["uid"]
        g = maker.call("node.add", kind="weave.core.constant", params={"value": [500.0, 550.0, 600.0]},
                       pos=[0, 200])["uid"]
        v = maker.call("node.add", kind="veil.solve", params={"family": "absorption"}, pos=[320, 80])["uid"]
        maker.call("wire.connect", src=s, output="out", dst=v, input="structure", check_types=False)
        maker.call("wire.connect", src=g, output="out", dst=v, input="wavelengths", check_types=False)
        saved = maker.call("session.save")["text"]
    session = tmp_path / "veil.weave.json"
    session.write_text(saved)
    # ... is served by another, over TCP, where Qt cannot load.
    server = subprocess.Popen([sys.executable, "-m", "weave.control", "serve", "--tcp", "127.0.0.1:0", "--drafts"],
                              stderr=subprocess.PIPE, text=True, env=env, cwd=str(ROOT))
    try:
        line = server.stderr.readline()
        assert "listening on" in line, line
        addr = line.strip().rsplit(" ", 1)[-1]
        want = ((1.52 - n1 * n1) / (1.52 + n1 * n1)) ** 2
        # Connected first: the server stops once its last client leaves.
        host, port = addr.rsplit(":", 1)
        with ControlClient.connect(host, int(port)) as check:
            window = _run_window(remote_binary, "a_saved_veil_graph_opens_evaluates_and_is_edited",
                                 {"WEAVE_GPUI_REMOTE": addr, "WEAVE_GPUI_SESSION": str(session),
                                  "WEAVE_GPUI_EXPECT": repr(want)})
            out, _ = window.communicate(timeout=300)
            assert window.returncode == 0 and "WEAVE_GPUI_OK veil" in out, out[-4000:]
            # The window's edit is the server's.
            nodes = check.call("graph.describe")["nodes"]
            solve = next(n for n in nodes if n["kind"] == "VeilSolve")
            params = {p["name"]: p["value"] for p in check.call("node.describe", uid=solve["uid"])["params"]}
            assert params["angle"] == 30.0
            assert check.call("history.state")["undo_label"], "an undo step"
            assert check.call("history.undo")["done"]
            params = {p["name"]: p["value"] for p in check.call("node.describe", uid=solve["uid"])["params"]}
            assert params["angle"] == 0.0
    finally:
        server.terminate()
        try:
            server.wait(timeout=10)
        except subprocess.TimeoutExpired:
            server.kill()


def test_the_window_and_a_qt_canvas_edit_one_engine(monkeypatch, remote_binary):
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
    from weave.library.python_math import PythonArithmeticNode
    from weave.spec.registration import canvas_class
    cls = canvas_class(PythonArithmeticNode)
    canvas = Canvas()
    control = serve_canvas(canvas, drafts=True)
    try:
        node = cls()
        canvas.add_node(node, (100, 100))
        for _ in range(20):
            app.processEvents()
        host, port = control.server.listen_tcp("127.0.0.1:0", False)
        uid = node._engine_state.uid
        before = (node.pos().x(), node.pos().y())
        window = _run_window(remote_binary, "the_window_edits_a_qt_canvas_on_one_engine",
                             {"WEAVE_GPUI_REMOTE": f"{host}:{port}", "WEAVE_GPUI_CANVAS": "1"})
        out_box = {}
        reader = threading.Thread(target=lambda: out_box.setdefault("out", window.communicate(timeout=300)[0]))
        reader.start()
        deadline = time.monotonic() + 300
        while reader.is_alive() and time.monotonic() < deadline:
            app.processEvents()     # the canvas answers the window on its own thread
            time.sleep(0.005)
        reader.join(timeout=5)
        out = out_box.get("out", "")
        assert window.returncode == 0 and f"WEAVE_GPUI_OK canvas {uid}" in out, out[-4000:]
        for _ in range(20):
            app.processEvents()
        # The canvas shows what the window did ...
        after = (node.pos().x(), node.pos().y())
        assert after != before, "moved by the window"
        assert any(p["name"] == "B" and p["value"] == 7.0 for p in control.call("node.describe", uid=uid)["params"])
        # ... and undoes it as its user's own steps.
        assert canvas.undo_manager.undo()
        for _ in range(20):
            app.processEvents()
        assert (node.pos().x(), node.pos().y()) == before, "the move is undone first"
        assert canvas.undo_manager.undo()
        b = next(p["value"] for p in control.call("node.describe", uid=uid)["params"] if p["name"] == "B")
        assert b != 7.0, "then the typed value"
    finally:
        control.close()
        canvas.undo_manager.clear()
