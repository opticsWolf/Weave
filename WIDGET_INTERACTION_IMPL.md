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
| 3 | F2 proxy press-claiming | §2 F2 | ✅ done |
| 4 | F3 contract corrections | §2 F3 | ✅ done |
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

---

## Commit 3 — F2 proxy press-claiming

**Plan:** override `NodeProxyWidget.mousePressEvent` to accept an ignored
press when the resolved contract claims that button, keeping the proxy as the
scene grabber so moves forward to the embedded widget.

**What landed:** `NodeProxyWidget.mousePressEvent` (`node/components.py`) —
`super()` first; if the event comes back **not** accepted (the embedded
widget ignored it), resolve the policy via F1's `resolve_policy_at(leaf,
root)` and `event.accept()` when the button is in `native_buttons`.

**THE RISK IS RETIRED.** The plan's central hypothesis (§2 F2, §6 risk #1) —
that a proxy grab-claim forwards subsequent moves into a widget that
`ignore()`d the press — is **proven true**:

- Direct probe: LMB-drag the plot centre → `viewRange` shifts
  `[[0,10],[0,10]] -> [[-2.81,7.19],[2.06,12.06]]`, node stays at `(0,0)`.
- `grabber(canvas)` after the press is the `NodeProxyWidget` (not the Node).

**Fallback F2b (widget-level accept) is NOT needed** and was not implemented.

**Evidence:** `test_A1` (the original bug) now **PASS**, plus `test_A3`
(proxy keeps grab on plot press; header press falls through to node) and
`test_B4` (header drag moves node + pushes exactly one `MoveNodesCommand`).
Suite: 4 passed / 0 failed / 3 skipped. Regressions green
(`trace_following`, `dataflow`, `bulk_restore`, `undo_fence`); ruff clean.

**Observation:** A1 goes green at F2 *without* F3's `suppresses_node_drag`
lock — because the proxy claiming the grab means the node never receives the
press at all (Defect B blocked at the source), so mobility-locking is
belt-and-suspenders. F3 still matters for correctness (docstring parity, and
locking guards the state-machine drag path for any edge where the grab isn't
claimed) and lands next.

---

## Commit 4 — F3 contract corrections

**Plan / decisions:** `suppresses_node_drag=True`; drop RMB from the plot's
`native_buttons` (Open Decision #1: **weave menu wins**); delete the dead
`modifier_map` entries.

**What landed** (`PlotWidgetContract`, `widgetcore/interaction_contracts.py`):

- `suppresses_node_drag` `False → True` (now matches the docstring; locks node
  mobility during a plot gesture — the state-machine drag safety net).
- `native_buttons` `{L, M, R} → {L, M}`. RMB no longer claimed by the proxy
  (F2), so right-click stays with weave's scene-level menu pipeline.
- `modifier_map` entries removed (they were type-broken — OR'ing a
  `KeyboardModifier` with a `MouseButton` — and read by nothing). The
  `modifier_map` **field** and the `Action` enum stay as unused vocabulary
  (deferred `Shift+LMB` may implement them later).

**Evidence — the RMB / context-menu path (the user's explicit constraint):**

- RMB press over the plot: `grabber` is *not* the proxy (RMB not native), so
  the press stays available to the menu pipeline.
- `get_binding_at(plot_center)` resolves to `ThemeAwarePlotWidget`; the scene
  `contextMenuEvent` handler invokes `create_menu` at that position (proxy is
  the resolved item). → **weave's widget menu wins over the plot.**
- `test_C10` proves the custom-menu *dispatch* mechanism
  (`widget_menus.register` → `build_for`) is structurally untouched by F3 —
  F3 only changed press-claiming (`native_buttons`), which is a separate axis
  from context-menu routing (`contextMenuEvent`).

`test_C10`, `test_C11` **PASS**; full suite 6 passed / 0 failed / 2 skipped
(B7, D13 pending F4). trace_following green; ruff clean.

**pytest/PySide note:** `QGraphicsSceneContextMenuEvent` must be constructed
with a `QEvent.Type` (`GraphicsSceneContextMenu`), not a `Reason`; dispatch
by calling `canvas.contextMenuEvent(ev)` directly (a default-typed event sent
via `sendEvent` doesn't route to the handler). Captured in the harness usage.
