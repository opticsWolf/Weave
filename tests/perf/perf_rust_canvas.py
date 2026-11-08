# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Perf harness: per-node evaluation cost, Python path vs the Rust engine
(``WEAVE_RUST_CANVAS``), docs/RUST_UNTANGLE_PLAN.md "Profiling pass".

Builds an N-node linear chain of synchronous nodes and times, per node:

* pull    -- every node dirtied (flag write only), then one
             ``request_data`` on the last node;
* cascade -- ``set_dirty`` on the head, the scheduler runs the cascade on
             the event loop until the fence is idle (what an edit does).

Numbers are REPORTED, not asserted. Run both paths and compare:

  WEAVE_RUST_CANVAS=0 python tests/perf/perf_rust_canvas.py [N] [reps] [--cascade]
  WEAVE_RUST_CANVAS=1 python tests/perf/perf_rust_canvas.py [N] [reps] [--cascade]
  ... --profile [tottime|cumtime]       # cProfile instead of timings

Not part of the default test battery.
"""
import os
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__)))))
os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")
from PySide6.QtWidgets import QApplication  # noqa: E402

app = QApplication.instance() or QApplication([])
from weave.canvas.core import Canvas  # noqa: E402
from weave.node.base import BaseControlNode  # noqa: E402
from weave.node.port_utils import ConnectionFactory  # noqa: E402


class Inc(BaseControlNode):
    def __init__(self, i):
        super().__init__(f"N{i}")
        self.add_input("in", datatype="any")
        self.add_output("out", datatype="any")

    def compute(self, inputs):
        return {"out": (inputs.get("in") or 0) + 1}


args = [a for a in sys.argv[1:] if not a.startswith("--") and a not in ("tottime", "cumtime")]
N = int(args[0]) if args else 200
REPS = int(args[1]) if len(args) > 1 else 20
c = Canvas()
nodes = [Inc(i) for i in range(N)]
for k, n in enumerate(nodes):
    c.add_node(n, (k * 10, 0))
for a, b in zip(nodes, nodes[1:], strict=False):
    assert ConnectionFactory.create(c, a.outputs[0], b.inputs[0])
app.processEvents()


CASCADE = "--cascade" in sys.argv


def once():
    if CASCADE:
        # What an edit does: dirty the head, let the scheduler run the
        # cascade on the event loop until the fence is idle.
        t = time.perf_counter()
        nodes[0].set_dirty("bench")
        ctx = c.eval_context
        while True:
            app.processEvents()
            if not any(n._is_dirty for n in nodes) and ctx.is_idle:
                break
        dt = time.perf_counter() - t
        assert nodes[-1]._get_cached_value("out") == N
        return dt
    for n in nodes:
        n._is_dirty = True
    t = time.perf_counter()
    v = nodes[-1].request_data("out")
    dt = time.perf_counter() - t
    assert v == N, v
    return dt


once()  # warm
if "--profile" in sys.argv:
    import cProfile
    import pstats
    key = "cumtime" if "cumtime" in sys.argv else "tottime"
    pr = cProfile.Profile()
    pr.enable()
    for _ in range(REPS):
        once()
    pr.disable()
    pstats.Stats(pr).sort_stats(key).print_stats(30)
else:
    import gc
    gc.disable()
    ts = sorted(once() for _ in range(REPS))
    gc.enable()
    q = lambda f: ts[int(f * (len(ts) - 1))] / N * 1e6  # noqa: E731
    print(f"engine={c.canvas_engine is not None} N={N} "
          f"p10 {q(0.1):.1f}  median {q(0.5):.1f} us/node")
