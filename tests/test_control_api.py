# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

The control API from Python (``weave-control 1.0``, manifest P3).

The API is Rust (``weave_rs.ControlServer``); Python lends it a Weave:

* a headless document, in this process (:class:`weave.control.LocalControl`)
  or as a child process over stdio, TCP or MCP (``python -m weave.control``)
  -- which never imports Qt for declarative nodes;
* a canvas (:mod:`weave.canvas.rust_control`), whose client edits the scene
  follows and whose undo stack holds them as the user's own.
"""
from __future__ import annotations

import json
import os
import subprocess
import sys
import textwrap
import time

import pytest

weave_rs = pytest.importorskip("weave_rs")
if not hasattr(weave_rs, "ControlServer"):
    pytest.skip("weave_rs without the control API", allow_module_level=True)

from weave.control import (CONTRACT, REVISION, ControlClient, ControlError,  # noqa: E402
                           LocalControl, headless_document, to_json)

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))

#: Declarative nodes with no Qt in them, for a child that must not import Qt.
DEFS = textwrap.dedent('''
    from typing import Any, Dict
    from weave.registry import register_node
    from weave.spec import ComputeContext, Float, Input, NodeDef, Output

    @register_node
    class ControlSource(NodeDef):
        """A number."""
        node_description = "A number"
        outputs = (Output("out", "float"),)
        controls = (Float("value", "Value", default=1.0),)

        def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
            return {"out": float(inputs.get("value", 0.0))}

    @register_node
    class ControlScale(NodeDef):
        """A number times a factor."""
        node_description = "A number times a factor"
        inputs = (Input("x", "float"),)
        outputs = (Output("y", "float"),)
        controls = (Float("k", "Factor", default=2.0),)

        def compute(self, inputs: Dict[str, Any], ctx: ComputeContext) -> Dict[str, Any]:
            return {"y": float(inputs.get("x") or 0.0) * float(inputs.get("k", 1.0))}
''')

#: A PySide6 that refuses to load: the child proves it never needs Qt.
NO_QT = "raise ImportError('Qt is not allowed in a headless control server', name='PySide6')\n"


@pytest.fixture
def defs(tmp_path):
    (tmp_path / "control_defs.py").write_text(DEFS)
    blocked = tmp_path / "blocked"
    (blocked / "PySide6").mkdir(parents=True)
    (blocked / "PySide6" / "__init__.py").write_text(NO_QT)
    env = dict(os.environ)
    env["PYTHONPATH"] = os.pathsep.join([str(blocked), str(tmp_path), ROOT])
    env.pop("QT_QPA_PLATFORM", None)
    return env


def _build(call):
    """Constant 21 into "times two": the graph every test checks."""
    a = call("node.add", kind="weave.core.constant", params={"value": 21.0})["uid"]
    m = call("node.add", kind="PythonArithmeticNode", pos=[200, 0], title="Times two",
             params={"op": "Multiply (A * B)", "B": 2.0})["uid"]
    call("wire.connect", src=a, output="out", dst=m, input="A", check_types=False)
    return a, m


# ── in process ───────────────────────────────────────────────────────────

@pytest.fixture
def local():
    return LocalControl(headless_document(["weave.library.python_math"]))


def test_a_headless_document_builds_evaluates_and_undoes_through_the_api(local):
    hello = local.call("weave.handshake", client="test", revision=REVISION)
    assert (hello["contract"], hello["revision"]) == (CONTRACT, REVISION)
    a, m = _build(local.call)
    graph = local.call("graph.describe")
    assert [n["title"] for n in graph["nodes"]] == ["Constant", "Times two"]
    assert graph["wires"] == [[a, "out", m, "A"]]
    assert local.call("node.request", uid=m, port="result")["value"] == 42.0
    local.call("param.set", uid=m, name="B", value=3.0)
    assert local.call("node.request", uid=m, port="result")["value"] == 63.0
    assert local.call("history.undo")["done"]
    assert local.call("node.request", uid=m, port="result")["value"] == 42.0
    state = local.call("history.state")
    assert state["can_redo"] and state["undo_label"] == "Connect"


def test_refusals_carry_their_code(local):
    with pytest.raises(ControlError) as err:
        local.call("node.describe", uid="nope")
    assert err.value.code == ControlError.DOCUMENT and "nope" in err.value.message
    with pytest.raises(ControlError) as err:
        local.call("no.such.method")
    assert err.value.code == ControlError.METHOD_NOT_FOUND
    with pytest.raises(ControlError) as err:
        local.call("weave.handshake", revision="2.0")
    assert err.value.code == ControlError.REVISION


def test_kinds_are_declarations_and_values_travel_as_json(local):
    kinds = {d["kind"]: d for d in local.call("graph.kinds")["kinds"]}
    assert kinds["PythonArithmeticNode"]["format"].startswith("weave-declaration")
    np = pytest.importorskip("numpy")
    assert to_json(np.arange(3.0)) == {"$type": "ndarray", "dtype": "float64", "shape": [3],
                                       "data": [0.0, 1.0, 2.0]}
    assert to_json(np.float32(1.5)) == 1.5


def test_a_numpy_array_in_a_table_display_is_read_by_window():
    """The engine carries a NumPy array as a host object: a table display
    holding one is still described by its size and read by window."""
    pytest.importorskip("numpy")
    doc = headless_document(["weave.plugins.numpy.nodes.range", "weave.plugins.numpy.nodes.tableview"],
                            bundled=True)
    grid = doc.add("NumpyRange2DNode", (0.0, 0.0))
    doc.add("NumpyTableViewNode", (300.0, 0.0))
    table = doc.add("NumpyTableViewNode", (300.0, 300.0))
    doc.connect(grid, "array", table, "A")
    doc.settle(40)
    control = LocalControl(doc, drafts=True)
    assert control.call("graph.evaluate")["errors"] == []
    views = [n["uid"] for n in control.call("graph.describe")["nodes"] if n["kind"] == "NumpyTableViewNode"]
    shown = {uid: control.call("node.describe", uid=uid)["displays"]["table_data"] for uid in views}
    fed = next(uid for uid, d in shown.items() if isinstance(d, dict))
    assert shown[fed]["$table"] == {"rows": 10, "cols": 10, "shape": [10, 10], "dtype": "float64", "columns": []}
    window = control.call("node.table", uid=fed, name="table_data", row=2, rows=2, column=8)
    assert (window["rows"], window["cols"], window["columns"]) == (10, 10, ["8", "9"])
    assert window["cells"] == [["2", "2"], ["3", "3"]]
    empty = next(uid for uid in views if uid != fed)
    assert control.call("node.table", uid=empty, name="table_data")["rows"] == 0


def test_a_dynamic_node_is_described_with_the_rows_of_its_shape():
    """``node.describe`` (draft) sends a dynamic node's rows for its shape
    now, the ``dynamic`` marker replaced; a static node sends none."""
    pytest.importorskip("numpy")
    doc = headless_document(["weave.plugins.numpy.nodes.range_nd", "weave.plugins.numpy.nodes.range"], bundled=True)
    doc.add("NumpyRangeNDNode", (0.0, 0.0))
    doc.add("NumpyRange1DNode", (300.0, 0.0))
    doc.settle(20)
    control = LocalControl(doc, drafts=True)
    uids = {n["kind"]: n["uid"] for n in control.call("graph.describe")["nodes"]}
    nd = uids["NumpyRangeNDNode"]

    def named():
        rows = control.call("node.describe", uid=nd)["controls"]
        assert all(r["kind"] != "dynamic" for r in rows)
        return [r["name"] for r in rows if r.get("name")]

    assert [n for n in named() if n[-1].isdigit()] == ["Start 0", "Stop 0", "Step 0", "Num 0"]
    control.call("param.set", uid=nd, name="dims", value=2)
    assert [n for n in named() if n.endswith("1")] == ["Start 1", "Stop 1", "Step 1", "Num 1"]
    row = next(r for r in control.call("node.describe", uid=nd)["controls"] if r.get("name") == "Start 1")
    assert (row["kind"], row["role"], row["decimals"]) == ("float", "BIDIRECTIONAL", 2)
    control.call("param.set", uid=nd, name="dims", value=1)
    assert "Start 1" not in named()
    assert "controls" not in control.call("node.describe", uid=uids["NumpyRange1DNode"])


def test_a_session_saved_through_the_api_loads_back(local, monkeypatch):
    a, m = _build(local.call)
    text = local.call("session.save")["text"]
    other = LocalControl(headless_document(["weave.library.python_math"]))
    loaded = other.call("session.load", text=text)
    assert {n["uid"] for n in loaded["nodes"]} == {a, m}
    assert other.call("node.request", uid=m, port="result")["value"] == 42.0


# ── a child process ──────────────────────────────────────────────────────

def test_a_child_serves_stdio_without_ever_importing_qt(defs):
    with ControlClient.spawn(["control_defs"], env=defs, cwd=ROOT) as client:
        assert client.server_info["contract"] == CONTRACT
        kinds = {d["kind"] for d in client.call("graph.kinds")["kinds"]}
        assert {"ControlSource", "ControlScale"} <= kinds
        client.subscribe()
        src = client.call("node.add", kind="ControlSource", params={"value": 4.0})["uid"]
        dst = client.call("node.add", kind="ControlScale", params={"k": 2.5})["uid"]
        client.call("wire.connect", src=src, output="out", dst=dst, input="x")
        assert client.call("node.request", uid=dst, port="y")["value"] == 10.0
        assert any(e["kind"] == "node_added" and e["uid"] == dst for e in client.events), \
            "a subscriber is pushed what changed"
    assert client.process.returncode == 0


def test_a_child_serves_tcp_and_mcp(defs):
    proc = subprocess.Popen([sys.executable, "-m", "weave.control", "serve", "--load", "control_defs",
                             "--tcp", "127.0.0.1:0"], cwd=ROOT, env=defs, stderr=subprocess.PIPE,
                            stdout=subprocess.DEVNULL, text=True)
    try:
        line = ""
        deadline = time.monotonic() + 60
        while "listening on" not in line and time.monotonic() < deadline:
            line = proc.stderr.readline()
            if not line and proc.poll() is not None:
                break
        assert "listening on" in line, line
        host, port = line.rsplit(" ", 1)[1].strip().rsplit(":", 1)
        with ControlClient.connect(host, int(port)) as first, ControlClient.connect(host, int(port)) as second:
            uid = first.call("node.add", kind="ControlSource")["uid"]
            assert [n["uid"] for n in second.call("graph.describe")["nodes"]] == [uid], \
                "clients share one graph"
    finally:
        proc.kill()
        proc.wait(timeout=10)

    mcp = subprocess.Popen([sys.executable, "-m", "weave.control", "serve", "--mcp", "--load", "control_defs"],
                           cwd=ROOT, env=defs, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
    try:
        def ask(i, method, params=None):
            mcp.stdin.write(json.dumps({"jsonrpc": "2.0", "id": i, "method": method,
                                        "params": params or {}}) + "\n")
            mcp.stdin.flush()
            return json.loads(mcp.stdout.readline())
        init = ask(1, "initialize", {"protocolVersion": "2025-06-18"})
        assert init["result"]["serverInfo"]["name"] == "weave"
        tools = {t["name"] for t in ask(2, "tools/list")["result"]["tools"]}
        assert {"node_add", "wire_connect", "node_request", "graph_describe"} <= tools
        added = ask(3, "tools/call", {"name": "node_add", "arguments": {"kind": "ControlSource"}})
        assert added["result"]["isError"] is False
        refused = ask(4, "tools/call", {"name": "node_describe", "arguments": {"uid": "nope"}})
        assert refused["result"]["isError"] is True
    finally:
        mcp.stdin.close()
        mcp.wait(timeout=30)


# ── a canvas ─────────────────────────────────────────────────────────────

@pytest.fixture
def canvas_control(monkeypatch):
    pytest.importorskip("PySide6.QtWidgets", reason="Qt required")
    os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
    from PySide6.QtWidgets import QApplication
    QApplication.instance() or QApplication([])
    monkeypatch.setenv("WEAVE_RUST_UNDO", "1")
    monkeypatch.setenv("WEAVE_RUST_CANVAS", "1")
    from weave.canvas import rust_canvas
    if not rust_canvas.available():
        pytest.skip("weave_rs is not built")
    from weave.library.python_math import PythonArithmeticNode
    from weave.spec.registration import canvas_class
    canvas_class(PythonArithmeticNode)        # registered with the canvas class
    from weave.canvas.core import Canvas
    from weave.canvas.rust_control import serve_canvas
    canvas = Canvas()
    control = serve_canvas(canvas)
    yield canvas, control
    control.close()
    canvas.undo_manager.clear()


def _settle(seconds=0.3):
    from PySide6.QtCore import QCoreApplication
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        QCoreApplication.processEvents()
        time.sleep(0.005)


def test_a_client_edits_the_canvas_and_the_user_undoes_it(canvas_control):
    canvas, control = canvas_control
    a = control.call("node.add", kind="PythonArithmeticNode", pos=[0, 0], params={"B": 4.0})["uid"]
    b = control.call("node.add", kind="PythonArithmeticNode", pos=[300, 0], title="Second")["uid"]
    _settle()
    engine = canvas.canvas_engine
    na, nb = engine.node_of(a), engine.node_of(b)
    assert na is not None and nb is not None, "the scene shows the nodes a client added"
    assert [p.name for p in na.inputs] == ["A", "B"], "the engine node has the canvas node's ports"
    assert na._widget_core.get_port_value("B") == 4.0, "the widget shows the value the client set"
    assert nb._get_title_text() == "Second"
    control.call("wire.connect", src=a, output="result", dst=b, input="A")
    _settle()
    assert len(nb.inputs[0].connected_traces) == 1, "the scene draws the wire"
    control.call("param.set", uid=b, name="B", value=0.5)
    _settle()
    # a waits for its own A (0.0), so b is 0 + 0.5, pulled through the canvas.
    assert control.call("node.request", uid=b, port="result")["value"] == 0.5

    manager = canvas.undo_manager
    assert manager.next_undo_description == "Change 'B'", "a client's edit is on the canvas's stack"
    manager.undo()
    _settle()
    assert nb._widget_core.get_port_value("B") == 1.0, "Ctrl+Z undoes the client's edit"
    control.call("history.undo")
    _settle()
    assert not nb.inputs[0].connected_traces, "the API's undo is the canvas's"


def test_the_client_reads_what_the_user_did(canvas_control):
    canvas, control = canvas_control
    uid = control.call("node.add", kind="PythonArithmeticNode")["uid"]
    _settle()
    node = canvas.canvas_engine.node_of(uid)
    node._widget_core.apply_port_value("B", 7.0, user_edit=True)
    node.setPos(120, 80)
    _settle()
    described = control.call("node.describe", uid=uid)
    assert next(p for p in described["params"] if p["name"] == "B")["value"] == 7.0
    assert described["pos"] == [120.0, 80.0]
    kinds = [e["kind"] for e in control.call("events.take")["events"]]
    assert "node_added" in kinds and "history" in kinds


def test_a_canvas_evaluates_by_itself_so_graph_start_starts_nothing(canvas_control):
    """GPUI calls ``graph.start`` (1.1-draft) on every poll; the Qt canvas
    runs its own workers, so the control computes nothing in its place."""
    from weave.canvas.core import Canvas
    from weave.canvas.rust_control import serve_canvas
    canvas = Canvas()
    control = serve_canvas(canvas, drafts=True)
    try:
        control.call("node.add", kind="PythonArithmeticNode")
        _settle()
        out = control.call("graph.start")
        assert out == {"started": [], "finished": [], "running": [], "host": True}
    finally:
        control.close()
        canvas.undo_manager.clear()


def test_a_refused_canvas_edit_leaves_nothing_behind(canvas_control):
    canvas, control = canvas_control
    before = canvas.undo_manager._h.undo_len
    with pytest.raises(ControlError):
        control.call("node.add", kind="NoSuchNode")
    with pytest.raises(ControlError):
        control.call("graph.apply", label="half", ops=[
            {"op": "add_node", "uid": "u-1", "kind": "PythonArithmeticNode"},
            {"op": "set_param", "uid": "u-1", "name": "nope", "value": 1}])
    _settle()
    assert canvas.undo_manager._h.undo_len == before
    assert canvas.canvas_engine.nodes() == [], "the half-applied edit was put back"


def test_a_tcp_client_is_served_on_the_gui_thread(canvas_control):
    import threading
    canvas, control = canvas_control
    host, port = control.listen_tcp("127.0.0.1:0")
    result: dict = {}

    def client():
        try:
            with ControlClient.connect(host, port) as remote:
                result["uid"] = remote.call("node.add", kind="PythonArithmeticNode", pos=[10, 20])["uid"]
                result["nodes"] = remote.call("graph.describe")["nodes"]
        except Exception as exc:  # noqa: BLE001 - reported below
            result["error"] = exc

    thread = threading.Thread(target=client)
    thread.start()
    from PySide6.QtCore import QCoreApplication
    deadline = time.monotonic() + 20
    while thread.is_alive() and time.monotonic() < deadline:
        QCoreApplication.processEvents()      # the QTimer polls the server
        time.sleep(0.005)
    thread.join(timeout=1)
    assert "error" not in result, result.get("error")
    assert canvas.canvas_engine.node_of(result["uid"]) is not None
    assert [n["pos"] for n in result["nodes"]] == [[10.0, 20.0]]
