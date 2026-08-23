# Plan: Native mouse interaction for embedded pyqtgraph (and view-like) widgets

**Written:** 2026-07-16 (audit of `main` @ `6a42586`)
**Status:** PLANNED — no code changed yet.
**Symptom:** LMB-dragging inside a `PyQtPlotNode`'s plot moves/arms the *node*
(or does nothing) instead of panning the plot view. Only wheel zoom works.
**Constraints:** custom per-widget right-click menus, other widget contracts
(spinbox/text/slider/…), node dragging, ports, resize, rubber-band, shortcuts,
and undo behavior must all keep working exactly as today.

---

## 1. Root cause (two independent defects)

The framework *already has* the right architecture for this: per-widget-type
`InteractionPolicy` contracts (`widgetcore/interaction_contracts.py`), a
`PolicyRegistry`/`InteractionRouter` on the canvas
(`canvas/interaction_router.py`), and a `PlotWidgetContract` registered for
`pyqtgraph.PlotWidget` that declares LMB/MMB/RMB as `native_buttons`
(`interaction_contracts.py:130-150,210-214`). It never engages, for two
reasons:

### Defect A — policy lookup uses the *leaf* widget, never the contracted ancestor

`DefaultInteractionState._yield_to_proxy` (`canvas/states/default.py:207-226`)
resolves the widget under the cursor via `core.widget_at()`, which returns the
**deepest** child (`proxy_mixin.py:142-169` — for a plot that is the
scroll-area **viewport**, a plain `QWidget`). That leaf is passed straight to
`InteractionRouter.process_mouse_press`, whose
`registry.get_policy(type(widget))` (`interaction_router.py:148`) does a
direct dict hit plus `issubclass` walks over the *type* — and `QWidget`
matches no registered contract. So for any composite/scroll-area widget the
policy resolves to `None`, `process_mouse_press` returns without setting
`_active_widget` or locking node mobility, and the whole contract system is
bypassed.

The context-menu router solved this exact problem long ago with an **ancestor
walk** (`WidgetCore.binding_for_widget`, `widgetcore/core.py:589` — "the leaf
widget under the cursor is rarely the registered widget itself"). The
interaction path never got the same treatment. Same bug, two more sites:

- `CanvasView.mousePressEvent`'s MMB branch looks up
  `get_policy(type(item.widget()))` (`canvas/view.py:164-168`) —
  `item.widget()` is the **proxy root container** (a plain `QWidget`,
  `node/components.py:553`), so this lookup also never resolves.
- The Ctrl+Z event filter does `get_policy(type(obj))` on the focused leaf
  (`widgetcore/proxy_mixin.py:275`).

### Defect B — pyqtgraph ignores presses on the plot background; inside a proxy the press bubbles to the Node, which steals the mouse grab

`pg.PlotWidget` is itself a `QGraphicsView`. A LMB press over the plot canvas
is forwarded into pyqtgraph's internal scene, where **no pg item accepts the
grab** (the ViewBox pans via pg's scene-level drag machinery, which is driven
by *move* events — the press itself comes back **ignored**). In a top-level
window that's harmless. Inside a `QGraphicsProxyWidget`, an ignored press
propagates up the item chain: proxy → `NodeWidgetHost` → **`Node`**, which is
`ItemIsMovable`, accepts the press, and becomes the scene's mouse grabber —
so every subsequent move event drags the node and the plot never sees the
drag. Wheel zoom works only because `CanvasView.wheelEvent` special-cases
proxy hits explicitly (`view.py:116-136`) and wheel needs no grab.

(Even with Defect A fixed, B stands alone: locking node mobility stops the
node from *moving*, but the node still wins the grab and the plot still never
receives the drag.)

### Also found while auditing (fix in passing)

- `PlotWidgetContract.suppresses_node_drag=False` **contradicts its own
  docstring** ("suppresses canvas node dragging …",
  `interaction_contracts.py:132-135`). With Defect A fixed this flag is what
  locks the node during a plot press — it must be `True`.
- `PlotWidgetContract.modifier_map` is **dead code** — nothing anywhere reads
  `modifier_map`, and its keys OR a `KeyboardModifier` with a `MouseButton`
  (different enum types), so they could never match a real event anyway.
- `DefaultInteractionState.on_mouse_press` arms `_is_dragging = True` and
  snapshots drag-start positions even when the press was claimed by a widget
  (`states/default.py:285-298`) — harmless today (positions don't change) but
  it runs shake detection during widget drags; worth gating.

---

## 2. The fix (layered, one commit each)

### F1 — ancestor-walk policy resolution (fixes Defect A)

New helper (single source of truth), e.g. on `PolicyRegistry`:

```python
def resolve_policy_at(self, leaf: QWidget, stop_at: QWidget) -> tuple[Optional[InteractionPolicy], Optional[QWidget]]:
    """Walk leaf → parentWidget() up to (incl.) the proxy root; first widget
    whose type resolves via get_policy() wins. Returns (policy, owner).
    Boundary check: the walk MUST strictly terminate at `stop_at` (the proxy
    root container). It must not bubble past the proxy into the canvas/scene
    background to prevent accidental resolution of canvas-level policies."""
```

Use it at all three call sites:

1. `_yield_to_proxy` passes the resolved **owner** widget (not the leaf) to
   `process_mouse_press` (`states/default.py:219-224`).
2. `CanvasView.mousePressEvent` MMB branch: resolve from
   `widget.childAt(mapped_pos)` instead of the root container
   (`view.py:161-171`).
3. Ctrl+Z filter in `proxy_mixin.py:264-277`: resolve from the focused widget
   upward.

Mirrors `binding_for_widget`'s proven pattern. After F1, the existing
`PlotWidgetContract` actually resolves for clicks anywhere inside a plot, so
`_active_widget` is set → `is_widget_active()` is true during the drag →
`on_mouse_move` step 3 (`states/default.py:320-322`) already yields moves to
Qt, and shake/rubber-band/snapping stay out of the way. No behavior change
for simple widgets (spinbox leaf resolves to its internal `QLineEdit`, which
carries an equivalent LMB-native contract — verified in tests).

### F2 — press-claiming at the proxy (fixes Defect B)

`NodeProxyWidget` (`node/components.py:498`) is the single, central proxy
class every node widget lives in. Override `mousePressEvent`:

```python
def mousePressEvent(self, event):
    super().mousePressEvent(event)          # normal forwarding to the widget
    if event.isAccepted():
        return
    policy, owner = <resolve via F1 helper from childAt(event.pos())>
    if policy and event.button() in policy.native_buttons:
        event.accept()                      # keep the grab; don't bubble to Node
```

**Mechanism:** when the embedded widget ignores a press *but its contract
claims the button*, the proxy keeps the mouse grab. This ensures Qt routes
the following move events through the proxy into the widget, allowing
pyqtgraph's scene to see the moves and engage the ViewBox pan. Passive
widgets (QLabel etc., empty `native_buttons`) keep falling through to node
drag exactly as designed (`PassiveWidgetContract`,
`interaction_contracts.py:50-61`).

- **The risk:** `QGraphicsProxyWidget` grab semantics might differ from the
  hypothesis. Even if the proxy accepts the press and becomes the scene's
  mouse grabber, Qt's internal widget event routing may fail to forward the
  subsequent `mouseMoveEvent`s down to the `pg.PlotWidget` (because the
  widget originally called `ignore()` on the press).
- **The mitigation:** commit 1 includes the red repro test specifically to
  prove or disprove this mechanism *before* any widespread state-machine
  changes are made.
- **Fallback F2b:** if the repro test disproves the mechanism, accept the
  press at the widget level instead — `ThemeAwarePlotWidget.mousePressEvent`
  calls `super()` then `ev.accept()` (`library/pyqt_theme_plot.py:100`).
  Less general (per-widget opt-in), kept as plan B; the repro test decides.

### F3 — contract corrections

- `PlotWidgetContract`: `suppresses_node_drag=True` (match docstring; the
  node must not move while a plot drag is active).
- **Remove `RightButton` from `native_buttons`** so RMB stays with weave's
  scene-level context-menu pipeline (`canvas/core.py:271` →
  `canvas/menu.py:108` → `get_binding_at` → `build_widget_menu`) — this is
  what keeps the user's custom widget menus working over plots. pg's
  RMB-zoom-drag is given up deliberately (wheel zoom + LMB pan remain);
  revisit only if missed. pg's own context menu stays disabled
  (`setMenuEnabled(False)` in the widget) so the ignored
  QContextMenuEvent propagates to the scene handler as today.
- Delete the dead, type-broken `modifier_map` entries (leave the field —
  the vocabulary may get a real implementation later, see §5).

### F4 — default-state hardening

In `on_mouse_press`, when `process_mouse_press` resolved a native-button
policy (widget claimed the press), skip arming `_is_dragging` /
`_drag_start_positions` / shake tracking. Requires `process_mouse_press` (or
`try_handle`) to *report* the claim — return it from the F1-refactored path
(keep the external "yield to native dispatch" behavior: the handler still
returns False so the scene forwards the press; only the state's own drag
bookkeeping is skipped). **Exit & undo safety:** ensure that skipping
drag-arming does not block state-machine exit conditions (e.g., clicking
away to deselect must still function). Furthermore, assert that interacting
with a widget in this path pushes zero `MoveNodesCommand`s to the undo
stack, preventing undo pollution from empty/zero-distance drags.

### F5 — docs

Widget/node-author guideline section: what an `InteractionPolicy` contract
is, when a custom widget needs one (any widget that is itself a
view/scroll-area), how to register (`ContractRegistry.register` or the
`interaction_policy=` parameter of `register_widget`,
`widgetcore/core.py:223-225`), and the RMB-ownership rule (native RMB vs
weave widget menus — pick one).

---

## 3. Test plan

New Qt suite **`tests/test_widget_interaction.py`** (11th suite), built on
the proven synthetic-event harness (scene-level `QGraphicsSceneMouseEvent`
with `setButtonDownScenePos`, as in `tests/test_trace_following.py` —
handover §9.7). First commit extracts those helpers into a shared
`tests/interaction_harness.py` so both suites use one implementation, and
adds the **red repro test** (plot pan) before any fix lands.

pyqtgraph is a declared optional dep — the suite skips cleanly if missing
(same pattern as `test_imports.py`'s optional-dep handling).

### A. Repro / core fix

1. **Plot pan (the bug):** node with `PyQtPlotNode`; press over the plot
   canvas, drag, release. Assert: node `pos()` unchanged; plot
   `ViewBox.viewRange()` changed (pan happened); scene mouse grabber
   released after; node mobility restored (`ItemIsMovable` back on).
2. **Policy resolution unit tests (F1):** leaf = plot viewport → resolves
   `PlotWidgetContract`; leaf = spinbox's internal `QLineEdit` → resolves a
   LMB-native contract; leaf = `QLabel` → passive; unregistered plain
   widget → `None`. Also the view-MMB site and Ctrl+Z site resolve correctly.
3. **Proxy press-claiming (F2):** press over plot background → event accepted
   at proxy, `Node` is *not* the scene grabber; press over a `QLabel` in a
   different node → falls through, node drag works (passive contract intact).

### B. Regression — interactions that must not change

4. **Node dragging:** drag by header and by empty body margin → node moves,
   `MoveNodesCommand` pushed once, traces follow (plus keep
   `test_trace_following.py` green).
5. **Widget contracts:** spinbox click-and-type edits the value (no node
   drag); slider drag moves the slider; text edit gets focus + keyboard;
   combo popup opens above siblings (`NodeProxyWidget` popup z-hoisting,
   `components.py:515-526`, untouched but assert it still fires).
6. **Ports & resize:** connection drag from a port adjacent to the plot node
   still enters `connection_drag` state; resize handle press beats the
   widget area (handler order in `states/default.py:172-177` — ProxyWidget
   handler runs *first*; assert the resize handle, which sits outside the
   proxy rect, still wins at its position).
7. **Rubber-band & shake:** rubber-band from canvas background still selects;
   no shake detection triggers during a plot drag (F4).
8. **Wheel routing:** wheel over plot zooms the plot only (scrollbar-restore
   trick in `view.py:120-134` still blocks canvas bleed); wheel over
   background zooms the canvas.
9. **MMB:** over plot → native (contract has MMB); over background → canvas
   pan (`_start_panning`).

### C. Context menus (the user's explicit constraint)

10. **Custom widget menu:** widget type with a registered menu builder
    (`widget_menus.register` pattern, e.g. `library/file_tree.py:265`) —
    RMB over it still produces the custom menu (scene `contextMenuEvent` →
    `get_binding_at` path).
11. **RMB over the plot:** weave's menu pipeline still runs
    (`create_menu` invoked — monkeypatch the provider to observe); no pg
    menu, no pg zoom-drag; no rubber-band from RMB (view.py:154-155 guard
    intact).
12. **RMB on canvas background / node header:** canvas and node menus
    unchanged.

### D. State & undo integrity

13. **No undo pollution:** a plot pan session pushes zero undo commands;
    node drag after interacting with the plot pushes exactly one
    `MoveNodesCommand` (regression for the handover's "drags starting with
    widget focus" class of bugs).
14. **Escape hatch (pg-swallow mitigation):** Escape while plot is
    focus-active → `exit_widget_editing` unlocks and clears focus; canvas
    shortcuts (Ctrl+A/Delete) work again immediately (`route_key_event`,
    `interaction_router.py:125-139`; plot `captures_keyboard=False` means
    shortcuts were never blocked — assert that too). **Critical pg
    edge-case:** explicitly assert that pyqtgraph's internal event filters
    (which notoriously bind Escape for aspect-ratio locking) do *not*
    swallow the key press. If pg intercepts the event, mitigate by catching
    Escape in the `NodeProxyWidget` event filter *before* it propagates to
    the embedded pg scene, ensuring weave's canvas router receives it.
15. **Lock/unlock lifecycle:** after press-claim + release,
    `router._locked_nodes` empty and `_active_widget` None
    (`on_mouse_release` → `unlock_all`, `states/default.py:367-370`);
    repeated drags don't leak locks.

### E. Manual GUI verification checklist (synthetic events can't cover all)

- Real-mouse plot pan + wheel zoom + axis-drag (pg axis items) feel native.
- Drag the node by its header immediately after a plot pan (grab handoff).
- Combo popup over a plot node renders above it.
- Dock-panel mirror of the plot (`MirrorContract` clone) unaffected — panel
  widgets are plain children, not proxied.
- Minimap drag/lens unaffected.
- A second view-like widget (e.g. `QTextBrowser` in the markdown node):
  text selection by drag still works (TextEditContract path through the new
  ancestor walk).

---

## 4. Commit sequence

| # | commit | contents |
|---|---|---|
| 1 | test harness + red repro | `tests/interaction_harness.py` (extracted helpers), `test_widget_interaction.py` with A1 failing, rest of suite skeleton |
| 2 | F1 ancestor-walk policy resolution | helper + 3 call sites + tests A2 green |
| 3 | F2 proxy press-claiming | `NodeProxyWidget.mousePressEvent`; A1/A3 green |
| 4 | F3 contract corrections | `suppresses_node_drag=True`, drop RMB from plot natives, delete dead modifier_map entries; C-tests green |
| 5 | F4 state hardening | drag-arming gate; B7/D13 green |
| 6 | F5 docs | guideline section + this file's results log |

House rules apply: all existing suites + ruff + mypy green after every
commit; no behavior change outside the audited paths.

---

## 5. Open decisions (your call before commit 4)

1. **RMB over plots — DECIDED, then REFINED (see F6 below).** Original F3
   call: drop RMB from `native_buttons` so right-click routes to weave's
   scene menu (pg RMB-zoom given up). **Superseded by user request:** keep
   pg's RMB-*drag* zoom AND the weave menu on RMB-*click*. F6 re-adds RMB as
   native and disambiguates drag-from-click via pyqtgraph's own
   `sigMouseClicked` (fires on click, never on drag); the plot raises the
   weave menu itself and sets `handles_own_context_menu` so the scene-level
   path skips it. pg's own menu stays disabled. Net: LMB/MMB pan, wheel +
   RMB-drag zoom, RMB-click → weave menu, no menu during a zoom.
2. **Modifier escape hatch — DECIDED: deferred (skip `Shift+LMB` for
   commit 4 and V1).** With LMB owned by the plot, moving the node happens
   via the header/margins. Rationale: the risk of introducing state-machine
   regressions in commit 4 outweighs the UX friction — standard node-based
   UIs (Blender, Unreal, Substance) rely heavily on header-dragging, so
   users have established muscle memory for it, and implementing
   `modifier_map` opens a new vector for edge cases (e.g. Shift released
   mid-drag). If user feedback post-release indicates high friction,
   `modifier_map` can be implemented in an isolated, non-breaking future PR.
3. **Contract for other view-like widgets — DECIDED: keep opt-in
   (conservative).** Commit 4 does *not* register blanket contracts for
   `QGraphicsView` / `QAbstractScrollArea`. Each embedded view-like widget
   opts in explicitly by registering its own `InteractionPolicy`
   (`ContractRegistry.register`, or the `interaction_policy=` parameter of
   `register_widget`, `widgetcore/core.py:223-225`). Rationale: a blanket
   contract would silently change interaction semantics for any future
   scroll-area-based widget (including ones that *should* fall through to
   node drag), and the ancestor-walk resolver (F1) already makes per-type
   opt-in a one-line registration. F5 docs cover exactly when a custom
   widget needs one. Revisit if the opt-in step proves to be a recurring
   footgun for widget authors.

---

## 6. Risks

| risk | mitigation |
|---|---|
| QGraphicsProxyWidget grab semantics differ from the F2 hypothesis (moves not forwarded to the ignoring widget) | repro test is commit 1 — the mechanism is proven or disproven before anything ships; fallback F2b (widget-level accept) is one line in the plot widget |
| ancestor walk resolves an unexpected contract for nested composites (spinbox→QLineEdit) | resolution unit tests enumerate every bundled widget type; walk stops at the proxy root |
| RMB press-claiming would eat context menus | RMB removed from plot natives (F3); QContextMenuEvent path is separate and tested (C10-12) |
| focus fallback (`is_widget_active` via `focusItem`) keeps canvas yielding after clicking away | existing non-widget-click branch clears focus + unlocks (`states/default.py:267-275`); D15 covers it |
| pyqtgraph version drift (scene/drag internals) | fix sits entirely in weave's routing layer; nothing patches pg internals |

---

## 7. Results log

Append `date / commit / evidence` entries here as work lands.
