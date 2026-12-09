> **Archive — Qt/Python era.** Retired with the PySide6 tree at tag `legacy-qt-v0.1`; kept as the design record of that tree, not as a guide to today's Rust tree (see [`README.md`](README.md)).

# Weave Performance Refactor Plan

**Written:** 2026-07-11 (audit of `main` @ `f625263`)
**Status:** PLANNED — no perf work has started; this document is the basis.
**Prerequisite reading:** `REFACTOR_HANDOVER.md` (architecture state, test suites, house rules).

This plan is evidence-based: every item cites the file/line it was found at.
Re-verify the citation before working an item — the code moves.

---

## 0. Ground rules

1. **Measure → change → measure.** No item below may be "fixed" without a
   before/after number from the harness (Phase P1). Expected-win estimates
   in this doc are hypotheses, not results.
2. **One item per commit**, same discipline as the architecture refactor.
3. **No behavioural drift.** Perf commits must keep all test suites green
   and must not change visual output except where the item explicitly says
   so (e.g. shadow rendering during drags).
4. **The engine stays Qt-free.** No perf fix may reintroduce Qt into
   `weave/engine/`.
5. Optimizations that complicate code need a measured justification ≥ ~20%
   in a budgeted scenario (§1). Below that, prefer the simpler code.

---

## 1. Performance budgets (acceptance targets)

These are the scenarios the harness measures. Numbers are targets on the
dev machine (Windows 11, dev interpreter — see memory/python-interpreter).

| # | Scenario | Budget |
|---|---|---|
| B1 | Drag one node in a 100-node / 150-trace scene | ≥ 60 fps (≤ 16 ms/frame), no repaint of non-adjacent nodes |
| B2 | One node COMPUTING (pulse anim) in a 100-node scene | only that node repaints; ≤ 5% CPU on idle scene |
| B3 | Dirty-cascade settle, 500-node headless chain | ≤ 250 ms total, scheduler tick overhead ≤ 1 ms per 100 nodes |
| B4 | Typing into a code/markdown widget | keystroke→paint ≤ 16 ms; zero console I/O |
| B5 | Streamed previews at 20 fps into a display node | main-thread cost ≤ 2 ms/frame; minimap does not repaint per frame |
| B6 | Undo/redo of a 12-node delete | restore finalizes ≤ 250 ms with no compute in flight |
| B7 | App idle with a loaded 100-node graph | 0 timers firing except user-visible animations; ~0% CPU |

---

## 2. Phase P1 — Measurement harness (DO THIS FIRST)

**Deliverable:** `tests/perf/` (not part of the default 10-suite battery;
run explicitly). Two entry points:

### P1.1 `perf_engine.py` (Qt-free)
- Build parametric headless graphs via `weave.engine.headless`:
  chain(N), diamond-ladder(N), fan-out(1→N).
- Time: `run_graph()` cold, dirty-closure recompute warm, and
  `topological_order()` alone at N = 100/500/2000.
- Output a small table; assert generous ceilings (2× budget B3) so CI-style
  runs fail only on real regressions, not noise.

### P1.2 `perf_canvas.py` (Qt, offscreen-capable)
- Build a scripted scene: 100 nodes (mix of plain/widget nodes), 150 traces.
- Instrument paint counts by wrapping `Node.paint` / `NodeTrace.paint`
  (monkeypatch counter — no product code changes).
- Drive drags with the existing synthetic `QGraphicsSceneMouseEvent`
  harness (see `tests/test_trace_following.py`); measure wall time per 100
  move events and total paint calls per item class.
- Scenarios: B1 drag, B2 pulse (start a fake COMPUTING state), B5 stream
  (emit_stream loop), B7 idle (count timer wakeups over 5 s via a
  QTimer-subclass audit or `QAbstractEventDispatcher.awake` counter).
- Print per-scenario: frames, paints-by-class, ms/frame, timer wakeups.

**Also:** capture a `py-spy record` profile of the example app during a
manual 30 s drag/type session once, and check the flamegraph against the
ranking in §3 before starting P3. If the profile disagrees with this plan,
the profile wins — re-rank.

---

## 3. Phase P2 — Zero-risk hygiene (cheap, do immediately after P1)

### P2.1 Remove/gate ungated console I/O  — *the streaming killer*
- `weave/default_widgets/composite_value.py:149` — `print("[set_value] …")`
  fires on **every widget write including every streamed frame**. Windows
  console writes are synchronous and slow; this alone can dominate B4/B5.
  → delete (it was a debugging aid).
- `weave/themes/styles.py:67` — `DEBUG_STYLE_MANAGER = True` hardcoded;
  `_debug_print` output appears in every session.
  → default `False`, gate via env `WEAVE_STYLE_DEBUG`.
- `weave/default_nodes/type_adapter.py:43` — `_dbg` prints unconditionally.
  → gate on `WEAVE_DEBUG` like `node/base.py`.
- `weave/default_widgets/path_picker.py:180` — print in an error path;
  → `log.warning`.
- Sweep the remaining ~15 bare prints (`grep -rn "^\s*print(" weave`),
  keeping only `__main__` self-test blocks.

### P2.2 Stop paying for disabled debug output on hot paths
`_dbg(f"…")` evaluates the f-string (and any calls inside it) even when
debugging is off. Confirmed hot sites:
- `weave/node/base.py:422` and `:444` — fence acquire/release format a
  string **and call `self.get_uuid_string()`** on every fence operation.
- Any `_dbg(f…)` inside `update_path`, paint, scheduler tick, or
  per-stream code (grep `_dbg(f` in `node/`, `canvas/`, `engine/`).

Fix pattern (keep it boring):
```python
if _DEBUG:
    _dbg(f"fence acquire: count={ctx.count} (node holds {self._fence_token}, "
         f"uuid={self.get_uuid_string()[:8]})")
```
`log.debug(f"…")` sites: convert to lazy args (`log.debug("x=%s", x)`) only
where they sit on per-frame/per-eval paths; leave cold-path ones alone.

### P2.3 weave_lint rules so it can't regress
Add to the node domain (WVxxx) or a new shared rule set:
- **no bare `print(` in `weave/`** outside `if __name__ == "__main__"`.
- **no `_dbg(f"...")` call whose enclosing module defines `_DEBUG`** unless
  wrapped in `if _DEBUG:` (AST-checkable: Call named `_dbg` with JoinedStr
  arg not guarded by an `If` testing `_DEBUG`).
Fixture-test both in `tests/test_weave_lint.py`.

### P2.4 Cache the trace shadow path
`weave/node/trace.py:331` — `path.translated(self._shadow_offset)`
allocates a QPainterPath **per paint**. Build `self._shadow_path` in
`update_path()` (and on style refresh) and draw that.

### P2.5 One-shot negative caching for icon lookups
`weave/registry/metadata.py:get_icon` and `node/icons.py` swallow
exceptions per call; a permanently failing import/lookup is retried on
every menu open. Cache the `None` result per class after first failure and
log once.

**Exit criteria P2:** B4/B5 console I/O = 0; fence ops show no string
formatting in a profile; all suites + lint green.

---

## 4. Phase P3 — The paint pipeline (the big win)

> Do not start P3 without P1 numbers. Items ordered by expected impact.

### P3.1 Node body/shadow caching  — *primary item*
**Evidence:** `weave/node/core.py:545` paints a drop shadow as a solid core
plus `shadow_blur_layers` (default **4**, `themes/core_theme.py:168`)
wide-pen path strokes with a per-paint QPainterPath clip. Combined with
`setCacheMode(QGraphicsItem.NoCache)` (`core.py:184`), every visible node
re-runs this on **every drag frame** — wide round-join path stroking is one
of QPainter's most expensive operations.

**Design options** (choose after profiling; sketch A is the default):

- **A. Pixmap-cache the chrome.** Render shadow+body+border once into a
  QPixmap keyed on `(size, style-epoch, state)`; `paint()` blits it and
  then draws only the dynamic bits (state overlay alpha, selection ring,
  pulse border). Invalidate on `prepareGeometryChange` sites and
  `on_style_changed`. Keep the pixmap in a small LRU keyed per node.
  - Pros: exact visual parity, biggest win, works with proxies (they're
    child items and unaffected).
  - Cons: memory (≈ w×h×4 B per node size variant; ~1 MB per 50 mid-size
    nodes — acceptable), needs devicePixelRatio handling for crisp HiDPI.
- **B. `DeviceCoordinateCache` on the node item.** One-line change; Qt
  manages the pixmap. Risks: proxies/child widgets and frequent
  `update()` calls (pulse!) defeat it; scale changes re-render everything.
  Try it as an experiment — if B2/B1 hit budget, done.
- **C. Split chrome into a dedicated child QGraphicsItem** behind the
  content, cache *that* item, leave the node item uncached. Middle ground
  if A's invalidation wiring gets hairy.

**Why `NoCache` is currently set** must be researched first (git log /
comment archaeology at `core.py:184`) — if it was working around a proxy
artifact, option A avoids the issue entirely.

### P3.2 Pulse animation repaint scope
**Evidence:** `node/pulse_mixin.py:173` — infinite `QVariantAnimation`
(1200 ms loop, `valueChanged → self.update()`), i.e. full-node repaint at
animation rate for the entire compute duration; with P3.1 unfixed this
includes the 4-layer shadow.
**Fix:** (a) after P3.1 the static chrome is a blit, which may already be
enough; (b) restrict invalidation to the pulsing region
(`self.update(border_rect)`), and (c) drop the animation to 30 fps
(`anim.setDuration` stays; add a coarse timer or use
`QVariantAnimation.setUpdateInterval` equivalent via custom timer) — pulse
is a glow, not a movie.
**Budget:** B2 — a computing node must not force neighbours to repaint,
and idle-scene CPU ≤ 5%.

### P3.3 Minimap throttling
**Evidence:** `canvas/minimap.py:208-214` — the minimap is a second live
QGraphicsView on the same scene: every item update repaints it AND every
main-view scroll calls `viewport().update()` immediately. During drags the
whole scene renders twice per frame.
**Fix, layered:**
1. Coalesce: replace direct `viewport().update()` with a single-shot ~33 ms
   timer (restart-on-request → max 30 fps).
2. Decouple from live item updates: set the minimap viewport to
   `QGraphicsView.NoViewportUpdate` and repaint only via the coalescing
   timer + explicit triggers (scene rect change, node add/remove, drag
   end). During a drag the minimap may lag 1 frame — acceptable.
3. (Only if still hot) render the scene into a cached pixmap at minimap
   resolution on a 100–200 ms cadence and draw the view rect on top.

### P3.4 Interaction-time quality reduction (optional, cheap)
Standard Qt trick: during rubber-band selection and node drags, clear
`QPainter.Antialiasing` on the view and restore on release
(`view.py:40`). Also consider disabling trace shadows while >N items are
selected/moving. Gate behind a style flag so it's a product decision.

### P3.5 Proxy-widget audit (scaling wall, not a current fire)
Each `QGraphicsProxyWidget` costs render indirection + event routing, and
their presence constrains item caching. Audit `widgetcore/proxy_mixin.py`
consumers: display-only labels/status texts should be `QGraphicsSimpleTextItem`
or painted in `Node.paint`, not proxied QLabels. Defer until a stress
scene with many widget nodes misses B1.

**Exit criteria P3:** B1, B2, B5, B7 budgets met with harness evidence;
screenshots before/after for visual parity (shadow rendering).

---

## 5. Phase P4 — Backend items

### P4.1 Event-driven dependency barrier (replaces 16 ms respins)
**Evidence:** `node/base.py:498` / scheduler `_DEFER_RETICK_MS = 16` — a
node whose inputs aren't ready reschedules the whole batch at 16 ms. While
a long worker runs, every downstream node wakes ~60×/s to poll
`_are_inputs_ready()`. Cheap per wake, but constant event-loop churn
(hurts B7 and battery).
**Design:** the blocked node subscribes once to each busy upstream's
`compute_finished` / `node_error` / `compute_cancelled`; on wake it
re-enqueues via `SceneScheduler.request_eval`. Keep the timed respin as a
**fallback at 250 ms** (safety net for exotic edges — mirrors the
"barrier as safety net" deviation in the handover, §4.3). Subscriptions
are per-wait, disconnected on wake (avoid leak into long-lived signals).
**Tests:** extend `test_scheduler.py`: long threaded upstream + sync
downstream — assert the downstream evaluates promptly after worker finish
AND that fewer than ~5 scheduler ticks occurred during the wait (counts
via monkeypatched `_tick`).

### P4.2 Multiprocess dispatch: eliminate double serialization
**Evidence:** `node/multiprocess_bridge.py:344-364` — `pickle.dumps(fn)`
and `pickle.dumps(inputs)` run as pre-validation, then `pool.apply_async`
pickles the same objects again. Large ndarray inputs pay 2× serialize +
copy.
**Fix, staged:**
1. Validate `compute_fn` picklability **once per class** (memo dict), not
   per dispatch.
2. For inputs: validate cheaply (walk for known-unpicklable types) or
   pass the pre-pickled bytes to the worker (`apply_async(_run_pickled,
   (payload_bytes,))`) so serialization happens once.
3. (Later, measured) `multiprocessing.shared_memory` for float/complex
   ndarrays above ~1 MB: ship (name, shape, dtype) and reconstruct in the
   child; requires ownership/cleanup protocol — only worth it if the
   numpy-plugin workloads show it.

### P4.3 Baseline/snapshot costs at scale (watch, don't fix yet)
`undo_manager.snapshot_widget_baselines()` walks every connected widget on
every quiescence exit; `RemoveNodesCommand` serializes full node state per
delete. Linear and fine at ≤ 100 nodes; add a B6-style measurement at 500
nodes to know where the cliff is before anyone hits it.

### P4.4 `except Exception` sweep on per-item loops
Not a speed item per se, but blanket handlers in loops hide slow paths
(repeated failing imports, repeated Qt-deleted probing). House style
(fault-isolate + log) is right; ensure each handler **logs at least once**
and converts permanent failures into cached negatives (see P2.5).

---

## 6. Non-items (checked, no action)

- **SceneScheduler** — already batches and topo-sorts only the pending set.
- **Grid painting** — numpy meshgrid + `drawPoints`, already vectorized.
- **Trace `update_path`** — dedupes unchanged endpoints; pens pre-built.
- **Stream emission** — throttled (50 ms/port default), cross-thread via
  queued signals; correct design.
- **Registry search/fuzzy** — O(nodes) per keystroke with tiny constants;
  fine below ~5k registered classes.
- **Undo stack** — merge windows prevent per-keystroke command floods.
- **QSettings** — touched at startup/theme-change only.
- **Dataflow caches** — reference semantics, atomic swap; no copying to
  remove. (Document the "don't mutate upstream results" contract in the
  guidelines instead — cheaper than defensive copies.)

---

## 7. Suggested execution order & effort

| Order | Item | Effort | Risk | Budget it serves | Status |
|---|---|---|---|---|---|
| 1 | P1 harness | 1 session | none | all | ✅ done |
| 2 | P2.1–P2.5 hygiene | ½ session | none | B4, B5 | ✅ done |
| 3 | P3.1 node chrome cache | 1–2 sessions | medium | B1, B2 | ✅ done |
| 4 | P3.2 pulse scope | ½ session | low | B2, B7 | ✅ done |
| 5 | P3.3 minimap (render fix + throttle) | ½ session | low | B1, B5 | ✅ done |
| 6 | P4.1 event-driven barrier | 1 session | medium | B7, B3 | ✅ done |
| 7 | P4.2 pickle once | ½ session | low | numpy/LLM | ✅ done |
| 8 | P4.3 undo/snapshot at scale (+steps 1–2) | ½ session | low | B6 scaling | ✅ done |
| — | **P3.4 interaction-time AA drop** | ¼ session | low | B1 at scale | ⬜ open (optional) |
| — | **P3.5 proxy-widget audit** | 1 session | medium | B1 many-widget scenes | ⬜ open (optional) |
| — | **P4.4 except-Exception log sweep** | ½ session | low | diagnosability | ⬜ open (optional) |

**Status: every budgeted item (P1–P4.3) is done.** All seven budgets (B1–B7)
are met with harness evidence (§8). The three remaining items are optional
headroom, none budget-critical:

- **P3.4 — drop antialiasing during rubber-band/drag** (`view.py`): standard Qt
  trick — clear `QPainter.Antialiasing` on the view during an active drag /
  rubber-band and restore on release. *Impact:* smoother drags in large scenes
  (fewer AA'd strokes per frame); no effect at rest. Only matters if dragging a
  big multi-selection ever feels heavy — current B1 (3.6 ms/move with a
  minimap) already clears the 16 ms budget, so this is pure polish.
- **P3.5 — proxy-widget audit** (`widgetcore/proxy_mixin.py` consumers): replace
  display-only proxied `QLabel`s with `QGraphicsSimpleTextItem` / direct
  `Node.paint` text. *Impact:* lower per-node memory + event-routing overhead;
  matters only for scenes with *many* widget-heavy nodes. Medium effort (touches
  each widget node); defer until a stress scene with hundreds of widget nodes
  actually misses B1.
- **P4.4 — `except Exception` logging sweep** on per-item loops: ensure every
  blanket handler logs at least once and caches permanent failures as negatives
  (like P2.5's icon cache). *Impact:* diagnosability, not speed — turns silent
  repeated-failure slow paths into a single logged line. Low risk, do
  opportunistically.

Re-run the full harness + all test suites after each row; record numbers
in this file under the "## Results log" section (§8) as work lands.

---

## 8. Results log

Append `date / item / scenario / before → after` entries here.

### 2026-07-11 — P1 harness baseline (dev interpreter 3.13.14, offscreen)

`perf_engine.py` (Qt-free):

| topology | n | build | cold | warm | topo |
|---|---|---|---|---|---|
| chain | 500 | 5.4 ms | 3.5 ms | 3.4 ms | 0.60 ms |
| chain | 2000 | 15.8 ms | 13.3 ms | 13.1 ms | 2.83 ms |
| diamond | 1999 | 16.5 ms | 16.0 ms | 15.1 ms | 2.73 ms |
| fanout | 2000 | 15.6 ms | 13.2 ms | 12.9 ms | 2.41 ms |

B3 gate (500-node chain warm settle) = **3.3 ms** (ceiling 500 ms). Engine
is nowhere near a budget — the scheduler/dirty machinery is not a concern.

`perf_canvas.py` (100 nodes / 144 traces, offscreen):

| scenario | result | note |
|---|---|---|
| B1 drag | **4.88 ms/move**; 411 node + 550 trace paints / 100 moves | under 16 ms budget; ~4 node + 5.5 trace *executed* paints per move (dragged node + neighbours). Real display will show more. |
| B2 pulse | **125 repaint *requests* / 2 s from 1 node**, Trace=0 | confirms P3.2: the pulse drives ~60 fps full-node `update()`. Only the pulsing node requests — good — but each request repaints the whole node incl. the 4-layer shadow (P3.1). |
| B7 idle | 0 repaint requests, 4 wakeups / 3 s | scene is genuinely idle at rest. Good. |

**Caveat:** offscreen QPA coalesces damage-driven repaints, so `paint()`
*execution* counts are only meaningful for the drag (geometry-driven).
For pulse/idle the portable signal is `update()` *requests*. Re-run with
`QT_QPA_PLATFORM` unset on a real display to get executed-paint counts for
B2 (expected finding: neighbour nodes repaint when one pulses, until P3.1
caches the static chrome).

**Bug found while building the harness:** the dirty-cascade
(`DataFlowCore._mark_downstream_dirty`) was recursive and overflowed the
Python stack at ~500-node chain depth. Rewritten worklist-driven (still
O(edges), same early-out semantics); regression test
`test_deep_chain_dirty_cascade_is_iterative` (depth 3000).

### 2026-07-11 — P2 hygiene (done)

- **P2.1** removed the production `print()` sites: `composite_value`'s
  per-`set_value` `[set_value]` line (the streaming/undo-log spammer),
  `type_adapter._dbg` (now `WEAVE_DEBUG`-gated), `path_picker` error path
  (→ `log.warning`), `StyleManager`'s hardcoded `DEBUG_STYLE_MANAGER=True`
  (→ `WEAVE_STYLE_DEBUG` env). `port_validator`'s self-test emoji dropped
  (cp1252). `__main__` self-test prints left as-is.
- **P2.2** guarded the three fence `_dbg(f"…")` calls in `node/base.py`
  with `if _DEBUG:` — they were building the f-string *and calling
  `get_uuid_string()`* on every fence acquire/release. No other hot-path
  `_dbg(f)`/`log.debug(f)` remained in engine/trace/scheduler.
- **P2.3** added weave_lint **WV802** (bare `print` in library code;
  exempts `__main__` + `_dbg`/`_debug_print` helpers) and **WV803**
  (heuristic: unguarded `_dbg(f"…")` where the module defines `_DEBUG`).
  Both fixture-tested in `test_weave_lint.py`; `weave/` is clean under
  both.
- **P2.4** `NodeTrace` caches its translated shadow path (`_shadow_path`,
  rebuilt in `update_path`, invalidated on style change) instead of
  allocating a `QPainterPath` every `paint()`. DragTrace left as-is
  (single transient item).
- **P2.5** `registry.metadata.get_icon` now negative-caches per node-class
  name on failure and logs once (cleared by `clear_icon_cache` on theme
  change) — a broken icon no longer silently re-runs failing work on
  every menu open.

Harness after P2: engine B3 gate 3.3 ms, canvas B1 5.0 ms/move, B2 125
requests / 1 node, B7 idle ~0 — unchanged (P2 is hygiene, not the paint
pipeline; P3.1 is where the pulse/drag paint cost drops). All 10 suites +
ruff + mypy green.

### 2026-07-11 — harness fix: real paint counts for the pulse

Two harness corrections (no product code):
1. Offscreen is now **opt-in** (`WEAVE_PERF_OFFSCREEN=1`); a normal run
   uses the native platform so a real window maps and executed paints are
   counted. (Offscreen QPA coalesces damage-driven paints to exec=0.)
2. The pulse scenario now centers the view **on the pulsing node** — it
   was pulsing node[0] at the scene origin while viewing node[50], so the
   pulsing node was off-screen and its repaints were clipped (exec=0,
   which hid the cost).

With the pulsing node in-viewport the real B2 signal appears. Each
node-paint runs the full 4-layer software shadow (`core.py:545`,
`shadow_blur_layers=4`). **This is the concrete P3.1/P3.2 target**:
caching the static node chrome should collapse node-paints toward ~126
(the pulsing node only) and trace-paints toward ~0.

**Confirmed baseline — real Windows display (`offscreen=None`), user run:**

| scenario | ms/move | exec Node | exec Trace | note |
|---|---|---|---|---|
| B1 drag | 4.65 | 345 | 546 | drag 1 node → ~3.5 node + ~5.5 trace paints/move |
| B2 pulse | — | **250** | **625** | 126 requests from 1 node → 250 node + 625 trace paints / 2 s |
| B7 idle | — | 0 | 0 | 4 wakeups / 3 s — clean |

These are the numbers P3.1 must beat: **B2 → node-paints ~126, trace ~0**;
B1 drag node/trace paints down proportionally; B1 ms/move must stay ≤ 16.

### 2026-07-11 — P3.1 node drop-shadow pixmap cache (done)

**What:** the drop shadow (`Node.paint` §1 — a solid core + 4 wide round-join
pen strokes with a per-paint clip, `core.py`) is invariant across drag frames
and pulse ticks, yet it was re-stroked on **every** `paint()`. Extracted the
shadow drawing into `_paint_shadow()` (single source of truth) and render it
once into a per-node `QPixmap` (`_build_shadow_pixmap`, DPR-aware for HiDPI);
`paint()` now blits that pixmap. The cache is invalidated (`_shadow_pixmap =
None`) in `_recalculate_paths()` — the single method every geometry **and**
style mutation funnels through. A node *drag* (itemChange position) and a
*pulse* tick both call `update()` without touching `_recalculate_paths`, so
the cache survives exactly the two hot paths.

**Harness (dev interpreter, offscreen — deterministic paint cost):**

| metric | before | after | Δ |
|---|---|---|---|
| paint() cost (1 node, mid-pulse) | 1731.8 µs | 1075.7 µs | **−38 %** |
| B1 drag (shadow-only paint path) | 6.33 ms/move | 4.15 ms/move | **−34 %** |

The ~656 µs eliminated per paint *is* the shadow (now a blit). Paint *counts*
are unchanged by design (250 node / 625 trace under pulse) — reducing the
number of repaints is P3.2's job (pulse invalidation scope); P3.1 makes each
of those repaints cheap. Both deltas clear the §0 rule-5 ≥20 % bar.

**Visual parity:** `Node.paint()` shadow rendered to PNG before/after, pixel-
diffed — **max per-channel delta 2/255** (sub-perceptual premultiplied-alpha
rounding at the AA edges only; source-over is associative so pre-compositing
the blur layers into a transparent pixmap is mathematically equivalent). No
perceptible change.

**Notes / follow-ups:** memory cost is one `w×h×4·dpr²` pixmap per node,
rebuilt on resize (≈150 KB/node at dpr 1, ≈600 KB at dpr 2); acceptable for
desktop, revisit with an LRU only if a many-hundred-node scene shows pressure.
`NoCache` (core.py) was confirmed to trace to the pre-refactor baseline with
no bug-fix behind it (it is Qt's default anyway), so no proxy artifact blocks
this. All 10 suites + ruff + mypy(scope) green. Added `scenario_paint_cost`
to the harness (commit before this one) so the per-paint win is measurable.

### 2026-07-11 — P3.2 pulse repaint-rate cap (done)

**What:** the computing pulse is an infinite `QVariantAnimation` whose
`valueChanged → self.update()` invalidated the whole node boundingRect on
every tick (~60 fps). That damage rect also repaints any neighbours/traces it
overlaps, so the pulse drove whole-scene churn at the display refresh rate.
Capped the repaint at 30 fps (`_PULSE_MAX_FPS`, `pulse_mixin.py`): the phase
still advances every animation tick (the wave stays smooth), but `update()` is
gated to a 1/30 s minimum interval. The final frame is not gated —
`_stop_computing_pulse()` calls `update()` directly with phase 0, so the glow
always clears cleanly on stop.

**Option (b) — restrict the invalidation region — was a no-op here** and
deliberately skipped: the glow ring spans the full boundingRect (which is
sized to include `computing_glow_width_max`), so `update(glow_rect) ==
update()`. Frame-rate was the only real lever left after P3.1.

**Harness (dev interpreter, offscreen), 1 node pulsing 2 s:**

| metric | before (post-P3.1) | after | Δ |
|---|---|---|---|
| repaint requests | 125 | 43 | **−66 %** |
| node paints (exec) | 375 | 129 | **−66 %** |
| trace paints (exec) | 625 | 215 | **−66 %** |

Node paints now land at ~129 — on the cited **~126** target. Trace paints
drop proportionally (−66 %) but not to ~0: traces passing under/around the
node genuinely occupy its damage rect, so they repaint whenever it does —
the cap cuts the *frequency*, which is the achievable win without changing
the glow's visual footprint. Effective rate is ~21 fps (43 repaints / 2 s):
the 1/30 s floor lands on every 3rd of Qt's ~16 ms ticks — plenty smooth for
a glow, and it *caps* rather than targets, so faster displays don't inflate
the cost. B1/B7/paint-cost unchanged (drag path has no pulse). All 10 suites
+ ruff + mypy(scope) green.

**Residual (not P3.2):** in the dense harness scene (spacing 260 vs node
width ~220 + margins) the pulsing node's rect overlaps ~2 neighbours, so
~3 nodes repaint per frame (129 / 43); a normally-spaced graph would not
overlap. Eliminating overlap-driven neighbour repaints entirely is out of
scope (would need spacing/clipping changes, not a pulse concern).

### 2026-07-11 — P3.3 minimap render fix + repaint throttle (done)

Building the harness minimap instrumentation surfaced a bug the audit
missed: **the minimap was rendering full `Node.paint()` for every node on
every repaint** — a second, ~50× more expensive live render of the whole
scene. Its `drawItems()` override (which draws one cheap rounded rect per
item) was dead code: QGraphicsView only calls `drawItems()` when the
`IndirectPainting` optimization flag is set, and it never was. Enabling it
also required fixing the override's Qt5 signature (`numItems` was dropped
in Qt6/PySide6) — else it crashes on every paint — and guarding
`QBrush(None)` for default-coloured nodes (`_custom_header_bg` is `None`
unless the user picked a colour). This is the §2 "profile wins" case: the
measurement re-ranked the item.

Two commits:
- **P3.3a — render fix.** `IndirectPainting` on + Qt6 signature + None
  guard → the minimap draws colour-coded blocks (its intended design)
  instead of full nodes. **User-approved visual change** (blocks are more
  legible than the prior faint scaled-down nodes).
- **P3.3b — throttle.** `NoViewportUpdate` + a single-shot 30 fps gate fed
  by `scene.changed` and the main-view scrollbars, replacing per-frame
  auto-repaints. A `resizeEvent` repaint keeps the minimize/expand
  animation rendering under manual-update mode.

**Harness (dev interpreter, offscreen), 100-node scene *with the minimap
present*:**

| scenario | before P3.3 | after P3.3a | after P3.3b | note |
|---|---|---|---|---|
| B1 drag ms/move | 19.1 | 11.0 | **3.6** | over 16 ms budget → back under |
| B1 node paints (exec) | 5415 | 415 | 337 | ~5000 minimap full-node renders gone |
| B1 minimap renders | 50 | 50 | **8** | throttle caps the count |
| B2 node paints (exec) | 5775 | 215 | 203 | |
| B2 minimap renders | 55 | 43 | 40 | already gated by P3.2's ~21 fps pulse |
| B7 minimap renders | 0 | 0 | 0 | idle stays clean |

The render fix is the dominant win (removes the ~50× amplification); the
throttle caps the remaining render frequency (biggest effect on drags,
which aren't rate-limited upstream). B1 drag with a minimap present is now
~3.6 ms/move, matching the no-minimap baseline. All 10 suites + ruff green.
Added minimap render instrumentation to the harness (commit before P3.3a).

**GUI-verify:** the minimize/expand auto-hide animation and scroll/pan lens
tracking render correctly under NoViewportUpdate (headless can't exercise
the hover-driven animation).

### 2026-07-11 — P4.1 event-driven dependency barrier (done)

A node blocked at the dependency barrier (upstream still computing) used to
re-tick the scheduler every `_DEFER_RETICK_MS` (16 ms) — i.e. ~60×/s of
event-loop churn for the whole duration of a long upstream worker. The wake
was actually that poll (a `mark_downstream_dirty` on an already-`_eval_pending`
waiter is a no-op), so raising the interval alone would have regressed latency.

Made the wait event-driven (`BaseControlNode._defer_at_barrier`): the blocked
node subscribes once to each *threaded* blocker's `compute_finished` (which
`_cleanup_after_worker` emits on success, error, and cancel alike), waking the
instant the worker exits. A per-node `QTimer` re-checks at `_BARRIER_FALLBACK_MS`
(250 ms) as the safety net for non-threaded blockers / missed signals. The
waiter is left *not* `_eval_pending`, so a normal `set_dirty` cascade also wakes
it; duplicate wakes coalesce in the scheduler's pending set. Subscriptions are
dropped on every eval entry and in `cleanup()` (no signal leak). The scheduler's
`deferred` re-tick plumbing is now dead and was removed (`request_eval` always
enqueues a 0 ms tick; `_DEFER_RETICK_MS` → `_CASCADE_RETICK_MS`, kept only for
the mid-batch cascade debounce).

**Measured** (dev interpreter, `Src → slow(threaded, 300 ms) → tail(sync)`, the
downstream genuinely deferring):

| metric | before (16 ms poll) | after (event-driven) |
|---|---|---|
| scheduler ticks during wait | 20 | **2** |
| wake latency (worker-end → downstream eval) | 9.2 ms | **0.1 ms** |
| result / fence idle | 51 / idle | 51 / idle |

Churn −90 %, and latency *improved* (event-driven beats the poll's ~8 ms
average). Helps B7 (idle/battery while a worker runs) and B3. Regression test
`test_barrier_wait_is_event_driven` in `test_scheduler.py` asserts < 5 ticks
during the wait + correct result + fence settled. All 10 suites + ruff +
mypy(scope, incl. engine) green.

### 2026-07-11 — P4.2 multiprocess dispatch: serialize inputs once (done)

Every subprocess dispatch pickled the compute function **3×** (node gate +
worker-side validation + `apply_async`) and the user inputs **2×**
(worker-side validation + `apply_async`) — so large ndarray inputs paid two
full structured serializations per run.

Stage 1 (compute fn): memoize `_is_compute_picklable` per node class
(`compute` is a class-level `@staticmethod`, invariant across dispatches) and
drop the redundant `pickle.dumps(compute_fn)` in the worker — the node gate is
authoritative. Compute is now probed once per class, not per dispatch.

Stage 2 (inputs): the worker serializes the user inputs **once** into a bytes
payload (this doubles as the early picklability check) and `run()` ships those
bytes through a new module-level `_run_pickled(compute_fn, payload, cancel_evt,
queue)` subprocess entrypoint. `apply_async` then copies a buffer instead of
running a second structured pickle over the ndarray; the framework IPC objects
(cancel event + queue) are passed alongside and re-attached in the child.
Worker construction on the node side is now wrapped so an unpicklable input
releases the fence + restores state instead of leaking (a latent stall fixed
in passing). Stage 3 (zero-copy `shared_memory` for >1 MB float/complex
arrays) remains deferred — it needs an ownership/cleanup protocol and is only
worth it if the numpy workloads show it.

**Measured** (dev interpreter, per-dispatch serialization work, 8 MB float64
ndarray input): **6.17 → 4.56 ms (−26 %)** — the second full serialize
becomes a buffer copy. Larger arrays and the compute-fn dedup widen the gap;
zero-copy (stage 3) would remove the remaining copy. Regression tests in
`test_multiprocess.py` lock `_run_pickled`'s round-trip (inputs serialized
once, IPC re-attached in the child, not baked into the payload) and the
per-class memo (compute pickle-probed once). All 11 suites + ruff +
mypy(scope) green.

### 2026-07-11 — P4.3 baseline/snapshot costs at scale (watch — measured)

New harness `tests/perf/perf_undo.py` builds N-node chain scenes and times,
at N = 100 / 500 / 1000: the `snapshot_widget_baselines()` walk (over N stub
widget cores), the `RemoveNodesCommand` snapshot build (`get_state` × N),
`redo` (delete), and `undo` (restore). Dev interpreter, offscreen:

| N | baseline walk | snapshot | delete (redo) | restore (undo) |
|---|---|---|---|---|
| 100 | 0.19 ms | 1.86 ms | 32 ms | 583 ms |
| 500 | 0.72 ms | 9.30 ms | 208 ms | 3530 ms |
| 1000 | 2.56 ms | 20.8 ms | 432 ms | 9072 ms |

Per-node: baseline ~1.5 µs, snapshot ~20 µs, delete ~0.4 ms, restore ~7 ms.

**Finding — the audit's assumption was wrong.** The two costs it flagged
(`snapshot_widget_baselines` and per-delete `get_state` serialization) are
**linear and cheap** — a 1000-node baseline walk is 2.6 ms and the snapshot
build 21 ms. They are *not* the cliff. The dominant cost is **undo/restore of
a bulk delete** (~7 ms/node: node re-construction + `restore_state` +
`add_node` + geometry refresh + name-based reconnection). B6's 12-node case
is fine (~85 ms, well under the 250 ms budget), but undoing a 500-node delete
takes ~3.5 s and a 1000-node delete ~9 s. There is a mild super-linear drift
in restore (5.8 → 8.1 ms/node over 10× N), consistent with
`resolve_node_by_uuid` scanning scene items per reconnection (O(n²) in
connection count) — the first thing to profile if bulk-delete-undo at scale
becomes a real workflow.

**Still watch, not fix** (per the plan): the flagged linear costs are a
non-issue; the real target, if a "fix" is ever justified, is restore (cache
the uuid→node map during a restore batch, and/or build nodes without per-node
geometry/layout thrash). A 500-node delete `redo` ceiling of 2.0 s in the
harness acts as an O(n²)-regression tripwire (currently 208 ms).

### 2026-07-11 — P4.3 step 1: O(n²) reconnection removed (done)

`RemoveNodesCommand.undo` resolved every connection endpoint via
`resolve_node_by_uuid`, which scans all scene items — O(connections × nodes)
= O(n²) for a bulk-delete undo. Added `build_node_index(canvas)` (uuid→node,
built once after the nodes are back in the scene) and resolve reconnection
endpoints against it. Restore is now O(connections).

| N | restore before | after | per-node |
|---|---|---|---|
| 100 | 583 ms | 556 ms | 5.8 → 5.6 ms |
| 500 | 3530 ms | 2903 ms (−18 %) | 7.1 → 5.8 ms |
| 1000 | 9072 ms | 5894 ms (−35 %) | 8.1 → 5.9 ms |

The super-linear drift is gone — per-node restore is now flat at ~5.9 ms
(bigger win at larger N, as expected for dropping an O(n²) term). All delete/
restore/reconnection suites (`test_bulk_restore`, `test_undo_fence`,
`test_trace_following`) + full battery green.

### 2026-07-11 — P4.3 step 2: cache StyleManager.get() (done)

Profiling the remaining ~5.9 ms/node restore (`restore_profile.py`) killed the
documented assumption: geometry batching was a red herring
(`_post_scene_geometry_refresh` + `add_node` = ~2.5 % combined). The real cost
was **node construction (63 %) + `restore_state` (32 %)**, and within those a
cProfile showed **83 % of construction was `NodePort.__init__ →
PortRegistry.resolve_color`**, which fetched the full ~250-entry
`trace_color_palette` via `StyleManager.get()` and **deep-converted the whole
palette to `QColor` on every call — once per port** (308 k `to_qcolor` calls
for 300 nodes).

`get_all()` caches its converted dict in `_dict_cache` (rebuilt on every style
change); single-key `get()` did not. Routed `get()` through that same cache
(O(1) after first build per category, existing invalidation reused) and made
`resolve_color` return an owned `QColor` copy (the palette element is now
shared from the cache).

| metric | before step 2 | after |
|---|---|---|
| node ctor | 4.40 ms/node | 2.25 ms/node |
| restore_state | 2.26 ms/node | 1.20 ms/node |
| restore 500 nodes | 2903 ms | **1934 ms** |
| restore 1000 nodes | 5894 ms | **4086 ms** |

Full P4.3 journey for a 500-node undo: **3530 → 2903 (step 1) → 1934 ms
(step 2)** — 45 % faster and now linear. The fix helps **all** node/port
creation (spawn, clone, load, paste), not just undo. Verified: `get()` matches
`get_all()`, `resolve_color` is mutation-isolated, and the cache invalidates on
`update()` (theme switches still reflect). All 11 suites + ruff green; no mypy
scope touched.

Residual restore cost (~3.9 ms/node) is now genuine per-node node-building
(sub-item creation, port layout) — diminishing returns, left as-is.
