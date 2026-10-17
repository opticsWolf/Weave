# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: LGPL-3.0-only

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
