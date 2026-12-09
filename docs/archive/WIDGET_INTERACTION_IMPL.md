> **Archive — Qt/Python era.** Retired with the PySide6 tree at tag `legacy-qt-v0.1`; kept as the design record of that tree, not as a guide to today's Rust tree (see [`README.md`](README.md)).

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
| 5 | F4 default-state hardening | §2 F4 | ✅ done |
| 6 | F5 docs | §2 F5 | ✅ done |
| 7 | F9 node-movement defects (snapping + jump) | follow-up | ✅ done |
| 8 | F10 four reported mouse-handling defects | follow-up | ✅ done |

**All six commits landed.** The reported bug is fixed: LMB/MMB-drag pans the
embedded plot natively; node drag, ports, resize, rubber-band, shortcuts,
custom widget context menus, and undo are all preserved (test-covered).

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

---

## Commit 5 — F4 default-state hardening

**Plan:** when an embedded widget claimed the press (native-button policy),
skip arming `_is_dragging` / `_drag_start_positions` / shake tracking; keep
"yield to native dispatch" (handler still returns False); no undo pollution.

**What landed** (`DefaultInteractionState.on_mouse_press`,
`canvas/states/default.py`): after the press-handler loop, when it's a widget
click **and** the router reports `is_widget_active()` (i.e. `process_mouse_press`
set `_active_widget` for a native-button claim), return `False` *before*
arming node-drag bookkeeping. Non-widget clicks (background, node body/header)
are on the untouched path, so click-to-deselect and rubber-band still work.

Signal choice: `is_widget_click and router.is_widget_active()` faithfully
tracks "a native-button policy claimed this press" — `process_mouse_press`
sets `_active_widget` exactly then, and non-widget clicks `unlock_all()`
first, so there's no stale-state bleed within a press.

**Evidence:**

- `test_B7_no_shake_during_plot_drag`: a hard zig-zag drag inside the plot
  pans it (`viewRange` changes) and `ShakeGestureRouter.trigger_shake_disconnect`
  is **never** called — the shake path that disconnects traces stays out of
  widget drags.
- `test_D13_no_undo_pollution_from_plot_drag`: a plot pan pushes **zero** undo
  commands; a following header drag pushes **exactly one** `MoveNodesCommand`.
- Full suite **8 passed / 0 failed / 0 skipped**.
- Regression battery green: `trace_following`, `dataflow`, `scheduler`,
  `bulk_restore`, `undo_fence`, `engine_graph`, `headless`. ruff clean.

---

## Commit 6 — F5 docs

**Plan:** node/widget-author guideline section on interaction policies — what
they are, when a custom widget needs one, how to register, the RMB rule.

**What landed:**

- `Weave_Custom_Node_Implementation_Guidelines - v6.md` §12.3 "Interaction
  Policies — Native Mouse for View-Like Widgets" (+ ToC entry): resolution
  via the ancestor walk, the register-at-import recipe, the RMB-ownership
  rule (keep RMB out → weave's widget menu; disable pg's own menu), and
  pitfalls. `PyQtPlotNode` cited as the worked example.
- `Weave Custom Node Rules Short (Contract-First Edition V6).md` R5.3: the
  short-form rule with the minimal snippet and a pointer to §12.3.

Docs only — no code/test change. Full suite still 8/8.

---

## Test coverage summary (final)

`tests/test_widget_interaction.py` (12th suite) — all green, skips cleanly
without pyqtgraph:

| test | asserts |
|---|---|
| A1 | plot LMB-drag pans the view, node stays put, grab + mobility restored |
| A2 | ancestor-walk policy resolution (plot viewport / spinbox QLineEdit / label / plain) |
| A3 | proxy keeps the grab on a plot press; header press falls through to node |
| B4 | header drag moves the node + exactly one MoveNodesCommand |
| B7 | zig-zag plot drag pans but never fires the shake-disconnect gesture |
| C10 | custom widget-menu builder dispatch (`register`→`build_for`) intact |
| C11 | RMB over plot → weave menu (proxy doesn't claim RMB; create_menu runs) |
| D13 | plot pan pushes zero undo commands; later header drag pushes exactly one |

**Not covered by synthetic events (manual GUI checklist — plan §3E):** real
axis-drag on pg axis items, wheel-zoom feel, combo popup z-order over a plot
node, dock-panel mirror of a plot, minimap lens, `QTextBrowser` text-selection
drag. These need a human at the app; recommend a pass before merge.

## Follow-up — minimap `QStyleOptionGraphicsItem` warning (pre-existing)

**Reported during GUI testing:** `CopyCppToPython(): SbkConverter::copyToPython
is null for "PySide6.QtWidgets.QStyleOptionGraphicsItem"` at
`weave_gui_dock_adapter_example3.py:111` (`app.exec()`) and `core.py:283`
(`menu.exec()`).

**Diagnosis:** those `exec()` frames are just where the event loop sat when a
minimap repaint fired — not the source. Root cause was `CanvasMinimap`
overriding `drawItems` under `IndirectPainting` (introduced by commit `0f33e2c`,
perf P3.3a — **not** this branch; `minimap.py` was untouched by F1–F5). PySide6
must marshal `drawItems`' `QStyleOptionGraphicsItem[]` argument, a value type
with no C++→Python copy converter, so Shiboken warned on every repaint. The
override never read `options`. Confirmed by turning the warning into an error
and catching the stack: `drawForeground → drawItems`.

**Fix (user chose the proper fix over silencing):** replaced the `drawItems`
override with a `CanvasMinimap.paintEvent` that renders the pipeline directly —
`drawBackground` → `_draw_blocks` (the old `drawItems` body, now fetching
`self.scene().items()` itself) → `drawForeground`, under
`painter.setWorldTransform(self.viewportTransform())` — and removed the
`IndirectPainting` flag + the now-unused `QStyleOptionGraphicsItem`/`List`/
`QGraphicsItem` imports. No `super().paintEvent` (would double-paint).

**Verified:**
- Warning eliminated (repro with `filterwarnings("error")` no longer raises;
  0 `copyToPython` warnings across the suites).
- Blocks still render (node blocks drawn per repaint).
- **Perf parity** (`perf_canvas.py`, offscreen) vs the P3.3b baseline: B1 drag
  3.13 ms/move (was 3.6), exec Node paints **337 (identical** — minimap still
  never calls `Node.paint`), minimap renders 8/drag · 42/pulse · 0/idle
  (identical), B7 idle unchanged. Slight improvement, no regression.
- `test_widget_interaction`, `test_trace_following`, `test_dataflow` green;
  ruff clean.

Committed separately (it fixes a pre-existing P3.3a issue, not part of the
widget-interaction fix proper).

## Follow-up — F6: full pyqtgraph interaction + RMB-click menu

**User request:** "make the majority of interactions work for the pyqt graph
in the node … keep my right click menu, but be able to [right] mouse button
press for zooming action without a menu call firing off." I.e. re-enable
pyqtgraph's **right-drag zoom** while keeping the weave menu on a right-*click*,
with no menu during the zoom. This refines Open Decision #1 (was: "weave menu
wins, drop RMB").

**Studied pyqtgraph source (as asked):**
- `ViewBox.mouseDragEvent` — LMB/MMB drag = pan, **RMB drag = scale/zoom**.
- `ViewBox.mouseClickEvent` — RMB click raises the pg menu **only if
  `menuEnabled()`**; disabled → does nothing.
- `GraphicsScene` does its own click/drag disambiguation (`moveDistance=5px`)
  and emits `sigMouseClicked` **only for a click, never a dragged button**, via
  `sendClickEvent`. This is the deterministic seam.

**Verified through the proxy** (probe): RMB drag → `viewRange` changes,
`sigMouseClicked` silent; RMB click → `sigMouseClicked` fires once with
RightButton, no zoom. LMB drag still pans without moving the node.

**Implementation:**
- `PlotWidgetContract.native_buttons` → `{L, M, R}` (RMB re-added) so the proxy
  forwards RMB to pg → RMB-drag zoom works. `suppresses_node_drag=True`.
- `ThemeAwarePlotWidget`: keeps `setMenuEnabled(False)`; connects
  `scene().sigMouseClicked` → on an RMB *click*, defers (`QTimer.singleShot(0)`,
  avoids re-entrancy) and emits `context_menu_requested(global_pos)`. Declares
  `handles_own_context_menu = True`.
- `PyQtPlotNode._show_widget_context_menu` builds the menu with the same
  `build_for(widget, binding, canvas)` weave uses (custom menus intact) and
  `exec`s it at the click position.
- `canvas/menu.py create_menu`: returns `None` when the resolved widget has
  `handles_own_context_menu` → weave's scene-level menu is suppressed for the
  plot (so the OS context-menu event can't fire a second menu, nor any menu on
  a zoom drag).

**Net behavior:** LMB pan · MMB pan · wheel zoom · **RMB-drag zoom** ·
**RMB-click → weave menu** · no menu during a zoom · pg's own menu gone · node
drag/ports/resize/other widgets unaffected.

**Tests:** `test_C11` rewritten — RMB drag zooms with **0** menu requests; RMB
click → **exactly 1** request; `create_menu` over the plot returns `None`
(suppressed); `build_for` yields a real menu. Full suite **8/8**;
trace_following / dataflow / scheduler green; ruff clean. Docs: guidelines
§12.3 rewritten with the two RMB patterns (simple vs gesture+menu), short-rules
R5.3 updated.

**Test note:** the node's real handler opens a modal `menu.exec` that blocks
headless — tests disconnect it and observe `context_menu_requested` instead.

## Follow-up — F7: rubber-band zoom box (Ctrl+LMB)

**User request:** get pyqtgraph's zoom-selection rectangle working in the node.

**Finding:** pyqtgraph's `RectMode` makes a left-drag draw a zoom box, but it
*replaces* left-drag pan (there's no free button for both). Verified RectMode
zooms correctly through the proxy (LMB box drag 100→~24 units wide, node
unmoved, `rbScaleBox` renders).

**Implementation (coexists — no gesture lost):** `ZoomBoxViewBox(pg.ViewBox)`
overrides `mouseDragEvent` — on a left-drag it checks Ctrl at `isStart()`; if
held, it flips `mouseMode` to `RectMode` for that one drag (restoring after
each event so the persistent mode is untouched). `ThemeAwarePlotWidget` passes
`viewBox=ZoomBoxViewBox()` to `PlotWidget`. Plain LMB still pans, RMB still
scales, wheel still zooms.

**Verified:** plain LMB → pan (width 100 unchanged, origin shifts); Ctrl+LMB →
box zoom (100→21.5); RMB → scale (100→37.2); node never moves. Test
`test_ctrl_lmb_box_zoom_coexists_with_pan`. Suite **9/9**; ruff clean.
Guidelines §12.3 gained a "Rubber-band zoom box" note.

**Full plot gesture set now:** LMB pan · **Ctrl+LMB zoom box** · MMB pan ·
wheel zoom · RMB-drag scale zoom · RMB-click weave menu · no menu during a
zoom · pg's own menu off.

## Follow-up — F8: theme the rubber-band box

**User report:** the zoom box drew in pyqtgraph's default yellow instead of a
node/theme colour.

**Cause:** pyqtgraph hardcodes `rbScaleBox`'s pen/brush to yellow
(`ViewBox.rbScaleBox` property, `mkPen((255,255,100))` / `mkBrush(255,255,0,100)`).

**Fix:** `ZoomBoxViewBox` gained a `box_color_provider` callable; at the start
of a box-zoom drag it restyles `rbScaleBox` to `provider()` (opaque pen, alpha-60
fill). `PyQtPlotNode` points it at `self.header._bg_color` (falls back to the
plot's `primary_line_color` accent). Read **live** at drag start, so it tracks
theme switches, per-node colour overrides, and even the selection-highlight
brightening with no change bookkeeping.

**Colour source — corrected (user review).** The first cut read
`self.header._bg_color`: a **private attribute of another component**, i.e. the
cross-component private reach the refactor set out to remove. The right chain
(user's call) is the existing **public** API + the theming engine:

```python
index = self.get_header_color_index()          # public; None = theme default
if index is not None:
    palette = sm.get(StyleCategory.NODE, "header_color_palette")
    return palette[index]                       # current theme's palette
return sm.get(StyleCategory.NODE, "header_bg")  # theme default header colour
```

`StyleCategory.NODE` owns both `header_color_palette` and the default
`header_bg`, so the index resolves against **whatever theme is active now**.
Combined with the live read at drag start, this needs no caching and no
change-subscription: per-node overrides *and* theme switches are both picked up
for free — the same index→palette contract `_reapply_header_color_from_index`
uses internally.

**Verified** (index / box / expected): `None` → `#3651d9` = theme `header_bg`;
`3` → `#3bde71` = `palette[3]`; after switching theme, `3` → `#208030` =
**new** theme's `palette[3]`. Never `#ffff64`/`#ffff00`.
`test_ctrl_lmb_box_zoom_coexists_with_pan` asserts the box is not yellow **and**
equals the theme-resolved header colour. Suite 9/9; ruff clean.

**Note:** resolving via the palette yields the node's *assigned* header colour
rather than the selection-brightened variant the private `_bg_color` exposed —
more predictable, and arguably the correct semantic.

## Follow-up — F9: node-movement defects (snapping + position jump)

Two user-reported movement bugs, reproduced and fixed. They are independent
mechanisms, but both come from the same seam: canvas-level gesture state that
is not strictly tied to one press→release cycle.

### (a) A drag started on a widget ignored grid snapping

**Symptom:** grabbing a node *through* an embedded widget (e.g. a label) moved
it smoothly, with grid snapping never applied — whether or not snapping was
enabled.

**Cause:** `Canvas.mouseMoveEvent` gated `apply_grid_snapping` on
`interaction_router.is_widget_active()`, which falls back to reporting the
scene's focus item. `QGraphicsScene` gives focus to the topmost **focusable**
item under a press — which is the node's `NodeProxyWidget` for *any* click over
the widget area, including a passive `QLabel` that ignored the press and let the
node take the drag. So the predicate said "a widget is active" for a perfectly
ordinary node drag, and snapping was skipped.

**Fix:** split the two questions. New `InteractionRouter.owns_mouse_gesture()`
reports only the explicit per-gesture trackers (`_active_widget`,
`_locked_nodes`, both armed on press and cleared on release);
`is_widget_active()` keeps the focus fallback and now delegates to it for the
primary check. Snapping (`Canvas.mouseMoveEvent`) and the shake gesture
(`DefaultInteractionState.on_mouse_move` step 3) gate on *ownership*; keyboard
routing and proxy repaints still gate on *focus*, which is correct for them.

### (b) Rare position jump of hundreds of pixels

**Symptom:** occasionally, starting a node movement teleported a node across
the canvas.

**Cause:** a **stale implicit mouse grab**. `CanvasView._start_panning` drives
`ScrollHandDrag` by replaying the middle-button press as a synthetic *left*
press (Qt only hand-scrolls on LMB) — and that press reached the scene, making
the node under the cursor the scene's mouse grabber. `_stop_panning` (which
sends the matching synthetic release) only runs on a real middle release with
`_is_panning` set, so any lost release — focus change, cursor leaving the view,
a modal — left the grab alive. Qt then delivers the **next** press straight to
an existing grabber *without* re-storing its button-down position, so the first
move snaps that item to the old press offset: it jumps by
`|new press − old press|`, while the node actually clicked does not move at all.

**Fix, two layers:**

1. *Root cause* — the pan no longer touches the scene. `_start_panning` sets
   `setInteractive(False)` (hand-scrolling still works: Qt handles it above the
   interaction check) and `_stop_panning` restores it. This also stops the pan
   silently selecting the node under the cursor and arming the state machine's
   node-drag bookkeeping. `CanvasView.mousePressEvent` closes out a pan whose
   release went missing, so a lost release can no longer strand the view
   hand-scrolling and non-interactive.
2. *Defence for the whole class* — `Canvas._drop_stale_grab` releases a
   leftover grab before dispatching a press that starts a fresh gesture
   (`event.buttons() == event.button()`). Multi-button gestures keep their live
   grab. Weave never grabs the mouse explicitly (verified), so any grabber there
   is Qt's implicit press grab and is safe to drop.

### Evidence

Three regression tests, red before / green after (verified by stashing only the
four source files):

| test | red without fix |
|---|---|
| `test_E1_drag_from_widget_area_still_snaps_to_grid` | landed off-grid at `(307, 223)` |
| `test_E2_stale_mouse_grab_cannot_teleport_a_node` | stale grab survived a fresh press |
| `test_E3_mmb_pan_stays_out_of_the_scene` | MMB pan leaked a scene mouse grab |

The standalone repro of (b) — pan from node A, lose the release, then drag node
B 500 px away — moved **A by 540 px and B by 0**, the exact reported signature.

Suite 12/12; `test_trace_following`, `test_policy_resolution`,
`test_visibility_resize`, `test_undo_fence`, `test_styles`, `test_imports` all
green; ruff clean. `interaction_harness` gained `view_mouse()` for gestures the
*view* owns (panning, rubber band) rather than the scene.

## Follow-up — F10: four reported mouse-handling defects

Four independent user reports, each reproduced against the real scene event
path before anything was changed. Three of them share a shape worth naming:
**code that asks "what is here?" and gets an answer about the wrong thing** —
the topmost port rather than the topmost item, the leaf under the cursor
rather than the node, a mapped position rather than the physical one.

### (a) A buried port stole the click from the node on top

**Symptom:** with one node overlapping another, clicking the front node where
it covers a port of the node behind started a connection drag from that hidden
port instead of selecting/dragging the front node.

**Cause:** `ItemResolver.resolve_port_at` walked the z-sorted hit list looking
for a `NodePort` and returned the first one found. That is the topmost *port*,
which is not the topmost *item*. The front node's body is opaque and sits
higher in z, but the walk — looking only for ports — stepped straight past it.

**Fix:** the topmost **node** owns the point. `resolve_port_at` still finds the
topmost port, then rejects it if its owning node is not the node in front.
Ports protrude past the body, and that case is unaffected: where the front node
does not actually cover the point it is not in the hit list at all, so the
buried node's own port is topmost and wins. `tests/test_widget_interaction.py`
pins both directions (F1, F1b).

### (b) A dropdown opened but never committed a selection

**Symptom:** a `QComboBox` on a node opened its popup; the highlight followed
the cursor down the list; clicking an item neither closed the popup nor changed
the value.

**Cause:** `Canvas._drop_stale_grab`, added with F9/E2 to clear a mouse grab
that outlived its release. Its premise was "Weave never grabs the mouse
explicitly, so any grabber here is Qt's implicit press grab". Qt, however,
grabs on its own behalf: a popup inside a `QGraphicsProxyWidget` becomes a
child proxy item that grabs the mouse for as long as it is open — that grab is
*how* it receives the click that picks an item. The next press dropped it, and
that press was the click. The highlight kept working because hover needs no
grab, which is exactly why the popup looked alive.

**Fix:** `isPanel()`. Qt marks such embedded popups as panels; nothing in
Weave's own item tree is one (verified across node, header, body, widget host,
ports, resize handle and the plot proxy), so it cleanly separates Qt's
deliberate grab from the implicit press grab the method exists to clean up.

Measured, with the shipped `BoolInputNode`: before, clicking row 0 left the
combo on row 1; after, it lands on row 0. Isolating the guard confirmed this is
the whole cause — nothing else in the press path had to change, and a drag
begun on a popup item still does not move the node.

### (c) The pyqtgraph context menu was offset at any zoom but 100%

**Symptom:** right-clicking a plot opened the menu at the cursor at 100% canvas
zoom, and increasingly far from it at any other zoom.

**Cause:** `ThemeAwarePlotWidget._on_scene_clicked` took the position from
`ev.screenPos()`. The plot is a `QGraphicsView` with its own inner scene,
embedded in a proxy in Weave's canvas; the inner scene computes `screenPos` by
mapping through the embedded widget, and that mapping does not traverse the
outer canvas transform. At 100% the transform is the identity and the two
agree — which is precisely why it only ever looked correct there.

**Fix:** `QCursor.pos()`, which is the physical cursor and immune to the
transform. This is the same fix the widget-level menus already carry
(`folder_list`, `file_tree`, `file_permission_list`); the plot path had simply
not been brought in line.

### (d) Ctrl+double-RMB framed a fragment, at the wrong scale

**Symptom:** zoom-to-node did not show the whole node.

**Cause:** two bugs in `CanvasView._focus_on_item`. `itemAt` returns the *leaf*
under the cursor — a port, the header, the widget proxy — so the framing was
computed from whichever fragment happened to be clicked. And the zoom was
pinned to `zoom_max` regardless of size, so anything larger than the viewport
at that scale was framed with its edges cut off.

**Fix:** resolve up to the owning node, then fit its scene rect the way
`fit_content` fits the whole scene — extracted as `_fit_rect(rect, margin)` and
now shared by both. A small node still zooms in, capped at `zoom_max`; a large
one zooms *out* far enough to show all of it. Measured: a 2440×1840 node in a
1000×700 viewport now frames at 0.316 with the whole node inside.

### Tests

Five added to `tests/test_widget_interaction.py` (F1, F1b, F2, F3, F4). Each of
the four fixes was verified to fail with the fix reverted and pass with it in
place; F1b is the regression guard for (a) and passes either way by design.

One trap worth recording: nodes carry **hidden** exec ports. The first draft of
F1 picked `childItems()`'s first `NodePort`, which is invisible and never takes
a hit — so the assertion passed for the wrong reason, on unfixed code. The
fixtures now select a visible port and assert the port really does resolve at
the chosen point *before* burying it.

## Performance verification (no regression)

Ran the full harness (`tests/perf/`, offscreen) on the branch head.

**`perf_engine`** — B3 gate (500-node chain warm settle) **3.3 ms**, identical
to the documented baseline. All topologies at baseline.

**`perf_canvas`** — the meaningful comparison is **branch vs `main` measured in
the same session** (see the caveat below), 2 runs each:

| metric | main | branch head |
|---|---|---|
| B1 drag ms/move | 4.73 · 5.74 | 4.79 · 4.19 |
| B1 exec Node paints | 451 · 446 | 442 · 449 |
| minimap renders | 11 · 13 | 11 · 10 |
| PC paint µs | 982 · 1131 | 1078 · 1023 |

Statistically identical → **no regression**. B1 stays far under the 16 ms
budget; B7 idle unchanged (0 repaints, 4 wakeups).

**`perf_undo`** — at or better than the documented P4.3 baselines:

| N | baseline walk | snapshot | delete | restore (doc) |
|---|---|---|---|---|
| 100 | 0.18 ms | 2.03 ms | 33.0 ms | 306 ms (556) |
| 500 | 0.74 ms | 12.12 ms | 221 ms (gate 2000) | 1766 ms (1934) |
| 1000 | 1.56 ms | 18.89 ms | 395 ms | 3286 ms (4086) |

**Caveat for future readers — the documented B1 baseline does not reproduce on
this machine today.** `PERF_REFACTOR_PLAN` §8 records B1 as 3.6 ms/move with 337
node paints; this session measures ~4.7–5.7 ms with ~448 paints **on `main`
itself**. Verified by checking out the pre-minimap commit (`837f8c3`), which
also gives ~4.6 ms / ~440. So this is environmental drift (machine state), not
code — do not read it as a regression, and always re-baseline against `main` in
the same session rather than against the numbers in the plan.

## How to run

```
QT_QPA_PLATFORM=offscreen <devpython> tests/test_widget_interaction.py
```

Branch `fix/widget-native-interaction`; commits `0470fe9`(1) `4d773f4`(F1)
`6459b16`(F2) `ce9ed27`(F3) `9e337ff`(F4) + F5.
