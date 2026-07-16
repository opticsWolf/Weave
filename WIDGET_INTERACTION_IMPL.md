# Widget Interaction Fix — Implementation Log

**Companion to:** `WIDGET_INTERACTION_PLAN.md` (the plan; read it first).
**Started:** 2026-07-16
**Goal:** native LMB-drag panning inside embedded pyqtgraph (and view-like)
widgets, without breaking node drag, ports, resize, rubber-band, shortcuts,
custom widget context menus, or undo.

This file tracks *what actually happened* per commit — deviations from the
plan, evidence (test output), and decisions. One section per commit.

Interpreter: `C:\Users\Frank\AppData\Local\Python\developenv\Scripts\python.exe`
(3.13, has PySide6 6.11 + pyqtgraph 0.14). Run a suite standalone with it.

---

## Status board

| # | commit | plan ref | status |
|---|--------|----------|--------|
| 1 | test harness + red repro | §4 | in progress |
| 2 | F1 ancestor-walk policy resolution | §2 F1 | not started |
| 3 | F2 proxy press-claiming | §2 F2 | not started |
| 4 | F3 contract corrections | §2 F3 | not started |
| 5 | F4 default-state hardening | §2 F4 | not started |
| 6 | F5 docs | §2 F5 | not started |

---

## Commit 1 — test harness + red repro

**Plan:** extract the synthetic-event helpers into a shared
`tests/interaction_harness.py`; add `tests/test_widget_interaction.py` with
the red repro (A1: plot pan) failing before any fix, plus the suite skeleton.

**Findings while building:**

- The proven synthetic-event pattern lives in `tests/perf/perf_canvas.py`
  (`scene_mouse()`, lines 200-209) — `QGraphicsSceneMouseEvent` with
  `setScenePos` / `setLastScenePos` / `setButtonDownScenePos`, dispatched via
  `QApplication.sendEvent(canvas, ev)`. `tests/test_trace_following.py` uses
  scene-level node moves. The harness consolidates both idioms.

_(evidence + outcome appended as work lands)_
