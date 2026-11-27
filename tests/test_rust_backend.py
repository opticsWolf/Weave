# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

The Rust engine core (``weave_rs``) against the Python engine.

* **Kernels.**  The native math kernels give the Python ``compute``'s
  result and status text for every operation over a grid of awkward
  values (signed zeros, infinities, NaN, overflow, domain errors).
* **Engine.**  The same graph -- native and Python kernels mixed --
  gives the same outputs, displays, errors and number of compute calls
  as ``weave.engine.headless``.
* **Files.**  A graph saved by either engine loads and runs in the other.
* **Threads.**  Jobs run off-thread; ``run_parallel`` equals ``run``; a
  kernel calling back into its engine gets an error, not a deadlock.

Skipped when the extension is not built (``rust/crates/weave-py``).
"""
from __future__ import annotations

import math
import threading

import pytest

weave_rs = pytest.importorskip("weave_rs")

from typing import Any, ClassVar, Dict  # noqa: E402

from weave.engine.headless import HeadlessNode, connect, run_graph  # noqa: E402
from weave.engine import serializer  # noqa: E402
from weave.engine.rust_backend import RustGraph  # noqa: E402
from weave.library.python_math import (  # noqa: E402
    PythonArithmeticNode, PythonUnaryMathNode, _OPS, _OPS_U,
)
from weave.spec import Display, Execution, Float, Input, NodeDef, Output  # noqa: E402
from weave.spec.headless import build_registry, instantiate  # noqa: E402


class _Ctx:
    def __init__(self) -> None:
        self.displays: Dict[str, Any] = {}

    def display(self, name: str, value: Any) -> None:
        self.displays[name] = value

    def is_cancelled(self) -> bool:
        return False

    def stream(self, *_a: Any, **_k: Any) -> None:
        pass

    def progress(self, _p: int) -> None:
        pass


def _same(a: Any, b: Any) -> bool:
    if isinstance(a, float) and isinstance(b, float) and math.isnan(a) and math.isnan(b):
        return True
    return type(a) is type(b) and a == b and (
        not isinstance(a, float) or math.copysign(1, a) == math.copysign(1, b))


VALUES = [0.0, -0.0, 1.0, -1.0, 2.5, -2.5, 0.5, 3.0, -7.25, 1e-310, 1e300, -1e300,
          math.inf, -math.inf, math.nan, 710.0, 1e20]


# ======================================================================
# Kernels
# ======================================================================

def test_the_arithmetic_kernel_matches_python_compute():
    g = RustGraph(casts=False)
    a = g.add_constant(0.0)
    node = g.add(PythonArithmeticNode)
    assert node.native
    g.connect(a, "out", node, "A")
    logic = PythonArithmeticNode()
    mismatches = []
    for op, _f in _OPS:
        node.set_param("op", op)
        for x in VALUES:
            a.set_param("value", x)
            for y in VALUES:
                node.set_param("B", y)
                ctx = _Ctx()
                want = logic.compute({"A": x, "B": y, "op": op}, ctx)["result"]
                got = node.request("result")
                status = node.displays["status"]
                if isinstance(want, complex):
                    # Documented: the status matches, the native result is NaN.
                    ok = status == ctx.displays["status"] and math.isnan(got)
                elif op == "Hypot" and isinstance(want, float) and math.isfinite(want):
                    ok = got == pytest.approx(want, rel=1e-15) and status == ctx.displays["status"]
                elif (op in ("GCD (int)", "LCM (int)") and math.isfinite(x) and math.isfinite(y)
                      and max(abs(x), abs(y)) >= 2 ** 63):
                    ok = status.startswith("Error: integer too large")  # documented
                elif isinstance(want, int) and abs(want) >= 2 ** 63:
                    ok = got == float(want)              # documented: no big ints
                else:
                    ok = _same(got, want) and status == ctx.displays["status"]
                if not ok:
                    mismatches.append((op, x, y, want, got, ctx.displays["status"], status))
    assert not mismatches, mismatches[:10]


def test_the_unary_kernel_matches_python_compute():
    g = RustGraph(casts=False)
    a = g.add_constant(0.0)
    node = g.add(PythonUnaryMathNode)
    assert node.native
    g.connect(a, "out", node, "val")
    logic = PythonUnaryMathNode()
    mismatches = []
    for op, _f in _OPS_U:
        node.set_param("op", op)
        for x in VALUES:
            a.set_param("value", x)
            ctx = _Ctx()
            want = logic.compute({"val": x, "op": op}, ctx)["result"]
            got = node.request("result")
            status = node.displays["status"]
            if isinstance(want, int) and abs(want) >= 2 ** 63:
                ok = got == float(want)
            else:
                ok = _same(got, want) and status == ctx.displays["status"]
            if not ok:
                mismatches.append((op, x, want, got, ctx.displays["status"], status))
    assert not mismatches, mismatches[:10]


def test_a_native_kernel_reads_python_numbers():
    np = pytest.importorskip("numpy")
    g = RustGraph(casts=False)
    src = g.add_source(["out"], {"out": np.float32(1.5)})
    node = g.add(PythonUnaryMathNode)
    g.connect(src, "out", node, "val")
    node.set_param("op", "Floor")
    assert node.request("result") == 1


# ======================================================================
# Engine: the same graph in both engines
# ======================================================================

class _Counting(NodeDef):
    """y = x * k, counting its runs (a Python kernel in both engines)."""

    execution = Execution.ACTIVE
    inputs = (Input("x", "float"),)
    outputs = (Output("y", "float"),)
    controls = (Float("k", "k", default=2.0), Display("status", default=""))
    runs: ClassVar[int] = 0

    def compute(self, inputs, ctx):
        type(self).runs += 1
        x = inputs.get("x")
        if x == 13.0:
            raise ValueError("unlucky")
        ctx.display("status", f"x={x}")
        return {"y": None if x is None else x * inputs["k"]}


def _python_graph(value: float):
    src = HeadlessNode(outputs=["out"])
    src.set_output("out", value)
    add = instantiate(PythonArithmeticNode)
    add.set_param("op", "Add (A + B)")
    add.set_param("B", 0.5)
    left, right = instantiate(_Counting), instantiate(_Counting)
    right.set_param("k", 3.0)
    tail = instantiate(PythonUnaryMathNode)
    tail.set_param("op", "Round")
    connect(src.output("out"), add.input("A"))
    connect(add.output("result"), left.input("x"))
    connect(add.output("result"), right.input("x"))
    connect(right.output("y"), tail.input("val"))
    return [src, add, left, right, tail]


def _rust_graph(value: float, **kw):
    g = RustGraph(casts=False, **kw)
    src = g.add_source(["out"], {"out": value})
    add = g.add(PythonArithmeticNode)
    add.set_param("op", "Add (A + B)")
    add.set_param("B", 0.5)
    left, right = g.add(_Counting), g.add(_Counting)
    right.set_param("k", 3.0)
    tail = g.add(PythonUnaryMathNode)
    tail.set_param("op", "Round")
    g.connect(src, "out", add, "A")
    g.connect(add, "result", left, "x")
    g.connect(add, "result", right, "x")
    g.connect(right, "y", tail, "val")
    return g, [src, add, left, right, tail]


def _outcome_python(nodes):
    return [({p.name: n._get_cached_value(p.name) for p in n.outputs},
             dict(getattr(n, "displays", {})),
             None if n.last_error is None else str(n.last_error[0]))
            for n in nodes]


def _outcome_rust(g, nodes):
    eng = g.engine
    return [({name: eng.cached(n.id, name) for name, _t in eng.outputs(n.id)},
             {k: v for k, v in eng.displays(n.id).items()},
             None if n.last_error is None else n.last_error[0])
            for n in nodes]


@pytest.mark.parametrize("parallel", [False, True])
def test_a_graph_runs_alike_in_both_engines(parallel):
    _Counting.runs = 0
    py_nodes = _python_graph(4.0)
    run_graph(py_nodes)
    py_runs = _Counting.runs

    _Counting.runs = 0
    g, rs_nodes = _rust_graph(4.0)
    g.run(parallel=parallel, threads=4)
    assert _Counting.runs == py_runs == 2
    assert _outcome_rust(g, rs_nodes) == _outcome_python(py_nodes)
    assert rs_nodes[4].cached("result") == 14          # round(4.5 * 3) = 14 (ties to even)


def test_an_edit_reruns_the_same_nodes_in_both_engines():
    _Counting.runs = 0
    py_nodes = _python_graph(4.0)
    run_graph(py_nodes)
    py_nodes[3].set_param("k", 5.0)                    # only the right branch
    before = _Counting.runs
    run_graph(py_nodes)
    py_delta = _Counting.runs - before

    _Counting.runs = 0
    g, rs_nodes = _rust_graph(4.0)
    g.run()
    rs_nodes[3].set_param("k", 5.0)
    before = _Counting.runs
    g.run()
    assert _Counting.runs - before == py_delta == 1
    assert _outcome_rust(g, rs_nodes) == _outcome_python(py_nodes)


def test_a_python_exception_is_recorded_alike():
    py_nodes = _python_graph(12.5)                     # 12.5 + 0.5 = 13 -> raises
    run_graph(py_nodes)
    g, rs_nodes = _rust_graph(12.5)
    g.run()
    assert _outcome_rust(g, rs_nodes) == _outcome_python(py_nodes)
    message, traceback, exc = rs_nodes[2].last_error
    assert message == "unlucky" and isinstance(exc, ValueError)
    assert "raise ValueError" in traceback
    assert rs_nodes[2].state == "ERROR" and rs_nodes[2].is_dirty


def test_python_objects_cross_unchanged():
    marker = object()

    class Emit:
        def compute(self, inputs, ctx):
            return {"out": marker}

    class Check:
        def compute(self, inputs, ctx):
            return {"same": inputs["x"] is marker}

    g = RustGraph(casts=False)
    e = g.engine.add_python_node(Emit(), "Emit", [], [("out", "any")], [])
    c = g.engine.add_python_node(Check(), "Check", [("x", "any")], [("same", "bool")], [])
    g.engine.connect(e, "out", c, "x")
    assert g.engine.request(c, "same") is True
    assert g.engine.request(e, "out") is marker


# ======================================================================
# Casts (canvas behaviour)
# ======================================================================

def test_casts_follow_the_port_registry():
    class Emit:
        def __init__(self, v):
            self.v = v

        def compute(self, inputs, ctx):
            return {"out": self.v}

    class Echo:
        def compute(self, inputs, ctx):
            return {"out": inputs["x"]}

    g = RustGraph()                                     # casts on
    eng = g.engine
    i = eng.add_python_node(Emit(3), "I", [], [("out", "int")], [])
    f = eng.add_python_node(Echo(), "F", [("x", "float")], [("out", "any")], [])
    eng.connect(i, "out", f, "x", True)
    assert eng.request(f, "out") == 3.0 and isinstance(eng.request(f, "out"), float)

    lst = eng.add_python_node(Emit([1, 2]), "L", [], [("out", "list")], [])
    t = eng.add_python_node(Echo(), "T", [("x", "tuple")], [("out", "any")], [])
    eng.connect(lst, "out", t, "x", True)               # List -> Tuple: a Python converter
    assert eng.request(t, "out") == (1, 2)
    to_int = eng.add_python_node(Echo(), "N", [("x", "int")], [("out", "any")], [])
    fl = eng.add_python_node(Emit(1.5), "Fl", [], [("out", "float")], [])
    with pytest.raises(ValueError):                     # Float -> Int: refused
        eng.connect(fl, "out", to_int, "x", True)


# ======================================================================
# Files cross between engines
# ======================================================================

def test_a_python_file_runs_on_the_rust_engine():
    py_nodes = _python_graph(2.0)
    data = serializer.save_graph(py_nodes)
    run_graph(py_nodes)
    g = RustGraph.load(data, [PythonArithmeticNode, PythonUnaryMathNode, _Counting], casts=False)
    g.run()
    assert [n.class_name for n in g.nodes] == [type(n).__name__ for n in py_nodes]
    assert _outcome_rust(g, g.nodes) == _outcome_python(py_nodes)


def test_a_rust_file_runs_on_the_python_engine():
    g, rs_nodes = _rust_graph(6.0)
    g.run()
    data = g.save()
    registry = build_registry(PythonArithmeticNode, PythonUnaryMathNode, _Counting)
    registry["HeadlessNode"] = HeadlessNode
    py_nodes = serializer.load_graph(data, registry)
    run_graph(py_nodes)
    assert _outcome_python(py_nodes) == _outcome_rust(g, rs_nodes)
    assert serializer.save_graph(py_nodes) == data


# ======================================================================
# Threads
# ======================================================================

def test_a_job_runs_on_a_worker_thread():
    g, nodes = _rust_graph(1.0)
    eng = g.engine
    job = eng.prepare(nodes[1].id)                     # gathers upstream on this thread
    assert job.inputs()["A"] == 1.0
    worker = threading.Thread(target=job.run)
    worker.start()
    worker.join()
    eng.finish(job)
    assert eng.cached(nodes[1].id, "result") == 1.5


def test_native_kernels_run_in_parallel_without_the_gil():
    g = RustGraph(casts=False)
    workers = []
    for k in range(8):
        n = g.add("weave.demo.busy")
        n.set_param("x", float(k))
        n.set_param("iterations", 200_000)
        workers.append(n)
    g.run(parallel=True, threads=4)
    seq = RustGraph(casts=False)
    expect = []
    for k in range(8):
        n = seq.add("weave.demo.busy")
        n.set_param("x", float(k))
        n.set_param("iterations", 200_000)
        expect.append(n)
    seq.run()
    assert [w.cached("result") for w in workers] == [e.cached("result") for e in expect]


def test_a_kernel_calling_its_engine_gets_an_error_not_a_deadlock():
    g = RustGraph(casts=False)
    eng = g.engine

    class Reentrant:
        def compute(self, inputs, ctx):
            eng.node_ids()
            return {}

    n = eng.add_python_node(Reentrant(), "R", [], [], [])
    eng.evaluate(n)
    assert eng.last_error(n)[0] == "engine busy"


def test_a_deep_pull_is_correct():
    """The Python engine's pull recurses: past ~200 nodes the recursion
    limit is hit mid-pull, caught as a compute error, and the pull
    returns a wrong value.  The Rust pull is a loop."""
    g = RustGraph(casts=False)
    last = g.add_constant(1.0)
    port = "out"
    for _ in range(5000):
        node = g.add(PythonArithmeticNode)                 # Add (A + B), B = 1.0
        g.connect(last, port, node, "A")
        last, port = node, "result"
    assert last.request("result") == 5001.0


# ======================================================================
# weave.sdk.worker (weave-node 1.3) & numpy/polars cross-backend parity
# ======================================================================

def _spawn_worker(target):
    import os
    import subprocess
    import sys

    root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    env = {**os.environ, "PYTHONPATH": root, "PYTHONUNBUFFERED": "1", "PYTHONDONTWRITEBYTECODE": "1"}
    return subprocess.Popen(
        [sys.executable, "-m", "weave.sdk.worker", str(target)],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=None,
        cwd=root,
        env=env,
    )


def _read_until_terminal(wire, stdout, terminal_ops):
    events = []
    while True:
        frame = wire.read_frame(stdout)
        assert frame is not None, "worker closed stdout unexpectedly"
        header, payload = frame
        if header.get("op") in terminal_ops:
            return events, (header, payload)
        events.append((header, payload))


def test_worker_1_3_protocol_handshake_streaming_display_pulse_and_hooks(tmp_path):
    import json
    from weave.sdk import wire

    node_file = tmp_path / "worker_13_nodes.py"
    node_file.write_text(
        '''\
from weave.registry import register_node
from weave.spec import Action, Choice, Display, Dynamic, Float, Input, NodeDef, Output, Structure

@register_node
class WorkerParity13(NodeDef):
    """Test node exercising weave-node 1.3 worker ops."""
    node_class = "Test"
    resident = True
    structure_keys = ("mode",)
    controls = (
        Choice("mode", options=(("Alpha", "alpha"), ("Beta", "beta")), default="alpha"),
        Dynamic(),
        Display("md_out", "Markdown", format="markdown"),
        Display("status", "Status"),
        Action("btn_go", "Go", on_click="handle_go"),
    )
    outputs = (Output("summary", "json"), Output("done", "exec"))

    def __init__(self):
        super().__init__()
        self.calls = 0

    def structure(self, facts):
        if facts.get("mode", "alpha") == "alpha":
            return Structure(inputs=(Input("x", "float"),), outputs=(Output("y", "float"),), controls=(Float("k", default=2.0),))
        return Structure(inputs=(Input("x", "float"),), outputs=(Output("y", "float"),), controls=(Float("k", default=5.0),))

    def get_state(self):
        return {"calls": self.calls} if self.calls else {}

    def set_state(self, state):
        self.calls = int((state or {}).get("calls", 0))

    def handle_go(self, ui):
        self.calls += 10
        ui.display("md_out", f"cur={ui.get('mode')};cached={ui.cached('y')}")
        ui.set("mode", "beta")
        ui.set_enabled("k", False)
        ui.set_label("btn_go", "Done")
        ui.set_busy(True)
        ui.pulse("done", {"ok": True})
        ui.execute()

    def on_finished(self, ui):
        ui.display("status", f"finished:{ui.cached('y')}")

    def compute(self, inputs, ctx):
        self.calls += 1
        ctx.display("md_out", f"mode={inputs.get('mode')}")
        ctx.stream("summary", {"step": 1, "calls": self.calls})
        ctx.progress(50, "halfway")
        ctx.progress_labeled(0.75, "almost")
        ctx.pulse("done")
        y = float(inputs.get("x") or 0.0) * float(inputs.get("k", 2.0))
        return {"summary": {"calls": self.calls}, "done": True, "y": y}
''',
        encoding="utf-8",
    )

    proc = _spawn_worker(node_file)
    try:
        hello, _ = wire.read_frame(proc.stdout)
        assert hello["op"] == "hello"
        assert hello["revision"] == "weave-node 1.3"

        wire.write_frame(proc.stdin, {"op": "describe"})
        decls, _ = wire.read_frame(proc.stdout)
        assert decls["op"] == "declarations"
        assert decls["declarations"][0]["kind"] == "WorkerParity13"

        wire.write_frame(proc.stdin, {"op": "facts", "kind": "WorkerParity13", "values": [["mode", {"text": "alpha"}]], "state": None})
        facts_resp, _ = wire.read_frame(proc.stdout)
        assert facts_resp == {"op": "facts_result", "facts": {"mode": "alpha"}}

        wire.write_frame(proc.stdin, {"op": "structure", "kind": "WorkerParity13", "facts": {"mode": "beta"}, "state": None})
        struct_resp, _ = wire.read_frame(proc.stdout)
        assert struct_resp["op"] == "structure_result"
        assert struct_resp["structure"]["controls"][0]["default"] == 5.0

        wire.write_frame(
            proc.stdin,
            {
                "op": "compute",
                "kind": "WorkerParity13",
                "instance": 7,
                "inputs": [["x", {"float": 3.5}]],
                "params": {"mode": "alpha", "k": 2.0},
                "state": None,
            },
        )
        events, (res_hdr, res_pay) = _read_until_terminal(wire, proc.stdout, ("result", "error"))
        assert res_hdr["op"] == "result"
        outputs = dict(wire.read_values(res_hdr["outputs"], res_pay))
        assert outputs["y"] == 7.0
        assert outputs["summary"] == {"calls": 1}

        ops = [h["op"] for h, _ in events]
        assert ops == ["display", "stream", "progress", "progress", "pulse", "set_state"]
        assert events[0][0]["name"] == "md_out"
        assert wire.read_value(events[0][0]["value"], events[0][1]) == "mode=alpha"
        assert events[1][0]["port"] == "summary"
        assert wire.read_value(events[1][0]["value"], events[1][1]) == {"step": 1, "calls": 1}
        assert events[2][0] == {"op": "progress", "done": 0.5, "message": "halfway"}
        assert events[3][0] == {"op": "progress", "done": 0.75, "message": "almost"}
        assert events[4][0] == {"op": "pulse", "port": "done"}
        assert json.loads(events[5][0]["state"]) == {"calls": 1}

        wire.write_frame(
            proc.stdin,
            {
                "op": "on_action",
                "kind": "WorkerParity13",
                "instance": 7,
                "action": "btn_go",
                "params": {"mode": "alpha"},
                "cached": [["y", {"float": 7.0}]],
                "state": None,
            },
        )
        act_hdr, act_pay = wire.read_frame(proc.stdout)
        assert act_hdr["op"] == "hook_result"
        assert json.loads(act_hdr["state"]) == {"calls": 11}
        eff_kinds = [e["kind"] for e in act_hdr["effects"]]
        assert eff_kinds == ["display", "set", "enabled", "label", "busy", "pulse", "execute"]
        assert wire.read_value(act_hdr["effects"][0]["value"], act_pay) == "cur=alpha;cached=7.0"
        assert wire.read_value(act_hdr["effects"][5]["value"], act_pay) == {"ok": True}

        wire.write_frame(
            proc.stdin,
            {
                "op": "on_finished",
                "kind": "WorkerParity13",
                "instance": 7,
                "params": {"mode": "alpha"},
                "cached": [["y", {"float": 7.0}]],
                "state": None,
            },
        )
        fin_hdr, fin_pay = wire.read_frame(proc.stdout)
        assert fin_hdr["op"] == "hook_result"
        assert fin_hdr["effects"][0]["kind"] == "display"
        assert wire.read_value(fin_hdr["effects"][0]["value"], fin_pay) == "finished:7.0"

        wire.write_frame(proc.stdin, {"op": "bye"})
        proc.stdin.close()
        assert proc.wait(timeout=10) == 0
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.wait(timeout=5)


def test_worker_1_3_serves_polars_package_dataframe_display_and_action():
    import os
    pytest.importorskip("polars")
    from weave.sdk import wire

    root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    polars_init = os.path.join(root, "weave", "plugins", "polars", "__init__.py")
    proc = _spawn_worker(polars_init)
    try:
        hello, _ = wire.read_frame(proc.stdout)
        assert hello["revision"] == "weave-node 1.3"

        wire.write_frame(proc.stdin, {"op": "describe"})
        decls, _ = wire.read_frame(proc.stdout)
        kinds = sorted(d["kind"] for d in decls["declarations"])
        assert kinds == ["PolarsExcelReaderNode", "PolarsExcelWriterNode", "PolarsTableViewNode"]

        out = wire.Outgoing()
        table_wire = out.value({"a": [1, 2], "b": ["x", "y"]})
        wire.write_frame(
            proc.stdin,
            {
                "op": "compute",
                "kind": "PolarsTableViewNode",
                "inputs": [["table", table_wire]],
                "params": {},
                "state": None,
            },
            bytes(out.payload),
        )
        events, (res_hdr, _) = _read_until_terminal(wire, proc.stdout, ("result", "error"))
        assert res_hdr["op"] == "result"
        displays = {
            h["name"]: wire.read_value(h["value"], p)
            for h, p in events
            if h.get("op") == "display"
        }
        assert displays["table_data"] == {"columns": ["a", "b"], "rows": [[1, "x"], [2, "y"]]}
        assert displays["shape"] == "2 rows × 2 cols"

        # PolarsExcelWriterNode Action("btn_save", on_click="save") -> ui.execute()
        wire.write_frame(
            proc.stdin,
            {
                "op": "on_action",
                "kind": "PolarsExcelWriterNode",
                "instance": None,
                "action": "btn_save",
                "params": {},
                "cached": [],
                "state": None,
            },
        )
        act_hdr, _ = wire.read_frame(proc.stdout)
        assert act_hdr["op"] == "hook_result"
        assert act_hdr["effects"] == [{"kind": "execute"}]

        wire.write_frame(proc.stdin, {"op": "bye"})
        proc.stdin.close()
        assert proc.wait(timeout=10) == 0
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.wait(timeout=5)


def test_numpy_and_polars_cross_backend_parity():
    np = pytest.importorskip("numpy")
    pl = pytest.importorskip("polars")

    from weave.plugins.numpy.nodes.arithmetic import NumpyArithmeticNode
    from weave.plugins.numpy.nodes.slicer import NumpyArraySlicerNode
    from weave.plugins.numpy.nodes.tableview import NumpyTableViewNode
    from weave.plugins.polars.nodes.tableview import PolarsTableViewNode

    # 1. NumpyArithmeticNode across Python Headless vs RustGraph
    py_arith = instantiate(NumpyArithmeticNode)
    py_arith.set_param("op", "Multiply (A * B)")
    src_a = HeadlessNode(outputs=["out"])
    src_b = HeadlessNode(outputs=["out"])
    arr_a = np.array([1.0, 2.0, 3.0])
    arr_b = np.array([4.0, 5.0, 6.0])
    src_a.set_output("out", arr_a)
    src_b.set_output("out", arr_b)
    connect(src_a.output("out"), py_arith.input("A"))
    connect(src_b.output("out"), py_arith.input("B"))
    py_arith.request_data("result")
    want_arr = py_arith._get_cached_value("result")

    g = RustGraph(casts=False)
    ra = g.add_source(["out"], {"out": arr_a})
    rb = g.add_source(["out"], {"out": arr_b})
    r_arith = g.add(NumpyArithmeticNode)
    r_arith.set_param("op", "Multiply (A * B)")
    g.connect(ra, "out", r_arith, "A")
    g.connect(rb, "out", r_arith, "B")
    got_arr = r_arith.request("result")
    np.testing.assert_allclose(got_arr, want_arr)

    # 2. NumpyArraySlicerNode dynamic facts/structure + slicing across Headless vs RustGraph
    mat = np.arange(12, dtype=np.float64).reshape(3, 4)
    py_slicer = instantiate(NumpyArraySlicerNode)
    src_m = HeadlessNode(outputs=["out"])
    src_m.set_output("out", mat)
    connect(src_m.output("out"), py_slicer.input("A"))
    py_slicer.request_data("result")
    assert py_slicer.facts == {"shape": [3, 4]}
    py_slicer.set_param("mode_0", "Index")
    py_slicer.set_param("idx_0", 1)
    py_slicer.request_data("result")
    want_slice = py_slicer._get_cached_value("result")

    g2 = RustGraph(casts=False)
    rm = g2.add_source(["out"], {"out": mat})
    r_slicer = g2.add(NumpyArraySlicerNode)
    g2.connect(rm, "out", r_slicer, "A")
    r_slicer.request("result")
    assert g2.engine.facts(r_slicer.id) == {"shape": [3, 4]}
    r_slicer.set_param("mode_0", "Index")
    r_slicer.set_param("idx_0", 1)
    got_slice = r_slicer.request("result")
    np.testing.assert_allclose(got_slice, want_slice)

    # 3. NumpyTableViewNode & PolarsTableViewNode displays across Headless vs RustGraph
    py_np_tbl = instantiate(NumpyTableViewNode)
    src_t = HeadlessNode(outputs=["out"])
    src_t.set_output("out", mat)
    connect(src_t.output("out"), py_np_tbl.input("A"))
    py_np_tbl.evaluate()

    g3 = RustGraph(casts=False)
    rt = g3.add_source(["out"], {"out": mat})
    r_np_tbl = g3.add(NumpyTableViewNode)
    g3.connect(rt, "out", r_np_tbl, "A")
    g3.run()
    np.testing.assert_allclose(r_np_tbl.displays["table_data"], py_np_tbl.displays["table_data"])

    df = pl.DataFrame({"x": [1, 2], "y": [3.0, 4.0]})
    py_pl_tbl = instantiate(PolarsTableViewNode)
    src_df = HeadlessNode(outputs=["out"])
    src_df.set_output("out", df)
    connect(src_df.output("out"), py_pl_tbl.input("table"))
    py_pl_tbl.evaluate()

    g4 = RustGraph(casts=False)
    rdf = g4.add_source(["out"], {"out": df})
    r_pl_tbl = g4.add(PolarsTableViewNode)
    g4.connect(rdf, "out", r_pl_tbl, "table")
    g4.run()
    assert r_pl_tbl.displays["shape"] == py_pl_tbl.displays["shape"] == "2 rows × 2 cols"
    assert r_pl_tbl.displays["table_data"].equals(df)
