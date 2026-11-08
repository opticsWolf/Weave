# -*- coding: utf-8 -*-
"""
Weave: A modular PySide6 framework for the visual synthesis
and execution of high-concurrency simulation workflows.
Copyright (c) 2026 opticsWolf

SPDX-License-Identifier: AGPL-3.0-only

Perf harness P1.2 — canvas paint/interaction benchmarks
(PERF_REFACTOR_PLAN.md §2).

Builds a 100-node / ~150-trace scene, counts ``paint()`` calls per item
class via monkeypatched wrappers (no product-code changes), and runs:

* B1 drag  — 100 synthetic move events on one node; ms/frame + paints
* B2 pulse — one node runs the computing pulse for 2 s; who repaints?
* B7 idle  — 3 s idle; paints and event-loop wakeups should be ~0

Numbers are REPORTED, not asserted (v1 establishes the baseline; add
gates once P3 lands). Streamed-preview (B5) is deferred until the
harness grows a threaded fixture.

Run:
  python tests/perf/perf_canvas.py            # real display — REAL paint counts
  WEAVE_PERF_OFFSCREEN=1 python …             # headless/CI — no executed paints

By default this shows a real window (briefly) so damage-driven repaints
actually execute and the `exec` paint counts are meaningful. Offscreen
QPA coalesces those away (exec=0) — only the `req` (update-request)
counts survive there — so offscreen is opt-in for CI, not the default.
Not part of the default test battery.
"""

from __future__ import annotations

import os
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__)))))
# Offscreen is opt-in (CI/headless). A normal run uses the native platform
# so a real window maps and executes paints — that's the whole point of the
# `exec` counters.
if os.environ.get("WEAVE_PERF_OFFSCREEN", "0") == "1":
    os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")

from PySide6.QtCore import QEventLoop, QPointF, Qt, QTimer  # noqa: E402
from PySide6.QtWidgets import (  # noqa: E402
    QApplication, QGraphicsSceneMouseEvent, QStyleOptionGraphicsItem,
)
from PySide6.QtGui import QImage, QPainter  # noqa: E402
from PySide6.QtCore import QEvent, QAbstractEventDispatcher  # noqa: E402

# Windows cp1252 console crashes on non-latin1 glyphs when stdout is
# redirected; degrade gracefully (same fix as weave_lint).
try:
    sys.stdout.reconfigure(errors="replace")  # type: ignore[union-attr]
except (AttributeError, ValueError):
    pass

app = QApplication.instance() or QApplication(sys.argv)

from weave.canvas.core import Canvas  # noqa: E402
from weave.canvas.view import CanvasView  # noqa: E402
from weave.canvas.minimap import CanvasMinimap  # noqa: E402
from weave.node.base import ActiveNode  # noqa: E402
from weave.node.core import Node  # noqa: E402
from weave.node.trace import NodeTrace  # noqa: E402
from weave.node.port_utils import ConnectionFactory  # noqa: E402

N_NODES = 100
GRID_COLS = 10
SPACING = 260


def pump(ms: int = 50) -> None:
    loop = QEventLoop()
    QTimer.singleShot(ms, loop.quit)
    loop.exec()


# ── paint counters (monkeypatch, product code untouched) ─────────────

PAINTS: dict = {"Node": 0, "NodeTrace": 0}
# update() = repaint REQUESTED (portable, fires even offscreen).
# paint()  = repaint EXECUTED (damage-driven; offscreen QPA coalesces
#            these so paint counts are only meaningful on a real display).
UPDATES: dict = {"Node": 0, "NodeTrace": 0}

_orig_node_paint = Node.paint
_orig_trace_paint = NodeTrace.paint
_orig_node_update = Node.update
_orig_trace_update = NodeTrace.update


def _counting_node_paint(self, *a, **kw):
    PAINTS["Node"] += 1
    return _orig_node_paint(self, *a, **kw)


def _counting_trace_paint(self, *a, **kw):
    PAINTS["NodeTrace"] += 1
    return _orig_trace_paint(self, *a, **kw)


def _counting_node_update(self, *a, **kw):
    UPDATES["Node"] += 1
    return _orig_node_update(self, *a, **kw)


def _counting_trace_update(self, *a, **kw):
    UPDATES["NodeTrace"] += 1
    return _orig_trace_update(self, *a, **kw)


Node.paint = _counting_node_paint
NodeTrace.paint = _counting_trace_paint
Node.update = _counting_node_update
NodeTrace.update = _counting_trace_update

# Minimap full-render counter (P3.3). The minimap is a second live view on the
# same scene; drawForeground runs once per viewport repaint, so it counts full
# minimap re-renders. It draws its OWN simplified rects (overrides drawItems)
# and never calls Node.paint, so it does not perturb the node/trace counts.
MINIMAP: dict = {"renders": 0}
_orig_minimap_fg = CanvasMinimap.drawForeground


def _counting_minimap_fg(self, *a, **kw):
    MINIMAP["renders"] += 1
    return _orig_minimap_fg(self, *a, **kw)


CanvasMinimap.drawForeground = _counting_minimap_fg


def reset_counters():
    PAINTS["Node"] = PAINTS["NodeTrace"] = 0
    UPDATES["Node"] = UPDATES["NodeTrace"] = 0
    MINIMAP["renders"] = 0


# ── wakeup counter (event-loop churn, budget B7) ─────────────────────

WAKEUPS = {"n": 0}


def _on_awake():
    WAKEUPS["n"] += 1


QAbstractEventDispatcher.instance().awake.connect(_on_awake)


# ── fixture ──────────────────────────────────────────────────────────

class PerfNode(ActiveNode):
    def __init__(self, title):
        super().__init__(title)
        self.add_input("in", datatype="any")
        self.add_output("out", datatype="any")

    def compute(self, inputs):
        return {"out": inputs.get("in")}


def build_scene():
    canvas = Canvas()
    view = CanvasView(canvas)
    view.resize(1600, 1000)
    view.show()

    nodes = []
    for i in range(N_NODES):
        n = PerfNode(f"p{i}")
        x = (i % GRID_COLS) * SPACING
        y = (i // GRID_COLS) * SPACING
        canvas.add_node(n, (x, y))
        nodes.append(n)

    traces = 0
    # 99 chain links…
    for a, b in zip(nodes, nodes[1:], strict=False):
        if ConnectionFactory.create(canvas, a.outputs[0], b.inputs[0]):
            traces += 1
    # …plus ~50 cross links (node i → node i+GRID_COLS)
    for i in range(0, N_NODES - GRID_COLS, 2):
        if ConnectionFactory.create(canvas, nodes[i].outputs[0],
                                    nodes[i + GRID_COLS].inputs[0]):
            traces += 1

    # Attach a live minimap (second view on the same scene) so its per-frame
    # re-render cost is measured. Force it expanded + pinned so drawItems runs
    # (a minimized minimap early-outs) and no auto-hide timer interferes.
    minimap = CanvasMinimap(view, parent=view)
    minimap._is_minimized = False
    minimap._auto_hide_enabled = False
    minimap.update_position()
    minimap.show()
    view._perf_minimap = minimap  # keep a ref alive

    pump(500)  # settle initial evaluation + geometry timers
    return canvas, view, nodes, traces


def scene_mouse(canvas, etype, pos, last=None, button=Qt.MouseButton.LeftButton,
                buttons=Qt.MouseButton.LeftButton, down=None):
    ev = QGraphicsSceneMouseEvent(etype)
    ev.setScenePos(pos)
    ev.setLastScenePos(last if last is not None else pos)
    if down is not None:
        ev.setButtonDownScenePos(button, down)
    ev.setButton(button)
    ev.setButtons(buttons)
    QApplication.sendEvent(canvas, ev)


# ── scenarios ────────────────────────────────────────────────────────

def scenario_drag(canvas, view, nodes):
    node = nodes[N_NODES // 2]
    view.centerOn(node)
    pump(100)

    start = node.scenePos() + QPointF(20, 10)  # header-ish, not a widget
    scene_mouse(canvas, QEvent.Type.GraphicsSceneMousePress, start, down=start)
    pump(20)

    reset_counters()
    frames = 100
    t0 = time.perf_counter()
    pos = start
    for i in range(frames):
        new = start + QPointF(i * 2.0, (i % 7) * 1.5)
        scene_mouse(canvas, QEvent.Type.GraphicsSceneMouseMove, new,
                    last=pos, down=start)
        pos = new
        app.processEvents()
    elapsed = time.perf_counter() - t0
    scene_mouse(canvas, QEvent.Type.GraphicsSceneMouseRelease, pos,
                last=pos, down=start,
                buttons=Qt.MouseButton.NoButton)
    pump(50)

    print(f"B1 drag   : {frames} moves in {elapsed * 1e3:7.1f} ms "
          f"({elapsed / frames * 1e3:5.2f} ms/move)")
    print(f"            paint  req Node={UPDATES['Node']:>5} Trace={UPDATES['NodeTrace']:>5} "
          f"| exec Node={PAINTS['Node']:>5} Trace={PAINTS['NodeTrace']:>5} "
          f"| minimap renders={MINIMAP['renders']:>4}")


def scenario_pulse(canvas, view, nodes):
    # Pulse a node and center the view ON it, so it and its neighbours are
    # inside the viewport — otherwise an off-screen node's repaints are
    # clipped and never execute, hiding the very cost we want to measure.
    node = nodes[N_NODES // 2]
    view.centerOn(node)
    pump(200)

    reset_counters()
    try:
        node._start_computing_pulse()
    except Exception as e:
        print(f"B2 pulse  : SKIPPED (pulse start failed: {e})")
        return
    pump(2000)
    try:
        node._stop_computing_pulse()
    except Exception:
        pass
    pump(50)

    print("B2 pulse  : 2 s, 1 node pulsing")
    print(f"            paint  req Node={UPDATES['Node']:>5} Trace={UPDATES['NodeTrace']:>5} "
          f"| exec Node={PAINTS['Node']:>5} Trace={PAINTS['NodeTrace']:>5} "
          f"| minimap renders={MINIMAP['renders']:>4}")
    print("            (budget B2: repaint requests should come from the "
          "1 pulsing node only; Trace ~ 0)")


def scenario_idle(canvas, view, nodes):
    pump(300)  # drain anything pending
    reset_counters()
    WAKEUPS["n"] = 0
    t0 = time.perf_counter()
    pump(3000)
    elapsed = time.perf_counter() - t0

    print(f"B7 idle   : {elapsed:4.1f} s  paint req Node={UPDATES['Node']}, "
          f"Trace={UPDATES['NodeTrace']}  minimap renders={MINIMAP['renders']}  "
          f"event-loop wakeups={WAKEUPS['n']}")
    print("            (budget B7: repaint requests and wakeups ~0 on a "
          "truly idle scene)")


def scenario_paint_cost(iters: int = 3000) -> None:
    """Micro-benchmark: wall-time of a single ``Node.paint()`` call.

    Paints one node (mid-pulse: drop shadow + glow layers + border) into
    an off-DOM ``QImage`` ``iters`` times and reports µs/paint. Unlike the
    scene scenarios, painting into a QImage *always executes fully* (it is
    not damage-driven), so this number is stable offscreen or on a real
    display and isolates exactly the per-paint cost P3.1 targets — the
    4-layer software drop shadow re-stroked on every drag frame / pulse
    tick.
    """
    node = PerfNode("cost")
    node._width = 220.0
    node._total_height = 130.0
    node.header.set_width(220.0)
    node._recalculate_paths()
    node._computing_pulse_phase = 0.6  # mid-pulse → shadow + glow + border

    br = node.boundingRect()
    img = QImage(max(1, int(br.width())), max(1, int(br.height())),
                 QImage.Format.Format_ARGB32_Premultiplied)
    opt = QStyleOptionGraphicsItem()

    def _one():
        img.fill(0)
        p = QPainter(img)
        p.setRenderHint(QPainter.RenderHint.Antialiasing, True)
        p.translate(-br.left(), -br.top())
        node.paint(p, opt, None)
        p.end()

    for _ in range(50):  # warm up lazy caches
        _one()

    reset_counters()
    t0 = time.perf_counter()
    for _ in range(iters):
        _one()
    elapsed = time.perf_counter() - t0

    print(f"PC paint  : {iters} paint() calls in {elapsed * 1e3:7.1f} ms "
          f"({elapsed / iters * 1e6:6.1f} us/paint)  [1 node, mid-pulse]")


def main():
    print(f"perf_canvas — {N_NODES} nodes, offscreen={os.environ.get('QT_QPA_PLATFORM')}")
    print("-" * 78)
    t0 = time.perf_counter()
    canvas, view, nodes, traces = build_scene()
    print(f"build     : {N_NODES} nodes / {traces} traces in "
          f"{(time.perf_counter() - t0) * 1e3:.0f} ms")

    scenario_paint_cost()
    scenario_drag(canvas, view, nodes)
    scenario_pulse(canvas, view, nodes)
    scenario_idle(canvas, view, nodes)

    print("-" * 78)
    print("done (baseline numbers — see PERF_REFACTOR_PLAN.md §8 results log)")


if __name__ == "__main__":
    main()
