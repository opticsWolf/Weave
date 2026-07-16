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
| 1 | test harness + red repro | §4 | ✅ done (`0470fe9`) |
| 2 | F1 ancestor-walk policy resolution | §2 F1 | ✅ done |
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

**Outcome:** done (`0470fe9`). Red repro confirmed the exact bug: LMB-drag
inside the plot moves the node `(0,0) -> (70,45)`, view range unchanged, no
pan. Harness + skeleton in place.

---

## Commit 2 — F1 ancestor-walk policy resolution

**Plan:** add `PolicyRegistry.resolve_policy_at(leaf, stop_at)`; use it at the
three sites that misresolve the leaf widget.

**What landed:**

- `resolve_policy_at(leaf, stop_at)` on `PolicyRegistry`
  (`canvas/interaction_router.py`): walks `leaf → parentWidget()` up to and
  including `stop_at`, returns `(policy, owner)`. Hard boundary at `stop_at`
  (never bubbles past the proxy root).
- Site 1: centralized in `InteractionRouter.process_mouse_press` — it now
  resolves via the walk (`stop_at = proxy.widget()`) and tracks the resolved
  *owner* as `_active_widget`. `_yield_to_proxy` still passes the leaf; the
  router does the walk. DRY: the router owns registry + proxy access.
- Site 2: `CanvasView.mousePressEvent` MMB branch — resolves the leaf under
  the cursor (`root.childAt(local)`) then walks, instead of looking up the
  contract-less proxy root container.
- Site 3: `proxy_mixin._proxy_event_filter` Ctrl+Z path — walks the focused
  leaf up to the proxy root for the `captures_keyboard` decision.

**Evidence:**

- Resolution probe (all four plan cases correct): plot viewport →
  `ThemeAwarePlotWidget` (LMB/MMB/RMB); spinbox internal `QLineEdit` →
  LMB/RMB-native; `QLabel` → passive (empty native_buttons); plain `QWidget`
  → `(None, None)`.
- `test_A2_policy_resolution_ancestor_walk` **PASS**. A1 still RED (expected —
  needs F2 grab-claim + F3 `suppresses_node_drag`).
- Regression: `test_trace_following`, `test_dataflow`, `test_scheduler` all
  green. ruff clean on all changed files.

**Note:** A1 stays red after F1 because (a) Defect B (node steals the grab) is
untouched, and (b) `PlotWidgetContract.suppresses_node_drag` is still `False`
(fixed in F3), so node mobility isn't even locked yet. Both are expected.
