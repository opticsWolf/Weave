# Weave Refactor — Handover Document

**Period:** 2026-07-10 (extended session + follow-up session)
**Scope:** Architecture-review remediation, Phases 0–3 (complete), the visual
ERROR state, ruff/mypy adoption at zero findings, plus three rounds of
GUI-reported bug fixes.
**State at handoff:** 37 commits on `main` (`1d41416` baseline → `2daeb87`
+ docs), 10 test suites, all green; `ruff check .` (F,E9,W,B) and `mypy`
both clean.

---

## 1. How This Started

A full architectural review of the framework (~57k LOC, 162 files) identified five
systemic problem classes:

1. **No enforced contracts** — 525 `hasattr` / 398 `getattr`-with-default calls in
   place of interfaces; 257 blanket `except Exception`.
2. **Choreographed execution** — correctness depended on event-loop tick ordering:
   40 `QTimer.singleShot` sites, a self-respinning dependency barrier, an eval
   fence smeared across 11 files as ad-hoc `scene._eval_fence` attributes.
3. **Copy-paste debt** — 12 byte-identical auto-discovery `__init__.py` files
   (with an error string from a *different* project, "PADDOL"), import fallbacks
   to modules that never existed, five parallel icon providers.
4. **Qt-entangled engine** — dataflow logic lived on `QGraphicsObject`; no headless
   execution, no unit tests possible for the trickiest code.
5. **No version control** (fixed first — everything below is one commit each).

The remediation plan: Phase 0 (stop the bleeding), Phase 1 (typed contracts),
Phase 2 (engine extraction — the strategic move), Phase 3 (consolidation).

---

## 2. What Was Changed, By Phase

### Phase 0 — Stop the Bleeding (`b87f2b2`, `7cc28ba`, `c2a2020`, `dce1061`)

- **git init + baseline commit** (`1d41416`), `.gitignore` (pycache, venvs, `*.gguf`).
- **All 12 discovery `__init__.py` files replaced.**
  - Top-level `weave/__init__.py`: PEP 562 lazy export map (public API resolves on
    first touch, nothing eager).
  - `weave/_discovery.py`: node packages (`library`, `plugins/*`) import their
    modules eagerly for `@register_node` side effects — `import_submodules`
    (flat) or `import_node_tree` (recurses `<feature>/nodes/`); failures are
    logged **and** warned and exposed as `IMPORT_FAILURES` — broken node files no
    longer vanish silently.
  - `weave/_lazy.py`: shared PEP 562 helper; `canvas`/`node`/`panel`/`widgetcore`
    packages use **lazy** re-exports (see Deviations §4.1).
- **Dead import fallbacks removed / typo modules fixed:**
  - `weave.widgets.*`, `weave.proxycombobox`, `weave.custome_widgets`,
    `weave.custome_nodes`, `weave.app_theme_bridge` references removed or corrected.
  - `themes/custome_theme.py` → `custom_theme.py` (imports updated).
  - Live bug fixed: `style_registry.unregister_style_category()` imported the
    non-existent `weave.themes.stylemanager` → guaranteed `ImportError` on call.
  - `ChatDisplayNode` had *never* had a working markdown converter (typo'd path,
    silently swallowed); it does now.
  - `serializer.py` `NodePort/Node = Any` fallbacks removed.
- **Changelog comments** (`FIXED:`, `IMPROVED:`, `THE FIX:` …) stripped repo-wide;
  4 stray `.bak` files deleted; dead always-true condition in `_fenced_evaluate`
  and a redundant function-local `import time` fixed.
- **`tests/test_imports.py`** — walks every module; only declared optional deps
  (`pyqtgraph`, `llama_cpp`) may be missing. It immediately caught:
  - `markdown_code_widget` registering against a **non-existent API**
    (`weave.panel.mirror_factories`) — adapted to real `MirrorContract` signature.
  - A genuine module-level cycle `canvas_menu ↔ widget_menus` (see §4.1).

### Phase 1 — Contracts (`efe92ab`, cleanup `3eb0870`)

- **`weave/contracts.py`** — runtime-checkable Protocols: `PortLike`, `TraceLike`,
  `EvaluatableNode`, `StateAwareNode`, `StreamReceiver`, `PulseReceiver`,
  `WidgetCoreLike`. Deliberately Qt-free.
- `basenode.py` hot paths (`_mark_downstream_dirty`, `_gather_inputs`,
  `_are_inputs_ready`, stream/pulse fan-out, WidgetCore access, pulse-anim calls)
  converted from `hasattr`/`getattr` chains to typed access +
  `isinstance`-against-protocol. `NodeDataFlow` gained explicit no-op hooks
  (`on_evaluate_finished`, `on_compute_error`) replacing hasattr dispatch.
- **`weave/evalcontext.py`** — `EvaluationContext` owns the fence counter and
  batch-restore flag (previously ad-hoc `scene._eval_fence` / `_restoring`
  attributes across 11 files). `acquire()/release()` (never negative, emits
  `idle` at zero), re-entrant `restore_batch()`, `force_reset()` escape hatch.
  Canvas owns one; `ensure_eval_context()` attaches to plain scenes on demand.
- **Compute errors surfaced:** `compute()` failures log at ERROR with traceback
  (was `info`), record `node.last_error = (exc, tb)` (cleared on next success),
  and emit the new `node_error` signal.
- Cleanup commit: theme discovery via `importlib.import_module` (killed the
  startup `palette_bridge.py` warning), removed always-true
  `if MarkdownWidget is not None:` guards + unreachable fallback branches.

### Phase 2 — Engine Extraction (`4bed456`, `c1b3156`, `00a601f`, `e0922f0`)

- **`weave/engine/graph.py`** (pure Python): `dirty_closure()`,
  `topological_order()` (Kahn, deterministic tie-breaking, cycle remainder in
  input order), `GraphModel`.
- **`weave/engine/scene_scheduler.py`**: `SceneScheduler` owned by Canvas.
  Dirty nodes enqueue via `BaseControlNode._schedule_eval()`; each tick evaluates
  the batch in **topological order** over the live trace graph. A sync cascade
  settles in one tick with each node evaluated exactly once (verified: diamond
  topology → join computes once, strictly after both branches). All five former
  per-node `QTimer.singleShot(0, …)` sites route through `_schedule_eval`;
  barrier deferrals re-tick at 16 ms instead of respinning at 0 ms.
  `_eval_entrypoint()` is the polymorphic scheduled entry
  (`BaseControlNode` → fenced sync eval; `ThreadedNode` → worker start, or the
  sync forward pass when in PASSTHROUGH).
- **`weave/engine/enums.py` + `weave/engine/dataflow.py`**: the complete
  `NodeDataFlow` semantics (dirty propagation, lazy pull with cycle detection,
  atomic cache swaps, DISABLED/PASSTHROUGH, error recording, widget-fallback
  input gathering via the Qt-free `WidgetCoreLike` protocol) moved into
  `DataFlowCore` — **zero Qt imports**. `basenode.NodeDataFlow` is now a thin
  subclass; `node_enums` re-exports the enums. Canvas nodes literally execute
  `weave/engine/dataflow.py` (visible in tracebacks).
- **`weave/engine/headless.py`**: `HeadlessNode` (canvas-compatible
  `add_input`/`add_output`/`compute()` surface), `connect()`/`disconnect()`
  with the single-source invariant, `run_graph()` for batch pipelines.
  `tests/test_headless.py` asserts **PySide6 is never imported**.
- **`weave/engine/cancellation.py`**: `CancellationToken` moved from
  `threadednodes` (re-exported for compat); `HeadlessNode` exposes the same
  `is_compute_cancelled()`/`cancel_compute()` contract, fresh token per eval.
- **`weave/engine/serializer.py`**: headless graph save/load
  (`weave-headless-1.0` JSON: nodes + connections by node id/port name, class
  registry, structure-only fallback for unknown classes, file helpers).
  `HeadlessNode` gained a stable `uid` and `get_state()`/`restore_state()` hooks.

### Phase 3 — Consolidation (`1795075`, `63adfa9`, `4c9bea6`, `2698b6e`, `c211a0c`)

- **3.1 Icon providers** (`1795075`): new `weave/themes/themed_icons.py` is the
  single source of truth for colour normalization (was 3 copies), theme
  text-colour resolution (3), theme-change cache-flush wiring (4), stroke-width
  injection regexes (2), the `#C8CDD7` fallback (5), and the
  `QIcon.addPixmap` wrapper. `ThemedIconProvider` is the common base.
  Panel 273→97 lines, Widget 315→179, canvas 720→393, Node 728→616 (its three
  byte-identical `for_menu*` bodies merged). ~730 duplicated lines removed,
  **zero public API changes** (verified by rendering real icons through every
  provider).
- **3.2 Undo ownership** (`63adfa9`): `Canvas` creates and owns `undo_manager`
  (`undo_manager.default_registry_map()` supplies the class map). The
  `ContextMenuProvider._undo_manager` reach-through is gone from `spawn_node`,
  connection creation, both interaction states, and menu controllers; the
  provider keeps a read-only alias property for unfound callers; plain scenes
  get a manager attached on demand.
- **3.3 Commands split** (`4c9bea6`): `canvas/commands_mixin.py` (1,051 lines)
  is now a 56-line aggregator over `weave/canvas/commands/` — `base` (shared
  contract/helpers), `file_ops`, `editing`, `panels`, `view_prefs`. Public
  API unchanged (every `cmd_*`/`_on_*`, properties, `HAS_*` re-exports).
  Fixed in passing: `_next_dock_title`'s malformed numbering regex
  (`$(\d+)$$` → `\((\d+)\)$`) — duplicate dock titles were possible.
- **3.4 Optional node suites** (`2698b6e`): new `weave/plugins/` package —
  `plugins/llm/` (gguf_loader, gguf_chat, chat_display, ex-custom_nodes)
  and `plugins/numpy_nodes/` (the 21-module numpy suite, ex-
  default_nodes/numpy). **No Plugin interface was invented**: a plugin is a
  plain package whose import registers its nodes via the existing
  `@register_node` side effects through `_discovery.import_submodules`
  (loud failures, `IMPORT_FAILURES` dict). Saved graphs are unaffected
  (class-name lookup).
  > **Superseded by the Plugin-Structure restructure** (see
  > `PLUGIN_STRUCTURE_PLAN.md`): `numpy_nodes` → `plugins/numpy/`,
  > `default_nodes/numpy` deleted (no shim), `custom_nodes`/`custom_widgets`
  > deleted (user extension = author a package and import it).
- **3.5 Lint merge** (`c211a0c`): `weave_lint` + `weave_widget_lint` merged
  into one `weave_lint` package: `common.py` (shared data layer),
  `domain.py` (Domain descriptor), ONE `engine.py` + `cli.py` (domain-
  parametrized), and `node/` (WVxxx) + `widget/` (WVWxxx) domains whose
  `rules.py` moved **verbatim** (models re-export shared names). Entry:
  `python -m weave_lint [node|widget]` (node default = old behaviour);
  `python -m weave_widget_lint` is a deprecated shim. Diagnostics verified
  byte-identical to pre-merge baselines. Also fixed a cp1252
  UnicodeEncodeError crash in `--list-rules`/`--fix` output on Windows
  redirects. New `pyproject.toml` wires ruff (F+E9) and mypy (scoped to
  contracts/engine/evalcontext/weave_lint); neither tool is installed in
  the dev env yet — config activates on `pip install ruff mypy`.

### Interleaved bug-fix commits (from field/GUI testing)

- **`7930134` — undo fence stall** (user log: ToggleMinimize undo stuck ~58 s
  behind an unrelated worker, `push BLOCKED` dropping input):
  - `UndoCommand.affects_dataflow` flag; `MoveNodes`/`ResizeNode`/
    `ToggleMinimize` set `False` → their undo/redo skips the fence wait
    entirely. `CompoundCommand` derives from children.
  - Fence-wait budget 480×500 ms (240 s) → 20×500 ms (~10 s); on expiry the
    restore finalizes with a warning **without force-resetting the fence**
    (the old breaker reset a token a live worker still owned → would corrupt
    the count on its release). Same bound added to macro-close.
  - `tests/test_undo_fence.py` reproduces the scenario headlessly.
- **`77f7a3d` — first GUI bug round:**
  1. Spawn-and-connect dropped the node without wiring — **regression from
     3.2** (dangling `provider` name → swallowed `NameError`). Fixed.
  2. Phantom pulse on restore: `Node.get_state()` persisted transient
     `COMPUTING`; restore replayed it. Persists pre-compute state now;
     restore coerces `COMPUTING → NORMAL` (covers old files).
  3. Bulk-restore hardening: `RemoveNodesCommand.undo` now runs inside
     `restore_batch()` (undo never set the flag despite docs promising it)
     and is per-node/per-connection fault-isolated.
  4. **DISPLAY-role widgets no longer generate `WidgetValueCommand`s** — every
     streamed progress frame was pushing an undo entry, burying real history.
     Also removed a leftover unconditional `[UNDO SLOT]` debug print.
  5. New **`LongRunningTaskNode`** (Demo→Utility, `default_nodes/long_task_node.py`):
     duration, progress streaming, "Respect cancel requests" toggle (OFF =
     rude compute that holds its fence), "Fail at end" toggle.
- **`cd3d197` — second GUI bug round:**
  1. `cycle_state` from COMPUTING fell into its ValueError fallback → always
     landed on NORMAL (no overlay; looked ignored). Now cycles from the
     pre-compute state.
  2. Entering DISABLED/PASSTHROUGH mid-compute now **cancels the worker**;
     late results from cancel-ignoring computes are **discarded**; a
     PASSTHROUGH forward pass scheduled mid-run (dropped by the
     `_is_computing` guard) is rescheduled at worker cleanup — previously the
     node stayed stale forever.
  3. Trace following made **position-driven**: `Node.itemChange` updates
     connected traces on `ItemPositionHasChanged` (previously only the default
     interaction state's mouse-move handler did it → drags starting with
     widget focus, e.g. after touching a pyqtgraph plot, left traces behind).
  4. Teardown hardening: `emit_stream`/`pulse`/`report_progress`/worker emits
     tolerate deleted Qt signal objects ("Signal source has been deleted").
- **`0f137d8` — deferred structural pushes + docs:**
  - Deleting a node during a restore window (which running nodes hold open)
    hit `push BLOCKED (_restoring)` → the deletion was never recorded → undo
    couldn't restore. Structural commands are now **deferred and replayed**
    after quiescence; WidgetValueCommands are still dropped (correctly — they
    are restore cascades). Verified headless including the exact race
    (delete during a restore window held by a 30 s compute).
  - Guidelines **§10.1.1**: the mid-compute state-change recovery contract
    (worker cancelled → result discarded → semantics switch immediately →
    NORMAL re-entry recomputes; `self.*` hygiene is the node author's job,
    three recommended patterns). Also earlier: **§11.0** (plain instance
    state is NOT serialized — by design; escape hatches documented).

### Post-Phase-3 work (follow-up session)

- **`c165214` — trace-following hardening** (user report: traces don't follow
  ports when a drag starts on a body widget). Extensive synthetic repro
  (scene- AND view-level event injection, per-move geometry assertions)
  proved trace *geometry* always follows — the failure was structural:
  1. `_update_all_connected_traces` had no per-trace fault isolation — ONE
     stale trace (peer port torn down by a dynamic-port rebuild while still
     registered on the other node's port) aborted the loop and froze every
     healthy trace. Now isolated per trace; dead traces are pruned;
     `_detach_port`'s failure path unregisters from the peer port too.
  2. `NodeTrace.paint` drew outline + offset shadow OUTSIDE `boundingRect()`;
     with the view's `BoundingRectViewportUpdate` that leaves ghost pixels
     of the old trace on every move. `TracePathMixin.boundingRect` now
     covers the overdraw. New suite: `tests/test_trace_following.py`.
- **`7532308` — ruff + mypy burned down to zero** (user installed both).
  216 ruff findings → 0; 16 mypy errors → 0. Real bugs found by F841:
  **gguf_loader silently ignored the KV-cache quantization combos**
  (`type_k`/`type_v` read but never passed to `Llama()`; now mapped to GGML
  enums and forwarded when ≠ f16). Three intentional imports that the
  autofix removed were restored with explicit noqa (example app's plugin
  opt-ins — side-effect registration! — and `commands/base.py`'s
  GraphSerializer re-export). 13 F821s fixed properly with TYPE_CHECKING
  imports; intentional idioms (portregistry `NAME = PortType(...)`, test
  QApplication keep-alives) are per-file-ignores in `pyproject.toml`.
- **`7dee7d8` — visual ERROR node state** (deferred Phase 1.3, now shipped):
  `NodeState.ERROR` — derived, transient; red full-opacity overlay
  (distinct from DISABLED's faded red). Entered on `compute()` failure
  (sync, threaded, multiprocessing), cleared by the next successful
  evaluation or a state-slider click (which lands on NORMAL — acknowledge,
  not cycle). Never persisted (save/undo snapshots coerce to NORMAL; loads
  defend against it). Enter/leave uses a **visual-only path**
  (`_set_derived_state`) so no dataflow cascades fire. Fixed in passing:
  **a failed ThreadedNode run auto-retried forever** — the still-dirty
  reschedule in `_cleanup_after_worker` (from the `cd3d197` mid-compute
  fix) re-ran deterministic failures in a loop, pinning the node in
  COMPUTING. A failed run now clears the dirty flag; recovery is the next
  explicit `set_dirty`.

### Phase 4 — Layer repackaging

- **4.1 Flat root repackaged by layer** (`25288ef`): `basenode`,
  `threadednodes`, `multiprocessingnodes`, `multiprocessingbridge`,
  `portutils`, `portregistry` → `weave/node/`; `serializer` →
  `weave/canvas/`; `stylemanager` → `weave/themes/` (the location the
  Phase-0 style_registry bug showed old code already expected). All
  internal imports rewritten (~110 files). Each old path keeps a
  **`sys.modules`-aliasing shim** — old and new paths resolve to the
  *same* module object, so external user code keeps working and node
  registration can't double-fire. Lazy maps updated: `weave.node` now
  exports the control-layer base classes + `PortRegistry`;
  `weave.canvas` exports `GraphSerializer`. Guideline MDs teach the new
  canonical paths. Still at root deliberately: cross-cutting
  infrastructure (`contracts`, `evalcontext`, `logger`, `_lazy`,
  `_discovery`, `__about__`), app-shell UI (`dockadapter`, `logpane`),
  and `noderegistry` (pending its own SRP split, §7).
- **4.2 Concise file names, all shims dropped** (`ad6366f`, user
  decision: no backwards compatibility). Package names carry the
  context; ~85 files renamed via `git mv`, all imports rewritten, and
  the 8 Phase-4.1 shims plus `weave/default_nodes/numpy` **deleted** —
  old paths now fail loudly. Highlights: `noderegistry → registry`;
  `node/`: `basenode→base`, `threadednodes→threaded`,
  `multiprocessingnodes→multiprocess(+_bridge)`, `node_* →
  core/port/trace/enums/…/icons/pulse_mixin`; `canvas/`: `canvas_* →
  core/view/grid/minimap/menu*/node_manager/orchestrator/icons`;
  `commands_mixin.py` folded into `commands/__init__.py` and
  `canvas_states.py` into `states/__init__.py` (module/package name
  twins gone); `widgetcore/`, `panel/`, `themes/`, `default_nodes/`,
  `default_widgets/`, `plugins/numpy_nodes/`, `proxy_widgets/` all
  de-prefixed/de-suffixed; `seperator_line → separator_line` typo
  fixed. **Real bug found by the sweep**: `registry.py` imported the
  never-existing `weave.node_icon_provider` inside `except Exception`
  — its menu-icon helper always silently returned `None`; now imports
  `weave.node.icons`.
- **4.3 Registry SRP split** (`bac451f`): `weave/registry.py` (709 lines,
  three concerns) → `weave/registry/` package: `core.py` (NodeRegistry,
  singleton, `@register_node`), `search.py` (pure scoring functions),
  `metadata.py` (display/icon attribute resolution). Same import path,
  same `NODE_REGISTRY.*` method surface — zero consumer edits.

### Remaining §7 items closed in the same session

- **Threaded `last_error` parity** (`c376ed9`): worker error signals now
  carry `(exception, traceback_str)`; ThreadedNode stores it verbatim on
  `last_error` and clears it on the next successful result — identical
  shape to the sync path. Threaded failures log at ERROR (was info).
  Regression-covered in `test_scheduler.py`.
- **Linter smoke tests** (`0a304e8`): `tests/test_weave_lint.py` (10th
  suite, Qt-free) — fixture files trigger known WV/WVW codes, clean file
  yields zero, noqa/select/ignore semantics, CLI dispatch + exit codes.
- **Lint/type widening round 1** (`2daeb87`): ruff `F,E9` → `F,E9,W,B`
  (~2000 whitespace autofixes; all 35 bugbear findings hand-triaged —
  found a real bug: mirror_contracts' display-sync closure logged the
  loop variable instead of its bound copy). mypy `files` grew by
  `weave/registry` and `weave/logger.py`. Both tools at zero.
- **Fence-leak fix from GUI testing** (`80c8e01`, user report: lost
  widget states around delete/restore, fence pinned at 1): (a)
  `ComputeWorker.run`'s "already deleted" RuntimeError branch returned
  without emitting any signal → worker fence token leaked when a widget
  node was deleted mid-compute; now emits `cancelled`. (b) UndoManager's
  fence circuit breakers now audit holders: if the context counts tokens
  but no scene node's `_fence_token` accounts for them, the leak is
  proven and `force_reset` repairs it — otherwise it logs the live
  holders and keeps waiting. Regression tests in `test_undo_fence.py`.

---

## 3. Test Suite (all runnable standalone or via pytest)

Run with: `& "C:\Users\Frank\AppData\Local\Python\developenv\Scripts\python.exe" tests\test_X.py`
(project root on `sys.path` is self-bootstrapped by each file).

| File | Covers | Needs Qt |
|---|---|---|
| `test_imports.py` | every module imports; only declared optional deps may be missing | yes |
| `test_engine_graph.py` | topo order, dirty closure, cycles, GraphModel | **no** |
| `test_headless.py` | chains/diamonds/disabled/passthrough/errors + ERROR-state recovery/run_graph; asserts no PySide6 | **no** |
| `test_engine_serializer.py` | headless save/load round-trips, cancellation | **no** |
| `test_dataflow.py` | canvas dataflow: propagation, fence idle, restore suppression, error surfacing + visual ERROR state | yes |
| `test_scheduler.py` | topo-ordered batch eval (diamond → join once), threaded chain | yes |
| `test_undo_fence.py` | UI-only undo skips fence wait; dataflow undo waits and resumes | yes |
| `test_bulk_restore.py` | 12-node chain + widget/threaded nodes (incl. mid-compute delete) delete/undo | yes |
| `test_trace_following.py` | traces follow node moves; dead-trace fault isolation + pruning; overdraw bounds | yes |
| `test_weave_lint.py` | merged linter: node+widget domains flag fixtures, clean file → zero, noqa/select/ignore, CLI dispatch | **no** |

Also run `ruff check .` and `mypy` (both clean at handoff; config in
`pyproject.toml` — ruff F+E9+W+B, mypy scoped to contracts/engine/
evalcontext/registry/logger/weave_lint with `follow_imports = "silent"`).

---

## 4. Deviations From the Original Plan, and Why

1. **Lazy instead of eager package `__init__` re-exports** (Phase 0.2): eager
   exports resurrected the pre-existing `canvas_menu ↔ widget_menus` module
   cycle *depending on import order* (caught by the smoke test). PEP 562 lazy
   maps keep `from weave.canvas import Canvas` working without the init-time
   edge. The cycle itself still exists (see Open Items).
2. **Visual ERROR NodeState was deferred from Phase 1.3, then shipped later**
   (`7dee7d8`): the intermediate conservative version (ERROR-level logging +
   `last_error` + `node_error` signal) went first; the enum member, overlay,
   persistence coercion, and slider behaviour followed once the state
   machinery had test coverage.
3. **Scheduler kept the dependency barrier as a safety net** (Phase 2.2) rather
   than replacing it outright — the barrier now rarely fires (topo order means
   upstream ran first) but protects async (worker) edges.
4. **Fence breaker semantics changed rather than removed** (undo fix): the plan
   said "circuit breaker for leaks"; reality showed the fence is usually held
   *legitimately* by a long compute — so the breaker became a bounded wait
   **without** reset. A genuine leak now shows up as a recurring warning +
   `EvaluationContext` imbalance warnings instead of a 240 s hang.
5. **Cancel-poll sweep turned out unnecessary**: nearly all built-in ThreadedNodes
   already poll the token (gguf_chat polls per generated token). The 58 s fence
   hold was llama.cpp's uninterruptible C++ prompt-processing phase + the undo
   manager's coupling to the global fence — fixed on the undo side instead.
6. **Phase 2 "executor interface for ThreadedNode"** was replaced by the more
   immediately valuable pair: engine-level `CancellationToken` + headless
   serialization. The Qt worker plumbing (QRunnable + queued signals) works and
   swapping it for abstraction's sake was judged all risk, no user value (open
   as a future option, not a commitment).

---

## 5. Side Observations (environment & non-code)

- **The user's Python 3.12 install is broken**: `C:\Users\Frank\AppData\Local\Programs\Python\Python312`
  has `Lib\site-packages` (PySide6 6.11.1, numpy) and `Scripts` but **no
  `python.exe`**. Nothing is on PATH. The working interpreter is
  `C:\Users\Frank\AppData\Local\Python\developenv\Scripts\python.exe`
  (3.13.14, has everything incl. pyqtgraph + llama_cpp). Recorded in Claude's
  project memory. The orphaned Python312 install could be deleted/repaired.
- StyleManager persists theme + workspace prefs in **QSettings**
  (`opticsWolf/Weave`) — test runs and the real app share them (harmless, but
  explains theme flipping between headless runs when the app is used in
  parallel).
- `weave/canvas/canvas_states.py` (module) coexists with `weave/canvas/states/`
  (package) — confusing naming, not touched.
- The two homegrown lint frameworks were merged in Phase 3.5; the linters
  themselves have no automated tests (verified by baseline output diffing).
- `weave_gui_dock_adapter_example3.py` floats at repo root (examples 1–2 gone).
- The repo contains two large node-author guideline MDs; they are actively
  maintained (we added §10.1.1 and §11.0) and proved accurate.

---

## 6. Deferred (deliberately, with rationale)

| Item | Why deferred |
|---|---|
| ~~`widgetcore.py`'s `hasattr(node, '_increment_eval_fence')` guards~~ | **DONE** — formalized as the `EvalFenceHost` structural Protocol (`contracts.py`); WidgetCore uses one `isinstance` check (was 3 `hasattr`). Kept the node-delegation (not a direct EvaluationContext acquire) so the token stays counted on `_fence_token` for the leak audit. |
| ~~Breaking the `canvas_menu ↔ widget_menus` import cycle at the root~~ | **DONE** — moved the shared `MenuIconProvider` down to `weave/themes/menu_icons.py` so `widgetcore` no longer imports `weave.canvas`; dependency now points one way (canvas/widgetcore → themes). Enforced by weave_lint **WV901** (upward-layer import) + a real-tree guard test so it can't regress. |
| Executor abstraction for ThreadedNode worker plumbing | working Qt code; abstraction has no current consumer |
| Headless execution of **canvas** save files | node classes are QGraphics classes; needs per-node compute extraction or a headless twin registry |
| `default_nodes/numpy` auto-registration from `default_nodes` | old discovery skipped subpackages; behavior preserved (import `weave.default_nodes.numpy` explicitly) |
| ~~Barrier deferral re-tick (16 ms) → fully event-driven wakeup~~ | **DONE** — perf P4.1: blocked nodes now subscribe to each threaded upstream's `compute_finished`; 250 ms fallback only. Ticks-during-wait 20→2. |

---

## 7. Open Items / Next Steps (suggested order)

1. **GUI verification pass by the user** for the newest work:
   - visual ERROR state (`7dee7d8`): Long Running Task + "Fail at end" →
     red overlay after the run; slider click clears it; untick + rerun
     recovers; confirm no endless retry (pulse stops after one failed run);
   - trace fixes (`c165214`): drag nodes after clicking body widgets,
     watch for leftover ghost pixels or frozen traces;
   - gguf_loader KV-cache fix (`7532308`): load a model with q8_0/q4_0
     KV cache — VRAM usage should now actually drop.
2. ~~Repackage by layer~~ — **done** (`25288ef` Phase 4.1 + `ad6366f`
   Phase 4.2 concise renames, no compat shims).
3. ~~noderegistry SRP split~~ — **done** (`bac451f`, Phase 4.3):
   `weave/registry/` package = core (registration/lookup/categories) +
   search (scoring) + metadata (display/icon resolution).
4. Consider **queuing (not dropping) WidgetValueCommands during quiescence**
   if users report lost widget edits made in the instant after an undo — the
   current drop is correct for cascades but cannot distinguish a genuinely
   fast user edit.
5. ~~Linter smoke tests~~ — **done** (`0a304e8`, `tests/test_weave_lint.py`,
   10th suite).
6. **Widen lint/type coverage further** (first increment done, `2daeb87`:
   ruff F+E9 → +W+B with all 35 bugbear findings triaged; mypy grew by
   `weave/registry` + `weave/logger.py`). Next candidates: the ruff E
   series (~750 findings, mostly E501/E7xx style churn — decide whether
   it's worth it), more mypy `files` (e.g. `weave/node/enums`,
   `weave/canvas/serializer`).
7. ~~Threaded last_error parity~~ — **done** (`c376ed9`): worker error
   signals carry `(exception, traceback_str)`; ThreadedNode stores/clears
   `last_error` exactly like the sync path.
8. **Performance refactor** — audited 2026-07-11; full evidence-based plan
   with budgets, measurement harness, and ranked items lives in
   `PERF_REFACTOR_PLAN.md`. **P1 (harness) + P2 (hygiene) done**
   (`f83a2c5`, `21a6b67`): `tests/perf/` engine+canvas benchmarks with
   budgets; ungated prints removed (incl. composite_value's per-write
   `[set_value]`); hot-path fence `_dbg` guarded; new lint rules WV802
   (bare print) / WV803 (unguarded `_dbg` f-string); trace shadow-path
   cache; icon negative-cache. Harness also caught a recursive dirty
   cascade that stack-overflowed at ~500-node depth, now iterative.
   **P3.1 (node drop-shadow pixmap cache) done** (`_paint_shadow` /
   `_build_shadow_pixmap` in `node/core.py`): the 4-layer software shadow
   is rendered once into a per-node DPR-aware `QPixmap` and blitted,
   invalidated in `_recalculate_paths` (the single method every geometry
   + style change funnels through; a drag/pulse `update()` bypasses it, so
   the cache survives the hot paths). Paint cost -38% (mid-pulse), B1 drag
   -34%; visual parity max delta 2/255. See PERF_REFACTOR_PLAN section 8.
   **P3.2 (pulse repaint-rate cap) done** (`pulse_mixin.py`): the pulse
   `update()` is gated to 30 fps (`_PULSE_MAX_FPS`) while the phase still
   advances every tick, so the wave stays smooth. Cut B2 by -66% across the
   board (requests 125->43, node paints 375->129 = the ~126 target, trace
   625->215). Region-restriction (option b) was a no-op — the glow spans the
   full boundingRect — so frame-rate was the only lever left after P3.1.
   **P3.3 (minimap) done** (`canvas/minimap.py`): building the harness
   minimap instrumentation revealed the minimap rendered full `Node.paint()`
   for every node every repaint (its simplified `drawItems` was dead — the
   `IndirectPainting` flag was off, and its signature was Qt5-broken). P3.3a
   enabled `IndirectPainting` + fixed the Qt6 signature + guarded
   `QBrush(None)` → colour-coded blocks (user-approved visual change); P3.3b
   added `NoViewportUpdate` + a 30 fps repaint gate fed by `scene.changed`.
   B1 drag with a minimap 19.1 -> 3.6 ms/move (over budget -> under). See
   PERF_REFACTOR_PLAN section 8.
   **P4.1 (event-driven dependency barrier) done** (`node/base.py`
   `_defer_at_barrier`): a node blocked on a computing upstream no longer
   polls the scheduler at 16 ms; it subscribes to each threaded blocker's
   `compute_finished` (fires on success/error/cancel) and wakes on it, with
   a 250 ms per-node fallback timer for non-threaded blockers. Ticks during
   a 300 ms worker wait 20 -> 2, wake latency 9.2 -> 0.1 ms. The scheduler's
   dead `deferred` re-tick plumbing was removed. Regression test
   `test_barrier_wait_is_event_driven`. See PERF_REFACTOR_PLAN section 8.
   **P4.2 (multiprocess dispatch: serialize inputs once) done**
   (`node/multiprocess_bridge.py`, `node/multiprocess.py`): compute fn was
   pickled 3×/dispatch and inputs 2×; now `_is_compute_picklable` is memoized
   per class, the worker serializes inputs once into a bytes payload, and
   `run()` ships them via a new `_run_pickled` subprocess entry so
   `apply_async` copies a buffer instead of re-serializing the ndarray
   (8 MB input: 6.17 -> 4.56 ms, -26%; zero-copy shared_memory = deferred
   stage 3). Unpicklable-input fence leak fixed in passing. Tests in
   `test_multiprocess.py`. See PERF_REFACTOR_PLAN section 8.
   **P4.3 (baseline/snapshot at scale — watch) done** (`tests/perf/perf_undo.py`):
   measured at N=100/500/1000. The audit's flagged costs
   (`snapshot_widget_baselines`, per-delete `get_state`) are linear and cheap
   (~1.5 µs / ~20 µs per node). The real cliff is undo/RESTORE of a bulk delete
   (~7 ms/node → ~3.5 s at 500 nodes); B6's 12-node case is fine (~85 ms).
   **Then fixed** (steps 1+2): step 1 made reconnection O(n) via
   `build_node_index` (`undo_commands.py`); step 2 — profiling showed the real
   cost was `NodePort` construction re-converting the ~250-entry trace palette
   per port — cached `StyleManager.get()` through `_dict_cache`
   (`themes/styles.py`) + a `resolve_color` copy. 500-node undo 3530 → 1934 ms
   (now linear); also speeds up all node/port creation. See PERF_REFACTOR_PLAN
   section 8.
   **Perf plan status: P1, P2, P3.1-P3.3, P4.1-P4.3 all done.** Remaining are
   optional headroom (P3.4 interaction AA, P3.5 proxy-widget audit, P4.4
   except-log sweep) — none budget-critical.

## 8. Key New Modules Map

```
weave/
  contracts.py            # typed Protocols (Qt-free)
  evalcontext.py          # EvaluationContext: fence + restore batch (owner: Canvas)
  _discovery.py           # loud node-package discovery
  _lazy.py                # PEP 562 lazy re-export helper
  registry/               # NODE_REGISTRY package: core / search / metadata (Phase 4.3)
  node/                   # node layer (concise names since Phase 4.2)
    base.py               # BaseControlNode / ActiveNode / ManualNode
    threaded.py           # ThreadedNode + worker plumbing
    multiprocess.py multiprocess_bridge.py
    port_registry.py port_utils.py
    core.py port.py trace.py enums.py icons.py ...  # ex node_*
  canvas/
    core.py view.py menu*.py node_manager.py ...    # ex canvas_*
    serializer.py         # GraphSerializer (canvas graph save/load)
    commands/__init__.py  # CanvasCommandsMixin aggregator (ex commands_mixin.py)
    states/__init__.py    # state factory + re-exports (ex canvas_states.py)
  widgetcore/             # core.py adapter.py menus.py icons.py ... (ex widgetcore_*/widget_*)
  panel/                  # core.py header.py icons.py ... (ex node_panel/panel_*)
  widgets/                # shared widget toolkit — reusable across features
                          #   separator_line, sync_button, composite_value,
                          #   path_picker, markdown_widget/_converter
                          #   (Plugin-Structure P1; see PLUGIN_STRUCTURE_PLAN.md)
  themes/
    styles.py             # StyleManager / StyleCategory (ex stylemanager)
  engine/
    __init__.py           # full headless API (never imports scene_scheduler)
    enums.py              # NodeState & friends (Qt-free)
    dataflow.py           # DataFlowCore — THE dataflow semantics (Qt-free)
    graph.py              # topo order / dirty closure / GraphModel (Qt-free)
    headless.py           # HeadlessNode / connect / run_graph (Qt-free)
    serializer.py         # headless graph save/load (Qt-free)
    cancellation.py       # CancellationToken (Qt-free)
    scene_scheduler.py    # SceneScheduler (Qt) — topo batch eval for Canvas
  themes/
    themed_icons.py       # ThemedIconProvider + shared icon helpers
    menu_icons.py         # MenuIconProvider (shared by canvas + widget menus; moved out of canvas/ to break the layer cycle)
  canvas/
    commands_mixin.py     # 56-line aggregator (Phase 3.3)
    commands/             # base / file_ops / editing / panels / view_prefs
  plugins/                # opt-in node suites (import = registration)
    numpy/                # self-contained: nodes/*(21) + widgets/numpy_table
    llm/                  # self-contained: nodes/* (GGUF loader/chat/display)
  library/                # always-on built-in nodes (ex default_nodes)
    basic.py paths.py ... # flat small features — recursive import_node_tree
    code/ file_permission/ sync_tool_button/   # structured: nodes/ + widgets/
  # Plugin-Structure restructure (PLUGIN_STRUCTURE_PLAN.md): default_nodes ->
  # library; default_nodes/numpy folded into plugins/numpy; default_widgets,
  # custom_nodes, custom_widgets all deleted. Zero-consumer widgets parked in
  # the repo-root zero_consumers/ (outside the package).
weave_lint/               # merged linter (Phase 3.5)
  common.py               # shared data layer   domain.py  # Domain descriptor
  engine.py cli.py        # domain-parametrized engine + CLI
  node/  widget/          # WVxxx / WVWxxx: model + rules + fixers
weave_widget_lint/        # deprecated shim -> weave_lint.widget
pyproject.toml            # ruff + mypy config (both installed and clean)
tests/                    # 9 suites, see §3
```

Ownership rules established this session: the **Canvas** owns `eval_context`,
`scheduler`, and `undo_manager`. Nodes talk to them via
`get_eval_context(scene)` / `get_scene_scheduler(scene)` /
`canvas.undo_manager` — never via the context-menu provider.

---

## 9. Key Learnings (patterns worth reusing)

1. **Derived vs. user states need separate setters.** COMPUTING and ERROR
   describe outcomes, not choices. Routing them through the full
   `set_state()` pipeline triggers dataflow cascades (re-eval scheduling,
   downstream notification) that don't belong to them. The pattern:
   `_set_derived_state()` — plain assignment in the Qt-free engine,
   overridden in `BaseControlNode` to run only the visual pipeline.
2. **Fault-isolate every fan-out loop over scene objects.** The trace bug,
   the bulk-restore bug, and the discovery rewrite were all the same
   failure shape: one broken element aborting a loop and silently starving
   its healthy siblings. Per-element try/except + prune-on-sight +
   a log line is the house style now.
3. **"Reschedule if still dirty" needs a failure guard.** Any auto-retry
   path must distinguish "work was dropped" (retry) from "work failed
   deterministically" (don't — it loops forever). Cost us one infinite
   COMPUTING loop before the ERROR work surfaced it.
4. **Autofixers can't see side-effect imports.** `import weave.plugins.llm`
   (registration by import) and re-export chains look dead to ruff. Every
   intentional one now carries an explicit `# noqa` with a reason — and the
   full test suite (with its import-walk smoke test) is the real safety net
   after any autofix.
5. **Baseline-diff verification makes big merges provable.** The lint-merge
   was signed off by capturing pre-merge diagnostics and asserting
   byte-identical output after (normalized for line shifts). Cheap, and it
   converted a risky rewrite into a mechanical one.
6. **Verify at the right layer.** For the trace report, geometry assertions
   at scene level all passed — the user was seeing *paint* staleness
   (bounding-rect overdraw) plus an update-loop abort. When a repro
   "can't fail", question which layer the symptom actually lives in.
7. **QGraphicsProxyWidget hit-testing is subtle**: labels (NoFocus) fall
   through to node dragging, interactive widgets grab the press. The
   synthetic-event harness in the scratchpad
   (`QGraphicsSceneMouseEvent` with `setButtonDownScenePos`, sent straight
   to the scene) is the reliable way to drive drags headlessly.
8. **PowerShell 5.1 gotchas** (recurring): no `&&`, no here-string commit
   messages containing quotes (use `git commit -F <file>`), cp1252 console
   encoding crashes on Unicode glyphs (fixed in weave_lint via
   `reconfigure(errors="replace")`), and `Select-Object -First` can
   produce misleading exit codes.
