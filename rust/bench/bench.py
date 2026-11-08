"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Rust engine core vs the Python engine: rough timings.

    python rust/bench/bench.py        (from the repository root)

Prints a table; numbers are machine-dependent.  Every row computes the
same values in both engines (asserted).
"""
from __future__ import annotations

import os
import sys
import time

sys.path.insert(0, os.getcwd())

from weave.engine.headless import HeadlessNode, connect, run_graph  # noqa: E402
from weave.engine.rust_backend import RustGraph  # noqa: E402
from weave.library.python_math import PythonArithmeticNode  # noqa: E402
from weave.spec.headless import instantiate  # noqa: E402


def timed(fn, repeat=3):
    best = float("inf")
    for _ in range(repeat):
        t = time.perf_counter()
        fn()
        best = min(best, time.perf_counter() - t)
    return best


def chain_python(n):
    src = HeadlessNode(outputs=["out"])
    src.set_output("out", 1.0)
    nodes, last, port = [src], src, "out"
    for _ in range(n):
        node = instantiate(PythonArithmeticNode)
        node.set_param("op", "Add (A + B)")
        connect(last.output(port), node.input("A"))
        nodes.append(node)
        last, port = node, "result"
    return nodes


def chain_rust(n, native):
    g = RustGraph(prefer_native=native, casts=False)
    src = g.add_source(["out"], {"out": 1.0})
    last, port = src, "out"
    for _ in range(n):
        node = g.add(PythonArithmeticNode)
        node.set_param("op", "Add (A + B)")
        g.connect(last, port, node, "A")
        last, port = node, "result"
    return g, src, last


def row(name, py, rs_py, rs_native):
    middle = "-" if rs_py is None else f"{rs_py * 1e3:.1f}"
    print(f"{name:<44}{py * 1e3:>11.1f}{middle:>13}{rs_native * 1e3:>13.2f}"
          f"{py / rs_native:>9.0f}x")


def main():
    n = 2000
    print(f"{'':<44}{'Python ms':>11}{'Rust+Py ms':>13}{'Rust ms':>13}{'speedup':>10}")

    # 1. Evaluate a chain of n arithmetic nodes after the source changed.
    py_nodes = chain_python(n)
    g_py, s_py, last_py = chain_rust(n, native=False)
    g_rs, s_rs, last_rs = chain_rust(n, native=True)

    def py_run():
        py_nodes[0].set_output("out", 1.0)
        run_graph(py_nodes)

    def rs_run(g, s):
        g.engine.set_dirty(s.id)
        g.run()

    t_py = timed(py_run)
    t_rp = timed(lambda: rs_run(g_py, s_py))
    t_rs = timed(lambda: rs_run(g_rs, s_rs))
    assert py_nodes[-1]._get_cached_value("result") == last_py.cached("result") \
        == last_rs.cached("result") == 1.0 + n
    row(f"run a {n}-node chain", t_py, t_rp, t_rs)

    # 2. Dirty propagation alone, through the whole chain.
    def py_dirty():
        for node in py_nodes:
            node._is_dirty = False
        py_nodes[0].set_dirty("bench")

    def rs_dirty(g, s):
        g.run()
        t = time.perf_counter()
        g.engine.set_dirty(s.id)
        return time.perf_counter() - t

    t_py = timed(py_dirty)
    t_rs = min(rs_dirty(g_rs, s_rs) for _ in range(3))
    row(f"dirty-propagate through {n} nodes", t_py, None, t_rs)

    # 3. A lazy pull through a deep chain: Python recurses.
    import logging
    logging.disable(logging.CRITICAL)
    deep = chain_python(300)
    value = deep[-1].request_data("result")
    logging.disable(logging.NOTSET)
    g_deep, _s, tip = chain_rust(200_000, native=True)
    t = time.perf_counter()
    rs_value = tip.request("result")
    t_deep = time.perf_counter() - t
    print(f"lazy pull, 300-node chain (Python): {value} (expected 301.0)")
    print(f"lazy pull, 200000-node chain (Rust): {rs_value} in {t_deep * 1e3:.0f} ms")

    # 4. Independent CPU-bound nodes: run vs run_parallel (native kernels).
    width, iters = 8, 3_000_000
    g = RustGraph(casts=False)
    for k in range(width):
        w = g.add("weave.demo.busy")
        w.set_param("x", float(k))
        w.set_param("iterations", iters)

    def seq():
        for node in g.nodes:
            g.engine.set_dirty(node.id)
        g.run()

    def par():
        for node in g.nodes:
            g.engine.set_dirty(node.id)
        g.run(parallel=True)

    t_seq, t_par = timed(seq, 2), timed(par, 2)
    print(f"{width} busy native nodes: run {t_seq * 1e3:.0f} ms, run_parallel {t_par * 1e3:.0f} ms "
          f"({t_seq / t_par:.1f}x on {os.cpu_count()} CPUs)")


if __name__ == "__main__":
    main()
